//! Edited source text that `korsai fix` has the compiler read instead of the files on disk.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustc_span::source_map::{FileLoader, RealFileLoader};

use korsai::wire::EditedSources;

/// The edited files by canonical path; none unless `KORSAI_EDITS` names a file of edits.
#[derive(Clone, Default)]
pub struct EditedFiles(Arc<HashMap<PathBuf, String>>);

impl EditedFiles {
    pub fn new(root: &Path, edits: &EditedSources) -> EditedFiles {
        let files = edits
            .iter()
            .map(|(file, text)| (root.join(file), text.to_owned()))
            .collect();
        EditedFiles(Arc::new(files))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The edited text of the file at `path`.
    pub fn text(&self, path: &Path) -> Option<&str> {
        if self.is_empty() {
            return None;
        }
        let path = korsai::wire::canonicalize(path).ok()?;
        self.0.get(&path).map(String::as_str)
    }
}

impl FileLoader for EditedFiles {
    fn file_exists(&self, path: &Path) -> bool {
        RealFileLoader.file_exists(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        match self.text(path) {
            Some(text) => Ok(text.to_owned()),
            None => RealFileLoader.read_file(path),
        }
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        match self.text(path) {
            Some(text) => Ok(text.as_bytes().into()),
            None => RealFileLoader.read_binary_file(path),
        }
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        RealFileLoader.current_directory()
    }
}
