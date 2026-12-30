//! What the rules find in the whole workspace, kept for the next run.
//!
//! The rules read only the facts, the settings and what `cargo metadata` says about the packages,
//! so equal input gives equal findings. Suppressions and the baseline come after it.

pub mod baseline;
pub mod suppress;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::diagnostic::Diagnostic;
use crate::facts::{Program, TARGET_DIR, file_stamp};
use crate::models::normalize_crate_name;
use crate::settings::Settings;
use crate::wire::StableHash;

#[derive(Serialize, Deserialize)]
pub struct Findings {
    pub diagnostics: Vec<Diagnostic>,
    /// Every analyzed file, with the package that it belongs to.
    pub files: BTreeMap<String, Option<String>>,
}

impl Findings {
    pub fn new(program: &Program, diagnostics: Vec<Diagnostic>) -> Self {
        let mut files = BTreeMap::new();
        for file in &program.files {
            let package = program
                .tree
                .package_of(file.module)
                .and_then(|package| program.tree.node(package))
                .map(|package| normalize_crate_name(&package.name));
            let known = files.entry(file.path.clone()).or_insert(None);
            if package.is_some() {
                *known = package;
            }
        }
        Self { diagnostics, files }
    }
}

/// The findings of the last run that covered the whole workspace.
pub struct Kept {
    path: PathBuf,
    /// The settings and the korsai that judges by them; `None` keeps nothing.
    judge: Option<StableHash>,
}

#[derive(Serialize, Deserialize)]
struct Entry<T> {
    input: u64,
    findings: T,
}

impl Kept {
    pub fn new(root: &Path, settings: &Settings) -> Self {
        let judge = std::env::current_exe()
            .ok()
            .and_then(|exe| file_stamp(&exe))
            .map(|stamp| {
                StableHash::new()
                    .field(stamp.as_bytes())
                    .field(settings.judged_by().as_bytes())
            });
        Self {
            path: root.join(TARGET_DIR).join("findings.json"),
            judge,
        }
    }

    /// The findings in facts and packages that hash to `input`.
    pub fn find(&self, input: u64) -> Option<Findings> {
        let entry: Entry<Findings> = serde_json::from_slice(&fs::read(&self.path).ok()?).ok()?;
        (entry.input == self.input(input)?).then_some(entry.findings)
    }

    pub fn keep(&self, input: u64, findings: &Findings) {
        let Some(input) = self.input(input) else {
            return;
        };
        let temporary = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        let written = serde_json::to_vec(&Entry { input, findings })
            .map_err(std::io::Error::from)
            .and_then(|bytes| fs::write(&temporary, bytes))
            .and_then(|()| fs::rename(&temporary, &self.path));
        if written.is_err() {
            // korsai-ignore[silent-error]: the next run finds them again
            let _ = fs::remove_file(&temporary);
        }
    }

    fn input(&self, input: u64) -> Option<u64> {
        Some(self.judge?.field(&input.to_le_bytes()).finish())
    }
}
