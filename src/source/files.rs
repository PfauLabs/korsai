use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::scan::{code_chars, string_literal_len};
use super::{identifiers, test_stretches};

/// `mod name;`, whose body is in a file of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleFile {
    /// Where the declaration ends in the file that has it.
    pub(super) at: usize,
    /// The inline modules around it, outermost first.
    pub(super) inside: Vec<String>,
    pub(super) name: String,
    /// `file.rs` of `#[path = "file.rs"]`.
    pub(super) path: Option<String>,
}

/// The modules that `text` declares without a body, in order.
pub(super) fn declarations(text: &str) -> Vec<ModuleFile> {
    let mut found = Vec::new();
    let mut blocks: Vec<Option<String>> = Vec::new();
    let mut from = 0;
    for (at, delimiter) in code_chars(text, 0).filter(|&(_, ch)| matches!(ch, ';' | '{' | '}')) {
        let item = text.get(from..at).unwrap_or_default();
        from = at + 1;
        let words = identifiers(item);
        let module = match words.as_slice() {
            [.., keyword, name] if keyword == "mod" => Some(name.clone()),
            _ => None,
        };
        match (delimiter, module) {
            ('{', module) => blocks.push(module),
            (';', Some(name)) => found.push(ModuleFile {
                at,
                inside: blocks.iter().flatten().cloned().collect(),
                name,
                path: item
                    .split_once("#[path")
                    .and_then(|(_, rest)| assigned(rest)),
            }),
            ('}', _) => {
                blocks.pop();
            }
            _ => {}
        }
    }
    found
}

/// `value` of ` = "value"`, which `text` starts with.
pub(super) fn assigned(text: &str) -> Option<String> {
    let value = text.trim_start().strip_prefix('=')?.trim_start();
    let quoted = value.get(..string_literal_len(value))?;
    Some(quoted.strip_prefix('"')?.strip_suffix('"')?.to_owned())
}

/// What to do about the modules that only a build for tests has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestModules {
    Follow,
    Skip,
}

struct Loaded {
    path: PathBuf,
    /// Where the files of its modules can be, the likeliest first.
    dirs: Vec<PathBuf>,
}

impl Loaded {
    /// A file that some module or crate root loads, which its name does not always tell.
    fn known(path: &Path) -> Option<Self> {
        let parent = path.parent()?.to_path_buf();
        let stem = path.file_stem()?.to_str()?;
        let dirs = if matches!(stem, "mod" | "lib" | "main") {
            vec![parent]
        } else {
            vec![parent.join(stem), parent]
        };
        Some(Self {
            path: path.to_path_buf(),
            dirs,
        })
    }

    /// The files of `modules`, but for those declared in the stretches `skipped`.
    fn children(
        &self,
        modules: &[ModuleFile],
        skipped: &[Range<usize>],
        exists: &impl Fn(&Path) -> bool,
    ) -> Vec<Self> {
        modules
            .iter()
            .filter(|module| !skipped.iter().any(|skipped| skipped.contains(&module.at)))
            .filter_map(|module| self.child(module, exists))
            .collect()
    }

    fn child(&self, module: &ModuleFile, exists: &impl Fn(&Path) -> bool) -> Option<Self> {
        let below = |dir: &Path| {
            module
                .inside
                .iter()
                .fold(dir.to_path_buf(), |at, name| at.join(name))
        };
        if let Some(path) = &module.path {
            let dir = if module.inside.is_empty() {
                self.path.parent()?.to_path_buf()
            } else {
                below(self.dirs.first()?)
            };
            let path = dir.join(path);
            let dirs = vec![path.parent()?.to_path_buf()];
            return exists(&path).then_some(Self { path, dirs });
        }
        self.dirs.iter().find_map(|dir| {
            let own = below(dir).join(&module.name);
            [own.with_extension("rs"), own.join("mod.rs")]
                .into_iter()
                .find(|path| exists(path))
                .map(|path| Self {
                    path,
                    dirs: vec![own.clone()],
                })
        })
    }
}

/// The files of `modules`, which `file` with its `text` declares, and of the modules below them, each with its
/// text. `exists` is asked for each place where one can be.
///
/// # Errors
///
/// Returns the first error of `read`.
pub fn module_files<E>(
    (file, text): (&Path, &str),
    modules: &[ModuleFile],
    tests: TestModules,
    exists: impl Fn(&Path) -> bool,
    mut read: impl FnMut(&Path) -> Result<String, E>,
) -> Result<Vec<(PathBuf, String)>, E> {
    let Some(file) = Loaded::known(file) else {
        return Ok(Vec::new());
    };
    let skipped = |text: &str| match tests {
        TestModules::Follow => Vec::new(),
        TestModules::Skip => test_stretches(text),
    };
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut open = file.children(modules, &skipped(text), &exists);
    while let Some(next) = open.pop() {
        if !seen.insert(next.path.clone()) {
            continue;
        }
        let text = read(&next.path)?;
        open.extend(next.children(&declarations(&text), &skipped(&text), &exists));
        found.push((next.path, text));
    }
    found.sort();
    Ok(found)
}
