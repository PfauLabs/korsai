//! Which functions are worth comparing: those that share enough subtrees of the same shape.

use rustc_hash::FxHashMap;

use super::tree::{ROOT, Tree};
use crate::facts::ItemId;

/// Smaller subtrees say little: `x.len()` is everywhere.
const MIN_SUBTREE: u32 = 3;
/// A shape that more functions have than this pairs only neighbours in the list.
const COMMON: usize = 24;
const MIN_FUNCTION: u32 = 8;

/// A function, and how often it has a shape.
struct Use<'t, 'a> {
    tree: &'t Tree<'a>,
    count: u32,
}

struct Pair<'t, 'a> {
    trees: (&'t Tree<'a>, &'t Tree<'a>),
    /// How many subtrees of one shape they have.
    shared: u32,
}

/// Pairs of trees that seem to share a fifth of the smaller one, in the order of the trees.
pub fn candidates<'t, 'a>(trees: &'t [Tree<'a>]) -> Vec<(&'t Tree<'a>, &'t Tree<'a>)> {
    let mut by_shape: FxHashMap<u64, Vec<Use<'_, '_>>> = FxHashMap::default();
    for tree in trees.iter().filter(|tree| tree.size(ROOT) >= MIN_FUNCTION) {
        for index in tree.all().filter(|&at| tree.size(at) >= MIN_SUBTREE) {
            let list = by_shape.entry(tree.shape(index)).or_default();
            match list.last_mut() {
                Some(known) if known.tree == tree => known.count += 1,
                _ => list.push(Use { tree, count: 1 }),
            }
        }
    }
    let mut shared: FxHashMap<(ItemId, ItemId), Pair<'_, '_>> = FxHashMap::default();
    for list in by_shape.values().filter(|list| list.len() > 1) {
        let reach = if list.len() > COMMON { 1 } else { COMMON };
        for (at, a) in list.iter().enumerate() {
            for b in list.iter().skip(at + 1).take(reach) {
                shared
                    .entry((a.tree.item, b.tree.item))
                    .or_insert(Pair {
                        trees: (a.tree, b.tree),
                        shared: 0,
                    })
                    .shared += a.count.min(b.count);
            }
        }
    }
    let mut pairs: Vec<(&Tree<'_>, &Tree<'_>)> = shared
        .into_values()
        .filter(
            |&Pair {
                 trees: (a, b),
                 shared,
             }| { shared * 5 >= a.size(ROOT).min(b.size(ROOT)) },
        )
        .map(|pair| pair.trees)
        .collect();
    pairs.sort_unstable();
    pairs
}
