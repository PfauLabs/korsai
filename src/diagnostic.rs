use serde::{Deserialize, Serialize};

pub use crate::rules::Lint;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Location {
    pub file: String,
    pub line: u32,
    /// 1-based character column.
    pub column: u32,
    /// Where the code the finding is about ends: its last line and the column after it.
    /// `None` for findings about a name, which the output measures from the source.
    pub end: Option<(u32, u32)>,
}

impl Location {
    /// A finding about the name at `line` and `column`; the output measures where it ends.
    #[must_use]
    pub fn at(file: String, line: u32, column: u32) -> Self {
        Self {
            file,
            line,
            column,
            end: None,
        }
    }

    /// The start of `file`, for findings about a whole file.
    #[must_use]
    pub fn file_start(file: String) -> Self {
        Self::at(file, 1, 1)
    }
}

/// A remark that is not a finding, such as an unused suppression. It never fails the run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Note {
    pub location: Location,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub lint: Lint,
    pub key: String,
    pub message: String,
    pub location: Option<Location>,
    /// The facts behind the finding.
    pub evidence: Vec<String>,
    /// The change this finding asks for, naming the code involved.
    pub fix: String,
    /// When the code is fine as it is, and how to say so.
    pub legit_if: String,
    /// The changes to the source that `korsai fix` makes for the finding; empty when the fix
    /// needs a person.
    pub edits: Vec<Edit>,
    /// Where the thing the finding is about is declared, when that is not its location: a
    /// suppression there silences the finding too.
    pub declarations: Vec<Location>,
}

/// A change to one file that `korsai fix` makes. Points are 1-based lines and columns
/// counted in characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Edit {
    pub file: String,
    pub start: (u32, u32),
    /// The point after the code the edit takes.
    pub end: (u32, u32),
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Change {
    /// The code, which reads `from`, becomes `to`.
    Replace { from: String, to: String },
    /// A definition goes, with its doc comment, attributes and the line breaks after it.
    Delete,
    /// The identifier `from`, the first one from `start` to the end of its line, becomes
    /// `to`: a call or path whose span starts before the name.
    Rename { from: String, to: String },
    /// The name from `start` to `end` leaves its `pub use`: the statement goes, or the name
    /// leaves its `{ .. }` group. A lone path that the module itself names stays as a private
    /// `use`.
    DeleteUse,
}

#[derive(Debug)]
pub enum Error {
    Cli(String),
    Config(String),
    Io {
        context: String,
        source: std::io::Error,
    },
    Toml {
        source_name: String,
        source: toml::de::Error,
    },
    Json {
        context: String,
        source: serde_json::Error,
    },
    Cargo(String),
    Toolchain(String),
    Fix(String),
    Baseline(String),
    Git(String),
}

impl Error {
    #[must_use]
    pub fn cli(message: impl Into<String>) -> Self {
        Self::Cli(message.into())
    }

    #[must_use]
    pub fn config(message: impl Into<String>) -> Self {
        Self::Config(message.into())
    }

    #[must_use]
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    #[must_use]
    pub fn toml(source_name: impl Into<String>, source: toml::de::Error) -> Self {
        Self::Toml {
            source_name: source_name.into(),
            source,
        }
    }

    #[must_use]
    pub fn json(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self::Json {
            context: context.into(),
            source,
        }
    }

    #[must_use]
    pub fn cargo(message: impl Into<String>) -> Self {
        Self::Cargo(message.into())
    }

    #[must_use]
    pub fn toolchain(message: impl Into<String>) -> Self {
        Self::Toolchain(message.into())
    }

    #[must_use]
    pub fn fix(message: impl Into<String>) -> Self {
        Self::Fix(message.into())
    }

    #[must_use]
    pub fn baseline(message: impl Into<String>) -> Self {
        Self::Baseline(message.into())
    }

    #[must_use]
    pub fn git(message: impl Into<String>) -> Self {
        Self::Git(message.into())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cli(message)
            | Self::Config(message)
            | Self::Cargo(message)
            | Self::Toolchain(message)
            | Self::Fix(message)
            | Self::Baseline(message)
            | Self::Git(message) => f.write_str(message),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Toml {
                source_name,
                source,
            } => {
                // `toml` ends its messages with a line break.
                write!(f, "{source_name}: {}", source.to_string().trim_end())
            }
            Self::Json { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Toml { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::Cli(_)
            | Self::Config(_)
            | Self::Cargo(_)
            | Self::Toolchain(_)
            | Self::Fix(_)
            | Self::Baseline(_)
            | Self::Git(_) => None,
        }
    }
}
