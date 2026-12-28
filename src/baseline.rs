//! Baselines: a file of finding fingerprints that later runs hide, so a team
//! can adopt korsai on existing code and fail only on new findings.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::diagnostic::{Diagnostic, Error};
use crate::wire::StableHash;

const VERSION: u32 = 1;

/// A stable identity for a finding: a 64-bit hash of its rule and key, which name
/// the code involved and carry no line numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint(u64);

impl Fingerprint {
    fn from_hex(text: &str) -> Result<Self, &'static str> {
        if text.len() != 16 {
            return Err("expected a 16-digit hexadecimal fingerprint");
        }
        u64::from_str_radix(text, 16)
            .map(Self)
            .map_err(|_| "expected a 16-digit hexadecimal fingerprint")
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_hex(&raw).map_err(de::Error::custom)
    }
}

/// Computes the stable fingerprint for `diagnostic`.
#[must_use]
pub fn fingerprint(diagnostic: &Diagnostic) -> Fingerprint {
    let hash = StableHash::new()
        .bytes(diagnostic.lint.name().as_bytes())
        .bytes(&[0])
        .bytes(diagnostic.key.as_bytes());
    Fingerprint(hash.finish())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    findings: BTreeSet<Entry>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Entry {
    rule: String,
    key: String,
    fingerprint: Fingerprint,
}

/// Records the fingerprints of `diagnostics` in `path`, sorted by rule and key.
///
/// # Errors
///
/// Returns an error when the baseline cannot be encoded or written.
pub fn write(path: &Path, diagnostics: &[Diagnostic]) -> Result<(), Error> {
    let file = File {
        version: VERSION,
        findings: diagnostics
            .iter()
            .map(|diagnostic| Entry {
                rule: diagnostic.lint.name().to_owned(),
                key: diagnostic.key.clone(),
                fingerprint: fingerprint(diagnostic),
            })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&file)
        .map_err(|error| Error::json("cannot encode baseline", error))?;
    text.push('\n');
    fs::write(path, text)
        .map_err(|error| Error::io(format!("cannot write baseline {}", path.display()), error))
}

/// Removes the findings whose fingerprints are `known` from `diagnostics` and counts them.
pub fn hide(diagnostics: &mut Vec<Diagnostic>, known: &BTreeSet<Fingerprint>) -> usize {
    let before = diagnostics.len();
    diagnostics.retain(|diagnostic| !known.contains(&fingerprint(diagnostic)));
    before - diagnostics.len()
}

/// Reads the fingerprints recorded in `path`.
///
/// # Errors
///
/// Returns an error when the file cannot be read or is not a korsai baseline.
pub fn read(path: &Path) -> Result<BTreeSet<Fingerprint>, Error> {
    let text = fs::read_to_string(path)
        .map_err(|error| Error::io(format!("cannot read baseline {}", path.display()), error))?;
    let file: File = serde_json::from_str(&text).map_err(|error| {
        Error::json(
            format!("{} is not a korsai baseline", path.display()),
            error,
        )
    })?;
    if file.version != VERSION {
        return Err(Error::baseline(format!(
            "{} has baseline version {}, this korsai reads version {VERSION}",
            path.display(),
            file.version
        )));
    }
    Ok(file
        .findings
        .into_iter()
        .map(|entry| entry.fingerprint)
        .collect())
}
