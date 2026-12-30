#![feature(rustc_private)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_attr_ir;
extern crate rustc_borrowck;
extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_infer;
extern crate rustc_interface;
extern crate rustc_lexer;
extern crate rustc_lint_defs;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;
extern crate rustc_structures;
extern crate rustc_trait_selection;

mod access;
mod attrs;
mod blocking;
mod collect;
mod discover;
mod errors;
mod extract;
mod files;
mod hir_util;
mod keys;
mod panics;
mod passes;
mod paths;
mod types;
mod walk;

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTime;

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_span::Symbol;
use rustc_span::hygiene::LocalExpnId;

use korsai::BUG_REPORT_URL;
use korsai::models::schema::ActiveModels;
use korsai::source::NameUse;
use korsai::units::invocation::{
    codegen_option, driver_args, expand_argfiles, find_source_arg, flag_value, has_flag, is_probe,
};
use korsai::units::{self, Compiled};
use korsai::wire::{EditedSources, Role, TargetInfo, TargetKind, WIRE_VERSION, WorkspacePlan};

use crate::discover::Discovery;
use crate::extract::Unit;
use crate::files::{EditedFiles, FilePathCache, FileReads, normalize_lexical};
use crate::passes::copies::{self, Copies};

const BUILD_SYSROOT: &str = env!("KORSAI_BUILD_SYSROOT");

/// Environment variables `korsai` sets for every `cargo check`, recorded in each
/// workspace unit's dep-info so that Cargo re-runs the driver when one changes.
/// `KORSAI_DRIVER_STAMP` identifies the driver binary (version, size, mtime),
/// `KORSAI_PLAN_HASH` the content of the workspace plan, and `KORSAI_MODELS_HASH`
/// the resolved crate models; the JSON files themselves are rewritten on every run,
/// so tracking them as files would defeat caching.
const TRACKED_ENV: [&str; 3] = [
    "KORSAI_DRIVER_STAMP",
    "KORSAI_PLAN_HASH",
    "KORSAI_MODELS_HASH",
];

struct DefaultCallbacks;

impl Callbacks for DefaultCallbacks {}

/// Where the unit's plan comes from.
enum PlanSource {
    /// `KORSAI_PLAN`, matched to the unit.
    File {
        plan: WorkspacePlan,
        target: TargetInfo,
    },
    /// The compiler session itself (`--korsai-discover`).
    Discover(Discovery),
}

struct ExtractCallbacks {
    root: PathBuf,
    plan: PlanSource,
    models: ActiveModels,
    is_test_harness: bool,
    facts_file: PathBuf,
    /// Found before the analysis, which uses up what they are read from.
    copies: Copies,
    left_out_names: BTreeSet<NameUse>,
    /// Every file that rustc or an extraction pass read.
    reads: FileReads,
    /// The unit whose outputs are kept for the next run.
    unit: Option<units::Unit>,
    /// The hash of the crate after the expansion, when it calls a procedural macro.
    expansion: Option<String>,
    /// What the analysis told about it; `None` until the analysis succeeds.
    compiled: Option<Compiled>,
}

impl Callbacks for ExtractCallbacks {
    fn config(&mut self, config: &mut Config) {
        config.track_state = Some(Box::new(track_driver));
        config.file_loader = Some(Box::new(self.reads.clone()));
    }

    fn after_expansion(&mut self, _compiler: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        if let Some(unit) = &self.unit
            && calls_procedural_macro(tcx)
        {
            let expansion = keys::expansion::hash(tcx);
            if tcx.dcx().has_errors().is_none() && unit.restore(Some(&expansion)) {
                return Compilation::Stop;
            }
            self.expansion = Some(expansion);
        }
        let paths = FilePathCache::new(&self.root, self.reads.clone());
        if matches!(self.plan, PlanSource::File { .. }) {
            paths.track_edits(tcx);
        }
        let production = match &self.plan {
            PlanSource::File { target, .. } => {
                target.role == Role::Normal && target.target_kind != TargetKind::Example
            }
            PlanSource::Discover(_) => true,
        };
        if production && !self.is_test_harness {
            self.copies = copies::find(tcx);
            self.left_out_names = files::left_out::names(tcx, &paths);
        }
        Compilation::Continue
    }

    fn after_analysis(&mut self, _compiler: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let discovered;
        let (plan, target) = match &self.plan {
            PlanSource::File { plan, target } => (plan, target),
            PlanSource::Discover(discovery) => {
                let paths = FilePathCache::new(&self.root, self.reads.clone());
                discovered = discovery
                    .plan(tcx, &paths, self.is_test_harness)
                    .unwrap_or_else(|error| tcx.dcx().fatal(format!("korsai-driver: {error}")));
                (&discovered.0, &discovered.1)
            }
        };
        let mut facts = extract::extract(
            tcx,
            &self.root,
            plan,
            &self.models,
            self.reads.clone(),
            Unit {
                target,
                is_test_harness: self.is_test_harness,
                copies: std::mem::take(&mut self.copies),
                left_out_names: std::mem::take(&mut self.left_out_names),
            },
        );
        facts.wire_version = WIRE_VERSION;
        if let Err(error) = write_facts(&self.facts_file, &facts) {
            // Failing the unit keeps Cargo from recording it as fresh, so the
            // next run extracts it again instead of trusting a missing file.
            tcx.dcx().fatal(format!("korsai-driver: {error}"));
        }
        if matches!(self.plan, PlanSource::Discover(_)) {
            // The facts took the place of the metadata, which rustc must not write over them.
            return Compilation::Stop;
        }
        let Some(unit) = &self.unit else {
            return Compilation::Continue;
        };
        // An error that did not stop the analysis must fail the unit, not end up in a record.
        tcx.dcx().abort_if_errors();
        let interface = if unit.compares_interfaces() {
            keys::interface::hash(tcx, unit.invocation())
        } else {
            None
        };
        // Before rustc stops: when it fails, rustc writes the metadata.
        let same_interface = interface
            .as_deref()
            .is_some_and(|interface| unit.borrow_metadata(interface));
        self.compiled = Some(Compiled {
            crates: tcx
                .crates(())
                .iter()
                .map(|&krate| tcx.crate_name(krate).to_string())
                .collect(),
            expansion: self.expansion.take(),
            libraries: loaded_libraries(tcx),
            reads: self.reads.of_unit(tcx),
            real_paths: self.reads.real_paths(),
            interface,
            same_interface,
        });
        if same_interface {
            Compilation::Stop
        } else {
            Compilation::Continue
        }
    }
}

/// The dynamic libraries that the compiler loaded for this crate, which are procedural macros,
/// except those of the standard library.
fn loaded_libraries(tcx: TyCtxt<'_>) -> Vec<PathBuf> {
    let sysroot = tcx.sess.opts.sysroot.path();
    tcx.crates(())
        .iter()
        .filter_map(|&krate| tcx.used_crate_source(krate).dylib.clone())
        .filter(|library| !library.starts_with(sysroot))
        .collect()
}

/// Whether this crate calls a procedural macro. rustc loads many that it does not call, since a
/// crate below that called one names it. Each call of a macro has an expansion, also when the
/// macro gives back nothing.
fn calls_procedural_macro(tcx: TyCtxt<'_>) -> bool {
    let end = LocalExpnId::fresh_empty();
    (0..end.as_u32())
        .filter_map(|at| LocalExpnId::from_u32(at).expn_data().macro_def_id)
        .any(|macro_id| {
            !macro_id.is_local() && tcx.used_crate_source(macro_id.krate).dylib.is_some()
        })
}

impl ExtractCallbacks {
    /// Keeps the outputs of the unit after rustc ended without an error.
    fn finish(self) {
        if let (Some(unit), Some(compiled)) = (self.unit, self.compiled) {
            unit.keep(compiled);
        }
    }
}

/// Makes the driver part of Cargo's freshness check for this unit, the way
/// `clippy-driver` tracks its own executable and `clippy.toml`.
fn track_driver(sess: &Session) {
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe) = exe.to_str()
    {
        sess.file_depinfo.lock().insert(Symbol::intern(exe));
    }
    let mut env_depinfo = sess.env_depinfo.lock();
    for name in TRACKED_ENV {
        let value = std::env::var(name).ok();
        env_depinfo.insert((Symbol::intern(name), value.as_deref().map(Symbol::intern)));
    }
}

fn main() -> ExitCode {
    let started = SystemTime::now();
    let mut rustc_args = driver_args(std::env::args().collect());
    let discover = match discover::take_flags(&mut rustc_args) {
        Ok(discover) => discover,
        Err(error) => {
            eprintln!("korsai-driver: {error}");
            return ExitCode::FAILURE;
        }
    };
    let extracts = discover.is_some() || std::env::var_os("KORSAI_PLAN").is_some();
    let inspected_args = expand_argfiles(&rustc_args);

    let probe = is_probe(&inspected_args);
    if !probe
        && !has_flag(&inspected_args, "--sysroot")
        && let Some(sysroot) = runtime_sysroot()
    {
        rustc_args.push("--sysroot".to_owned());
        rustc_args.push(sysroot);
    }

    let unit = if discover.is_some() {
        None
    } else {
        units::Unit::new(&inspected_args, started)
    };
    if unit.as_ref().is_some_and(|unit| unit.restore(None)) {
        return ExitCode::SUCCESS;
    }

    let mut callbacks = match load_context(&inspected_args, probe, discover) {
        Ok(callbacks) => callbacks,
        Err(error) => {
            eprintln!("korsai-driver: {error}");
            return ExitCode::FAILURE;
        }
    };
    if !probe && extracts && !has_flag(&inspected_args, "--cap-lints") {
        // `#![deny(warnings)]`, `-D warnings` or a lint new in korsai's nightly
        // must not stop the analysis of code that compiles with the user's rustc,
        // and capping at `allow` lets rustc skip running its own lint passes
        // (`dead_code_suppression` reads raw HIR lint attributes directly).
        // Cargo already caps the lints of registry dependencies; this covers
        // workspace members, also excluded ones, and other path dependencies.
        rustc_args.push("--cap-lints=allow".to_owned());
    }

    rustc_driver::install_ice_hook(BUG_REPORT_URL, |_| ());
    let exit = rustc_driver::catch_with_exit_code(|| {
        if let Some(callbacks) = &mut callbacks {
            callbacks.unit = unit;
            rustc_driver::compiler_entrypoint(&rustc_args, callbacks);
        } else {
            let mut callbacks = DefaultCallbacks;
            rustc_driver::compiler_entrypoint(&rustc_args, &mut callbacks);
        }
    });
    if exit == ExitCode::SUCCESS
        && let Some(callbacks) = callbacks
    {
        callbacks.finish();
    }
    exit
}

fn runtime_sysroot() -> Option<String> {
    for var in ["KORSAI_RUNTIME_SYSROOT", "KORSAI_SYSROOT"] {
        if let Ok(sysroot) = std::env::var(var)
            && !sysroot.is_empty()
        {
            return Some(sysroot);
        }
    }
    (!BUILD_SYSROOT.is_empty()).then(|| BUILD_SYSROOT.to_owned())
}

fn explicit_facts_out() -> Option<PathBuf> {
    std::env::var_os("KORSAI_FACTS_OUT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn load_context(
    args: &[String],
    probe: bool,
    discover: Option<Vec<String>>,
) -> Result<Option<ExtractCallbacks>, String> {
    // Skip Cargo probe calls (`rustc -vV`, `--print ...`, `--crate-name ___`).
    if probe {
        return Ok(None);
    }
    if let Some(third_party) = discover {
        return discover_context(args, third_party).map(Some);
    }
    let Some(plan_path) = std::env::var_os("KORSAI_PLAN") else {
        return Ok(None);
    };
    let bytes = fs::read(&plan_path).map_err(|e| {
        format!(
            "failed to read workspace plan `{}`: {e}",
            Path::new(&plan_path).display()
        )
    })?;
    let plan: WorkspacePlan = serde_json::from_slice(&bytes)
        .map_err(|e| format!("failed to parse workspace plan: {e}"))?;
    let models = load_models()?;

    let is_test_harness = is_test_build(args);
    let crate_name = flag_value(args, "--crate-name");
    let Some(source_path) = find_source_arg(args) else {
        return Ok(None);
    };
    // Build tools run rustc in the workspace root (or Bazel execroot), and the plan names each
    // target relative to it, so that the plan is the same in every checkout of the workspace.
    let Some(root) = working_root() else {
        return Ok(None);
    };
    let joined_src = root.join(&source_path);
    let lexical_src = normalize_lexical(&joined_src);
    let reads = FileReads::new(load_edits(&root)?);
    let canonical_src = reads.canonicalize(&joined_src);
    // Match lexically first so symlinked source files inside a Bazel sandbox stay under `root`,
    // then fall back to canonical path equality for Cargo's canonicalized target paths.
    let is_source = |t: &&TargetInfo| {
        let candidate = normalize_lexical(&root.join(&t.src_path));
        candidate == lexical_src || canonical_src.as_deref() == Some(candidate.as_path())
    };

    let target = plan
        .targets
        .iter()
        .filter(is_source)
        .find(|t| {
            crate_name
                .as_deref()
                .is_none_or(|name| name == t.crate_name)
        })
        .or_else(|| plan.targets.iter().find(is_source))
        .cloned();

    let explicit_out = explicit_facts_out();
    let Some(target) = target else {
        if explicit_out.is_some() {
            return Err(format!(
                "source `{}` does not match any target in workspace plan `{}`",
                source_path.display(),
                Path::new(&plan_path).display()
            ));
        }
        return Ok(None);
    };

    Ok(Some(ExtractCallbacks {
        reads,
        facts_file: explicit_out.unwrap_or_else(|| facts_file_path(args, &target)),
        root,
        plan: PlanSource::File { plan, target },
        models,
        is_test_harness,
        copies: Copies::default(),
        left_out_names: BTreeSet::new(),
        unit: None,
        expansion: None,
        compiled: None,
    }))
}

fn discover_context(args: &[String], third_party: Vec<String>) -> Result<ExtractCallbacks, String> {
    let source = find_source_arg(args).ok_or("`--korsai-discover` found no crate root")?;
    let discovery = Discovery::new(third_party, args, &source.to_string_lossy())
        .map_err(|error| error.to_string())?;
    Ok(ExtractCallbacks {
        root: working_root().ok_or("cannot resolve the working directory")?,
        facts_file: discovery.facts_file.clone(),
        plan: PlanSource::Discover(discovery),
        models: load_models()?,
        is_test_harness: is_test_build(args),
        copies: Copies::default(),
        left_out_names: BTreeSet::new(),
        reads: FileReads::default(),
        unit: None,
        expansion: None,
        compiled: None,
    })
}

fn working_root() -> Option<PathBuf> {
    let dir = std::env::current_dir().ok()?;
    korsai::wire::canonicalize(&dir).ok()
}

fn load_models() -> Result<ActiveModels, String> {
    let Some(models_path) = std::env::var_os("KORSAI_MODELS") else {
        return Ok(ActiveModels::default());
    };
    let bytes = fs::read(&models_path).map_err(|e| {
        format!(
            "failed to read crate models `{}`: {e}",
            Path::new(&models_path).display()
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| format!("failed to parse crate models: {e}"))
}

fn load_edits(root: &Path) -> Result<EditedFiles, String> {
    let Some(path) = std::env::var_os("KORSAI_EDITS") else {
        return Ok(EditedFiles::default());
    };
    let bytes = fs::read(&path)
        .map_err(|e| format!("failed to read edits `{}`: {e}", Path::new(&path).display()))?;
    let edits: EditedSources =
        serde_json::from_slice(&bytes).map_err(|e| format!("failed to parse edits: {e}"))?;
    Ok(EditedFiles::new(root, &edits))
}

fn is_test_build(args: &[String]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--test" || arg == "--cfg=test" {
            return true;
        }
        if arg == "--cfg" && iter.next().is_some_and(|value| value == "test") {
            return true;
        }
    }
    false
}

fn facts_file_path(args: &[String], target: &TargetInfo) -> PathBuf {
    let out_dir = flag_value(args, "--out-dir").unwrap_or_default();
    let extra = codegen_option(args, "extra-filename").unwrap_or_default();
    Path::new(&out_dir).join(korsai::wire::facts_file_name(
        &target.crate_name,
        extra.trim_start_matches('-'),
    ))
}

fn write_facts(path: &Path, facts: &korsai::wire::CrateFacts) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let write_result = (|| -> Result<(), String> {
        let file = fs::File::create(&tmp)
            .map_err(|e| format!("failed to create `{}`: {e}", tmp.display()))?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, facts)
            .map_err(|e| format!("failed to serialize facts: {e}"))?;
        writer
            .flush()
            .map_err(|e| format!("failed to write `{}`: {e}", tmp.display()))?;
        drop(writer);
        fs::rename(&tmp, path).map_err(|e| {
            format!(
                "failed to rename `{}` to `{}`: {e}",
                tmp.display(),
                path.display()
            )
        })
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp); // best-effort cleanup of partial temp file
    }
    write_result
}

#[cfg(test)]
mod tests {
    use super::is_test_build;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|&value| value.to_owned()).collect()
    }

    #[test]
    fn is_test_build_detects_test_flag_and_cfg_test() {
        assert!(is_test_build(&args(&["rustc", "--test", "src/lib.rs"])));
        assert!(is_test_build(&args(&["rustc", "--cfg=test", "src/lib.rs"])));
        assert!(is_test_build(&args(&[
            "rustc",
            "--cfg",
            "test",
            "src/lib.rs",
        ])));
        assert!(is_test_build(&args(&[
            "rustc",
            "--cfg",
            "feature=\"extra\"",
            "--cfg",
            "test",
            "src/lib.rs",
        ])));

        assert!(!is_test_build(&args(&["rustc", "src/lib.rs"])));
        assert!(!is_test_build(&args(&[
            "rustc",
            "--cfg",
            "feature=\"test\"",
            "src/lib.rs",
        ])));
        assert!(!is_test_build(&args(&[
            "rustc",
            "--cfg=test_extra",
            "src/lib.rs",
        ])));
        assert!(!is_test_build(&args(&[
            "rustc",
            "--check-cfg",
            "cfg(test)",
            "src/lib.rs",
        ])));
        assert!(!is_test_build(&args(&["rustc", "--cfg"])));
    }
}
