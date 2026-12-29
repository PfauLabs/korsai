use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::cargo::{BuildFailure, CargoCheck, Compiled, toml_string};
use super::neighbours::{self, Neighbours};
use super::toolchain::{HOST, cargo_path, find_driver, resolve_sysroot, tool_path};
use crate::BUG_REPORT_URL;
use crate::config::Configuration;
use crate::diagnostic::Error;
use crate::models::normalize_crate_name;
use crate::models::schema::ModelsConfig;
use crate::units::macros;
use crate::wire::{
    CrateFacts, EditedSources, PackageInfo, Role, StableHash, TargetInfo, TargetKind, WorkspacePlan,
};

/// korsai's own Cargo target directory, relative to the workspace root. Build scripts write
/// their output (`OUT_DIR`) under it, so code `include!`d from there is generated.
pub const TARGET_DIR: &str = "target/korsai";

#[derive(Deserialize)]
struct Metadata {
    workspace_root: String,
    workspace_members: HashSet<String>,
    packages: Vec<MetaPackage>,
}

#[derive(Deserialize)]
struct MetaPackage {
    id: String,
    name: String,
    manifest_path: String,
    #[serde(default)]
    publish: Option<Vec<String>>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    license_file: Option<String>,
    #[serde(default)]
    dependencies: Vec<MetaDep>,
    targets: Vec<MetaTarget>,
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DepKind {
    #[default]
    Normal,
    Dev,
    Build,
}

fn deserialize_dep_kind<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DepKind, D::Error> {
    Ok(Option::<DepKind>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct MetaDep {
    name: String,
    #[serde(default, deserialize_with = "deserialize_dep_kind")]
    kind: DepKind,
    #[serde(default)]
    rename: Option<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default = "enabled")]
    uses_default_features: bool,
}

fn enabled() -> bool {
    true
}

pub(super) struct LoadedWorkspace {
    pub(super) crates: Vec<CrateFacts>,
    /// Set when some packages did not compile: `crates` holds the facts of the others.
    pub(super) failure: Option<BuildFailure>,
    pub(super) packages: WorkspacePackages,
}

#[derive(Debug, Default)]
pub(super) struct WorkspacePackages {
    pub(super) publishable_packages: BTreeSet<String>,
    /// Publishable libraries that a registry would accept: `publish` names a registry, or the
    /// package has the `description` and `license` (or `license-file`) crates.io requires. Also
    /// libraries that a Cargo project of the repository outside the workspace builds by path.
    pub(super) registry_packages: BTreeSet<String>,
    pub(super) dev_only_packages: BTreeSet<String>,
    pub(super) build_only_packages: BTreeSet<String>,
    /// Whether any non-excluded workspace package declares a `[[bin]]` target.
    pub(super) has_binary_target: bool,
    /// Packages declaring a `[[bin]]` target with `required-features` that was not compiled.
    pub(super) uncompiled_bin_packages: BTreeSet<String>,
    pub(super) dependencies: Dependencies,
}

/// Facts about the dependency edges between workspace packages, by crate name.
#[derive(Debug, Default)]
pub(super) struct Dependencies {
    /// The workspace packages each package depends on as a normal dependency.
    pub(super) workspace_deps: BTreeMap<String, BTreeSet<String>>,
    /// The features of a package that a dev-dependency edge switches on and no build without
    /// dev-dependencies does.
    pub(super) dev_only_features: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Deserialize)]
struct MetaTarget {
    name: String,
    kind: Vec<String>,
    src_path: String,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

/// A Cargo workspace member discovered via `cargo metadata`.
pub struct WorkspaceMember {
    pub name: String,
    /// Manifest directory relative to the workspace root (`""` for the root package).
    pub dir: String,
}

/// A workspace as Cargo sees it, found before anything is compiled.
pub(super) struct CargoLocated {
    sysroot: PathBuf,
    cargo_bin: PathBuf,
    rustc_bin: PathBuf,
    driver_bin: PathBuf,
    metadata: Metadata,
    workspace_root: PathBuf,
    neighbours: Neighbours,
}

impl CargoLocated {
    /// The canonical directory of the workspace's root `Cargo.toml`, as
    /// `cargo metadata` reports it; facts paths are relative to it.
    pub(super) fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Directories of Cargo projects outside the workspace that build its packages by path.
    pub(super) fn neighbours(&self) -> Vec<PathBuf> {
        self.neighbours.projects.iter().cloned().collect()
    }

    /// Workspace member packages with their manifest directories relative to the workspace root.
    pub(super) fn workspace_members(&self) -> Vec<WorkspaceMember> {
        let root = Path::new(&self.metadata.workspace_root);
        let mut members: Vec<WorkspaceMember> = self
            .metadata
            .packages
            .iter()
            .filter(|pkg| self.metadata.workspace_members.contains(&pkg.id))
            .filter_map(|pkg| {
                let dir = Path::new(&pkg.manifest_path)
                    .parent()?
                    .strip_prefix(root)
                    .ok()?
                    .to_string_lossy()
                    .replace('\\', "/");
                Some(WorkspaceMember {
                    name: pkg.name.clone(),
                    dir,
                })
            })
            .collect();
        members.sort_by(|a, b| a.dir.cmp(&b.dir).then_with(|| a.name.cmp(&b.name)));
        members
    }
}

/// Resolves the toolchain and the driver and asks Cargo for the workspace.
pub(super) fn locate(configuration: &Configuration) -> Result<CargoLocated, Error> {
    let root = canonical(&configuration.root)?;
    let sysroot = resolve_sysroot()?;
    let cargo_bin = cargo_path(&sysroot);
    let rustc_bin = tool_path(&sysroot, "rustc");
    let driver_bin = find_driver()?;

    let metadata = query_metadata(&cargo_bin, &rustc_bin, &root)?;
    let workspace_root = canonical(Path::new(&metadata.workspace_root))?;
    let member_dirs: BTreeSet<PathBuf> = metadata
        .packages
        .iter()
        .filter(|pkg| metadata.workspace_members.contains(&pkg.id))
        .map(|pkg| manifest_dir(pkg, &workspace_root))
        .collect::<Result<_, _>>()?;
    let neighbours = neighbours::find(&workspace_root, &member_dirs);
    Ok(CargoLocated {
        sysroot,
        cargo_bin,
        rustc_bin,
        driver_bin,
        metadata,
        workspace_root,
        neighbours,
    })
}

pub(super) fn compile<'a>(
    located: CargoLocated,
    configuration: &'a Configuration,
    models_config: &ModelsConfig,
    edits: &'a EditedSources,
) -> Result<CompiledCargo<'a>, Error> {
    let CargoLocated {
        sysroot,
        cargo_bin,
        rustc_bin,
        driver_bin,
        metadata,
        workspace_root,
        neighbours,
    } = located;
    let ws_members = WorkspaceMembers::from_metadata(&metadata);
    let WorkspaceTargets {
        packages,
        targets,
        publishable_packages,
        registry_packages,
        has_binary_target,
        feature_gated_bins,
    } = collect_workspace_targets(
        &ws_members,
        &workspace_root,
        &configuration.exclude,
        &neighbours.used,
    )?;
    let (dev_only_packages, build_only_packages) =
        collect_non_production_packages(&ws_members, &registry_packages);
    let dependencies = collect_dependencies(&ws_members, &dev_only_packages, &registry_packages);

    let target_dir = workspace_root.join(TARGET_DIR);
    fs::create_dir_all(&target_dir)
        .map_err(|e| Error::io(format!("failed to create `{}`", target_dir.display()), e))?;
    mark_cache_dir(&target_dir);

    let plan = WorkspacePlan { packages, targets };
    let plan_path = target_dir.join("plan.json");
    let plan_bytes = write_json(&plan_path, &plan, "workspace plan")?;

    let lockfile = seed_lockfile(&workspace_root, &target_dir)?;
    let resolved = query_resolved_crates(
        &cargo_bin,
        &rustc_bin,
        &workspace_root,
        &lockfile,
        configuration,
    )?;
    let active_models = crate::models::resolve(&resolved.crates, models_config)?;
    let macros_path = target_dir.join("macros.json");
    write_json(&macros_path, &resolved.pure_macros, "procedural macros")?;
    let models_path = target_dir.join("models.json");
    let models_bytes = write_json(&models_path, &active_models, "crate models")?;

    let edits_path = target_dir.join("edits.json");
    if !edits.is_empty() {
        write_json(&edits_path, edits, "edits")?;
    }

    // Units of excluded members match no plan target and are skipped by `Build::units`.
    let members: HashMap<String, String> = ws_members
        .list
        .iter()
        .map(|(pkg, crate_name)| (pkg.id.clone(), crate_name.clone()))
        .collect();
    let check = CargoCheck {
        lockfile,
        plan_hash: format!("{:016x}", hash_bytes(&plan_bytes)),
        models_path,
        macros_path,
        models_hash: format!("{:016x}", hash_bytes(&models_bytes)),
        driver_stamp: driver_stamp(&driver_bin, configuration.reuse.is_strict()),
        sysroot,
        cargo_bin,
        rustc_bin,
        driver_bin,
        workspace_root,
        target_dir,
        plan_path,
        edits,
        edits_path,
        configuration,
    };

    let packages = WorkspacePackages {
        publishable_packages,
        registry_packages,
        dev_only_packages,
        build_only_packages,
        has_binary_target,
        uncompiled_bin_packages: BTreeSet::new(),
        dependencies,
    };
    let compiled = check.compile(&plan, &members)?;
    Ok(CompiledCargo {
        check,
        plan,
        members,
        packages,
        feature_gated_bins,
        compiled,
    })
}

/// A workspace that Cargo compiled, with what it takes to compile a part of it again.
pub(super) struct CompiledCargo<'a> {
    check: CargoCheck<'a>,
    plan: WorkspacePlan,
    members: HashMap<String, String>,
    /// Without the binaries that did not compile, which follow from the facts.
    packages: WorkspacePackages,
    feature_gated_bins: Vec<(String, String)>,
    compiled: Compiled,
}

impl CompiledCargo<'_> {
    /// Hashes the facts and the packages; `None` when some units did not compile.
    pub(super) fn input(&self) -> Option<u64> {
        let packages = format!("{:?} {:?}", self.packages, self.feature_gated_bins);
        self.compiled
            .hash()
            .map(|hash| hash.field(packages.as_bytes()).finish())
    }

    /// Parses the facts, and gives them with the hash of the input that they are of.
    pub(super) fn load(mut self) -> Result<(LoadedWorkspace, Option<u64>), Error> {
        let mut input = self.input();
        let mut found = self.compiled.parse();
        if !found.stale.is_empty() {
            // A fresh unit without valid facts (deleted facts dir, facts from another
            // wire version): drop its outputs so Cargo runs the driver on it again.
            for unit in &found.stale {
                unit.invalidate(&self.check.target_dir)?;
            }
            self.compiled = self.check.compile(&self.plan, &self.members)?;
            input = self.input();
            found = self.compiled.parse();
        }
        if let Some(unit) = found.stale.first() {
            return Err(Error::cargo(format!(
                "korsai-driver wrote no valid facts for `{}` ({}); please report this at {BUG_REPORT_URL}",
                unit.crate_name, unit.target_src
            )));
        }
        self.packages.uncompiled_bin_packages =
            uncompiled_bin_packages(self.feature_gated_bins, &found.crates);
        Ok((
            LoadedWorkspace {
                crates: found.crates,
                failure: found.failure,
                packages: self.packages,
            },
            input,
        ))
    }
}

/// Writes `value` for the driver to read, and returns the bytes.
fn write_json(path: &Path, value: &impl Serialize, what: &str) -> Result<Vec<u8>, Error> {
    let bytes = serde_json::to_vec(value)
        .map_err(|e| Error::json(format!("failed to serialize {what}"), e))?;
    fs::write(path, &bytes).map_err(|e| Error::io(format!("failed to write {what}"), e))?;
    Ok(bytes)
}

fn uncompiled_bin_packages(
    feature_gated_bins: Vec<(String, String)>,
    crates: &[CrateFacts],
) -> BTreeSet<String> {
    let compiled_bins: HashSet<(&str, &str)> = crates
        .iter()
        .filter(|k| k.target_kind == TargetKind::Bin && k.is_production_unit())
        .map(|k| (k.package.as_str(), k.target_src.as_str()))
        .collect();
    feature_gated_bins
        .into_iter()
        .filter(|(pkg, src)| !compiled_bins.contains(&(pkg.as_str(), src.as_str())))
        .map(|(pkg, _)| pkg)
        .collect()
}

/// Indexed workspace members with their normalized crate names, built once from `cargo metadata`.
struct WorkspaceMembers<'a> {
    list: Vec<(&'a MetaPackage, String)>,
    by_name: HashMap<&'a str, usize>,
}

impl<'a> WorkspaceMembers<'a> {
    fn from_metadata(metadata: &'a Metadata) -> Self {
        let mut list = Vec::new();
        let mut by_name = HashMap::new();
        for pkg in &metadata.packages {
            if metadata.workspace_members.contains(&pkg.id) {
                let idx = list.len();
                by_name.insert(pkg.name.as_str(), idx);
                list.push((pkg, package_crate_name(pkg)));
            }
        }
        Self { list, by_name }
    }

    fn get_by_name(&self, name: &str) -> Option<(&'a MetaPackage, &str)> {
        let &idx = self.by_name.get(name)?;
        self.list
            .get(idx)
            .map(|(pkg, crate_name)| (*pkg, crate_name.as_str()))
    }
}

/// A package's name in the plan and in facts: its lib target's crate name, else the package
/// name, with `-` as `_`. `Build::units` matches Cargo units to plan targets by it.
fn package_crate_name(pkg: &MetaPackage) -> String {
    pkg.targets.iter().find(|t| is_lib(&t.kind)).map_or_else(
        || normalize_crate_name(&pkg.name),
        |t| normalize_crate_name(&t.name),
    )
}

/// Workspace library crates with no binary that only run in tests (`dev_only`) or at build time
/// inside `build.rs` (`build_only`, excluding registry-publishable crates).
fn collect_non_production_packages(
    ws_members: &WorkspaceMembers<'_>,
    registry_packages: &BTreeSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut has_bin: HashSet<&str> = HashSet::new();
    let mut dependents: HashMap<&str, Vec<(&str, DepKind)>> = HashMap::new();
    let mut dependencies: HashMap<&str, Vec<(&str, DepKind)>> = HashMap::new();
    for (pkg, parent) in &ws_members.list {
        let parent = parent.as_str();
        if pkg
            .targets
            .iter()
            .any(|t| t.kind.iter().any(|k| k == "bin"))
        {
            has_bin.insert(parent);
        }
        for dep in &pkg.dependencies {
            if let Some((_, child)) = ws_members.get_by_name(&dep.name) {
                dependents
                    .entry(child)
                    .or_default()
                    .push((parent, dep.kind));
                dependencies
                    .entry(parent)
                    .or_default()
                    .push((child, dep.kind));
            }
        }
    }
    // A dependent that only the crate's own tests build does not make the crate test or build
    // code: the crate itself as a dev-dependency, or a test helper that depends back on it.
    // Two crates that are each other's dev-dependency stay ambiguous and keep both edges.
    for (&crate_name, deps) in &mut dependents {
        let own_tests = test_build_of(crate_name, &dependencies);
        deps.retain(|&(parent, kind)| {
            parent != crate_name && (kind == DepKind::Dev || !own_tests.contains(parent))
        });
    }

    let mut dev_only: HashSet<&str> = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (_, crate_name) in &ws_members.list {
            let crate_name = crate_name.as_str();
            if dev_only.contains(crate_name) || has_bin.contains(crate_name) {
                continue;
            }
            if let Some(deps) = dependents.get(crate_name)
                && !deps.is_empty()
                && deps
                    .iter()
                    .all(|&(parent, kind)| kind == DepKind::Dev || dev_only.contains(parent))
            {
                dev_only.insert(crate_name);
                changed = true;
            }
        }
    }

    let mut build_only: HashSet<&str> = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for (_, crate_name) in &ws_members.list {
            let crate_name = crate_name.as_str();
            if build_only.contains(crate_name)
                || has_bin.contains(crate_name)
                || registry_packages.contains(crate_name)
                || dev_only.contains(crate_name)
            {
                continue;
            }
            if let Some(deps) = dependents.get(crate_name)
                && !deps.is_empty()
                && deps.iter().all(|&(parent, kind)| {
                    matches!(kind, DepKind::Build | DepKind::Dev)
                        || build_only.contains(parent)
                        || dev_only.contains(parent)
                })
            {
                build_only.insert(crate_name);
                changed = true;
            }
        }
    }

    (
        dev_only.into_iter().map(str::to_owned).collect(),
        build_only.into_iter().map(str::to_owned).collect(),
    )
}

/// The workspace crates that building `crate_name`'s tests compiles beyond its normal build:
/// its dev-dependencies and what they depend on.
fn test_build_of<'a>(
    crate_name: &str,
    dependencies: &HashMap<&str, Vec<(&'a str, DepKind)>>,
) -> HashSet<&'a str> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&str> = dependencies
        .get(crate_name)
        .into_iter()
        .flatten()
        .filter(|&&(_, kind)| kind == DepKind::Dev)
        .map(|&(child, _)| child)
        .collect();
    while let Some(next) = pending.pop() {
        if !seen.insert(next) {
            continue;
        }
        pending.extend(
            dependencies
                .get(next)
                .into_iter()
                .flatten()
                .filter(|&&(_, kind)| kind != DepKind::Dev)
                .map(|&(child, _)| child),
        );
    }
    seen
}

struct WorkspaceTargets {
    packages: Vec<PackageInfo>,
    targets: Vec<TargetInfo>,
    publishable_packages: BTreeSet<String>,
    registry_packages: BTreeSet<String>,
    has_binary_target: bool,
    feature_gated_bins: Vec<(String, String)>,
}

/// Excluded packages stay out of the plan: the driver compiles them like any
/// other dependency and the lints see them as external crates.
fn collect_workspace_targets(
    ws_members: &WorkspaceMembers<'_>,
    workspace_root: &Path,
    exclude: &[String],
    used_by_neighbours: &BTreeSet<PathBuf>,
) -> Result<WorkspaceTargets, Error> {
    let mut packages = Vec::new();
    let mut publishable_packages = BTreeSet::new();
    let mut registry_packages = BTreeSet::new();
    let mut has_binary_target = false;
    let mut feature_gated_bins = Vec::new();
    let mut targets = Vec::new();
    for (pkg, package_name) in &ws_members.list {
        if exclude.contains(&pkg.name) {
            continue;
        }
        let manifest_dir = manifest_dir(pkg, workspace_root)?;

        let mut own: Vec<(TargetKind, &MetaTarget)> = pkg
            .targets
            .iter()
            .map(|target| (target_kind(&target.kind), target))
            .collect();
        own.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then_with(|| a.src_path.cmp(&b.src_path)));

        let lib_target = own.iter().find(|(_, target)| is_lib(&target.kind));
        let lib_crate = lib_target.map(|(_, target)| normalize_crate_name(&target.name));
        let publishable_lib =
            lib_crate.is_some() && !matches!(&pkg.publish, Some(list) if list.is_empty());
        if publishable_lib {
            publishable_packages.insert(package_name.clone());
            let crates_io_ready =
                pkg.description.is_some() && (pkg.license.is_some() || pkg.license_file.is_some());
            if pkg.publish.is_some() || crates_io_ready {
                registry_packages.insert(package_name.clone());
            }
        }
        if lib_crate.is_some() && used_by_neighbours.contains(&manifest_dir) {
            publishable_packages.insert(package_name.clone());
            registry_packages.insert(package_name.clone());
        }

        packages.push(PackageInfo {
            package: package_name.clone(),
            manifest_dir: plan_path(workspace_root, &manifest_dir)?,
            lib_crate,
            publishable_lib,
        });

        for (kind, target) in own {
            let src_path = canonical(Path::new(&target.src_path))?;
            let rel_src = plan_path(workspace_root, &src_path)?;
            if kind == TargetKind::Bin {
                has_binary_target = true;
                if !target.required_features.is_empty() {
                    feature_gated_bins.push((package_name.clone(), rel_src.replace('\\', "/")));
                }
            }
            targets.push(TargetInfo {
                src_path: rel_src,
                package: package_name.clone(),
                crate_name: normalize_crate_name(&target.name),
                role: target_role(&target.kind),
                target_kind: kind,
            });
        }
    }
    Ok(WorkspaceTargets {
        packages,
        targets,
        publishable_packages,
        registry_packages,
        has_binary_target,
        feature_gated_bins,
    })
}

/// The canonical directory of a package's `Cargo.toml`.
fn manifest_dir(pkg: &MetaPackage, workspace_root: &Path) -> Result<PathBuf, Error> {
    Path::new(&pkg.manifest_path)
        .parent()
        .map_or_else(|| Ok(workspace_root.to_path_buf()), canonical)
}

/// Differs between the two modes, so that Cargo compiles each unit of the workspace again after a
/// change of the mode: a strict run uses nothing that a fast one made.
fn driver_stamp(driver_bin: &Path, is_strict: bool) -> String {
    let stamp = file_stamp(driver_bin).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    if is_strict {
        format!("{stamp}-strict")
    } else {
        stamp
    }
}

/// Tells one build of an executable of korsai from another; `None` when it cannot be read.
#[must_use]
pub fn file_stamp(executable: &Path) -> Option<String> {
    let meta = fs::metadata(executable).ok()?;
    let len = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(format!("{}-{len}-{mtime}", env!("CARGO_PKG_VERSION")))
}

fn run_cargo_metadata<T: serde::de::DeserializeOwned>(
    cargo_bin: &Path,
    rustc_bin: &Path,
    configure: impl FnOnce(&mut Command),
) -> Result<T, Error> {
    let mut cmd = Command::new(cargo_bin);
    cmd.args(["metadata", "--format-version=1"])
        .env("RUSTC", rustc_bin)
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "");
    configure(&mut cmd);
    let output = cmd
        .output()
        .map_err(|e| Error::io("failed to execute cargo metadata", e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::cargo(format!(
            "cargo metadata failed:\n{}",
            stderr.trim()
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| Error::json("failed to parse cargo metadata", e))
}

fn query_metadata(cargo_bin: &Path, rustc_bin: &Path, root: &Path) -> Result<Metadata, Error> {
    run_cargo_metadata(cargo_bin, rustc_bin, |cmd| {
        cmd.arg("--no-deps");
        if root.is_file() {
            cmd.arg("--manifest-path").arg(root);
        } else {
            cmd.current_dir(root);
        }
    })
}

#[derive(Deserialize)]
struct ResolvedMetadata {
    packages: Vec<ResolvedPackage>,
    resolve: Resolve,
}

#[derive(Default, Deserialize)]
struct Resolve {
    nodes: Vec<ResolvedNode>,
}

#[derive(Deserialize)]
struct ResolvedNode {
    id: String,
    features: BTreeSet<String>,
    deps: Vec<ResolvedDep>,
}

#[derive(Deserialize)]
struct ResolvedDep {
    pkg: String,
    dep_kinds: Vec<ResolvedDepKind>,
}

#[derive(Deserialize)]
struct ResolvedDepKind {
    #[serde(default, deserialize_with = "deserialize_dep_kind")]
    kind: DepKind,
}

/// What Cargo resolved for the whole workspace.
struct Resolved {
    /// The versions of each package and library, by crate name.
    crates: BTreeMap<String, BTreeSet<String>>,
    /// The procedural macros that read nothing on their own.
    pure_macros: BTreeSet<String>,
}

#[derive(Deserialize)]
struct ResolvedPackage {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    source: Option<String>,
    manifest_path: PathBuf,
    #[serde(default)]
    targets: Vec<ResolvedTarget>,
}

#[derive(Deserialize)]
struct ResolvedTarget {
    name: String,
    #[serde(default)]
    kind: Vec<String>,
}

/// Resolves all workspace and dependency crate versions via `cargo metadata` using the
/// isolated `target/korsai/Cargo.lock`, so the user's `Cargo.lock` stays untouched.
fn query_resolved_crates(
    cargo_bin: &Path,
    rustc_bin: &Path,
    workspace_root: &Path,
    lockfile: &Path,
    configuration: &Configuration,
) -> Result<Resolved, Error> {
    let resolved: ResolvedMetadata = run_cargo_metadata(cargo_bin, rustc_bin, |cmd| {
        cmd.current_dir(workspace_root).arg("--config").arg(format!(
            "resolver.lockfile-path={}",
            toml_string(&lockfile.to_string_lossy())
        ));
        let platform = configuration
            .target
            .as_deref()
            .filter(|target| !target.is_empty())
            .or_else(|| (!HOST.is_empty()).then_some(HOST));
        if let Some(platform) = platform {
            cmd.arg("--filter-platform").arg(platform);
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
    })?;
    let mut crates: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    // A macro runs on the host, and for another platform Cargo leaves out what only the host links.
    let is_host = configuration
        .target
        .as_deref()
        .is_none_or(|target| target.is_empty() || target == HOST);
    let pure_macros = if is_host {
        macros::pure(&linkable(&resolved))
    } else {
        BTreeSet::new()
    };
    for pkg in resolved.packages {
        let pkg_key = normalize_crate_name(&pkg.name);
        crates
            .entry(pkg_key)
            .or_default()
            .insert(pkg.version.clone());
        for target in pkg.targets {
            if is_lib(&target.kind) {
                let lib_key = normalize_crate_name(&target.name);
                crates
                    .entry(lib_key)
                    .or_default()
                    .insert(pkg.version.clone());
            }
        }
    }
    Ok(Resolved {
        crates,
        pure_macros,
    })
}

fn linkable(resolved: &ResolvedMetadata) -> BTreeMap<String, macros::Package> {
    let nodes: HashMap<&str, &ResolvedNode> = resolved
        .resolve
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    resolved
        .packages
        .iter()
        .filter_map(|package| {
            let node = nodes.get(package.id.as_str())?;
            let is_macro = |target: &ResolvedTarget| target.kind.iter().any(|k| k == "proc-macro");
            let library = package
                .targets
                .iter()
                .find(|target| is_lib(&target.kind) || is_macro(target));
            let links = node
                .deps
                .iter()
                .filter(|dep| dep.dep_kinds.iter().any(|dep| dep.kind == DepKind::Normal));
            let linkable = macros::Package {
                name: package.name.clone(),
                version: package.version.clone(),
                source: package.source.clone(),
                manifest: package.manifest_path.clone(),
                features: node.features.clone(),
                is_macro: package.targets.iter().any(is_macro),
                library: library.map(|target| normalize_crate_name(&target.name)),
                links: links.map(|dep| dep.pkg.clone()).collect(),
            };
            Some((package.id.clone(), linkable))
        })
        .collect()
}

/// korsai's nightly Cargo may rewrite or create `Cargo.lock` (a newer lockfile
/// version), so Cargo uses a copy in `target/korsai` and the user's file stays
/// byte-identical, or absent.
fn seed_lockfile(workspace_root: &Path, target_dir: &Path) -> Result<PathBuf, Error> {
    let ours = target_dir.join("Cargo.lock");
    let theirs = workspace_root.join("Cargo.lock");
    if theirs.is_file() {
        fs::copy(&theirs, &ours)
            .map_err(|e| Error::io(format!("failed to copy `{}`", theirs.display()), e))?;
    }
    Ok(ours)
}

fn mark_cache_dir(target_dir: &Path) {
    let tag = target_dir.join("CACHEDIR.TAG");
    if !tag.exists()
        && let Err(err) = fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n")
    {
        eprintln!("korsai: failed to write `{}`: {err}", tag.display());
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    StableHash::new().bytes(bytes).finish()
}

fn canonical(path: &Path) -> Result<PathBuf, Error> {
    crate::wire::canonicalize(path).map_err(|e| Error::io(format!("`{}`", path.display()), e))
}

/// `path` relative to the workspace root, or whole when it is outside it.
fn plan_path(workspace_root: &Path, path: &Path) -> Result<String, Error> {
    path_string(path.strip_prefix(workspace_root).unwrap_or(path))
}

fn path_string(path: &Path) -> Result<String, Error> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::cargo(format!("`{}` is not valid UTF-8", path.display())))
}

fn is_lib(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"
        )
    })
}

fn target_role(kinds: &[String]) -> Role {
    if kinds.iter().any(|k| k == "test") {
        Role::Test
    } else if kinds.iter().any(|k| k == "bench") {
        Role::Bench
    } else {
        Role::Normal
    }
}

fn target_kind(kinds: &[String]) -> TargetKind {
    let has = |kind: &str| kinds.iter().any(|k| k == kind);
    if is_lib(kinds) {
        TargetKind::Lib
    } else if has("bin") {
        TargetKind::Bin
    } else if has("custom-build") {
        TargetKind::BuildScript
    } else if has("example") {
        TargetKind::Example
    } else if has("test") {
        TargetKind::Test
    } else if has("bench") {
        TargetKind::Bench
    } else {
        TargetKind::Other
    }
}

fn collect_dependencies(
    ws_members: &WorkspaceMembers<'_>,
    dev_only_packages: &BTreeSet<String>,
    registry_packages: &BTreeSet<String>,
) -> Dependencies {
    let mut workspace_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (pkg, crate_name) in &ws_members.list {
        let deps = pkg
            .dependencies
            .iter()
            .filter(|dep| dep.kind == DepKind::Normal)
            .filter_map(|dep| ws_members.get_by_name(&dep.name))
            .map(|(_, dep_crate)| dep_crate.to_owned());
        workspace_deps
            .entry(crate_name.clone())
            .or_default()
            .extend(deps);
    }
    let production = enabled_features(ws_members, dev_only_packages, EdgeKinds::Production);
    let with_dev = enabled_features(ws_members, dev_only_packages, EdgeKinds::WithDev);
    let mut dev_only_features: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (crate_name, feature) in with_dev.difference(&production) {
        if registry_packages.contains(*crate_name) {
            continue;
        }
        dev_only_features
            .entry((*crate_name).to_owned())
            .or_default()
            .insert((*feature).to_owned());
    }
    Dependencies {
        workspace_deps,
        dev_only_features,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeKinds {
    Production,
    WithDev,
}

/// The `(crate name, feature)` pairs of workspace packages that some build switches on: each
/// package's own `default`, the features its binaries require and its workspace dependents ask
/// for, and what those features imply. A feature asked for through an optional dependency counts
/// as switched on.
fn enabled_features<'a>(
    ws_members: &'a WorkspaceMembers<'a>,
    dev_only_packages: &BTreeSet<String>,
    edges: EdgeKinds,
) -> BTreeSet<(&'a str, &'a str)> {
    let by_crate: HashMap<&str, &MetaPackage> = ws_members
        .list
        .iter()
        .map(|(pkg, name)| (name.as_str(), *pkg))
        .collect();
    let follows = |dep: &MetaDep| edges == EdgeKinds::WithDev || dep.kind != DepKind::Dev;
    let feature_of = |crate_name: &'a str, pkg: &'a MetaPackage, name: &str| {
        pkg.features
            .get_key_value(name)
            .map(|(name, _)| (crate_name, name.as_str()))
    };
    // What an entry of `[features]` or `required-features` of `pkg` switches on.
    let switched_on = |crate_name: &'a str, pkg: &'a MetaPackage, entry: &str| {
        let Some((dep_name, dep_feature)) = entry.split_once('/') else {
            return Vec::from_iter(feature_of(crate_name, pkg, entry));
        };
        let dep_name = dep_name.trim_end_matches('?');
        pkg.dependencies
            .iter()
            .filter(|dep| follows(dep) && dep.rename.as_deref().unwrap_or(&dep.name) == dep_name)
            .filter_map(|dep| ws_members.get_by_name(&dep.name))
            .filter_map(|(dep_pkg, dep_crate)| feature_of(dep_crate, dep_pkg, dep_feature))
            .collect()
    };
    let mut enabled: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut pending: Vec<(&str, &str)> = Vec::new();
    for (pkg, crate_name) in &ws_members.list {
        if edges == EdgeKinds::Production && dev_only_packages.contains(crate_name) {
            continue;
        }
        pending.extend(feature_of(crate_name, pkg, "default"));
        let binaries = pkg
            .targets
            .iter()
            .filter(|target| target_kind(&target.kind) == TargetKind::Bin);
        for required in binaries.flat_map(|target| &target.required_features) {
            pending.extend(switched_on(crate_name, pkg, required));
        }
        for dep in pkg.dependencies.iter().filter(|dep| follows(dep)) {
            let Some((dep_pkg, dep_crate)) = ws_members.get_by_name(&dep.name) else {
                continue;
            };
            let defaults = dep.uses_default_features.then_some("default");
            for name in dep.features.iter().map(String::as_str).chain(defaults) {
                pending.extend(feature_of(dep_crate, dep_pkg, name));
            }
        }
    }
    while let Some((crate_name, feature)) = pending.pop() {
        if !enabled.insert((crate_name, feature)) {
            continue;
        }
        let Some(&pkg) = by_crate.get(crate_name) else {
            continue;
        };
        for implied in pkg.features.get(feature).into_iter().flatten() {
            pending.extend(switched_on(crate_name, pkg, implied));
        }
    }
    enabled
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::{Metadata, WorkspaceMembers, collect_non_production_packages};

    /// A workspace member: name, target kind and `(dependency, kind)` edges.
    type Member<'a> = (&'a str, &'a str, &'a [(&'a str, Option<&'a str>)]);

    /// The workspace as `cargo metadata --no-deps` reports it.
    fn metadata(packages: &[Member<'_>]) -> Metadata {
        let packages: Vec<_> = packages
            .iter()
            .map(|&(name, kind, deps)| {
                json!({
                    "id": format!("path+file:///ws/{name}#0.1.0"),
                    "name": name,
                    "manifest_path": format!("/ws/{name}/Cargo.toml"),
                    "targets": [{
                        "name": name,
                        "kind": [kind],
                        "src_path": format!("/ws/{name}/src/lib.rs"),
                    }],
                    "dependencies": deps
                        .iter()
                        .map(|&(dep, kind)| json!({ "name": dep, "kind": kind }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        let members: Vec<_> = packages.iter().map(|pkg| pkg["id"].clone()).collect();
        serde_json::from_value(json!({
            "workspace_root": "/ws",
            "workspace_members": members,
            "packages": packages,
        }))
        .unwrap()
    }

    fn non_production(metadata: &Metadata) -> (Vec<String>, Vec<String>) {
        let members = WorkspaceMembers::from_metadata(metadata);
        let (dev_only, build_only) = collect_non_production_packages(&members, &BTreeSet::new());
        (
            dev_only.into_iter().collect(),
            build_only.into_iter().collect(),
        )
    }

    #[test]
    fn own_test_builds_do_not_make_a_library_test_or_build_code() {
        // A library that names itself as a dev-dependency to switch features on in its tests.
        let solo = metadata(&[("solo", "lib", &[("solo", Some("dev"))])]);
        assert_eq!(non_production(&solo), (vec![], vec![]));

        // A library whose test helper crate depends back on it.
        let helper = metadata(&[
            ("core", "lib", &[("core-testing", Some("dev"))]),
            ("core-testing", "lib", &[("core", None)]),
        ]);
        assert_eq!(
            non_production(&helper),
            (vec!["core_testing".to_owned()], vec![])
        );
    }

    #[test]
    fn test_and_build_helpers_stay_non_production() {
        let workspace = metadata(&[
            (
                "app",
                "bin",
                &[("helpers", Some("dev")), ("codegen", Some("build"))],
            ),
            ("helpers", "lib", &[("helpers", Some("dev"))]),
            ("codegen", "lib", &[]),
        ]);
        assert_eq!(
            non_production(&workspace),
            (vec!["helpers".to_owned()], vec!["codegen".to_owned()])
        );

        // A test helper whose own tests use the library it helps test.
        let mutual = metadata(&[
            ("cli", "bin", &[("core", None)]),
            ("core", "lib", &[("fixtures", Some("dev"))]),
            ("fixtures", "lib", &[("core", Some("dev"))]),
        ]);
        assert_eq!(
            non_production(&mutual),
            (vec!["fixtures".to_owned()], vec![])
        );
    }

    #[test]
    fn registry_packages_skip_dev_only_features() {
        let meta: Metadata = serde_json::from_value(json!({
            "workspace_root": "/ws",
            "workspace_members": [
                "path+file:///ws/publib#0.1.0",
                "path+file:///ws/intern#0.1.0"
            ],
            "packages": [
                {
                    "id": "path+file:///ws/publib#0.1.0",
                    "name": "publib",
                    "manifest_path": "/ws/publib/Cargo.toml",
                    "description": "registry crate",
                    "license": "MIT",
                    "features": { "extra": [] },
                    "targets": [{ "name": "publib", "kind": ["lib"], "src_path": "/ws/publib/src/lib.rs" }],
                    "dependencies": [{ "name": "publib", "kind": "dev", "features": ["extra"] }]
                },
                {
                    "id": "path+file:///ws/intern#0.1.0",
                    "name": "intern",
                    "manifest_path": "/ws/intern/Cargo.toml",
                    "publish": [],
                    "features": { "test-hooks": [] },
                    "targets": [{ "name": "intern", "kind": ["lib"], "src_path": "/ws/intern/src/lib.rs" }],
                    "dependencies": [{ "name": "intern", "kind": "dev", "features": ["test-hooks"] }]
                }
            ]
        }))
        .unwrap();
        let members = WorkspaceMembers::from_metadata(&meta);
        let registry = BTreeSet::from(["publib".to_owned()]);
        let deps = super::collect_dependencies(&members, &BTreeSet::new(), &registry);
        assert!(!deps.dev_only_features.contains_key("publib"));
        assert_eq!(
            deps.dev_only_features.get("intern"),
            Some(&BTreeSet::from(["test-hooks".to_owned()]))
        );
    }
}
