//! The text of each file as rustc read it. A file can be replaced while the compiler runs, so what
//! is on disk after that says nothing about the result.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rustc_middle::ty::TyCtxt;
use rustc_span::source_map::FileLoader;

use korsai::units;

use super::EditedFiles;

/// Gives rustc the edited files and keeps a hash of all that rustc read.
#[derive(Clone, Default)]
pub struct FileReads {
    edits: EditedFiles,
    /// `None` when two reads of a file gave two texts.
    hashes: Arc<Mutex<BTreeMap<PathBuf, Option<u64>>>>,
}

impl FileReads {
    pub fn new(edits: EditedFiles) -> Self {
        Self {
            edits,
            ..Self::default()
        }
    }

    /// The hash of each file in the source map, by its name in the dep-info: the modules and what
    /// `include!`, `include_str!` and `include_bytes!` name. `None` for one that cannot be told.
    pub fn hashes(&self, tcx: TyCtxt<'_>) -> BTreeMap<PathBuf, Option<u64>> {
        let hashes = self.hashes.lock().unwrap_or_else(PoisonError::into_inner);
        tcx.sess
            .source_map()
            .files()
            .iter()
            .filter(|file| file.is_real_file() && !file.is_imported())
            .map(|file| PathBuf::from(file.name.prefer_local_unconditionally().to_string()))
            .map(|path| {
                let hash = hashes.get(&path).copied().flatten();
                (path, hash)
            })
            .collect()
    }

    fn note(&self, path: &Path, bytes: &[u8]) {
        let hash = Some(units::hash_text(bytes));
        self.hashes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(path.to_owned())
            .and_modify(|seen| {
                if *seen != hash {
                    *seen = None;
                }
            })
            .or_insert(hash);
    }
}

impl FileLoader for FileReads {
    fn file_exists(&self, path: &Path) -> bool {
        self.edits.file_exists(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let text = self.edits.read_file(path)?;
        self.note(path, text.as_bytes());
        Ok(text)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let bytes = self.edits.read_binary_file(path)?;
        self.note(path, &bytes);
        Ok(bytes)
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        self.edits.current_directory()
    }
}
