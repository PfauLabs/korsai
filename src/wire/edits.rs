use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::StableHash;

/// Text that stands in for workspace files while a unit compiles, by path relative to the
/// workspace root. `korsai fix` tries its changes this way, so that the files themselves
/// change only once the result is known to build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EditedSources {
    texts: BTreeMap<String, String>,
}

impl EditedSources {
    #[must_use]
    pub fn new(texts: BTreeMap<String, String>) -> EditedSources {
        EditedSources { texts }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }

    #[must_use]
    pub fn get(&self, file: &str) -> Option<&str> {
        self.texts.get(file).map(String::as_str)
    }

    /// The files and their text.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.texts
            .iter()
            .map(|(file, text)| (file.as_str(), text.as_str()))
    }
}

/// The environment variable that identifies the edited text of `file` and is unset while the
/// file on disk counts. `korsai-driver` records the variable of every workspace file a unit
/// reads in the unit's dep-info, so Cargo compiles exactly the units that read an edited file
/// again, and once more when the edit is gone.
#[must_use]
pub fn edit_variable(file: &str) -> String {
    format!(
        "KORSAI_EDIT_{:016x}",
        StableHash::new().bytes(file.as_bytes()).finish()
    )
}
