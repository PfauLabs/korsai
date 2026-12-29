use std::fs;
use std::path::{Path, PathBuf};

use super::ModuleFile;
use crate::wire::canonicalize;

/// The Rust files below `dir`, but not in `target` or hidden directories.
pub(crate) fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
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

/// The files of `module`, which `file` declares, with its submodules.
#[must_use]
pub fn module_files(file: &Path, module: &ModuleFile) -> Vec<PathBuf> {
    let Some(dir) = file.parent() else {
        return Vec::new();
    };
    let name = match module {
        ModuleFile::Named(name) => name,
        ModuleFile::At(path) => {
            let path = dir.join(path);
            return if path.is_file() {
                vec![path]
            } else {
                Vec::new()
            };
        }
    };
    let stem = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let dir = if matches!(stem, "mod" | "lib" | "main") {
        dir.to_path_buf()
    } else {
        dir.join(stem)
    };
    let mut files = vec![dir.join(format!("{name}.rs"))];
    rust_files(&dir.join(name), &mut files);
    files.retain(|path| path.is_file());
    files
}
