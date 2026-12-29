use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead as _, BufReader, IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use super::toolchain::library_path;
use crate::BUG_REPORT_URL;
use crate::config::Configuration;
use crate::diagnostic::Error;
use crate::models::normalize_crate_name;
use crate::units::{self, DRIVER_VARIABLE};
use crate::wire::{
    CrateFacts, EditedSources, Role, StableHash, TargetInfo, WIRE_VERSION, WorkspacePlan,
    edit_variable, facts_file_name, unit_dir,
};

/// rustc errors printed for a failed `cargo check`; a workspace missing a
/// dependency can produce thousands.
const SHOWN_ERRORS: usize = 20;

/// Every `cargo check` korsai runs. Cargo decides which units are fresh: the
/// driver records its own binary, `KORSAI_DRIVER_STAMP` and `KORSAI_PLAN_HASH`
/// in each workspace unit's dep-info, so a new driver or a changed plan
/// re-runs exactly the workspace units and leaves external dependencies cached.
pub(super) struct CargoCheck<'a> {
    pub(super) sysroot: PathBuf,
    pub(super) cargo_bin: PathBuf,
    pub(super) rustc_bin: PathBuf,
    pub(super) driver_bin: PathBuf,
    pub(super) workspace_root: PathBuf,
    pub(super) target_dir: PathBuf,
    pub(super) plan_path: PathBuf,
    pub(super) plan_hash: String,
    pub(super) models_path: PathBuf,
    pub(super) models_hash: String,
    pub(super) macros_path: PathBuf,
    pub(super) driver_stamp: String,
    pub(super) lockfile: PathBuf,
    /// Text the driver reads in place of workspace files, and the file that holds it.
    pub(super) edits: &'a EditedSources,
    pub(super) edits_path: PathBuf,
    pub(super) configuration: &'a Configuration,
}

impl CargoCheck<'_> {
    /// Runs `cargo check` and reads the facts files of exactly the units it reported, so
    /// leftovers of an earlier run never stand in for code that no longer compiles.
    /// When some units failed, the files of the others come with the failure; fails
    /// when no workspace unit compiled or the standard library is missing.
    pub(super) fn compile(
        &self,
        plan: &WorkspacePlan,
        members: &HashMap<String, String>,
    ) -> Result<Compiled, Error> {
        let kept = units_dir(&self.target_dir);
        let drop_outdated = |borrowed| {
            units::drop_outdated(&kept, &self.workspace_root, borrowed).map_err(|e| {
                Error::io(
                    format!("failed to remove stale output in `{}`", kept.display()),
                    e,
                )
            })
        };
        drop_outdated(false)?;
        let mut build = self.run()?;
        // rustc names places and private items of the crates below in an error. The metadata of
        // an earlier compilation has the old ones.
        if !build.success && drop_outdated(true)? {
            build = self.run()?;
        }
        let units = build.units(
            plan,
            members,
            &self.workspace_root,
            &self.target_dir,
            self.configuration.target.as_deref(),
        )?;
        if build.success {
            let current = units
                .iter()
                .filter_map(|unit| Some(unit_dir(&kept, unit.facts_file.file_name()?.to_str()?)))
                .collect();
            units::evict(&kept, &current)
                .map_err(|e| Error::io(format!("failed to clean `{}`", kept.display()), e))?;
            return Ok(Compiled::read(units, None));
        }
        if units.is_empty() || build.errors.iter().any(|e| e.missing_std.is_some()) {
            return Err(Error::cargo(build.failure(members, self.configuration)));
        }
        let failure = BuildFailure {
            packages: build.failed_packages(),
            errors: build.errors(members),
        };
        Ok(Compiled::read(units, Some(failure)))
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.cargo_bin);
        cmd.current_dir(&self.workspace_root)
            .arg("-Zcodegen-backend")
            .args(["check", "--workspace", "--all-targets", "--keep-going"])
            .arg("--message-format=json")
            .arg("--target-dir")
            .arg(&self.target_dir);
        // The user's own `build.build-dir` must not mix korsai's driver-built
        // units into their regular build cache.
        for (key, value) in [
            ("build.build-dir", &self.target_dir),
            ("resolver.lockfile-path", &self.lockfile),
        ] {
            cmd.arg("--config")
                .arg(format!("{key}={}", toml_string(&value.to_string_lossy())));
        }
        // A workspace may select another codegen backend (Cranelift) or heavy
        // dev-profile settings (`debug = 2`, `[profile.dev.package."*"] opt-level = 3`)
        // in `.cargo/config.toml`, `$CARGO_HOME`, a parent directory or Cargo.toml.
        // korsai's sysroot ships only LLVM and only runs `cargo check` (plus
        // build scripts and proc-macros), so pin every profile `cargo check`
        // uses to LLVM with no debuginfo and no optimization.
        for profile in ["dev", "test"] {
            for scope in ["", ".build-override", ".package.\"*\""] {
                for setting in ["codegen-backend=\"llvm\"", "debug=0", "opt-level=0"] {
                    cmd.arg("--config")
                        .arg(format!("profile.{profile}{scope}.{setting}"));
                }
            }
        }

        let configuration = self.configuration;
        if let Some(target) = &configuration.target {
            cmd.arg("--target").arg(target);
        }
        if configuration.all_features {
            cmd.arg("--all-features");
        } else {
            if configuration.no_default_features {
                cmd.arg("--no-default-features");
            }
            if !configuration.features.is_empty() {
                cmd.arg("--features").arg(configuration.features.join(","));
            }
        }
        for package in &configuration.exclude {
            cmd.arg("--exclude").arg(package);
        }

        // The caller's `RUSTC_WRAPPER` stays: a compile cache keys each unit on the
        // `RUSTC` below, so it can serve the dependency units (docs/build-cache.md).
        cmd.env("RUSTC", &self.rustc_bin)
            .env("RUSTC_WORKSPACE_WRAPPER", self.wrapper())
            .env(DRIVER_VARIABLE, &self.driver_bin)
            .env("KORSAI_PLAN", &self.plan_path)
            .env("KORSAI_PLAN_HASH", &self.plan_hash)
            .env("KORSAI_MODELS", &self.models_path)
            .env("KORSAI_MODELS_HASH", &self.models_hash)
            .env(units::macros::VARIABLE, &self.macros_path)
            .env("KORSAI_DRIVER_STAMP", &self.driver_stamp)
            .env("KORSAI_RUNTIME_SYSROOT", &self.sysroot)
            .env("CARGO_TERM_COLOR", "never");
        if configuration.reuse.is_strict() {
            cmd.env(units::STRICT_VARIABLE, "1");
        } else {
            cmd.env_remove(units::STRICT_VARIABLE);
        }
        if self.edits.is_empty() && !configuration.temporary {
            cmd.env("KORSAI_UNITS", units_dir(&self.target_dir));
        } else {
            cmd.env_remove("KORSAI_UNITS");
        }
        if !self.edits.is_empty() {
            cmd.env("KORSAI_EDITS", &self.edits_path);
            for (file, text) in self.edits.iter() {
                let hash = StableHash::new().bytes(text.as_bytes()).finish();
                cmd.env(edit_variable(file), format!("{hash:016x}"));
            }
        }
        if let Some((variable, value)) = library_path(&self.sysroot) {
            cmd.env(variable, value);
        }
        if std::env::var_os("RUSTC_ICE").is_none() {
            // rustc writes crash reports to the current directory by default,
            // which is the user's workspace.
            cmd.env("RUSTC_ICE", &self.target_dir);
        }
        if configuration.temporary
            || (std::env::var_os("CARGO_INCREMENTAL").is_none() && std::env::var_os("CI").is_some())
        {
            cmd.env("CARGO_INCREMENTAL", "0");
        }
        cmd
    }

    /// The `korsai` beside the driver, which starts the driver only for a unit that changed.
    fn wrapper(&self) -> PathBuf {
        let korsai = self
            .driver_bin
            .with_file_name(format!("korsai{}", std::env::consts::EXE_SUFFIX));
        if korsai.is_file() {
            korsai
        } else {
            self.driver_bin.clone()
        }
    }

    fn run(&self) -> Result<Build, Error> {
        let mut child = self
            .command()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::io("failed to execute cargo check", e))?;
        let stderr = child.stderr.take();
        let stderr_reader = std::thread::spawn(move || -> std::io::Result<String> {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = stderr {
                pipe.read_to_end(&mut bytes)?;
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        });

        let mut build = Build::default();
        let mut progress = Progress::new();
        let mut read_error = None;
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        build.record(&line, &mut progress);
                        if build.finished {
                            break;
                        }
                    }
                    Err(error) => {
                        read_error = Some(error);
                        break;
                    }
                }
            }
        }
        progress.finish();
        if build.finished && read_error.is_none() {
            // Every unit is compiled and recorded. What Cargo does next, writing a `.d` file for
            // each target, reads the dep-info of all the units below each of them, which takes
            // seconds in a large workspace, and nothing reads those files.
            child
                .kill()
                .map_err(|e| Error::io("failed to stop cargo check", e))?;
        }
        let status = child
            .wait()
            .map_err(|e| Error::io("failed to wait for cargo check", e))?;
        build.stderr = stderr_reader
            .join()
            .map_err(|_| Error::cargo("the cargo stderr reader panicked"))?
            .map_err(|e| Error::io("failed to read cargo stderr", e))?;
        if let Some(error) = read_error {
            return Err(Error::io("failed to read cargo output", error));
        }
        build.success = build.finished || status.success();
        Ok(build)
    }
}

#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    #[serde(default)]
    package_id: String,
    target: Option<ArtifactTarget>,
    profile: Option<ArtifactProfile>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    filenames: Vec<PathBuf>,
    message: Option<RustcDiagnostic>,
    #[serde(default)]
    success: bool,
}

#[derive(Deserialize)]
struct ArtifactTarget {
    name: String,
    src_path: String,
}

#[derive(Deserialize)]
struct ArtifactProfile {
    test: bool,
}

#[derive(Deserialize)]
struct RustcDiagnostic {
    message: String,
    level: String,
    #[serde(default)]
    code: Option<DiagnosticCode>,
    #[serde(default)]
    children: Vec<Self>,
    #[serde(default)]
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct DiagnosticCode {
    code: String,
}

struct Artifact {
    package_id: String,
    target: ArtifactTarget,
    test: bool,
    features: Vec<String>,
    filenames: Vec<PathBuf>,
}

struct CompileError {
    package_id: String,
    rendered: String,
    crashed: bool,
    missing_std: Option<String>,
}

#[derive(Default)]
struct Build {
    success: bool,
    /// Cargo said that it compiled everything.
    finished: bool,
    artifacts: Vec<Artifact>,
    errors: Vec<CompileError>,
    stderr: String,
}

impl Build {
    fn record(&mut self, line: &str, progress: &mut Progress) {
        // Ignore non-JSON lines on cargo stdout.
        let Ok(message) = serde_json::from_str::<CargoMessage>(line) else {
            return;
        };
        match message.reason.as_str() {
            "compiler-artifact" => {
                let (Some(target), Some(profile)) = (message.target, message.profile) else {
                    return;
                };
                progress.unit(package_name(&message.package_id).unwrap_or(&target.name));
                self.artifacts.push(Artifact {
                    package_id: message.package_id,
                    target,
                    test: profile.test,
                    features: message.features,
                    filenames: message.filenames,
                });
            }
            "compiler-message" => {
                let Some(diagnostic) = message.message else {
                    return;
                };
                if !diagnostic.level.starts_with("error") {
                    return;
                }
                let crashed = diagnostic.level.contains("internal compiler error")
                    || diagnostic.message.contains("unexpectedly panicked");
                let missing_std = missing_std(&diagnostic);
                let rendered = diagnostic
                    .rendered
                    .unwrap_or_else(|| format!("error: {}", diagnostic.message));
                self.errors.push(CompileError {
                    package_id: message.package_id,
                    rendered,
                    crashed,
                    missing_std,
                });
            }
            "build-finished" => self.finished = message.success,
            _ => {}
        }
    }

    /// The message for a `cargo check` that korsai cannot analyze at all.
    fn failure(&self, members: &HashMap<String, String>, configuration: &Configuration) -> String {
        if let Some(triple) = self.errors.iter().find_map(|e| e.missing_std.as_ref()) {
            let triple = if triple.is_empty() {
                configuration.target.as_deref().unwrap_or("<target>")
            } else {
                triple
            };
            return format!(
                "korsai's toolchain has no standard library for `{triple}`; install it with `korsai setup --target {triple}`, or analyze for the host target"
            );
        }
        format!(
            "cargo check failed, so korsai cannot analyze the workspace:\n{}",
            self.errors(members)
        )
    }

    /// The rustc errors (no warnings), workspace crates first, then what Cargo
    /// itself reported.
    fn errors(&self, members: &HashMap<String, String>) -> String {
        let errors = self
            .errors
            .iter()
            .filter(|e| members.contains_key(&e.package_id))
            .chain(
                self.errors
                    .iter()
                    .filter(|e| !members.contains_key(&e.package_id)),
            );
        let mut text = String::new();
        let mut seen = HashSet::new();
        let mut hidden = 0usize;
        for error in errors {
            if !seen.insert(error.rendered.as_str()) {
                continue;
            }
            if seen.len() > SHOWN_ERRORS {
                hidden += 1;
                continue;
            }
            text.push('\n');
            text.push_str(error.rendered.trim_end());
            text.push('\n');
        }
        if hidden > 0 {
            let _ = writeln!(text, "\n... and {hidden} more errors");
        }
        let cargo = cargo_errors(&self.stderr);
        if !cargo.is_empty() {
            text.push('\n');
            text.push_str(&cargo);
            text.push('\n');
        }
        if let Some(crate_name) = self.crashed_crate(members) {
            let _ = write!(
                text,
                "\nkorsai-driver crashed while analyzing `{crate_name}`; please report it at {BUG_REPORT_URL} with the output above"
            );
        }
        text.trim_end().to_owned()
    }

    /// The packages Cargo names as failed: those it could not compile and those whose
    /// build script failed, plus any that rustc reported an error for.
    fn failed_packages(&self) -> Vec<String> {
        let mut packages: BTreeSet<String> = self
            .errors
            .iter()
            .filter_map(|e| package_name(&e.package_id))
            .map(str::to_owned)
            .collect();
        for line in self.stderr.lines() {
            let rest = line
                .strip_prefix("error: could not compile `")
                .or_else(|| line.strip_prefix("error: failed to run custom build command for `"));
            if let Some(name) = rest.and_then(|rest| rest.split([' ', '`']).next()) {
                packages.insert(name.to_owned());
            }
        }
        packages.into_iter().collect()
    }

    fn crashed_crate(&self, members: &HashMap<String, String>) -> Option<String> {
        if let Some(name) = self
            .errors
            .iter()
            .filter(|e| e.crashed)
            .find_map(|e| members.get(&e.package_id))
        {
            return Some(name.clone());
        }
        // A panic that escaped the diagnostic machinery only shows up as raw
        // stderr; Cargo then names the unit in "could not compile `crate`".
        // Build scripts indent their stderr (`  thread 'main' ...`), and normal
        // compile failures say `due to N previous error(s)`.
        let driver_panicked = self.stderr.contains(BUG_REPORT_URL)
            || self
                .stderr
                .lines()
                .any(|line| line.starts_with("thread '") && line.contains("panicked at"));
        if !driver_panicked {
            return None;
        }
        self.stderr.lines().find_map(|line| {
            let rest = line.strip_prefix("error: could not compile `")?;
            if line.contains("due to ") {
                return None;
            }
            let name = rest.split('`').next()?;
            let normalized = normalize_crate_name(name);
            let is_member = members.iter().any(|(id, crate_name)| {
                package_name(id) == Some(name)
                    || *crate_name == normalized
                    || normalize_crate_name(crate_name) == normalized
            });
            is_member.then(|| name.to_owned())
        })
    }

    /// Maps each reported workspace unit to the facts file the driver wrote for
    /// it and keeps one unit per (package, target, test harness).
    fn units(
        &self,
        plan: &WorkspacePlan,
        members: &HashMap<String, String>,
        ws_root: &Path,
        target_dir: &Path,
        requested_target: Option<&str>,
    ) -> Result<Vec<Unit>, Error> {
        let mut targets_by_src: HashMap<(&str, PathBuf), Vec<&TargetInfo>> = HashMap::new();
        for target in &plan.targets {
            targets_by_src
                .entry((target.package.as_str(), ws_root.join(&target.src_path)))
                .or_default()
                .push(target);
        }
        let mut chosen: BTreeMap<(String, String, bool), Unit> = BTreeMap::new();
        for artifact in &self.artifacts {
            let Some(package) = members.get(&artifact.package_id) else {
                continue;
            };
            // Ignore artifacts whose source file is gone or cannot be canonicalized.
            let Ok(src) = crate::wire::canonicalize(Path::new(&artifact.target.src_path)) else {
                continue;
            };
            let crate_name = normalize_crate_name(&artifact.target.name);
            let Some(candidates) = targets_by_src.get(&(package.as_str(), src.clone())) else {
                continue;
            };
            let Some(&target) = candidates
                .iter()
                .find(|t| t.crate_name == crate_name)
                .or_else(|| candidates.first())
            else {
                continue;
            };
            let facts_file = artifact
                .filenames
                .first()
                .and_then(|f| facts_file(&target.crate_name, f))
                .ok_or_else(|| {
                    Error::cargo(format!(
                        "cannot identify the cargo unit of `{}`",
                        artifact.target.name
                    ))
                })?;
            let target_src = relative(ws_root, &src);
            let rank = unit_rank(artifact, target_dir, requested_target);
            let key = (package.clone(), target_src.clone(), artifact.test);
            if chosen
                .get(&key)
                .is_none_or(|current| (&rank, &facts_file) > (&current.rank, &current.facts_file))
            {
                chosen.insert(
                    key,
                    Unit {
                        package: package.clone(),
                        target_src,
                        crate_name: target.crate_name.clone(),
                        test: artifact.test,
                        facts_file,
                        filenames: artifact.filenames.clone(),
                        rank,
                    },
                );
            }
        }
        Ok(chosen.into_values().collect())
    }
}

/// One compiled workspace unit and the facts file its driver run wrote.
pub(super) struct Unit {
    package: String,
    pub(super) target_src: String,
    pub(super) crate_name: String,
    test: bool,
    facts_file: PathBuf,
    filenames: Vec<PathBuf>,
    rank: UnitRank,
}

impl Unit {
    /// Removes the unit's outputs, also those that the driver keeps, which makes Cargo compile
    /// it (and so extract the facts) again on the next `cargo check`.
    pub(super) fn invalidate(&self, target_dir: &Path) -> Result<(), Error> {
        if let Some(facts) = self.facts_file.file_name().and_then(|name| name.to_str()) {
            let kept = unit_dir(&units_dir(target_dir), facts);
            if kept.is_dir() {
                fs::remove_dir_all(&kept).map_err(|e| {
                    Error::io(
                        format!("failed to remove stale output `{}`", kept.display()),
                        e,
                    )
                })?;
            }
        }
        for file in &self.filenames {
            if !file.starts_with(target_dir) || !file.is_file() {
                continue;
            }
            fs::remove_file(file).map_err(|e| {
                Error::io(
                    format!("failed to remove stale output `{}`", file.display()),
                    e,
                )
            })?;
        }
        Ok(())
    }
}

fn units_dir(target_dir: &Path) -> PathBuf {
    target_dir.join("units")
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct UnitRank {
    requested_target: bool,
    path_depth: usize,
    feature_count: usize,
}

/// The preference among units of the same target, highest first. A target is
/// compiled twice when it is needed both for the host (build scripts,
/// proc-macros) and for `--target`, or as a build-dependency with other
/// features than as a normal dependency. The rule, compared in order:
/// 1. outputs under the requested `--target` triple's directory;
/// 2. deeper output paths: Cargo puts units for an explicit target (also one
///    set by `build.target` in `.cargo/config.toml`) under `<triple>/`, while
///    host units live directly in the profile directory;
/// 3. more enabled features, as a normal dependency usually enables a superset
///    of what a build script needs;
/// 4. the facts file name, so that the choice is deterministic.
fn unit_rank(artifact: &Artifact, target_dir: &Path, requested_target: Option<&str>) -> UnitRank {
    let relative = artifact
        .filenames
        .first()
        .and_then(|f| f.strip_prefix(target_dir).ok());
    let requested_target = match (relative, requested_target) {
        (Some(relative), Some(triple)) => relative.starts_with(triple),
        _ => false,
    };
    let path_depth = relative.map_or(0, |r| r.components().count());
    UnitRank {
        requested_target,
        path_depth,
        feature_count: artifact.features.len(),
    }
}

/// The facts file the driver wrote for the unit that produced `artifact`, see
/// [`facts_file_name`]: `libapp-1a2b3c4d5e6f7a8b.rmeta` ends with its
/// `-C extra-filename`, a build script (`build_script_build`) has none.
fn facts_file(crate_name: &str, artifact: &Path) -> Option<PathBuf> {
    let out_dir = artifact.parent()?;
    let stem = artifact.file_name()?.to_str()?.split('.').next()?;
    let plain = normalize_crate_name(stem) == crate_name
        || stem
            .strip_prefix("lib")
            .is_some_and(|rest| normalize_crate_name(rest) == crate_name);
    let extra = if plain {
        ""
    } else {
        stem.rsplit_once('-')
            .map(|(_, suffix)| suffix)
            .filter(|suffix| suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap_or("")
    };
    Some(out_dir.join(facts_file_name(crate_name, extra)))
}

/// The compiled units, each with the content of its facts file and the hash of it. A file that
/// is not there has no content.
pub(super) struct Compiled {
    units: Vec<(Unit, Vec<u8>, u64)>,
    /// Set when `cargo check` failed for some units: the facts are of the others.
    failure: Option<BuildFailure>,
}

impl Compiled {
    fn read(units: Vec<Unit>, failure: Option<BuildFailure>) -> Self {
        let contents = crate::parallel_map(&units, |unit| {
            // korsai-ignore[silent-error]: a unit whose facts cannot be read is stale, and compiled again
            let bytes = fs::read(&unit.facts_file).unwrap_or_default();
            let hash = StableHash::new().field(&bytes).finish();
            (bytes, hash)
        });
        Self {
            units: units
                .into_iter()
                .zip(contents)
                .map(|(unit, (bytes, hash))| (unit, bytes, hash))
                .collect(),
            failure,
        }
    }

    /// Hashes which units there are and all their facts; `None` when some did not compile.
    pub(super) fn hash(&self) -> Option<StableHash> {
        if self.failure.is_some() {
            return None;
        }
        let mut whole = StableHash::new();
        for (unit, _, hash) in &self.units {
            whole = whole
                .field(unit.package.as_bytes())
                .field(unit.target_src.as_bytes())
                .field(&[u8::from(unit.test)])
                .field(&hash.to_le_bytes());
        }
        Some(whole)
    }

    pub(super) fn parse(self) -> ParsedFacts {
        let loaded = crate::parallel_map(&self.units, |(unit, bytes, _)| parse_facts(unit, bytes));
        let mut crates = Vec::new();
        let mut stale = Vec::new();
        for ((unit, ..), maybe_facts) in self.units.into_iter().zip(loaded) {
            match maybe_facts {
                Some(crate_facts) => crates.push(crate_facts),
                None => stale.push(unit),
            }
        }
        ParsedFacts {
            crates,
            stale,
            failure: self.failure,
        }
    }
}

pub(super) struct ParsedFacts {
    pub(super) crates: Vec<CrateFacts>,
    pub(super) stale: Vec<Unit>,
    /// Set when `cargo check` failed for some units: the facts are of the others.
    pub(super) failure: Option<BuildFailure>,
}

/// A `cargo check` that failed for some packages and compiled others.
#[derive(Debug)]
pub struct BuildFailure {
    /// The packages Cargo could not compile or whose build script failed, sorted.
    pub packages: Vec<String>,
    /// The rustc errors and what Cargo itself reported.
    pub errors: String,
}

/// Parses a unit's facts, or `None` when they are missing, unreadable, from
/// another wire version or about another target: Cargo considered the unit
/// fresh, but korsai has nothing it can trust for it.
fn parse_facts(unit: &Unit, bytes: &[u8]) -> Option<CrateFacts> {
    let facts: CrateFacts = serde_json::from_slice(bytes).ok()?;
    (facts.wire_version == WIRE_VERSION
        && facts.package == unit.package
        && facts.target_src == unit.target_src
        && (facts.role.is_some_and(|role| role != Role::Normal)
            || facts.is_test_harness == unit.test))
        .then_some(facts)
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).map_or_else(
        |_| path.to_string_lossy().into_owned(),
        |p| p.to_string_lossy().replace('\\', "/"),
    )
}

/// The target triple of an `E0463 can't find crate for core/std` error, or
/// an empty string when rustc names none: korsai's sysroot lacks that std.
/// A target that has no `std` at all (`aarch64-unknown-none`) is not one korsai
/// can install: the unit that needs it, such as the tests of a crate that is
/// `#![no_std]` outside `cfg(test)`, just fails to compile there.
fn missing_std(diagnostic: &RustcDiagnostic) -> Option<String> {
    let code = diagnostic.code.as_ref().map(|c| c.code.as_str());
    let missing = code == Some("E0463")
        && ["can't find crate for `core`", "can't find crate for `std`"]
            .iter()
            .any(|m| diagnostic.message.contains(m));
    let unsupported = diagnostic.children.iter().any(|child| {
        child
            .message
            .contains("may not support the standard library")
    });
    if !missing || unsupported {
        return None;
    }
    let triple = diagnostic.children.iter().find_map(|child| {
        let rest = child.message.strip_prefix("the `")?;
        let (triple, tail) = rest.split_once('`')?;
        tail.contains("target may not be installed")
            .then(|| triple.to_owned())
    });
    Some(triple.unwrap_or_default())
}

/// Cargo's own error output, without status lines (`Compiling`, `Checking`),
/// warnings and backtrace frames (a crash report file keeps those).
fn cargo_errors(stderr: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut in_warning = false;
    for line in stderr.lines() {
        if line.starts_with("warning:") {
            in_warning = true;
            continue;
        }
        if !continues_diagnostic(line) {
            in_warning = false;
        }
        if in_warning || is_status_line(line) || is_backtrace_frame(line) {
            continue;
        }
        lines.push(line);
    }
    lines.join("\n").trim().to_owned()
}

/// A line of a rendered diagnostic after its first: blank, indented, a `help:` or `note:`,
/// or a numbered source line of a suggestion (`32 + [lints]`).
fn continues_diagnostic(line: &str) -> bool {
    line.is_empty()
        || line.starts_with([' ', '|'])
        || line.starts_with("help:")
        || line.starts_with("note:")
        || line.split_once(' ').is_some_and(|(number, _)| {
            !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
        })
}

/// `  12:     0x1091dd7dc - symbol` and its `at file:line` continuation.
fn is_backtrace_frame(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.len() == line.len() {
        return false;
    }
    trimmed.starts_with("at ")
        || trimmed.split_once(':').is_some_and(|(index, rest)| {
            !index.is_empty()
                && index.chars().all(|c| c.is_ascii_digit())
                && rest.trim_start().starts_with("0x")
        })
}

/// Cargo right-aligns the verb of a status line in 12 columns:
/// `    Checking app v0.1.0`.
fn is_status_line(line: &str) -> bool {
    let Some((head, tail)) = line.split_at_checked(12) else {
        return false;
    };
    let verb = head.trim_start();
    verb.len() < head.len()
        && verb.starts_with(|c: char| c.is_ascii_uppercase())
        && verb.chars().all(|c| c.is_ascii_alphabetic())
        && tail.starts_with(' ')
}

/// The package name in a Cargo package id: `registry+https://…#tokio@1.54.2`
/// or `path+file:///…/app#0.1.0`.
fn package_name(package_id: &str) -> Option<&str> {
    let (source, version) = package_id.rsplit_once('#')?;
    match version.split_once('@') {
        Some((name, _)) => Some(name),
        None => source.rsplit('/').next().filter(|name| !name.is_empty()),
    }
}

/// A progress line on stderr while Cargo works, only when stderr is a terminal.
struct Progress {
    enabled: bool,
    units: usize,
    shown: bool,
}

impl Progress {
    fn new() -> Self {
        Self {
            enabled: std::io::stderr().is_terminal(),
            units: 0,
            shown: false,
        }
    }

    fn unit(&mut self, name: &str) {
        self.units += 1;
        if !self.enabled {
            return;
        }
        let mut stderr = std::io::stderr().lock();
        let units = self.units;
        let written = write!(stderr, "\r\x1b[2Kkorsai: checking {name} ({units} units)")
            .and_then(|()| stderr.flush());
        self.shown = written.is_ok();
        self.enabled = self.shown;
    }

    fn finish(&mut self) {
        if self.shown {
            let mut stderr = std::io::stderr().lock();
            if write!(stderr, "\r\x1b[2K")
                .and_then(|()| stderr.flush())
                .is_err()
            {
                self.enabled = false;
            }
            self.shown = false;
        }
    }
}

pub(super) fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use crate::wire::EditedSources;
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use super::{
        Build, CargoCheck, CompileError, RustcDiagnostic, cargo_errors, facts_file, missing_std,
    };
    use crate::BUG_REPORT_URL;
    use crate::config::Configuration;
    use crate::wire::facts_file_name;

    fn can_not_find_std(note: &str) -> RustcDiagnostic {
        serde_json::from_value(serde_json::json!({
            "message": "can't find crate for `std`",
            "level": "error",
            "code": { "code": "E0463" },
            "children": [{ "message": note, "level": "note" }],
        }))
        .unwrap()
    }

    #[test]
    fn missing_std_only_for_targets_that_can_be_installed() {
        assert_eq!(
            missing_std(&can_not_find_std(
                "the `riscv32imc-unknown-none-elf` target may not be installed"
            )),
            Some("riscv32imc-unknown-none-elf".to_owned())
        );
        assert_eq!(
            missing_std(&can_not_find_std(
                "the `aarch64-unknown-none` target may not support the standard library"
            )),
            None
        );
    }

    #[test]
    fn cargo_errors_drop_whole_warnings() {
        let stderr = "warning: crates/a/Cargo.toml: no `[lints]` table\nhelp: to inherit `workspace.lints`, add:\n   |\n31 ~ ]\n32 + [lints]\n33 + workspace = true\n   |\nnote: see the manifest\nerror: failed to run custom build command for `a v0.1.0 (/ws/crates/a)`\n\nCaused by:\n  could not find `protoc`";
        assert_eq!(
            cargo_errors(stderr),
            "error: failed to run custom build command for `a v0.1.0 (/ws/crates/a)`\n\nCaused by:\n  could not find `protoc`"
        );
    }

    #[test]
    fn facts_file_ignores_hex_looking_target_names_without_extra_filename() {
        let dir = Path::new("/tmp/target/korsai/debug");
        assert_eq!(
            facts_file("tool_dead", &dir.join("tool-dead")),
            Some(dir.join(facts_file_name("tool_dead", "")))
        );
        assert_eq!(
            facts_file("app_01", &dir.join("app-01.exe")),
            Some(dir.join(facts_file_name("app_01", "")))
        );
        assert_eq!(
            facts_file("build_script_build", &dir.join("build_script_build")),
            Some(dir.join(facts_file_name("build_script_build", "")))
        );

        let deps = dir.join("deps");
        assert_eq!(
            facts_file("tool_dead", &deps.join("tool_dead-1a2b3c4d5e6f7a8b")),
            Some(deps.join(facts_file_name("tool_dead", "1a2b3c4d5e6f7a8b")))
        );
        assert_eq!(
            facts_file("app_01", &deps.join("libapp_01-1a2b3c4d5e6f7a8b.rmeta")),
            Some(deps.join(facts_file_name("app_01", "1a2b3c4d5e6f7a8b")))
        );
    }

    fn workspace_members() -> HashMap<String, String> {
        HashMap::from([(
            "path+file:///ws/crates/ws-crate#0.1.0".to_owned(),
            "ws_crate".to_owned(),
        )])
    }

    #[test]
    fn crashed_crate_ignores_indented_build_script_panic_and_registry_compile_error() {
        let members = workspace_members();
        let build = Build {
            stderr: concat!(
                "error: failed to run custom build command for `dep v0.1.0`\n",
                "\n",
                "Caused by:\n",
                "  --- stderr\n",
                "  thread 'main' (123) panicked at build.rs:10:5:\n",
                "  missing tool\n",
                "error: could not compile `ahash` (lib) due to 1 previous error\n",
            )
            .to_owned(),
            ..Build::default()
        };
        assert_eq!(build.crashed_crate(&members), None);
    }

    #[test]
    fn crashed_crate_ignores_external_dependency_json_crash() {
        let members = workspace_members();
        let build = Build {
            errors: vec![CompileError {
                package_id: "registry+https://github.com/rust-lang/crates.io-index#ahash@0.8.11"
                    .to_owned(),
                rendered: "error: internal compiler error".to_owned(),
                crashed: true,
                missing_std: None,
            }],
            ..Build::default()
        };
        assert_eq!(build.crashed_crate(&members), None);
    }

    #[test]
    fn crashed_crate_reports_unindented_panic_on_workspace_member() {
        let members = workspace_members();
        let build = Build {
            stderr: concat!(
                "thread 'rustc' panicked at src/driver/extract.rs:42:5:\n",
                "unexpected hir node\n",
                "error: could not compile `ws_crate` (lib)\n",
            )
            .to_owned(),
            ..Build::default()
        };
        assert_eq!(build.crashed_crate(&members), Some("ws_crate".to_owned()));

        let normal_member_error = Build {
            stderr: concat!(
                "thread 'rustc' panicked at compiler/rustc_middle/src/ty.rs:1:1:\n",
                "boom\n",
                "error: could not compile `ws_crate` (lib) due to 1 previous error\n",
                "error: could not compile `external_dep` (lib)\n",
            )
            .to_owned(),
            ..Build::default()
        };
        assert_eq!(normal_member_error.crashed_crate(&members), None);

        let hyphenated_bug_report = Build {
            stderr: format!(
                "note: please report at {BUG_REPORT_URL}\nerror: could not compile `ws-crate` (lib)\n"
            ),
            ..Build::default()
        };
        assert_eq!(
            hyphenated_bug_report.crashed_crate(&members),
            Some("ws-crate".to_owned())
        );

        let member_json_crash = Build {
            errors: vec![CompileError {
                package_id: "path+file:///ws/crates/ws-crate#0.1.0".to_owned(),
                rendered: "error: internal compiler error".to_owned(),
                crashed: true,
                missing_std: None,
            }],
            ..Build::default()
        };
        assert_eq!(
            member_json_crash.crashed_crate(&members),
            Some("ws_crate".to_owned())
        );
    }

    #[test]
    fn the_check_keeps_the_wrapper_of_the_caller() {
        let configuration = Configuration::default();
        let check = CargoCheck {
            sysroot: PathBuf::from("/sysroot"),
            cargo_bin: PathBuf::from("/sysroot/bin/cargo"),
            rustc_bin: PathBuf::from("/sysroot/bin/rustc"),
            driver_bin: PathBuf::from("/sysroot/bin/korsai-driver"),
            workspace_root: PathBuf::from("/ws"),
            target_dir: PathBuf::from("/ws/target/korsai"),
            plan_path: PathBuf::from("/ws/target/korsai/plan.json"),
            plan_hash: String::new(),
            macros_path: PathBuf::new(),
            models_path: PathBuf::from("/ws/target/korsai/models.json"),
            models_hash: String::new(),
            driver_stamp: String::new(),
            edits: &EditedSources::default(),
            edits_path: PathBuf::new(),
            lockfile: PathBuf::from("/ws/Cargo.lock"),
            configuration: &configuration,
        };
        let command = check.command();
        let set: Vec<&OsStr> = command.get_envs().map(|(name, _)| name).collect();
        assert!(!set.contains(&OsStr::new("RUSTC_WRAPPER")), "{set:?}");
        assert!(
            set.contains(&OsStr::new("RUSTC_WORKSPACE_WRAPPER")),
            "{set:?}"
        );
    }
}
