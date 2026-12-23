//! Cargo projects of the same repository that are not part of the checked workspace but build
//! some of its packages by path: a tool with its own workspace, a fuzz target, an example.
//! korsai does not compile them, so it cannot see what they use.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::wire::canonicalize;

#[derive(Debug, Default)]
pub(super) struct Neighbours {
    /// The directories of the workspace packages they name in a `path`.
    pub(super) used: BTreeSet<PathBuf>,
    /// Their own directories, also of those that reach the workspace through another one.
    pub(super) projects: BTreeSet<PathBuf>,
}

/// Looks through every `Cargo.toml` of the repository. One that cannot be read or parsed is
/// skipped: Cargo could not build that project either.
pub(super) fn find(workspace_root: &Path, members: &BTreeSet<PathBuf>) -> Neighbours {
    let mut projects: BTreeMap<PathBuf, Manifest> = BTreeMap::new();
    for path in manifests(workspace_root) {
        let Some(dir) = path.parent().and_then(|dir| canonicalize(dir).ok()) else {
            continue;
        };
        if dir == workspace_root || members.contains(&dir) {
            continue;
        }
        if let Some(manifest) = Manifest::read(&path, &dir) {
            projects.insert(dir, manifest);
        }
    }

    let used = projects
        .values()
        .flat_map(|manifest| manifest.paths.intersection(members).cloned())
        .collect();
    let mut found = Neighbours {
        used,
        projects: BTreeSet::new(),
    };
    loop {
        let reaching: Vec<PathBuf> = projects
            .iter()
            .filter(|(dir, manifest)| {
                !found.projects.contains(*dir)
                    && (manifest
                        .paths
                        .iter()
                        .any(|path| members.contains(path) || found.projects.contains(path))
                        || (manifest.inherits
                            && workspace_of(dir, &projects)
                                .is_some_and(|root| found.projects.contains(root))))
            })
            .map(|(dir, _)| dir.clone())
            .collect();
        if reaching.is_empty() {
            return found;
        }
        found.projects.extend(reaching);
    }
}

/// The nearest directory above `dir` whose manifest declares a workspace.
fn workspace_of<'a>(dir: &Path, projects: &'a BTreeMap<PathBuf, Manifest>) -> Option<&'a Path> {
    dir.ancestors().skip(1).find_map(|above| {
        let (root, manifest) = projects.get_key_value(above)?;
        manifest.is_workspace.then_some(root.as_path())
    })
}

struct Manifest {
    /// Every existing `path` in it. Cargo has many tables for dependencies (`target.*`,
    /// `workspace.dependencies`, `patch.*`); the `path` of a target names a file, which is
    /// never the directory of a package.
    paths: BTreeSet<PathBuf>,
    is_workspace: bool,
    /// Whether it takes something, maybe a dependency, from its workspace.
    inherits: bool,
}

impl Manifest {
    fn read(path: &Path, dir: &Path) -> Option<Self> {
        let mut table: toml::Table = toml::from_str(&fs::read_to_string(path).ok()?).ok()?;
        // Settings of other tools, where a `path` can mean anything.
        for owner in ["package", "workspace"] {
            if let Some(toml::Value::Table(owner)) = table.get_mut(owner) {
                owner.remove("metadata");
            }
        }
        let mut manifest = Self {
            paths: BTreeSet::new(),
            is_workspace: table.contains_key("workspace"),
            inherits: false,
        };
        manifest.collect(&table, dir);
        Some(manifest)
    }

    fn collect(&mut self, table: &toml::Table, dir: &Path) {
        for (key, value) in table {
            match value {
                toml::Value::String(path) if key == "path" => {
                    self.paths.extend(canonicalize(&dir.join(path)).ok());
                }
                toml::Value::Boolean(true) if key == "workspace" => self.inherits = true,
                toml::Value::Table(inner) => self.collect(inner, dir),
                _ => {}
            }
        }
    }
}

/// The `Cargo.toml` files of the repository, as git lists them: tracked and new ones, but not
/// ignored ones. Without git, or when it ignores the workspace, those under `workspace_root`.
fn manifests(workspace_root: &Path) -> Vec<PathBuf> {
    let listed = Command::new("git")
        .arg("-C")
        .arg(workspace_root)
        .args(["ls-files", "-z", "--cached", "--others"])
        .args(["--exclude-standard", "--"])
        .args([":(top)Cargo.toml", ":(top)*/Cargo.toml"])
        .output();
    if let Ok(output) = listed
        && output.status.success()
    {
        let files: Vec<PathBuf> = String::from_utf8_lossy(&output.stdout)
            .split_terminator('\0')
            .map(|file| workspace_root.join(file))
            .collect();
        if files.contains(&workspace_root.join("Cargo.toml")) {
            return files;
        }
    }
    let mut files = Vec::new();
    walk(workspace_root, &mut files);
    files
}

/// Collects the manifests under `dir`, outside build output, hidden directories and symlinks.
fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    // What cannot be listed cannot be built by a neighbour either.
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "Cargo.toml" {
            files.push(entry.path());
        } else if name != "target"
            && !name.to_string_lossy().starts_with('.')
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            walk(&entry.path(), files);
        }
    }
}
