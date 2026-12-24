//! Functions with the same code, whatever their locals are called.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use super::tree::Tree;
use crate::facts::{CodeBase, ItemId};
use crate::wire::{CodeFlags, CodeKind, StableHash};

/// Two functions with fewer nodes that state a value, such as `true` and `true`, may agree by
/// chance: calls of them are not the same.
const MIN_STATED: usize = 8;

/// The classes of functions with one signature and one body. A call of a function counts as a
/// call of its class, so copies that call each other's copies are found too; `trees` reads
/// such calls alike from then on. `may_differ` tells the functions that a call by their name does
/// not surely run.
pub fn classes(
    base: &CodeBase,
    trees: &mut [Tree<'_>],
    may_differ: impl Fn(ItemId) -> bool,
) -> Vec<Vec<ItemId>> {
    const ROUNDS: usize = 6;
    let mut classes = Vec::new();
    for _ in 0..ROUNDS {
        let found = alike(trees);
        let mut stands_for = FxHashMap::default();
        for class in &found {
            let sure: Vec<&Tree<'_>> = class
                .iter()
                .copied()
                .filter(|tree| {
                    let states_a_value = tree.all().len() < MIN_STATED
                        && (tree.has_setting() || !tree.has(tree.body(), CodeKind::Call));
                    !states_a_value && !may_differ(tree.item)
                })
                .collect();
            same_calls(base, &sure, &mut stands_for);
        }
        let found: Vec<Vec<ItemId>> = found
            .iter()
            .map(|class| class.iter().map(|tree| tree.item).collect())
            .collect();
        if found == classes {
            break;
        }
        classes = found;
        for tree in &mut *trees {
            tree.rename_calls(&stands_for);
        }
    }
    classes.sort();
    classes
}

fn alike<'t, 'a>(trees: &'t [Tree<'a>]) -> Vec<Vec<&'t Tree<'a>>> {
    let mut by_code: BTreeMap<u64, Vec<&Tree<'_>>> = BTreeMap::new();
    for tree in trees {
        by_code.entry(fingerprint(tree)).or_default().push(tree);
    }
    by_code
        .into_values()
        .map(without_variants)
        .filter(|class| class.len() > 1)
        .collect()
}

/// The class without the functions that a `cfg` may put in the place of the others.
fn without_variants<'t, 'a>(class: Vec<&'t Tree<'a>>) -> Vec<&'t Tree<'a>> {
    let widest = class.iter().copied().max_by_key(|tree| {
        let with = class.iter().filter(|other| tree.is_there_with(other));
        (with.count(), Reverse(*tree))
    });
    class
        .into_iter()
        .filter(|other| widest.is_some_and(|widest| widest.is_there_with(other)))
        .collect()
}

/// Adds the labels of calls of, and paths to, the members of a class as those of its first.
fn same_calls(base: &CodeBase, class: &[&Tree<'_>], stands_for: &mut FxHashMap<u32, u32>) {
    let path = |token: u32| base.id(CodeKind::FunctionPath, base.text(token));
    let Some((first, others)) = class.split_first() else {
        return;
    };
    for other in others {
        stands_for.insert(other.token, first.token);
        if let Some(path_of) = path(other.token) {
            stands_for.insert(path_of, path(first.token).unwrap_or(first.token));
        }
    }
}

fn fingerprint(tree: &Tree<'_>) -> u64 {
    // What a copy has to agree on besides its code.
    let mut flags = tree.flags;
    flags.set(CodeFlags::TRAIT_IMPL, false);
    flags.set(CodeFlags::FOREIGN_TRAIT, false);
    let mut hash = StableHash::new().bytes(&[flags.bits()]);
    if let Some(gate) = tree.inner_gate() {
        hash = hash.field(gate.as_bytes());
    }
    let mut numbers: FxHashMap<u32, usize> = FxHashMap::default();
    for index in tree.all() {
        let kind = tree.kind(index);
        hash = hash.bytes(&[kind as u8]);
        if let Some(local) = tree.local(index) {
            let next = numbers.len();
            let number = *numbers.entry(local).or_insert(next);
            hash = hash.bytes(&number.to_le_bytes());
            // A method that does not touch `self` could belong to any type.
            if kind == CodeKind::Binding && tree.text(index) == "self" && !tree.is_used(local) {
                let ty = tree.ty_text(index);
                hash = hash.bytes(&[
                    u8::from(ty.starts_with('&')),
                    u8::from(ty.starts_with("&mut")),
                ]);
                continue;
            }
        } else {
            let below = tree.within(index).len();
            hash = hash
                .bytes(&tree.label(index).to_le_bytes())
                .bytes(&below.to_le_bytes());
            // These have the type of what is in them, or that of a jump.
            if matches!(
                kind,
                CodeKind::Pattern
                    | CodeKind::Block
                    | CodeKind::If
                    | CodeKind::Match
                    | CodeKind::Loop
                    | CodeKind::Unsafe
                    | CodeKind::Return
            ) {
                continue;
            }
        }
        hash = hash.bytes(&tree.ty(index).to_le_bytes());
    }
    hash.finish()
}
