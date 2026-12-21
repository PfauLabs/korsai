//! Error conversions that keep or drop the `source()` chain.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use anyhow::{Context, anyhow};

pub mod boundary;

/// A typed error with variants that can hold a source.
#[derive(Debug)]
pub enum AppError {
    Io(io::Error),
    Parse(String),
    Config { message: String },
    NotFound,
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Io(e) => write!(f, "io: {e}"),
            AppError::Parse(m) => write!(f, "parse: {m}"),
            AppError::Config { message } => write!(f, "config: {message}"),
            AppError::NotFound => f.write_str("not found"),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AppError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl AppError {
    pub fn config(message: impl Into<String>) -> Self {
        AppError::Config { message: message.into() }
    }
}

/// An error type that only ever holds text: nothing to keep.
#[derive(Debug)]
pub struct TextError(pub String);

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TextError {}

// ---- reported ----

pub fn read_to_string_lossy(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path).map_err(|e| AppError::Parse(e.to_string()))
}

pub fn read_with_format(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path).map_err(|e| AppError::config(format!("cannot read {}: {e}", path.display())))
}

pub fn read_anyhow(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).map_err(|e| anyhow!("failed to read config: {e}"))
}

pub fn read_anyhow_msg(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).map_err(|e| anyhow::Error::msg(e.to_string()))
}

pub fn parse_port(text: &str) -> Result<u16, io::Error> {
    text.parse::<u16>().map_err(|e| io::Error::other(e.to_string()))
}

pub fn boxed(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    fs::read_to_string(path).map_err(|e| format!("read failed: {e}").into())
}

pub fn struct_field(path: &Path) -> Result<Vec<u8>, AppError> {
    fs::read(path).map_err(|err| AppError::Config {
        message: format!("{err:?}"),
    })
}

/// Generic over an error type.
pub fn generic<E: std::error::Error + Send + Sync + 'static>(value: Result<u8, E>) -> anyhow::Result<u8> {
    value.map_err(|e| anyhow!("generic failure: {e}"))
}

// ---- not reported ----

/// Keeps the kind and attaches path context (`io::Error` has no `.context`).
pub fn kind_and_text(path: &Path) -> Result<String, io::Error> {
    fs::read_to_string(path).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// The error is kept as the source.
pub fn keeps_variant(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path).map_err(AppError::Io)
}

pub fn keeps_in_closure(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path).map_err(|e| AppError::Io(e))
}

pub fn keeps_anyhow(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

pub fn keeps_anyhow_macro(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).map_err(|e| anyhow!(e))
}

pub fn keeps_io_other(text: &str) -> Result<u16, io::Error> {
    text.parse::<u16>().map_err(io::Error::other)
}

/// Generic, but not `Send + Sync`: `anyhow` could not hold it.
pub fn generic_unsendable<E: std::error::Error>(value: Result<u8, E>) -> anyhow::Result<u8> {
    value.map_err(|e| anyhow!("generic failure: {e}"))
}

/// Target is a `String`: nothing could hold a source.
pub fn to_string_target(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| e.to_string())
}

/// Target only holds text.
pub fn text_target(path: &Path) -> Result<String, TextError> {
    fs::read_to_string(path).map_err(|e| TextError(e.to_string()))
}

/// The source is not a `std::error::Error`.
pub fn string_source(value: Result<u8, String>) -> Result<u8, AppError> {
    value.map_err(|e| AppError::Parse(e.to_string()))
}

pub fn unit_source(value: Result<u8, ()>) -> Result<u8, AppError> {
    value.map_err(|()| AppError::Parse("bad".to_owned()))
}

#[derive(Debug)]
pub struct PackError;

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("pack")
    }
}

impl std::error::Error for PackError {}

/// Holds an error, but not one that the text-receiving variant or any sibling accepts.
#[derive(Debug)]
pub enum LoadError {
    Pack(PackError),
    Syntax { message: String },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("load")
    }
}

impl std::error::Error for LoadError {}

/// The only variant that holds an error takes another error type: no source to keep.
pub fn unrelated_sibling(bytes: &[u8]) -> Result<&str, LoadError> {
    std::str::from_utf8(bytes).map_err(|e| LoadError::Syntax { message: e.to_string() })
}

/// A comment says why only the text survives.
pub fn explained(path: &Path) -> Result<String, AppError> {
    // The message is shown to the user as is; the io::Error is intentionally dropped.
    fs::read_to_string(path).map_err(|e| AppError::Parse(e.to_string()))
}

/// The error is inspected, not stringified: a variant chosen by kind.
pub fn by_kind(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => AppError::NotFound,
        _ => AppError::Io(e),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_test() {
        let result: Result<String, AppError> =
            fs::read_to_string("/nonexistent").map_err(|e| AppError::Parse(e.to_string()));
        assert!(result.is_err());
    }
}
