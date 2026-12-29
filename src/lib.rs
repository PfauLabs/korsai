#![cfg_attr(windows, feature(windows_by_handle))]

mod config;
mod diagnostic;
mod facts;
mod findings;
mod fix;
mod graph;
mod lints;
mod output;
mod rules;
mod settings;
pub mod source;
pub mod units;
pub mod wire;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use facts::{Analysis, Base, BuildFailure, Located, Program, WorkspaceMember};
use findings::baseline::{self, Fingerprint, fingerprint};
use findings::{Findings, Kept, suppress};
use settings::Settings;
use wire::EditedSources;

pub use config::{Color, Configuration, Fixing, Format, Request, Reuse, USAGE, parse};
pub use diagnostic::{Change, Diagnostic, Edit, Error, Lint, Location, Note};
pub use facts::models;
pub use fix::{Fixed, fix, render as render_fixed};
pub use lints::counted;
pub use rules::{Profile, Severity};

/// Where users report korsai crashes and missing facts (shared by `korsai` and `korsai-driver`).
pub const BUG_REPORT_URL: &str = "https://github.com/PfauLabs/korsai/issues/new";

/// The findings of one run, and what was hidden from them.
#[derive(Debug, Default)]
pub struct Report {
    /// Findings to act on: selected, not excluded, suppressed or baselined.
    pub diagnostics: Vec<Diagnostic>,
    /// Findings hidden by a `korsai-ignore` comment with a reason.
    pub suppressed: usize,
    /// Findings hidden because the baseline records them.
    pub baselined: usize,
    /// Findings hidden because the workspace had them at the revision `since`.
    pub preexisting: usize,
    pub since: Option<String>,
    /// Remarks that are not findings, such as unused suppressions.
    pub notes: Vec<Note>,
    /// The workspace root that locations are relative to.
    pub root: PathBuf,
    /// Directories of Cargo projects outside the workspace that build its packages by path.
    pub neighbours: Vec<PathBuf>,
    /// Set when some packages did not compile: the findings are of the others.
    pub partial: Option<Partial>,
}

/// What a run in which some packages did not compile left out.
#[derive(Debug)]
pub struct Partial {
    /// The packages Cargo could not compile or whose build script failed. The packages that
    /// depend on them were not compiled either.
    pub failed: Vec<String>,
    /// The selected rules that did not run: their findings rest on what the whole workspace
    /// does, which the missing packages could change.
    pub skipped: Vec<Lint>,
    /// The rustc errors and what Cargo itself reported.
    pub errors: String,
}

impl std::fmt::Display for Partial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let failed: Vec<String> = self.failed.iter().map(|name| format!("`{name}`")).collect();
        write!(
            f,
            "cargo check failed for {}, so the results are partial: korsai analyzed only the packages that compiled",
            if failed.is_empty() {
                "some packages".to_owned()
            } else {
                failed.join(", ")
            }
        )?;
        if !self.skipped.is_empty() {
            let skipped: Vec<&str> = self.skipped.iter().map(|lint| lint.name()).collect();
            write!(
                f,
                " and skipped the rules that need the whole workspace ({})",
                skipped.join(", ")
            )?;
        }
        write!(f, "\n\n{}", self.errors.trim_start())
    }
}

/// Analyzes the workspace at `configuration.root` via `rustc_driver` and returns the
/// findings of the selected rules that are left to act on.
///
/// # Errors
///
/// Returns an error when the settings or the baseline are invalid, or Cargo or
/// `korsai-driver` cannot analyze the whole workspace.
pub fn run(configuration: &Configuration) -> Result<Vec<Diagnostic>, Error> {
    whole(check(configuration)?, "analyze").map(|report| report.diagnostics)
}

/// `report` if it covers the whole workspace, else the error that korsai cannot `act` on it.
fn whole(report: Report, act: &str) -> Result<Report, Error> {
    match report.partial {
        Some(partial) => Err(Error::cargo(format!(
            "cargo check failed, so korsai cannot {act} the workspace:\n{}",
            partial.errors
        ))),
        None => Ok(report),
    }
}

/// Like [`run`], and also counts what suppressions and the baseline hid.
///
/// Rules come from `--only`, else `--profile`, else the settings, else every rule.
/// Then findings under
/// the settings' `exclude_paths` or the `xtask` package, in their `generated` files or build
/// script output (and `impl`s on a type declared in one), findings suppressed with a reason and
/// findings in the baseline are dropped. `--write-baseline` records the findings left
/// before the baseline step and then hides them all. When some packages do not compile, only
/// the rules that hold on the facts of the others run, and [`Report::partial`] says so.
///
/// `--since` checks the workspace a second time, as it was when `HEAD` left the history of the
/// revision, and drops the findings of that run.
///
/// # Errors
///
/// Returns an error when the settings or the baseline are invalid, the baseline
/// cannot be written, Cargo or `korsai-driver` cannot analyze the workspace,
/// `--write-baseline` is given and some packages do not compile, or the state at `--since`
/// is not there or does not compile.
pub fn check(configuration: &Configuration) -> Result<Report, Error> {
    let unedited = EditedSources::default();
    let Some(revision) = &configuration.since else {
        return check_edited(configuration, &unedited);
    };
    let located = facts::locate(configuration)?;
    // A wrong revision should not take a whole check to notice.
    let base = Base::find(located.workspace_root(), revision)?;
    let members = located.workspace_members();
    let settings = Settings::load(configuration, located.workspace_root(), &members)?;
    let mut report = check_located(located, configuration, &settings, &unedited)?;
    if !report.diagnostics.is_empty() {
        let known = known(&base, &report.root, configuration, &settings, &members)?;
        report.preexisting = baseline::hide(&mut report.diagnostics, &known);
    }
    report.since = Some(revision.clone());
    Ok(report)
}

/// The fingerprints of the findings that the workspace had at `base`, by its settings of today:
/// a rule that was just turned on has old findings too.
fn known(
    base: &Base,
    now: &Path,
    configuration: &Configuration,
    settings: &Settings,
    members: &[WorkspaceMember],
) -> Result<BTreeSet<Fingerprint>, Error> {
    let then = base.check_out()?;
    let Some(root) = then.workspace() else {
        return Ok(BTreeSet::new()); // it is new
    };
    facts::lend(now, root, members)?;
    let configuration = Configuration {
        root: root.to_path_buf(),
        baseline: None,
        temporary: true,
        ..configuration.clone()
    };
    let report = facts::locate(&configuration)
        .and_then(|located| {
            check_located(located, &configuration, settings, &EditedSources::default())
        })
        .and_then(|report| whole(report, "analyze"))
        .map_err(|error| {
            Error::git(format!(
                "--since: the workspace cannot be checked as it was then: {}",
                then.explain(&error.to_string())
            ))
        })?;
    Ok(report.diagnostics.iter().map(fingerprint).collect())
}

/// [`check`] of the workspace with `edits` in place of the files they name.
fn check_edited(configuration: &Configuration, edits: &EditedSources) -> Result<Report, Error> {
    let located = facts::locate(configuration)?;
    let members = located.workspace_members();
    let settings = Settings::load(configuration, located.workspace_root(), &members)?;
    check_located(located, configuration, &settings, edits)
}

/// Checks the workspace that was `located` with `settings`, which may be those of another state
/// of it.
fn check_located(
    located: Located,
    configuration: &Configuration,
    settings: &Settings,
    edits: &EditedSources,
) -> Result<Report, Error> {
    let root = located.workspace_root().to_path_buf();
    let neighbours = located.neighbours();
    let known = match &configuration.baseline {
        Some(path) => baseline::read(path)?,
        None => BTreeSet::new(),
    };
    let kept = Kept::new(&root, settings);
    let compiled = facts::compile(located, configuration, settings.models(), edits)?;
    let (findings, selected, partial) =
        if let Some(findings) = compiled.input().and_then(|input| kept.find(input)) {
            (findings, settings.selected().clone(), None)
        } else {
            let Analysis {
                program,
                failure,
                input,
            } = compiled.analyze()?;
            let (selected, partial) = select(settings, configuration, failure)?;
            let findings = judge(program, &selected, settings);
            if let Some(input) = input {
                kept.keep(input, &findings);
            }
            (findings, selected, partial)
        };
    let Findings {
        mut diagnostics,
        files: packages,
    } = findings;
    let package_of = |file: &str| packages.get(file).and_then(Option::as_deref);
    diagnostics.retain(|diagnostic| {
        selected.contains(&diagnostic.lint)
            && !diagnostic.location.as_ref().is_some_and(|location| {
                let pkg = package_of(&location.file);
                settings.out_of_scope(&location.file, pkg)
                    || settings.rule_excluded(diagnostic.lint, &location.file, pkg)
            })
    });
    let files: BTreeSet<String> = packages
        .iter()
        .filter(|(file, package)| !settings.out_of_scope(file, package.as_deref()))
        .map(|(file, _)| file.clone())
        .collect();
    let outcome = suppress::apply(
        &root,
        edits,
        &files,
        |file, lint| {
            selected.contains(&lint) && !settings.rule_excluded(lint, file, package_of(file))
        },
        diagnostics,
    );
    let mut diagnostics = outcome.kept;
    let baselined = if let Some(path) = &configuration.write_baseline {
        baseline::write(path, &diagnostics)?;
        let count = diagnostics.len();
        diagnostics.clear();
        count
    } else {
        baseline::hide(&mut diagnostics, &known)
    };
    Ok(Report {
        baselined,
        diagnostics,
        suppressed: outcome.suppressed,
        preexisting: 0,
        since: None,
        notes: outcome.notes,
        root,
        neighbours,
        partial,
    })
}

/// The rules to run, and what is left out when some packages did not compile.
fn select(
    settings: &Settings,
    configuration: &Configuration,
    failure: Option<BuildFailure>,
) -> Result<(BTreeSet<Lint>, Option<Partial>), Error> {
    // Without the facts of the packages that did not compile, only the rules that judge the
    // code where it is written can tell; nothing may be recorded or fixed from a part.
    match failure {
        None => Ok((settings.selected().clone(), None)),
        Some(failure) if configuration.write_baseline.is_some() => Err(Error::cargo(format!(
            "cargo check failed, so korsai cannot record a baseline:\n{}",
            failure.errors
        ))),
        Some(failure) => {
            let (kept, skipped): (BTreeSet<Lint>, BTreeSet<Lint>) = settings
                .selected()
                .iter()
                .partition(|lint| lint.holds_on_partial_facts());
            let partial = Partial {
                failed: failure.packages,
                skipped: skipped.into_iter().collect(),
                errors: failure.errors,
            };
            Ok((kept, Some(partial)))
        }
    }
}

fn judge(mut program: Program, selected: &BTreeSet<Lint>, settings: &Settings) -> Findings {
    for file in &mut program.files {
        if settings.generated(&file.path) {
            file.generated = true;
        }
    }
    let diagnostics = lints::check(&program, selected, settings.options());
    Findings::new(&program, diagnostics)
}

/// Ensures the pinned nightly toolchain is installed via `rustup`
/// when running outside a standalone bundle, plus the standard library for
/// `configuration.target` when one is given.
///
/// # Errors
///
/// Returns an error if `rustup` is unavailable or fails to install the toolchain,
/// or the target's standard library cannot be installed.
pub fn setup(configuration: &Configuration) -> Result<(), Error> {
    facts::setup(configuration.target.as_deref())
}

/// Runs `work` over `items` in parallel across up to `available_parallelism()` threads
/// (reusing the caller thread as worker 0) and returns results in exact input order.
pub(crate) fn parallel_map<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = worker_count(items.len());
    if workers <= 1 {
        return items.iter().map(&work).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut buckets: Vec<Vec<(usize, R)>> = (0..workers).map(|_| Vec::new()).collect();
    let run_worker = |bucket: &mut Vec<(usize, R)>| loop {
        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(item) = items.get(index) else {
            break;
        };
        bucket.push((index, work(item)));
    };
    std::thread::scope(|scope| {
        let mut iter = buckets.iter_mut();
        let first = iter.next();
        for bucket in iter {
            let run_worker = &run_worker;
            scope.spawn(move || run_worker(bucket));
        }
        if let Some(bucket) = first {
            run_worker(bucket);
        }
    });
    let mut ordered: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    for (index, value) in buckets.into_iter().flatten() {
        if let Some(slot) = ordered.get_mut(index) {
            *slot = Some(value);
        }
    }
    ordered.into_iter().flatten().collect()
}

fn worker_count(tasks: usize) -> usize {
    if tasks <= 1 {
        return tasks;
    }
    // Fall back to serial execution when the OS cannot report available parallelism.
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    cpus.min(tasks)
}

/// Renders `report` in the format requested by `configuration`.
///
/// # Errors
///
/// Returns an error if serializing JSON or SARIF output fails.
pub fn render(configuration: &Configuration, report: &Report) -> Result<String, Error> {
    match configuration.format {
        Format::Text => Ok(output::text(report, configuration.color.enabled())),
        Format::Json => output::json(report),
        Format::Sarif => output::sarif(report),
    }
}
