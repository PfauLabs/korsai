//! The last compilation of each unit, kept to answer the next one.
//!
//! Cargo compiles a unit again when anything below it was compiled again, also when the result
//! is the same. The driver keeps the outputs of each checked unit beside a record of everything
//! they were made from. When the record still holds, it puts the outputs back and starts no
//! compiler. When only the inside of a library changed, it writes new facts and puts the old
//! metadata back, so that the records of the dependents hold too.
//!
//! A record that is wrong hides a finding, so whatever cannot be told for certain means no record.

pub mod invocation;
pub mod macros;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, SystemTime};
use std::{fs, io};

use crate::wire::{StableHash, TargetInfo, WorkspacePlan, facts_file_name, unit_dir};
use serde::{Deserialize, Serialize};

use invocation::{
    codegen_option, driver_args, expand_argfiles, find_source_arg, flag_value, is_probe,
};

const RECORD: &str = "record";
const METADATA: &str = "metadata";
const FACTS: &str = "facts";
const DEP_INFO: &str = "dep-info";

/// Compared by content (`Record::plan`) and not by value: most changes of the plan are about
/// other packages.
const PLAN_HASH: &str = "KORSAI_PLAN_HASH";

/// Names the driver for [`answer`], which `korsai` runs as when Cargo starts it as the compiler.
pub const DRIVER_VARIABLE: &str = "KORSAI_UNIT_DRIVER";

/// Set in a strict run: new metadata of a crate always has its dependents compiled again.
pub const STRICT_VARIABLE: &str = "KORSAI_STRICT";

/// Compiles one unit in the place of rustc: with the kept outputs when they hold, else with the
/// driver. The start of the driver alone, which loads the compiler, takes longer than the look
/// at the record, and an edit in a base crate asks for hundreds of units. `None` when this
/// process was not started for a unit.
#[must_use]
pub fn answer() -> Option<ExitCode> {
    let driver = std::env::var_os(DRIVER_VARIABLE)?;
    let given: Vec<OsString> = std::env::args_os().collect();
    if Path::new(given.get(1)?).file_stem()? != "rustc" {
        return None;
    }
    let started = SystemTime::now();
    // The driver reports arguments that are not UTF-8.
    let args: Option<Vec<String>> = given
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect();
    if args
        .and_then(|args| Unit::new(&expand_argfiles(&driver_args(args)), started))
        .is_some_and(|unit| unit.restore())
    {
        return Some(ExitCode::SUCCESS);
    }
    let ended = compile(Command::new(&driver).args(given.get(1..)?));
    Some(ended.unwrap_or_else(|error| {
        eprintln!("korsai: failed to run `{}`: {error}", driver.display());
        ExitCode::FAILURE
    }))
}

#[cfg(unix)]
fn compile(driver: &mut Command) -> io::Result<ExitCode> {
    use std::os::unix::process::CommandExt as _;

    Err(driver.exec())
}

#[cfg(windows)]
fn compile(driver: &mut Command) -> io::Result<ExitCode> {
    let code = driver.status()?.code();
    Ok(code
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

/// One unit of this run, with where its outputs go and where they are kept.
pub struct Unit {
    invocation: u64,
    source: PathBuf,
    externs: Vec<PathBuf>,
    /// Where the compiler looks for the crates below the unit.
    searched: BTreeSet<PathBuf>,
    kept: PathBuf,
    metadata: PathBuf,
    /// `metadata` relative to the target directory.
    output: PathBuf,
    facts: PathBuf,
    dep_info: PathBuf,
    plan: PathBuf,
    started: SystemTime,
}

/// What the kept outputs of a unit were made from.
#[derive(Serialize, Deserialize)]
struct Record {
    invocation: u64,
    /// The variables that the compilation read, as its dep-info lists them.
    variables: BTreeMap<String, Option<String>>,
    plan_hash: Option<String>,
    plan: u64,
    /// The crates that the unit loaded, whose packages it looks up in the plan.
    crates: BTreeSet<String>,
    sources: Vec<Source>,
    /// The canonical path of each file that the facts name, `None` when there was no file.
    real_paths: BTreeMap<PathBuf, Option<PathBuf>>,
    externs: Vec<Extern>,
    /// The other compiled crates that the dep-info lists, which `-Zbinary-dep-depinfo` asks for.
    loaded: Vec<Extern>,
    /// The crates of the procedural macros that the unit called.
    macros: BTreeSet<String>,
    /// Files that would be read, or make a module ambiguous, if they were there.
    absent: Vec<PathBuf>,
    /// Cleared when something that this record cannot tell may have been read. The interface is
    /// still right then.
    is_complete: bool,
    interface: Option<String>,
    /// The kept outputs, so that a damaged one is not used.
    kept: Option<[Identity; 3]>,
    /// Where Cargo expects the metadata, relative to the target directory: a copy of the
    /// workspace has a copy of the record.
    output: PathBuf,
    /// The metadata is of an earlier compilation with the same interface.
    is_borrowed: bool,
}

#[derive(Serialize, Deserialize)]
struct Source {
    path: PathBuf,
    hash: u64,
}

#[derive(Serialize, Deserialize)]
struct Extern {
    path: PathBuf,
    file: Identity,
    /// The content of a dynamic library: Cargo links a procedural macro again when anything in the
    /// plan changes, and gets the same bytes.
    digest: Option<u64>,
}

/// The digest of a dynamic library, kept beside it, since many units load the same one.
#[derive(Serialize, Deserialize)]
struct Digest {
    file: Identity,
    digest: u64,
}

/// Tells that a file is the very one seen before. The compiled crates below a unit are too large
/// to read for each unit, and nothing writes into one of them in place.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    length: u64,
    written: Duration,
    /// The device and the inode, or on Windows the volume and the index of the file.
    place: [u64; 2],
}

/// What a compilation tells about the crate it compiled.
pub struct Compiled {
    pub crates: BTreeSet<String>,
    /// The crates of the procedural macros that it called.
    pub macros: BTreeSet<String>,
    /// The libraries of all the procedural macros that it loaded.
    pub libraries: Vec<PathBuf>,
    /// The files that rustc and the driver asked for.
    pub reads: BTreeMap<PathBuf, Read>,
    /// The canonical path of each file that the driver asked for one, as the record has it.
    pub real_paths: BTreeMap<PathBuf, Option<PathBuf>>,
    pub interface: Option<String>,
    /// The kept metadata still describes the crate, and rustc wrote none.
    pub same_interface: bool,
}

/// What a file was when the compilation asked for it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// The hash of its bytes, by [`hash_text`].
    Text(u64),
    Missing,
    /// It changed between two reads, or the read was not seen.
    Unknown,
}

impl Unit {
    /// `None` for a unit that is not kept: one that is not only checked, or that korsai does not
    /// ask to keep.
    #[must_use]
    pub fn new(args: &[String], started: SystemTime) -> Option<Self> {
        if is_probe(args) {
            return None;
        }
        let source = find_source_arg(args)?;
        let units = PathBuf::from(std::env::var_os("KORSAI_UNITS")?);
        let plan = PathBuf::from(std::env::var_os("KORSAI_PLAN")?);
        if std::env::var_os("KORSAI_FACTS_OUT").is_some() {
            return None;
        }
        let emits = flag_value(args, "--emit")?;
        if emits
            .split(',')
            .any(|kind| kind != "dep-info" && kind != "metadata")
        {
            return None;
        }
        let out_dir = PathBuf::from(flag_value(args, "--out-dir")?);
        let crate_name = flag_value(args, "--crate-name")?;
        let extra = codegen_option(args, "extra-filename")?;
        let id = extra.strip_prefix('-').filter(|id| !id.is_empty())?;
        let facts = facts_file_name(&crate_name, id);
        let externs = named_paths(args, "--extern");
        let searched = externs
            .iter()
            .filter_map(|path| Some(path.parent()?.to_owned()))
            .chain(named_paths(args, "-L"))
            .collect();
        let metadata = out_dir.join(format!("lib{crate_name}{extra}.rmeta"));
        Some(Self {
            invocation: invocation(args)?,
            output: metadata.strip_prefix(units.parent()?).ok()?.to_owned(),
            source,
            externs,
            searched,
            kept: unit_dir(&units, &facts),
            metadata,
            facts: out_dir.join(facts),
            dep_info: out_dir.join(format!("{crate_name}{extra}.d")),
            plan,
            started,
        })
    }

    #[must_use]
    pub const fn invocation(&self) -> u64 {
        self.invocation
    }

    /// Puts the outputs of the last compilation back when nothing it was made from changed.
    #[must_use]
    pub fn restore(&self) -> bool {
        let Some(record) = self.record() else {
            return false;
        };
        self.holds(&record) && self.put_back(&record).is_ok()
    }

    /// Whether the kept metadata may stand for a crate whose inside changed.
    #[must_use]
    pub fn compares_interfaces(&self) -> bool {
        !is_strict()
    }

    /// Puts the kept metadata in the place of the one that rustc is about to write, when it describes
    /// a crate with this interface. The record says so first: with a later error in a dependent the
    /// metadata has to go. Returns `false` when rustc has to write the metadata.
    #[must_use]
    pub fn borrow_metadata(&self, interface: &str) -> bool {
        let Some(record) = self.record().filter(|record| {
            record.interface.as_deref() == Some(interface) && self.is_intact(record)
        }) else {
            return false;
        };
        let record = Record {
            is_borrowed: true,
            ..record
        };
        self.write_record(&record).is_ok() && self.restore_metadata().is_ok()
    }

    fn restore_metadata(&self) -> io::Result<()> {
        link(&self.kept.join(METADATA), &self.metadata)
    }

    /// Keeps the outputs of the compilation that just ended, unless an input may have changed
    /// while it ran.
    pub fn keep(&self, compiled: Compiled) {
        let is_borrowed = compiled.same_interface;
        let record = self.new_record(compiled);
        // Without its record a kept output is never used. The record of borrowed metadata stays until
        // the new one takes its place, and does not hold for the outputs of this compilation.
        if !is_borrowed && remove(&self.kept.join(RECORD)).is_err() {
            return;
        }
        if let Some(record) = record {
            // korsai-ignore[silent-error]: the next run compiles a unit that was not kept
            let _ = self.write(record);
        }
    }

    fn record(&self) -> Option<Record> {
        let record = Record::read(&self.kept)?;
        (record.invocation == self.invocation).then_some(record)
    }

    fn is_intact(&self, record: &Record) -> bool {
        record.kept.is_some() && self.identities() == record.kept
    }

    fn identities(&self) -> Option<[Identity; 3]> {
        let [metadata, facts, dep_info] =
            [METADATA, FACTS, DEP_INFO].map(|name| self.kept.join(name));
        Some([
            Identity::of(&metadata)?,
            Identity::of(&facts)?,
            Identity::of(&dep_info)?,
        ])
    }

    fn holds(&self, record: &Record) -> bool {
        record.is_complete
            && are_pure(&record.macros)
            && self.is_intact(record)
            && !record.absent.iter().any(|path| path.exists())
            && record
                .variables
                .iter()
                .all(|(name, value)| std::env::var(name).ok() == *value)
            && record.externs.len() == self.externs.len()
            && record
                .externs
                .iter()
                .zip(&self.externs)
                .all(|(seen, path)| seen.path == *path && seen.holds())
            && record.loaded.iter().all(Extern::holds)
            && record
                .sources
                .iter()
                .all(|source| hash_file(&source.path).is_ok_and(|hash| hash == source.hash))
            && record
                .real_paths
                .iter()
                .all(|(path, real)| crate::wire::canonicalize(path).ok() == *real)
            && (record.plan_hash == plan_hash()
                || self
                    .plan(&record.crates)
                    .is_some_and(|plan| plan == record.plan))
    }

    fn put_back(&self, record: &Record) -> io::Result<()> {
        let dep_info = fs::read_to_string(self.kept.join(DEP_INFO))?;
        let plan_hash = plan_hash();
        self.restore_metadata()?;
        link(&self.kept.join(FACTS), &self.facts)?;
        let dep_info = if record.plan_hash == plan_hash {
            dep_info
        } else {
            with_plan_hash(&dep_info, plan_hash.as_deref())
        };
        replace(&self.dep_info, dep_info.as_bytes())
    }

    fn new_record(&self, compiled: Compiled) -> Option<Record> {
        let dep_info = DepInfo::parse(&fs::read_to_string(&self.dep_info).ok()?)?;
        let mut paths = dep_info.sources;
        let mut missing = None;
        // Macros read the manifests without telling rustc, for one to find how a crate is named.
        // rustc has all it needs of them in its arguments and variables.
        if !compiled.macros.is_empty() {
            let package = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
            if let Some(package) = package {
                paths.insert(package.join("Cargo.toml"));
                let published = package.join("Cargo.toml.orig");
                if published.exists() {
                    paths.insert(published);
                } else {
                    missing = Some((published, Read::Missing));
                }
            }
            let workspace = PathBuf::from("Cargo.toml");
            if workspace.is_file() {
                paths.insert(workspace);
            }
        }
        let mut is_complete = true;
        let mut absent = Vec::new();
        let mut sources = Vec::with_capacity(paths.len());
        for (path, read) in compiled.reads.into_iter().chain(missing) {
            paths.remove(&path);
            match read {
                Read::Text(hash) => sources.push(Source { path, hash }),
                Read::Missing => {
                    is_complete &= !path.exists();
                    // Also one that has appeared since: `drop_outdated` has the unit compiled again,
                    // which Cargo would not, and that compilation finds the file.
                    absent.push(path);
                }
                Read::Unknown => is_complete = false,
            }
        }
        let mut loaded = compiled
            .libraries
            .into_iter()
            .map(Extern::new)
            .collect::<Option<Vec<_>>>()?;
        for path in paths {
            let is_searched = path.parent().is_some_and(|dir| self.searched.contains(dir));
            // Cargo starts the unit as soon as the crates below it are written.
            if !(is_compiled(&path) && is_searched || is_settled(&path, self.started)) {
                is_complete = false;
            }
            if is_compiled(&path) {
                loaded.push(Extern::new(path)?);
                continue;
            }
            sources.push(Source {
                hash: hash_file(&path).ok()?,
                path,
            });
        }
        let externs = self
            .externs
            .iter()
            .map(|path| Extern::new(path.clone()))
            .collect::<Option<Vec<_>>>()?;
        let mut variables = dep_info.variables;
        variables.remove(PLAN_HASH);
        Some(Record {
            invocation: self.invocation,
            variables,
            plan_hash: plan_hash(),
            plan: self.plan(&compiled.crates)?,
            crates: compiled.crates,
            sources,
            real_paths: compiled.real_paths,
            externs,
            loaded,
            macros: compiled.macros,
            absent,
            is_complete,
            interface: compiled.interface,
            // Known once they are written.
            kept: None,
            output: self.output.clone(),
            is_borrowed: compiled.same_interface,
        })
    }

    fn write(&self, record: Record) -> io::Result<()> {
        fs::create_dir_all(&self.kept)?;
        let metadata = self.kept.join(METADATA);
        if !is_same_file(&self.metadata, &metadata) {
            link(&self.metadata, &metadata)?;
        }
        link(&self.facts, &self.kept.join(FACTS))?;
        replace(&self.kept.join(DEP_INFO), &fs::read(&self.dep_info)?)?;
        let record = Record {
            kept: self.identities(),
            ..record
        };
        self.write_record(&record)
    }

    fn write_record(&self, record: &Record) -> io::Result<()> {
        replace(&self.kept.join(RECORD), &serde_json::to_vec(record)?)
    }

    /// Hashes the part of the plan that the driver uses for this unit: its own targets and
    /// package, and the packages of the crates it loads.
    fn plan(&self, crates: &BTreeSet<String>) -> Option<u64> {
        let bytes = fs::read(&self.plan).ok()?;
        // Another korsai in the same workspace may have written its own plan.
        let hash = format!("{:016x}", StableHash::new().bytes(&bytes).finish());
        if plan_hash()? != hash {
            return None;
        }
        let plan: WorkspacePlan = serde_json::from_slice(&bytes).ok()?;
        let named = |path: &Path| -> Vec<&TargetInfo> {
            plan.targets
                .iter()
                .filter(|target| Path::new(&target.src_path) == path)
                .collect()
        };
        let mut targets = named(&self.source);
        if targets.is_empty() {
            // The plan has the real paths, relative to the root of the workspace.
            let root = crate::wire::canonicalize(&std::env::current_dir().ok()?).ok()?;
            let source = crate::wire::canonicalize(&self.source).ok()?;
            targets = named(source.strip_prefix(root).unwrap_or(&source));
        }
        if targets.is_empty() {
            return None;
        }
        let packages: Vec<_> = plan
            .packages
            .iter()
            .filter(|package| {
                targets
                    .iter()
                    .any(|target| target.package == package.package)
                    || package
                        .lib_crate
                        .as_ref()
                        .is_some_and(|name| crates.contains(name))
            })
            .collect();
        let bytes = serde_json::to_vec(&(targets, packages)).ok()?;
        Some(StableHash::new().bytes(&bytes).finish())
    }
}

impl Record {
    fn read(unit: &Path) -> Option<Self> {
        let bytes = fs::read(unit.join(RECORD)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

impl Extern {
    fn new(path: PathBuf) -> Option<Self> {
        let file = Identity::of(&path)?;
        let digest = if is_dynamic(&path) {
            Some(Digest::of(&path)?)
        } else {
            None
        };
        Some(Self { path, file, digest })
    }

    fn holds(&self) -> bool {
        Identity::of(&self.path).is_some_and(|file| file == self.file)
            || self.digest.is_some() && Digest::of(&self.path) == self.digest
    }
}

impl Digest {
    fn of(library: &Path) -> Option<u64> {
        let file = Identity::of(library)?;
        let mut kept = library.as_os_str().to_owned();
        kept.push(".digest");
        let kept = Path::new(&kept);
        let known: Option<Self> = fs::read(kept)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(known) = known
            && known.file == file
        {
            return Some(known.digest);
        }
        let digest = hash_file(library).ok()?;
        let bytes = serde_json::to_vec(&Self { file, digest }).ok()?;
        // korsai-ignore[silent-error]: the next unit reads the library again
        let _ = replace(kept, &bytes);
        Some(digest)
    }
}

impl Identity {
    fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            length: metadata.len(),
            written: metadata
                .modified()
                .ok()?
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?,
            place: place(&metadata)?,
        })
    }
}

#[cfg(unix)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "other platforms cannot always tell"
)]
fn place(metadata: &fs::Metadata) -> Option<[u64; 2]> {
    use std::os::unix::fs::MetadataExt as _;

    Some([metadata.dev(), metadata.ino()])
}

#[cfg(windows)]
fn place(metadata: &fs::Metadata) -> Option<[u64; 2]> {
    use std::os::windows::fs::MetadataExt as _;

    Some([
        metadata.volume_serial_number()?.into(),
        metadata.file_index()?,
    ])
}

/// Whether the file has the content that a compiler that ran since `started` used: it was last
/// written, and put in its place, before. For the inputs that the driver does not see the read of:
/// the manifests, which macros read, what a macro declares, and the compiled crates.
fn is_settled(path: &Path, started: SystemTime) -> bool {
    let is_before = |time: SystemTime| {
        // A file system that counts whole seconds needs a wider margin.
        let is_coarse = time
            .duration_since(SystemTime::UNIX_EPOCH)
            .is_ok_and(|time| time.subsec_nanos() == 0);
        let margin = if is_coarse {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(10)
        };
        time.checked_add(margin).is_some_and(|end| end < started)
    };
    fs::metadata(path).is_ok_and(|metadata| {
        metadata.modified().is_ok_and(is_before) && placed(&metadata).is_some_and(is_before)
    })
}

/// When the file got its content or its name. `cp -p` and `rsync` set the other time back.
#[cfg(unix)]
fn placed(metadata: &fs::Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt as _;

    let seconds = Duration::from_secs(metadata.ctime().try_into().ok()?);
    let rest = Duration::from_nanos(metadata.ctime_nsec().try_into().ok()?);
    SystemTime::UNIX_EPOCH.checked_add(seconds.checked_add(rest)?)
}

/// The standard library does not give the change time, and the creation time does not tell: Windows
/// gives a file that takes the name of another within seconds the creation time of that one.
#[cfg(windows)]
const fn placed(_metadata: &fs::Metadata) -> Option<SystemTime> {
    None
}

/// Hashes what Cargo gives the compiler: the arguments, the directory and the variables that
/// describe the package. `None` when a build script ran for the unit and its run cannot be told
/// from another one, since macros read what it wrote without telling rustc.
fn invocation(args: &[String]) -> Option<u64> {
    let mut hash = StableHash::new();
    let directory = std::env::current_dir().ok()?;
    hash = hash.field(directory.as_os_str().as_encoded_bytes());
    for arg in args {
        hash = hash.field(arg.as_bytes());
    }
    let variables: BTreeMap<_, _> = std::env::vars_os()
        .filter(|(name, _)| {
            name.to_str().is_some_and(|name| {
                // The jobserver and the progress bar differ between runs.
                name.starts_with("CARGO_")
                    && name != "CARGO_MAKEFLAGS"
                    && !name.starts_with("CARGO_TERM_")
                    || name.starts_with("RUSTC_")
                    || name == "OUT_DIR"
            })
        })
        .collect();
    for (name, value) in &variables {
        hash = hash
            .field(name.as_encoded_bytes())
            .field(value.as_encoded_bytes());
    }
    // The driver reads these two, and its dep-info lists them only for a unit of the plan.
    for name in ["KORSAI_DRIVER_STAMP", "KORSAI_MODELS_HASH"] {
        hash = hash.field(std::env::var(name).ok()?.as_bytes());
    }
    if let Some(out_dir) = std::env::var_os("OUT_DIR") {
        let run = Path::new(&out_dir).parent()?;
        let modified = ["run/stdout", "output"]
            .iter()
            .find_map(|file| fs::metadata(run.join(file)).ok()?.modified().ok())?;
        let time = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        hash = hash.field(&time.as_nanos().to_le_bytes());
    }
    Some(hash.finish())
}

/// The paths that `flag` gives as `name=path`, such as `--extern` and `-L`.
fn named_paths(args: &[String], flag: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = match arg.strip_prefix(flag) {
            Some("") => args.next().map(String::as_str),
            Some(value) => Some(value.strip_prefix('=').unwrap_or(value)),
            None => None,
        };
        if let Some((_, path)) = value.and_then(|value| value.split_once('=')) {
            found.push(PathBuf::from(path));
        }
    }
    found
}

fn is_compiled(path: &Path) -> bool {
    is_dynamic(path) || has_extension(path, &["rmeta", "rlib"])
}

fn is_dynamic(path: &Path) -> bool {
    has_extension(path, &["so", "dylib", "dll"])
}

fn has_extension(path: &Path, any: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| any.contains(&extension))
}

fn plan_hash() -> Option<String> {
    std::env::var(PLAN_HASH).ok()
}

fn with_plan_hash(dep_info: &str, hash: Option<&str>) -> String {
    let prefix = format!("# env-dep:{PLAN_HASH}");
    let mut text = String::with_capacity(dep_info.len());
    for line in dep_info.lines() {
        if line.starts_with(&prefix) {
            text.push_str(&prefix);
            if let Some(hash) = hash {
                text.push('=');
                text.push_str(hash);
            }
        } else {
            text.push_str(line);
        }
        text.push('\n');
    }
    text
}

/// The inputs that rustc lists for Cargo, without the driver, which `KORSAI_DRIVER_STAMP` stands
/// for.
struct DepInfo {
    sources: BTreeSet<PathBuf>,
    variables: BTreeMap<String, Option<String>>,
}

impl DepInfo {
    fn parse(text: &str) -> Option<Self> {
        let driver = std::env::current_exe().ok()?;
        let mut sources = BTreeSet::new();
        let mut variables = BTreeMap::new();
        for line in text.lines() {
            if let Some(variable) = line.strip_prefix("# env-dep:") {
                let (name, value) = match variable.split_once('=') {
                    Some((name, value)) => (name, Some(unescape(value)?)),
                    None => (variable, None),
                };
                variables.insert(name.to_owned(), value);
            } else if !line.starts_with('#')
                // rustc ends the list with one empty rule for each input.
                && let Some(path) = line.strip_suffix(':')
            {
                sources.insert(PathBuf::from(path.replace("\\ ", " ")));
            }
        }
        sources.remove(&driver);
        (!sources.is_empty()).then_some(Self { sources, variables })
    }
}

fn unescape(value: &str) -> Option<String> {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        text.push(match c {
            '\\' => match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                '\\' => '\\',
                _ => return None,
            },
            c => c,
        });
    }
    Some(text)
}

fn hash_file(path: &Path) -> io::Result<u64> {
    Ok(hash_text(&fs::read(path)?))
}

/// The hash of a source, from its bytes before rustc drops a byte order mark or a `\r`.
#[must_use]
pub fn hash_text(bytes: &[u8]) -> u64 {
    StableHash::new().field(bytes).finish()
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    Identity::of(a).is_some_and(|file| Some(file) == Identity::of(b))
}

/// Makes `to` the file at `from`: nothing writes into one of them in place.
fn link(from: &Path, to: &Path) -> io::Result<()> {
    let new = beside(to);
    remove(&new)?;
    fs::hard_link(from, &new).or_else(|_| fs::copy(from, &new).map(drop))?;
    fs::rename(&new, to)?;
    // A rename onto the same file leaves both names.
    remove(&new)
}

/// Writes a file that is there as a whole or not at all.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = beside(path);
    fs::write(&new, bytes)?;
    fs::rename(&new, path)
}

fn beside(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    PathBuf::from(name)
}

fn is_strict() -> bool {
    std::env::var_os(STRICT_VARIABLE).is_some()
}

/// Whether all of these macros give the same output for the same call, see [`macros`].
fn are_pure(called: &BTreeSet<String>) -> bool {
    if called.is_empty() {
        return true;
    }
    if is_strict() {
        return false;
    }
    let pure: BTreeSet<String> = std::env::var_os(macros::VARIABLE)
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    called.is_subset(&pure)
}

/// Removes the metadata of each unit in `units`, which has the kept units, that Cargo would take
/// for current and that is not: a second file for one of its modules has appeared. With
/// `borrowed`, also the metadata of an earlier compilation, in which the places of the items are
/// old. Returns whether it removed any.
///
/// # Errors
///
/// Returns an error when an output cannot be removed.
pub fn drop_outdated(units: &Path, root: &Path, borrowed: bool) -> io::Result<bool> {
    let kept = directories(units)?;
    let target_dir = units.parent().unwrap_or(units);
    let dropped = crate::parallel_map(&kept, |unit| -> io::Result<bool> {
        let Some(record) = Record::read(unit) else {
            return Ok(false);
        };
        let is_outdated = record.absent.iter().any(|path| root.join(path).exists());
        if is_outdated || borrowed && record.is_borrowed {
            let is_inside = record
                .output
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
            if is_inside {
                remove(&target_dir.join(&record.output))?;
            }
            // Last: without the record no later run knows that the metadata has to go.
            remove(&unit.join(RECORD))?;
            return Ok(true);
        }
        Ok(false)
    });
    dropped
        .into_iter()
        .try_fold(false, |any, dropped| Ok(any | dropped?))
}

/// Bounds the kept units: beside those of `current`, the names of the facts files of this run,
/// only as many others stay, the last ones written. Other options of korsai have other units. One
/// with borrowed metadata stays too, since only its record tells that.
///
/// # Errors
///
/// Returns an error when an old unit cannot be removed.
pub fn evict(units: &Path, current: &BTreeSet<PathBuf>) -> io::Result<()> {
    let mut others: Vec<(SystemTime, PathBuf)> = directories(units)?
        .into_iter()
        .filter(|unit| !current.contains(unit))
        .map(|unit| {
            let written = fs::metadata(&unit).and_then(|metadata| metadata.modified());
            // korsai-ignore[silent-error]: a unit that cannot be read is the first to go
            (written.unwrap_or(SystemTime::UNIX_EPOCH), unit)
        })
        .collect();
    others.sort_unstable_by(|a, b| b.cmp(a));
    others
        .into_iter()
        .skip(current.len())
        .filter(|(_, unit)| !Record::read(unit).is_some_and(|record| record.is_borrowed))
        .try_for_each(|(_, unit)| match fs::remove_dir_all(unit) {
            // Another korsai was faster.
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        })
}

/// The directories in `units`; Finder and other programs leave files of their own there.
fn directories(units: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(units) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    Ok(found)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_with_an_old_time_is_not_settled() {
        let path = std::env::temp_dir().join(format!("korsai-settled-{}", std::process::id()));
        let started = SystemTime::now();
        fs::write(&path, "").unwrap();
        let old = started - Duration::from_hours(1);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let was_there = is_settled(&path, started);
        let later = is_settled(&path, started + Duration::from_secs(60));
        fs::remove_file(&path).unwrap();
        assert_eq!((was_there, later), (false, true));
    }
}
