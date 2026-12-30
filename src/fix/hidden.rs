//! Code outside this build: what `#[cfg]` leaves out, and Cargo projects next to the workspace
//! that use its packages. rustc never sees it, so the analysis cannot tell what it uses; a fix
//! that removes or narrows a name it mentions could break another platform's, feature's or
//! project's build, which the check here cannot run.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use serde::Deserialize;

use crate::diagnostic::Error;
use crate::source::{Cfg, Gate, TestModules, code_only, module_files, regions};
use crate::wire::canonicalize;

#[derive(Deserialize, Default)]
struct CargoManifest {
    package: Option<ManifestPackage>,
    #[serde(flatten)]
    deps: DepTables,
    #[serde(default)]
    target: BTreeMap<String, DepTables>,
}

#[derive(Deserialize)]
struct ManifestPackage {
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct DepTables {
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "dev-dependencies")]
    dev_dependencies: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "build-dependencies")]
    build_dependencies: BTreeMap<String, toml::Value>,
}

impl DepTables {
    fn collect(&self, out: &mut BTreeSet<String>) {
        for table in [
            &self.dependencies,
            &self.dev_dependencies,
            &self.build_dependencies,
        ] {
            for (key, value) in table {
                out.insert(key.clone());
                if let Some(pkg) = value.get("package").and_then(toml::Value::as_str) {
                    out.insert(pkg.to_owned());
                }
            }
        }
    }
}

#[derive(Default)]
pub struct PackageManifest {
    pub name: Option<String>,
    deps: BTreeSet<String>,
}

impl PackageManifest {
    fn parse(text: &str) -> Self {
        // Ignore malformed manifests; fall back to an empty manifest.
        let Ok(manifest) = toml::from_str::<CargoManifest>(text) else {
            return Self::default();
        };
        let mut deps = BTreeSet::new();
        manifest.deps.collect(&mut deps);
        for target in manifest.target.values() {
            target.collect(&mut deps);
        }
        Self {
            name: manifest.package.and_then(|pkg| pkg.name),
            deps,
        }
    }
}

/// Caches package-root discovery and parsed `Cargo.toml` manifests across `hidden::scan`
/// and `fix::mentioned_elsewhere`.
#[derive(Default)]
pub struct Packages {
    dir_to_package: BTreeMap<PathBuf, Option<PathBuf>>,
    manifests: BTreeMap<PathBuf, Rc<PackageManifest>>,
}

impl Packages {
    pub fn owner(&mut self, file: &Path) -> (Option<PathBuf>, Option<Rc<PackageManifest>>) {
        let dir = self.package(file);
        let manifest = dir.as_ref().map(|root| self.manifest(root));
        (dir, manifest)
    }

    fn package(&mut self, file: &Path) -> Option<PathBuf> {
        let parent = file.parent()?;
        if let Some(cached) = self.dir_to_package.get(parent) {
            return cached.clone();
        }
        let found = parent
            .ancestors()
            .find(|dir| dir.join("Cargo.toml").is_file())
            .map(Path::to_path_buf);
        self.dir_to_package
            .insert(parent.to_path_buf(), found.clone());
        found
    }

    fn manifest(&mut self, package_dir: &Path) -> Rc<PackageManifest> {
        if let Some(cached) = self.manifests.get(package_dir) {
            return Rc::clone(cached);
        }
        let parsed = fs::read_to_string(package_dir.join("Cargo.toml"))
            .ok()
            .map_or_else(PackageManifest::default, |text| {
                PackageManifest::parse(&text)
            });
        let manifest = Rc::new(parsed);
        self.manifests
            .insert(package_dir.to_path_buf(), Rc::clone(&manifest));
        manifest
    }
}

/// A stretch of a file under a `#[cfg(..)]` that the checked build leaves out, a whole file
/// such a `mod` loads, or a file of a project next to the workspace.
pub struct Hidden {
    pub file: PathBuf,
    pub from: usize,
    pub to: usize,
    /// The directory of the package the file belongs to.
    pub package: Option<PathBuf>,
    text: String,
    /// That package's parsed `Cargo.toml`; `None` for a project next to the workspace.
    manifest: Option<Rc<PackageManifest>>,
}

impl Hidden {
    /// Whether the stretch mentions `name` as a whole identifier.
    pub fn mentions(&self, name: &str) -> bool {
        mentions(&self.text, name)
    }

    /// Whether its package's manifest names the package `name`, as a dependency would. A
    /// project next to the workspace may also reach it through another project.
    pub fn may_depend_on(&self, name: &str) -> bool {
        self.manifest
            .as_ref()
            .is_none_or(|manifest| manifest.deps.contains(name))
    }

    /// Whether the stretch is in the library crate of its package, which a `pub(crate)` item
    /// of that library stays visible to: under `src`, but not `src/bin` nor beside a
    /// `src/main.rs` that could own it.
    pub fn in_library(&self) -> bool {
        let Some(dir) = &self.package else {
            return false;
        };
        let src = dir.join("src");
        self.file.starts_with(&src)
            && !self.file.starts_with(src.join("bin"))
            && !src.join("main.rs").is_file()
    }
}

/// The `cfg` of the target that korsai checks.
///
/// # Errors
///
/// Returns an error when rustc does not tell it: without it, code that this build leaves out
/// would pass for compiled.
pub fn target_cfg(root: &Path, target: Option<&str>, all_features: bool) -> Result<Cfg, Error> {
    let mut rustc = Command::new(crate::facts::rustc_path()?);
    rustc.current_dir(root).args(["--print", "cfg"]);
    if let Some(target) = target {
        rustc.args(["--target", target]);
    }
    let output = rustc
        .output()
        .map_err(|e| Error::io("failed to run rustc --print cfg", e))?;
    if !output.status.success() {
        return Err(Error::toolchain(format!(
            "rustc --print cfg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let set = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    Ok(Cfg::of_target(set, all_features))
}

/// The code under `root` (outside `target` and hidden directories) that the build `cfg`
/// describes leaves out.
///
/// # Errors
///
/// Returns an error when a Rust file there cannot be read.
pub fn scan(root: &Path, cfg: &Cfg, packages: &mut Packages) -> Result<Vec<Hidden>, Error> {
    let mut files = Vec::new();
    rust_files(root, &mut files);
    files.sort();
    let judge = |predicate: &str| {
        if cfg.leaves_out(predicate) {
            Gate::LeftOut
        } else {
            Gate::Compiled
        }
    };
    let mut hidden = Vec::new();
    for file in files {
        let text = read(&file)?;
        for region in regions(&text, &judge) {
            for (path, whole) in module_files(
                (&file, &text),
                &region.modules,
                TestModules::Follow,
                Path::is_file,
                read,
            )? {
                let (package, manifest) = packages.owner(&path);
                hidden.push(Hidden {
                    file: path,
                    from: 0,
                    to: whole.len(),
                    package,
                    text: whole,
                    manifest,
                });
            }
            if let Some(part) = text.get(region.from..region.to) {
                let (package, manifest) = packages.owner(&file);
                hidden.push(Hidden {
                    file: file.clone(),
                    from: region.from,
                    to: region.to,
                    package,
                    text: part.to_owned(),
                    manifest,
                });
            }
        }
    }
    Ok(hidden)
}

/// The Rust files of the Cargo projects in `projects`, without those of packages below them.
///
/// # Errors
///
/// Returns an error when one of them cannot be read.
pub fn neighbours(projects: &[PathBuf], packages: &mut Packages) -> Result<Vec<Hidden>, Error> {
    let mut found = Vec::new();
    for project in projects {
        let mut files = Vec::new();
        rust_files(project, &mut files);
        files.sort();
        for file in files {
            let package = packages.package(&file);
            if package.as_ref() != Some(project) {
                continue;
            }
            let text = read(&file)?;
            found.push(Hidden {
                file,
                from: 0,
                to: text.len(),
                package,
                text,
                manifest: None,
            });
        }
    }
    Ok(found)
}

fn read(path: &Path) -> Result<String, Error> {
    fs::read_to_string(path).map_err(|e| Error::io(format!("cannot read {}", path.display()), e))
}

/// The Rust files below `dir`, but not in `target` or hidden directories.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    rust_files_below(dir, &mut Vec::new(), out);
}

/// `above` holds the real paths of the directories on the way to `dir`: a symlink back to one
/// of them would never end.
fn rust_files_below(dir: &Path, above: &mut Vec<PathBuf>, out: &mut Vec<PathBuf>) {
    let (Ok(real), Ok(entries)) = (canonicalize(dir), fs::read_dir(dir)) else {
        return;
    };
    if above.contains(&real) {
        return;
    }
    above.push(real);
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if path.is_dir() {
            rust_files_below(&path, above, out);
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
    above.pop();
}

/// The byte offset of the first whole identifier `name` in `text`.
pub fn whole_word(text: &str, name: &str) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name)
        .find(|&(at, _)| {
            let before = text.get(..at).and_then(|b| b.chars().next_back());
            let after = text.get(at + name.len()..).and_then(|a| a.chars().next());
            !before.is_some_and(word) && !after.is_some_and(word)
        })
        .map(|(at, _)| at)
}

/// Whether `text` holds `name` as a whole identifier.
pub fn mentions(text: &str, name: &str) -> bool {
    whole_word(text, name).is_some()
}

/// The names that the definitions in `text` introduce: the word after `fn`, `struct`,
/// `enum`, `trait`, `type`, `const`, `static`, `mod`, `union` or `macro_rules!`, past
/// qualifiers such as `const fn`. Not the `u8` of a pointer type `fn(u8)`.
pub fn defined(text: &str) -> Vec<String> {
    const INTRODUCE: [&str; 10] = [
        "fn",
        "struct",
        "enum",
        "trait",
        "type",
        "const",
        "static",
        "mod",
        "union",
        "macro_rules!",
    ];
    const QUALIFIERS: [&str; 5] = ["fn", "unsafe", "async", "extern", "const"];
    let clean = code_only(text);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = Vec::new();
    for keyword in INTRODUCE {
        for (at, _) in clean.match_indices(keyword) {
            let before = clean.get(..at).and_then(|b| b.chars().next_back());
            let rest = clean.get(at + keyword.len()..).unwrap_or_default();
            let gap = rest.len() - rest.trim_start().len();
            // Not a raw pointer `*const T`.
            let pointer = clean
                .get(..at)
                .unwrap_or_default()
                .trim_end()
                .ends_with('*');
            if before.is_some_and(word) || gap == 0 || pointer {
                continue;
            }
            let name: String = rest.trim_start().chars().take_while(|&c| word(c)).collect();
            if !name.is_empty() && !QUALIFIERS.contains(&name.as_str()) && name != "mut" {
                out.push((at, name));
            }
        }
    }
    out.sort();
    out.into_iter().map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::{PackageManifest, defined, mentions};
    use crate::source::identifiers;

    #[test]
    fn names_are_whole_identifiers_outside_literals() {
        assert!(mentions("set(PROBE_AFTER)", "PROBE_AFTER"));
        assert!(!mentions("set(PROBE_AFTER_X)", "PROBE_AFTER"));
        assert_eq!(identifiers("a(\"b c\", 'd', 'e) // f"), ["a", "e"]);
        assert_eq!(
            defined(
                "pub const fn a(f: fn(u8), p: *const i8) {}\nconst B: u8 = 1;\nextern \"C\" fn c() {}\nstruct D;"
            ),
            ["a", "B", "c", "D"]
        );
    }

    #[test]
    fn manifest_parses_package_name_and_dependencies_with_toml() {
        let manifest = PackageManifest::parse(
            r#"
[package]
name = "app"
description = "mentions unrelated-crate in description"

[dependencies]
core-lib = { path = "../core" }
alias = { package = "real-dep", version = "1" }

[target.'cfg(windows)'.dependencies]
win-only = "0.1"
"#,
        );
        assert_eq!(manifest.name.as_deref(), Some("app"));
        assert!(manifest.deps.contains("core-lib"));
        assert!(manifest.deps.contains("alias"));
        assert!(manifest.deps.contains("real-dep"));
        assert!(manifest.deps.contains("win-only"));
        assert!(!manifest.deps.contains("unrelated-crate"));
    }
}
