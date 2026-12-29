use std::path::{Path, PathBuf};
use std::{fs, io};

/// `fs::canonicalize` in the form rustc and Cargo print paths: on Windows without the
/// `\\?\` prefix, so that the plan, the driver and Cargo's messages name a file alike.
///
/// # Errors
///
/// Fails like `fs::canonicalize` when the path does not exist.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    if cfg!(windows)
        && let Some(plain) = path.to_str().and_then(without_verbatim_prefix)
    {
        return Ok(PathBuf::from(plain));
    }
    Ok(path)
}

/// `\\?\C:\dir` as `C:\dir` and `\\?\UNC\server\share` as `\\server\share`; other
/// verbatim paths (device paths) have no plain form.
fn without_verbatim_prefix(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{share}"));
    }
    let mut chars = rest.chars();
    let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':');
    drive.then(|| rest.to_owned())
}

/// The facts file of one Cargo unit, which sits next to the unit's metadata in its output
/// directory: `libapp-1a2b3c4d5e6f7a8b.rmeta` gets `libapp-1a2b3c4d5e6f7a8b.korsai.json`. The
/// driver reads `extra_filename` (without its leading `-`, empty when absent) from rustc's
/// `-C extra-filename`; `korsai` reads it back from the unit's artifact path. The name holds
/// no part of the workspace path, so a unit has the same facts in every checkout.
#[must_use]
pub fn facts_file_name(crate_name: &str, extra_filename: &str) -> String {
    if extra_filename.is_empty() {
        format!("lib{crate_name}.korsai.json")
    } else {
        format!("lib{crate_name}-{extra_filename}.korsai.json")
    }
}

/// Where `korsai-driver` keeps the outputs of a unit for the next run, under the directory that
/// `KORSAI_UNITS` names. `korsai` removes it to have the unit compiled for certain.
#[must_use]
pub fn unit_dir(units: &Path, facts_file_name: &str) -> PathBuf {
    units.join(
        facts_file_name
            .strip_suffix(".korsai.json")
            .unwrap_or(facts_file_name),
    )
}

/// 64-bit FNV-1a. Unlike `DefaultHasher`, whose algorithm may change between Rust releases, it
/// gives the same value on every platform, build and run, so it can name files that `korsai`
/// and `korsai-driver` both compute, and values Cargo records between runs.
#[derive(Debug, Clone, Copy)]
#[must_use]
pub struct StableHash(u64);

impl StableHash {
    pub const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Adds `bytes` as they are.
    pub fn bytes(self, bytes: &[u8]) -> Self {
        let mut hash = self.0;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        Self(hash)
    }

    /// Adds `bytes` after their length, so that consecutive fields cannot run into each other.
    pub fn field(self, bytes: &[u8]) -> Self {
        let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        self.bytes(&length.to_le_bytes()).bytes(bytes)
    }

    #[must_use]
    pub const fn finish(self) -> u64 {
        self.0
    }
}

impl Default for StableHash {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::without_verbatim_prefix;

    #[test]
    fn verbatim_prefixes_come_off_drive_and_share_paths_only() {
        assert_eq!(
            without_verbatim_prefix(r"\\?\C:\work\src\lib.rs").as_deref(),
            Some(r"C:\work\src\lib.rs")
        );
        assert_eq!(
            without_verbatim_prefix(r"\\?\UNC\server\share\src").as_deref(),
            Some(r"\\server\share\src")
        );
        assert_eq!(without_verbatim_prefix(r"\\?\Volume{1234}\src"), None);
        assert_eq!(without_verbatim_prefix(r"C:\work"), None);
        assert_eq!(without_verbatim_prefix("/home/work"), None);
    }
}
