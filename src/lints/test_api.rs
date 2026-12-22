use std::collections::HashMap;

use super::report::{clickable, handwritten, item_display, item_location, legit};
use super::{Diagnostic, Lint, Location};
use crate::facts::{Gate, ItemFlags, ItemId, ItemKind, Program, Visibility};

/// Library items that exist only for tests: gated by a feature that only dev-dependencies
/// switch on, or `#[cfg(test)]` items that tests of other modules reach into. A `#[cfg(test)]`
/// item that is not reachable from outside the crate is white-box access, not API.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    let reached = reached_from_other_modules(program);
    let finding = |id: ItemId| -> Option<Finding<'_>> {
        let item = program.item(id)?;
        if item.visibility == Visibility::Private
            || item
                .flags
                .intersects(ItemFlags::TRAIT_IMPL | ItemFlags::FROM_MACRO)
            || item.kind == ItemKind::Impl
            || item
                .file
                .and_then(|file| program.file(file))
                .is_none_or(|file| file.generated)
            || program
                .tree
                .package_of(item.owner)
                .is_none_or(|pkg| program.dev_only_packages.contains(&pkg))
        {
            return None;
        }
        if item.gate == Gate::Production && handwritten(program, item) {
            return program.dev_only_gate(id).map(Finding::Feature);
        }
        if item.gate == Gate::TestItem && item.flags.contains(ItemFlags::EXPORTED) {
            return reached.get(&id).map(Finding::CfgTest);
        }
        None
    };
    let mut diagnostics = Vec::new();
    for (id, item) in program.iter_items() {
        let Some(found) = finding(id) else {
            continue;
        };
        if item.parent.and_then(finding).is_some() {
            continue;
        }
        diagnostics.extend(diagnostic(program, id, &found));
    }
    diagnostics
}

enum Finding<'a> {
    Feature(&'a str),
    CfgTest(&'a Location),
}

/// The first reference to each `#[cfg(test)]` item from outside the module that defines it.
fn reached_from_other_modules(program: &Program) -> HashMap<ItemId, Location> {
    let mut reached = HashMap::new();
    for reference in &program.references {
        let Some(item) = program.item(reference.item) else {
            continue;
        };
        if item.gate != Gate::TestItem || program.tree.is_within(reference.from, item.owner) {
            continue;
        }
        let Some(file) = program.file(reference.file) else {
            continue;
        };
        reached
            .entry(reference.item)
            .or_insert_with(|| Location::at(file.path.clone(), reference.line, reference.column));
    }
    reached
}

fn diagnostic(program: &Program, id: ItemId, found: &Finding<'_>) -> Option<Diagnostic> {
    let item = program.item(id)?;
    let path = item_display(program, id)?;
    let name = &item.name;
    let package = program
        .tree
        .package_of(item.owner)
        .and_then(|pkg| program.tree.node(pkg))
        .map_or_else(String::new, |node| node.name.clone());
    let (message, evidence, fix, legit_if) = match found {
        Finding::Feature(feature) => (
            format!(
                "`{path}` exists only for tests: its feature `{feature}` is switched on only by dev-dependencies"
            ),
            vec![
                format!("`{name}` compiles only with the feature `{feature}` of `{package}`"),
                format!(
                    "only `[dev-dependencies]` entries switch `{feature}` on; no production build has it"
                ),
            ],
            format!(
                "test through the production API of `{package}` and delete `{name}`, or move it into a crate that only `[dev-dependencies]` name"
            ),
            format!(
                "`{feature}` is part of the API of `{package}` for the tests of crates outside this workspace"
            ),
        ),
        Finding::CfgTest(first) => (
            format!("`{path}` is a `#[cfg(test)]` item that tests of other modules use"),
            vec![
                format!("`{name}` compiles only under `#[cfg(test)]`, but it is not private"),
                format!("used outside its module at {}", clickable(first)),
            ],
            format!(
                "make `{name}` private to the tests of its module, or move it into a `#[cfg(test)]` module that holds the shared fixtures of `{package}`"
            ),
            format!("`{name}` is a fixture that the tests of several modules share on purpose"),
        ),
    };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::TestOnlyApi,
        key: path,
        message,
        location: item_location(program, id),
        evidence,
        fix,
        legit_if: legit(Lint::TestOnlyApi, &legit_if),
    })
}
