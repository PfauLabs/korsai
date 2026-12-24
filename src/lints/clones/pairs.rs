//! Which functions are worth comparing: those that share enough subtrees of the same shape.

use rustc_hash::FxHashMap;

use super::tree::{ROOT, Tree};
use crate::facts::ItemId;
use crate::wire::CodeKind;

/// Smaller subtrees say little: `x.len()` is everywhere.
const MIN_SUBTREE: u32 = 3;
/// A shape that more functions have than this pairs only neighbours in the list.
const COMMON: usize = 24;
const MIN_FUNCTION: u32 = 8;
/// Fewer expressions in statements of one shape do not make a block worth a function.
const MIN_STATEMENTS: u32 = 18;

/// A function, and how often it has a shape.
struct Use<'t, 'a> {
    tree: &'t Tree<'a>,
    count: u32,
    /// How many expressions are in the statements among them.
    statements: u32,
}

type Trees<'t, 'a> = (&'t Tree<'a>, &'t Tree<'a>);

struct Pair<'t, 'a> {
    trees: Trees<'t, 'a>,
    /// How many subtrees of one shape they have.
    shared: u32,
    /// How many expressions are in statements of one shape.
    statements: u32,
}

/// Pairs in the order of the trees.
pub struct Candidates<'t, 'a> {
    /// They seem to share a fifth of the smaller one.
    pub alike: Vec<Trees<'t, 'a>>,
    /// They share less of what they do, but enough for a block.
    pub large: Vec<Trees<'t, 'a>>,
}

pub fn candidates<'t, 'a>(trees: &'t [Tree<'a>]) -> Candidates<'t, 'a> {
    let mut by_shape: FxHashMap<u64, Vec<Use<'_, '_>>> = FxHashMap::default();
    for tree in trees.iter().filter(|tree| tree.size(ROOT) >= MIN_FUNCTION) {
        for index in tree.all().filter(|&at| tree.size(at) >= MIN_SUBTREE) {
            let is_statement = tree.kind(tree.parent(index)) == CodeKind::Block;
            let statement = if is_statement { tree.size(index) } else { 0 };
            let list = by_shape.entry(tree.shape(index)).or_default();
            match list.last_mut() {
                Some(known) if known.tree == tree => {
                    known.count += 1;
                    known.statements += statement;
                }
                _ => list.push(Use {
                    tree,
                    count: 1,
                    statements: statement,
                }),
            }
        }
    }
    let mut shared: FxHashMap<(ItemId, ItemId), Pair<'_, '_>> = FxHashMap::default();
    for list in by_shape.values().filter(|list| list.len() > 1) {
        let reach = if list.len() > COMMON { 1 } else { COMMON };
        for (at, a) in list.iter().enumerate() {
            for b in list.iter().skip(at + 1).take(reach) {
                let pair = shared.entry((a.tree.item, b.tree.item)).or_insert(Pair {
                    trees: (a.tree, b.tree),
                    shared: 0,
                    statements: 0,
                });
                pair.shared += a.count.min(b.count);
                pair.statements += a.statements.min(b.statements);
            }
        }
    }
    let (mut alike, mut large) = (Vec::new(), Vec::new());
    for pair in shared.into_values() {
        let (a, b) = pair.trees;
        if pair.shared * 5 >= a.size(ROOT).min(b.size(ROOT)) {
            alike.push(pair.trees);
        } else if pair.statements >= MIN_STATEMENTS {
            large.push(pair.trees);
        }
    }
    alike.sort_unstable();
    large.sort_unstable();
    Candidates { alike, large }
}
