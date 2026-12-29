//! The code that runs off the async executor because a function of the workspace moves it there.

use std::collections::BTreeSet;

use rustc_hash::FxHashMap;

use crate::wire::{CanonicalKey, CrateFacts, RawOffloadParam};

type Place = (u32, u32);

/// The stretches of each file that are handed to a function which offloads them.
#[derive(Default)]
pub(super) struct OffloadedCode<'a> {
    by_file: FxHashMap<&'a str, Vec<(Place, Place)>>,
}

impl<'a> OffloadedCode<'a> {
    pub(super) fn of(crates: &'a [CrateFacts]) -> Self {
        let production = || crates.iter().filter(|krate| krate.is_production_unit());
        let params: Vec<&RawOffloadParam> = production()
            .flat_map(|krate| &krate.offload_params)
            .collect();
        let offloading = offloading(&params);
        let mut by_file: FxHashMap<&str, Vec<(Place, Place)>> = FxHashMap::default();
        for code in production().flat_map(|krate| &krate.handed_code) {
            if offloading.contains(&(&code.callee, code.index)) {
                by_file
                    .entry(&code.file)
                    .or_default()
                    .push((code.start, code.end));
            }
        }
        Self { by_file }
    }

    pub(super) fn holds(&self, file: &str, line: u32, column: u32) -> bool {
        self.by_file.get(file).is_some_and(|stretches| {
            stretches
                .iter()
                .any(|&(start, end)| (start..end).contains(&(line, column)))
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
