//! What rustc and the driver read. A file can be replaced while they run, so what is on disk after
//! that says nothing about the result.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rustc_middle::ty::TyCtxt;
use rustc_span::source_map::FileLoader;

use korsai::units::{Read, hash_text};

use super::EditedFiles;

/// Gives rustc and the driver the edited files, and keeps what each file was when they asked.
#[derive(Clone, Default)]
pub struct FileReads {
    edits: EditedFiles,
    seen: Arc<Mutex<BTreeMap<PathBuf, Read>>>,
    real: Arc<Mutex<BTreeMap<PathBuf, Option<PathBuf>>>>,
}

impl FileReads {
    pub fn new(edits: EditedFiles) -> Self {
        Self {
            edits,
            ..Self::default()
        }
    }

    /// What was read for the unit, with each file of the source map: the modules and what
    /// `include!`, `include_str!` and `include_bytes!` name.
    pub fn of_unit(&self, tcx: TyCtxt<'_>) -> BTreeMap<PathBuf, Read> {
        let mut reads = self
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for file in tcx.sess.source_map().files().iter() {
            if file.is_real_file() && !file.is_imported() {
                let name = file.name.prefer_local_unconditionally().to_string();
                reads.entry(PathBuf::from(name)).or_insert(Read::Unknown);
            }
        }
        reads
    }

    /// The canonical path of the file at `path`, which the facts name it by.
    pub fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        let real = korsai::wire::canonicalize(path).ok();
        let before = self
            .real
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_owned(), real.clone());
        if before.is_some_and(|before| before != real) {
            self.note(path, Read::Unknown);
        }
        real
    }

    /// Notes that no record can tell what the file at `path` was.
    pub fn distrust(&self, path: &Path) {
        self.note(path, Read::Unknown);
    }

    /// The path that [`Self::canonicalize`] gave for each file.
    pub fn real_paths(&self) -> BTreeMap<PathBuf, Option<PathBuf>> {
        self.real
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn note_failure(&self, path: &Path, error: &io::Error) {
        let is_missing = error.kind() == io::ErrorKind::NotFound;
        self.note(
            path,
            if is_missing {
                Read::Missing
            } else {
                Read::Unknown
            },
        );
    }

    fn note(&self, path: &Path, read: Read) {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(path.to_owned())
            .and_modify(|seen| {
                if *seen != read {
                    *seen = Read::Unknown;
                }
            })
            .or_insert(read);
    }
}

impl FileLoader for FileReads {
    fn file_exists(&self, path: &Path) -> bool {
        let exists = self.edits.file_exists(path);
        if !exists {
            self.note(path, Read::Missing);
        }
        exists
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let text = self
            .edits
            .read_file(path)
            .inspect_err(|error| self.note_failure(path, error))?;
        self.note(path, Read::Text(hash_text(text.as_bytes())));
        Ok(text)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let bytes = self
            .edits
            .read_binary_file(path)
            .inspect_err(|error| self.note_failure(path, error))?;
        self.note(path, Read::Text(hash_text(&bytes)));
        Ok(bytes)
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        self.edits.current_directory()
    }
}
