//! The code that runs off the async executor because a function of the workspace moves it there.

use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use crate::wire::{CanonicalKey, CrateFacts, RawHandedCode, RawOffloadParam};

type Place = (u32, u32);

/// The stretches of each file that are handed to a function which offloads them.
#[derive(Default)]
pub(super) struct OffloadedCode<'a> {
    /// By the root of the crate and the file: two crates can include one file and give it
    /// different functions to call.
    by_file: FxHashMap<(&'a str, &'a str), Vec<&'a RawHandedCode>>,
}

impl<'a> OffloadedCode<'a> {
    pub(super) fn of(crates: &'a [CrateFacts]) -> Self {
        let production = || crates.iter().filter(|krate| krate.is_production_unit());
        let params: Vec<&RawOffloadParam> = production()
            .flat_map(|krate| &krate.offload_params)
            .collect();
        let offloading = offloading(&params);
        let mut by_file: FxHashMap<(&str, &str), Vec<&RawHandedCode>> = FxHashMap::default();
        let handed = production().flat_map(|krate| {
            let root = krate.target_src.as_str();
            krate.handed_code.iter().map(move |code| (root, code))
        });
        for (root, code) in handed {
            if offloading.contains(&(&code.callee, code.index)) {
                by_file.entry((root, &code.file)).or_default().push(code);
            }
        }
        Self { by_file }
    }

    pub(super) fn holds(&self, krate: &CrateFacts, file: &str, line: u32, column: u32) -> bool {
        self.by_file
            .get(&(krate.target_src.as_str(), file))
            .is_some_and(|stretches| {
                stretches.iter().any(|code| {
                    let within =
                        |&(start, end): &(Place, Place)| (start..end).contains(&(line, column));
                    within(&(code.start, code.end)) && !code.items.iter().any(within)
                })
            })
    }
}

/// The parameters whose work ends up in a known offload, from those that go straight to one up
/// to those that only reach them through others. A cycle that never gets there is not among them.
fn offloading<'a>(params: &[&'a RawOffloadParam]) -> BTreeSet<(&'a CanonicalKey, u32)> {
    let mut found = BTreeSet::new();
    loop {
        let before = found.len();
        for param in params {
            if param
                .to
                .iter()
                .all(|(function, index)| found.contains(&(function, *index)))
            {
                found.insert((&param.function, param.index));
            }
        }
        if found.len() == before {
            return found;
        }
    }
}
