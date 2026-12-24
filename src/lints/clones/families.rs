//! Groups of whole functions that one function with parameters can replace.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use super::params::{MAX_PARAMS, Need, Param, compare, total_cost, with_params};
use super::tree::{NodeIndex, ROOT, Tree};
use super::unify::{Difference, Hole, Unifier};
use crate::wire::CodeKind;

/// Functions that are the same code but for a few places.
pub struct Family<'t, 'a> {
    /// The one that the others are compared with.
    pub center: &'t Tree<'a>,
    pub others: Vec<Member<'t, 'a>>,
    /// The places of the center where any other differs, once each.
    pub params: Vec<Param>,
    /// The expressions that every member has.
    pub shared: u32,
}

pub struct Member<'t, 'a> {
    pub tree: &'t Tree<'a>,
    /// What it has where the center has something else.
    pub differences: Vec<Param>,
}

impl<'t, 'a> Family<'t, 'a> {
    pub fn trees(&self) -> Vec<&'t Tree<'a>> {
        let others = self.others.iter().map(|member| member.tree);
        std::iter::once(self.center).chain(others).collect()
    }
}

/// Too little code for a function of its own.
const MIN_SHARED: u32 = 12;
const MIN_LOGIC: u32 = 4;
/// A pair needs this many shared expressions for each point of cost, a larger group fewer:
/// each more copy is one more that the shared function saves.
const PER_COST_PAIR: u32 = 6;
const PER_COST_GROUP: u32 = 4;
/// The expressions that go away when the copies become calls.
const MIN_GAIN: u32 = 6;

struct Likeness {
    params: Vec<Param>,
    shared: u32,
    is_reordered: bool,
}

/// What `a` and `b` share, if that is most of both and the rest can become parameters.
fn likeness(a: &Tree<'_>, b: &Tree<'_>) -> Option<Likeness> {
    let start = |tree: &Tree<'_>| tree.body_items().first().copied().unwrap_or(ROOT);
    let (shared, params) = compare(a, b, (start(a), start(b)), Unifier::unify_functions);
    let larger = a.size(ROOT).max(b.size(ROOT));
    if shared.size < MIN_SHARED || shared.logic < MIN_LOGIC || shared.size * 4 < larger * 3 {
        return None;
    }
    // One function that gives two types of result, each made by a closure, helps nobody.
    let makes_result = |hole: &Hole| hole.what == Difference::Value && hole.is_inner;
    if a.ty(ROOT) != b.ty(ROOT) && shared.holes.iter().any(makes_result) {
        return None;
    }
    let (is_reordered, shared) = (shared.is_reordered, shared.size);
    (shared >= PER_COST_GROUP * total_cost(&params)).then_some(Likeness {
        params,
        shared,
        is_reordered,
    })
}

/// The shared function has one order. Where a copy has another one, each was compared with the
/// first copy alone, so no further copy may bring a step of its own that the order matters to.
#[derive(Default)]
pub struct Orders {
    has_reordered: bool,
    has_steps: bool,
}

impl Orders {
    pub fn admits(&self, is_reordered: bool, params: &[Param]) -> bool {
        !(is_reordered && self.has_steps || has_steps(params) && self.has_reordered)
    }

    pub fn add(&mut self, is_reordered: bool, params: &[Param]) {
        self.has_reordered |= is_reordered;
        self.has_steps |= has_steps(params);
    }
}

fn has_steps(params: &[Param]) -> bool {
    params.iter().any(|param| param.need >= Need::Function)
}

type Neighbours<'t, 'a> = BTreeMap<&'t Tree<'a>, BTreeSet<&'t Tree<'a>>>;

pub fn find<'t, 'a>(
    trees: &[Tree<'a>],
    pairs: &[(&'t Tree<'a>, &'t Tree<'a>)],
    together: &impl Fn(&[&Tree<'a>], &Tree<'a>) -> bool,
) -> Vec<Family<'t, 'a>> {
    let mut near: Neighbours<'t, 'a> = BTreeMap::new();
    for &(a, b) in pairs {
        if likeness(a, b).is_some() {
            near.entry(a).or_default().insert(b);
            near.entry(b).or_default().insert(a);
        }
    }
    // Only functions of the workspace can be the shared one already.
    let tokens: BTreeSet<u32> = trees.iter().map(|tree| tree.token).collect();
    let mut families = Vec::new();
    let mut left: BTreeSet<&Tree<'_>> = near.keys().copied().collect();
    loop {
        let likes: Vec<(usize, &Tree<'_>)> = left
            .iter()
            .filter_map(|&tree| Some((near.get(tree)?.intersection(&left).count(), tree)))
            .collect();
        let Some(most) = likes.iter().map(|&(count, _)| count).max() else {
            return families;
        };
        // The function with the most look-alikes stands for its group; of several, the one
        // that takes the most of them along at the least cost.
        let centers: Vec<&Tree<'_>> = likes
            .into_iter()
            .filter(|&(count, _)| count == most)
            .map(|(_, tree)| tree)
            .take(8)
            .collect();
        let best = centers
            .iter()
            .filter_map(|center| gather(center, &connected(&near, &left, center), together))
            .filter(|family| !already_delegates(&tokens, family))
            .min_by_key(|family| (Reverse(family.others.len()), total_cost(&family.params)));
        if let Some(family) = best {
            for tree in family.trees() {
                left.remove(tree);
            }
            families.push(family);
        } else {
            left.retain(|tree| !centers.contains(tree));
        }
    }
}

/// The functions of `left` that a chain of likenesses links to `center`: only neighbours in a
/// long list of look-alikes were compared.
fn connected<'t, 'a>(
    near: &Neighbours<'t, 'a>,
    left: &BTreeSet<&'t Tree<'a>>,
    center: &'t Tree<'a>,
) -> BTreeSet<&'t Tree<'a>> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![center];
    while let Some(tree) = stack.pop() {
        for &next in near.get(tree).into_iter().flatten() {
            if next != center && left.contains(next) && seen.insert(next) {
                stack.push(next);
            }
        }
    }
    seen
}

/// The center with as many of `others` as one parameter list can serve.
fn gather<'t, 'a>(
    center: &'t Tree<'a>,
    others: &BTreeSet<&'t Tree<'a>>,
    together: &impl Fn(&[&Tree<'a>], &Tree<'a>) -> bool,
) -> Option<Family<'t, 'a>> {
    let mut candidates: Vec<(&Tree<'_>, Likeness)> = others
        .iter()
        .filter_map(|&other| Some((other, likeness(center, other)?)))
        .collect();
    candidates.sort_by_key(|(other, likeness)| (total_cost(&likeness.params), *other));
    let mut family = Family {
        center,
        others: Vec::new(),
        params: Vec::new(),
        shared: center.size(ROOT),
    };
    let inputs = center.used_params();
    let mut order = Orders::default();
    for (tree, likeness) in candidates {
        if !order.admits(likeness.is_reordered, &likeness.params)
            || !together(&family.trees(), tree)
        {
            continue;
        }
        let params = with_params(&family.params, &likeness.params);
        let shared = family.shared.min(likeness.shared);
        if shared >= PER_COST_GROUP * total_cost(&params) && inputs + params.len() <= MAX_PARAMS {
            order.add(likeness.is_reordered, &likeness.params);
            family.params = params;
            family.shared = shared;
            family.others.push(Member {
                tree,
                differences: likeness.params,
            });
        }
    }
    let count = |number: usize| u32::try_from(number).unwrap_or(u32::MAX);
    let others = count(family.others.len());
    let per_cost = if others > 1 {
        PER_COST_GROUP
    } else {
        PER_COST_PAIR
    };
    // What stays of each copy: the call and what it passes.
    let call = 1 + count(inputs + family.params.len());
    (others > 0
        && family.shared >= per_cost * total_cost(&family.params)
        && others * family.shared >= (others + 1) * call + MIN_GAIN)
        .then_some(family)
}

/// Whether the functions differ only in what they pass to the workspace function they end in,
/// with little before it: that function is the shared one already.
fn already_delegates(tokens: &BTreeSet<u32>, family: &Family<'_, '_>) -> bool {
    let tree = family.center;
    let last = tree
        .body_items()
        .into_iter()
        .rfind(|&item| tree.logic(item) > 0);
    let Some(call) = last
        .filter(|&item| tree.kind(item) == CodeKind::Call && tokens.contains(&tree.label(item)))
    else {
        return false;
    };
    let is_argument = |at: NodeIndex| {
        tree.ancestors(at).skip(1).find(|&above| {
            !matches!(
                tree.kind(above),
                CodeKind::Build | CodeKind::FieldInit | CodeKind::Borrow
            )
        }) == Some(call)
    };
    family.shared.saturating_sub(tree.size(call)) < MIN_SHARED
        && family
            .params
            .iter()
            .all(|param| param.need <= Need::Computed && param.at.is_some_and(is_argument))
}
