#![feature(rustc_private)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_attr_ir;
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

use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_span::Symbol;

use korsai::BUG_REPORT_URL;
use korsai::models::schema::ActiveModels;
use korsai::wire::{TargetInfo, WIRE_VERSION, WorkspacePlan, normalize_lexical};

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

struct ExtractCallbacks {
    root: PathBuf,
    plan: WorkspacePlan,
    models: ActiveModels,
    target: TargetInfo,
    is_test_harness: bool,
    facts_file: PathBuf,
}

impl Callbacks for ExtractCallbacks {
    fn config(&mut self, config: &mut Config) {
        config.track_state = Some(Box::new(track_driver));
    }

    fn after_analysis(&mut self, _compiler: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        let mut facts = extract::extract(
            tcx,
            &self.root,
            &self.plan,
            &self.models,
            &self.target,
            self.is_test_harness,
        );
        facts.wire_version = WIRE_VERSION;
        if let Err(error) = write_facts(&self.facts_file, &facts) {
            // Failing the unit keeps Cargo from recording it as fresh, so the
            // next run extracts it again instead of trusting a missing file.
            tcx.dcx().fatal(format!("korsai-driver: {error}"));
        }
        Compilation::Continue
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
    let mut rustc_args = driver_args(std::env::args().collect());
    let inspected_args = expand_argfiles(&rustc_args);

    let probe = is_probe(&inspected_args);
    if !probe
        && !has_flag(&inspected_args, "--sysroot")
        && let Some(sysroot) = runtime_sysroot()
    {
        rustc_args.push("--sysroot".to_owned());
        rustc_args.push(sysroot);
    }

    let callbacks = match load_context(&inspected_args, probe) {
        Ok(callbacks) => callbacks,
        Err(error) => {
            eprintln!("korsai-driver: {error}");
            return ExitCode::FAILURE;
        }
    };
    if !probe
        && std::env::var_os("KORSAI_PLAN").is_some()
        && !has_flag(&inspected_args, "--cap-lints")
    {
        // `#![deny(warnings)]`, `-D warnings` or a lint new in korsai's nightly
        // must not stop the analysis of code that compiles with the user's rustc,
        // and capping at `allow` lets rustc skip running its own lint passes
        // (`dead_code_suppression` reads raw HIR lint attributes directly).
        // Cargo already caps the lints of registry dependencies; this covers
        // workspace members, also excluded ones, and other path dependencies.
        rustc_args.push("--cap-lints=allow".to_owned());
    }

    rustc_driver::install_ice_hook(BUG_REPORT_URL, |_| ());
    rustc_driver::catch_with_exit_code(|| {
        if let Some(mut callbacks) = callbacks {
            rustc_driver::compiler_entrypoint(&rustc_args, &mut callbacks);
        } else {
            let mut callbacks = DefaultCallbacks;
            rustc_driver::compiler_entrypoint(&rustc_args, &mut callbacks);
        }
    })
}

/// Supports both Cargo's `RUSTC_WORKSPACE_WRAPPER` mode (`korsai-driver /path/to/rustc ...`)
/// and direct invocation (`korsai-driver --crate-name ...`), matching `clippy-driver`.
fn driver_args(args: Vec<String>) -> Vec<String> {
    let is_wrapper = args
        .get(1)
        .and_then(|arg| Path::new(arg).file_stem())
        .is_some_and(|stem| stem == "rustc");
    if is_wrapper { args[1..].to_vec() } else { args }
}

/// Expands rustc `@argfile` response files (used by Bazel `rules_rust` and long Windows command
/// lines) for local flag inspection while leaving `rustc_args` untouched for `rustc_driver`.
fn expand_argfiles(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    if let Some(first) = args.first() {
        out.push(first.clone());
    }
    if args.len() > 1 {
        expand_argfiles_inner(&args[1..], 0, &mut out);
    }
    out
}

fn expand_argfiles_inner(args: &[String], depth: usize, out: &mut Vec<String>) {
    const MAX_DEPTH: usize = 16;
    for arg in args {
        if depth < MAX_DEPTH
            && let Some(path) = arg.strip_prefix('@')
            && !path.is_empty()
            && let Ok(text) = fs::read_to_string(path)
        {
            let nested: Vec<String> = text.lines().map(str::to_owned).collect();
            expand_argfiles_inner(&nested, depth + 1, out);
            continue;
        }
        out.push(arg.clone());
    }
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

fn load_context(args: &[String], probe: bool) -> Result<Option<ExtractCallbacks>, String> {
    // Skip Cargo probe calls (`rustc -vV`, `--print ...`, `--crate-name ___`).
    if probe {
        return Ok(None);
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
    let models = match std::env::var_os("KORSAI_MODELS") {
        Some(models_path) => {
            let bytes = fs::read(&models_path).map_err(|e| {
                format!(
                    "failed to read crate models `{}`: {e}",
                    Path::new(&models_path).display()
                )
            })?;
            serde_json::from_slice::<ActiveModels>(&bytes)
                .map_err(|e| format!("failed to parse crate models: {e}"))?
        }
        None => ActiveModels::default(),
    };

    let is_test_harness = is_test_build(args);
    let crate_name = flag_value(args, "--crate-name");
    let Some(source_path) = find_source_arg(args) else {
        return Ok(None);
    };
    // Build tools run rustc in the workspace root (or Bazel execroot), and the plan names each
    // target relative to it, so that the plan is the same in every checkout of the workspace.
    let Some(root) = std::env::current_dir()
        .ok()
        .and_then(|dir| korsai::wire::canonicalize(&dir).ok())
    else {
        return Ok(None);
    };
    let lexical_src = normalize_lexical(&root.join(&source_path));
    let canonical_src = korsai::wire::canonicalize(&root.join(&source_path)).ok();
    // Match lexically first so symlinked source files inside a Bazel sandbox stay under `root`,
    // then fall back to canonical path equality for symlinks within a Cargo workspace.
    let is_source = |t: &&TargetInfo| {
        let candidate = normalize_lexical(&root.join(&t.src_path));
        candidate == lexical_src
            || canonical_src.as_ref().is_some_and(|canon| {
                candidate == *canon
                    || korsai::wire::canonicalize(&candidate)
                        .is_ok_and(|target_canon| target_canon == *canon)
            })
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
        facts_file: explicit_out.unwrap_or_else(|| facts_file_path(args, &target)),
        root,
        plan,
        models,
        target,
        is_test_harness,
    }))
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

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| {
        arg == flag
            || arg
                .strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='))
    })
}

fn is_probe(args: &[String]) -> bool {
    has_flag(args, "--print")
        || args
            .iter()
            .any(|arg| matches!(arg.as_str(), "-vV" | "-V" | "--version" | "--help" | "-h"))
        || flag_value(args, "--crate-name").as_deref() == Some("___")
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(rest) = arg.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
            return Some(rest.to_owned());
        }
    }
    None
}

fn find_source_arg(args: &[String]) -> Option<PathBuf> {
    args.iter()
        .skip(1)
        .find(|arg| {
            !arg.starts_with('-')
                && Path::new(arg)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
        })
        .map(PathBuf::from)
}

fn facts_file_path(args: &[String], target: &TargetInfo) -> PathBuf {
    let out_dir = flag_value(args, "--out-dir").unwrap_or_default();
    let extra = codegen_option(args, "extra-filename").unwrap_or_default();
    Path::new(&out_dir).join(korsai::wire::facts_file_name(
        &target.crate_name,
        extra.trim_start_matches('-'),
    ))
}

fn codegen_option(args: &[String], key: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let option = if arg == "-C" || arg == "--codegen" {
            iter.next().map(String::as_str)
        } else {
            arg.strip_prefix("-C")
                .or_else(|| arg.strip_prefix("--codegen="))
        };
        if let Some((name, value)) = option.and_then(|o| o.split_once('='))
            && name == key
        {
            return Some(value.to_owned());
        }
    }
    None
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
    use super::{driver_args, expand_argfiles, is_test_build};

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|&value| value.to_owned()).collect()
    }

    #[test]
    fn driver_args_supports_cargo_wrapper_and_direct_invocation() {
        assert_eq!(
            driver_args(args(&[
                "/bin/korsai-driver",
                "/sysroot/bin/rustc",
                "--crate-name",
                "app",
                "src/lib.rs",
            ])),
            args(&["/sysroot/bin/rustc", "--crate-name", "app", "src/lib.rs"])
        );
        assert_eq!(
            driver_args(args(&[
                "/bin/korsai-driver",
                "--crate-name",
                "app",
                "src/lib.rs",
            ])),
            args(&["/bin/korsai-driver", "--crate-name", "app", "src/lib.rs"])
        );
    }

    #[test]
    fn expand_argfiles_reads_response_files() {
        let dir = std::env::temp_dir().join(format!("korsai-argfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rsp = dir.join("args.rsp");
        std::fs::write(&rsp, "--crate-name\napp\n--test\nsrc/lib.rs\n").unwrap();
        let expanded = expand_argfiles(&args(&["korsai-driver", &format!("@{}", rsp.display())]));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            expanded,
            args(&[
                "korsai-driver",
                "--crate-name",
                "app",
                "--test",
                "src/lib.rs"
            ])
        );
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
