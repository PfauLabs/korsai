use std::fmt;
use std::fs;
use std::io;
use std::num::{ParseIntError, TryFromIntError};
use std::path::Path;

#[derive(Debug)]
pub struct DecodeErr;

impl fmt::Display for DecodeErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("decode")
    }
}

impl std::error::Error for DecodeErr {}

impl From<TryFromIntError> for DecodeErr {
    fn from(_: TryFromIntError) -> Self {
        Self
    }
}

#[derive(Debug)]
pub enum CodecError {
    Decode(DecodeErr),
    InvalidSize(String),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(e) => write!(f, "decode: {e}"),
            Self::InvalidSize(m) => write!(f, "size: {m}"),
        }
    }
}

impl std::error::Error for CodecError {}

#[derive(Debug)]
pub enum ServiceError {
    RequirementsCheck(anyhow::Error),
    BadInput(String),
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequirementsCheck(e) => write!(f, "req: {e}"),
            Self::BadInput(m) => write!(f, "input: {m}"),
        }
    }
}

impl std::error::Error for ServiceError {}

#[derive(Debug)]
pub struct WrappedIo {
    pub inner: io::Error,
}

impl fmt::Display for WrappedIo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wrapped: {}", self.inner)
    }
}

impl std::error::Error for WrappedIo {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.inner)
    }
}

#[derive(Debug)]
pub enum TargetOnlyParse {
    Parse(ParseIntError),
    Text(String),
}

impl fmt::Display for TargetOnlyParse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(e) => write!(f, "parse: {e}"),
            Self::Text(m) => write!(f, "text: {m}"),
        }
    }
}

impl std::error::Error for TargetOnlyParse {}

#[derive(Debug)]
pub enum DynErr {
    Parse(String),
    Other(Box<dyn std::error::Error + Send + Sync>),
}

impl fmt::Display for DynErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(m) => write!(f, "parse: {m}"),
            Self::Other(e) => write!(f, "other: {e}"),
        }
    }
}

impl std::error::Error for DynErr {}

#[derive(Debug)]
pub enum RichErr {
    Check {
        msg: String,
        source: Option<anyhow::Error>,
    },
}

impl fmt::Display for RichErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Check { msg, .. } => f.write_str(msg),
        }
    }
}

impl std::error::Error for RichErr {}

// ---- positive (reported) ----

pub fn pos_io_other_bare(text: &str) -> Result<u16, io::Error> {
    text.parse::<u16>().map_err(|e| io::Error::other(e.to_string()))
}

pub fn pos_io_new_other_bare(text: &str) -> Result<u16, io::Error> {
    text.parse::<u16>()
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))
}

pub fn pos_io_other_bare_format(text: &str) -> Result<u16, io::Error> {
    text.parse::<u16>().map_err(|e| io::Error::other(format!("{e}")))
}

pub fn pos_dyn_error_catch_all(path: &Path) -> Result<String, DynErr> {
    fs::read_to_string(path).map_err(|e| DynErr::Parse(e.to_string()))
}

pub fn pos_constructed_variant_has_source(path: &Path) -> Result<String, RichErr> {
    fs::read_to_string(path).map_err(|e| RichErr::Check {
        msg: e.to_string(),
        source: None,
    })
}

// ---- negative (not reported) ----

pub fn neg_unrelated_transitive_into(n: usize) -> Result<u16, CodecError> {
    u16::try_from(n).map_err(|e| CodecError::InvalidSize(e.to_string()))
}

pub fn neg_unrelated_anyhow_variant(text: &str) -> Result<u16, ServiceError> {
    text.parse::<u16>()
        .map_err(|e| ServiceError::BadInput(e.to_string()))
}

pub fn neg_unrelated_workspace_chain_source(res: Result<u8, WrappedIo>) -> Result<u8, TargetOnlyParse> {
    res.map_err(|e| TargetOnlyParse::Text(e.to_string()))
}

pub fn neg_io_error_format_context(path: &Path) -> Result<String, io::Error> {
    fs::read_to_string(path)
        .map_err(|e| io::Error::other(format!("reading {}: {e}", path.display())))
}

pub fn neg_io_error_preserves_kind(path: &Path) -> Result<String, io::Error> {
    fs::read_to_string(path).map_err(|e| io::Error::new(e.kind(), e.to_string()))
}

pub fn neg_io_error_specific_kind(text: &str) -> Result<u16, io::Error> {
    text.parse::<u16>()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}
