//! Runs of statements that two different functions share.

use std::cmp::Reverse;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::FxHashMap;

use super::families::Orders;
use super::names::may_borrow;
use super::order::{changed, changed_at, ends_guard, is_used_after};
use super::params::{MAX_PARAMS, Param, compare, total_cost, with_params};
use super::tree::{NodeIndex, Tree};
use super::unify::{Difference, Pair, Shared, Unifier};
use crate::wire::CodeKind;

/// The same statements in two functions.
pub struct Run<'t, 'a> {
    pub a: Place<'t, 'a>,
    pub b: Place<'t, 'a>,
    /// How many statements there are.
    pub length: usize,
    pub shared: Shared<'a>,
    pub params: Vec<Param>,
    /// Names of the locals that the statements bind or assign and the code after them uses.
    pub outputs: Vec<&'a str>,
    /// The statements return an error or `None`, which a caller can pass on with `?`.
    pub fails: bool,
}

/// Statements of one function.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place<'t, 'a> {
    pub tree: &'t Tree<'a>,
    pub first: NodeIndex,
    pub last: NodeIndex,
}

impl Place<'_, '_> {
    fn overlaps(&self, other: &Self) -> bool {
        self.tree == other.tree
            && self.first < other.tree.end(other.last)
            && other.first < self.tree.end(self.last)
    }

    fn holds(&self, other: &Self) -> bool {
        self.tree == other.tree
            && self.first <= other.first
            && other.tree.end(other.last) <= self.tree.end(self.last)
    }

    /// Whether both are about the same code: they have more in common than either has alone.
    fn is_same(&self, other: &Self) -> bool {
        let (end, other_end) = (self.tree.end(self.last), other.tree.end(other.last));
        let common = end
            .min(other_end)
            .saturating_sub(self.first.max(other.first));
        let all = end.max(other_end) - self.first.min(other.first);
        self.tree == other.tree && common * 2 >= all
    }
}

/// Runs that repeat one another, over all the functions they are in.
pub struct Cluster<'t, 'a> {
    /// Every place, in the order of the functions.
    pub places: Vec<Place<'t, 'a>>,
    /// The longest run.
    pub best: Run<'t, 'a>,
    /// The first place of the longest run against each of the others than its own two.
    pub others: Vec<Run<'t, 'a>>,
    /// The places of the first copy where any other differs, once each.
    pub params: Vec<Param>,
    /// How many more blocks the same functions share.
    pub more: usize,
    /// The other runs that made the cluster; they may have places that are not among `places`.
    runs: Vec<Run<'t, 'a>>,
}

impl<'t, 'a> Cluster<'t, 'a> {
    const fn new(places: Vec<Place<'t, 'a>>, best: Run<'t, 'a>) -> Self {
        Self {
            places,
            best,
            others: Vec::new(),
            params: Vec::new(),
            more: 0,
            runs: Vec::new(),
        }
    }

    fn size(&self) -> u32 {
        self.best.shared.size
    }

    /// Compares the longest run with the other places and leaves out the ones that one function
    /// with a parameter for each difference does not serve.
    fn settle(mut self, together: &impl Fn(&[&Tree<'a>], &Tree<'a>) -> bool) -> Self {
        let first = self.best.a;
        self.params.clone_from(&self.best.params);
        let mut kept = vec![first, self.best.b];
        let awaits = (first.first..first.tree.end(first.last))
            .any(|at| first.tree.kind(at) == CodeKind::Await);
        let mut order = Orders::default();
        order.add(self.best.shared.is_reordered, &self.best.params);
        for place in std::mem::take(&mut self.places) {
            let known: Vec<&Tree<'_>> = kept.iter().map(|known| known.tree).collect();
            if kept.iter().any(|known| known.overlaps(&place))
                || !together(&known, place.tree)
                || (awaits && !place.tree.is_async())
            {
                continue;
            }
            // It may have a part of the run only.
            let run = find(first.tree, place.tree)
                .into_iter()
                .find(|run| first.holds(&run.a) && place.overlaps(&run.b));
            let Some(run) = run else {
                continue;
            };
            let params = with_params(&self.params, &run.params);
            if is_worth_it(&run, &params)
                && is_worth_it(&self.best, &params)
                && order.admits(run.shared.is_reordered, &run.params)
            {
                order.add(run.shared.is_reordered, &run.params);
                self.params = params;
                kept.push(run.b);
                self.others.push(run);
            }
        }
        kept.sort_unstable();
        self.places = kept;
        self
    }
}

/// Joins the runs that have a place in common. A place that does not fit in with the others is told
/// with one that it fits.
/// `together` tells whether one more function can use the same code as the ones before it.
pub fn cluster<'t, 'a>(
    mut runs: Vec<Run<'t, 'a>>,
    together: &impl Fn(&[&Tree<'a>], &Tree<'a>) -> bool,
) -> Vec<Cluster<'t, 'a>> {
    let mut clusters: Vec<Cluster<'t, 'a>> = Vec::new();
    while !runs.is_empty() {
        for cluster in outermost(join(std::mem::take(&mut runs))) {
            let mut cluster = cluster.settle(together);
            runs.append(&mut cluster.runs);
            clusters.push(cluster);
        }
        let told = |place: &Place<'_, '_>| {
            (clusters.iter().flat_map(|cluster| &cluster.places)).any(|known| known.overlaps(place))
        };
        runs.retain(|run| !(told(&run.a) && told(&run.b)));
    }
    largest(clusters)
}

fn join<'t, 'a>(runs: Vec<Run<'t, 'a>>) -> Vec<Cluster<'t, 'a>> {
    let mut clusters: Vec<Cluster<'t, 'a>> = Vec::new();
    for run in runs {
        let places = vec![run.a, run.b];
        // It may tie clusters together that had nothing in common so far.
        let (touched, rest): (Vec<_>, Vec<_>) = clusters.into_iter().partition(|cluster| {
            let known = |place: &Place<'_, '_>| places.iter().any(|new| new.is_same(place));
            cluster.places.iter().any(known)
        });
        clusters = rest;
        let mut joined = Cluster::new(places, run);
        for mut cluster in touched {
            if cluster.size() > joined.size() {
                std::mem::swap(&mut cluster.best, &mut joined.best);
            }
            joined.runs.push(cluster.best);
            joined.runs.extend(cluster.runs);
            for place in cluster.places {
                if !joined.places.iter().any(|known| known.is_same(&place)) {
                    joined.places.push(place);
                }
            }
        }
        joined.places.sort_unstable();
        clusters.push(joined);
    }
    clusters
}

/// Leaves out the clusters that are a part of another one.
fn outermost<'t, 'a>(clusters: Vec<Cluster<'t, 'a>>) -> impl Iterator<Item = Cluster<'t, 'a>> {
    let is_inside = |inner: &Cluster<'_, '_>, outer: &Cluster<'_, '_>| {
        inner.size() < outer.size()
            && inner
                .places
                .iter()
                .all(|place| outer.places.iter().any(|around| around.holds(place)))
    };
    let nested: BTreeSet<usize> = clusters
        .iter()
        .enumerate()
        .filter(|(_, inner)| clusters.iter().any(|outer| is_inside(inner, outer)))
        .map(|(at, _)| at)
        .collect();
    clusters
        .into_iter()
        .enumerate()
        .filter(move |(at, _)| !nested.contains(at))
        .map(|(_, cluster)| cluster)
}

/// The functions name a finding, so their largest block stands for the others they share.
fn largest<'t, 'a>(clusters: Vec<Cluster<'t, 'a>>) -> Vec<Cluster<'t, 'a>> {
    let mut by_functions: BTreeMap<Vec<&Tree<'_>>, Cluster<'_, '_>> = BTreeMap::new();
    for cluster in clusters {
        let mut functions: Vec<&Tree<'_>> = cluster.places.iter().map(|place| place.tree).collect();
        functions.dedup();
        match by_functions.entry(functions) {
            Entry::Vacant(entry) => {
                entry.insert(cluster);
            }
            Entry::Occupied(mut entry) => {
                let known = entry.get_mut();
                let more = known.more + 1;
                if cluster.size() > known.size() {
                    *known = cluster;
                }
                known.more = more;
            }
        }
    }
    by_functions.into_values().collect()
}

/// Statements smaller than this do not start a run.
const MIN_SEED: u32 = 4;
/// Too few expressions, or too little that does something, for a function of its own.
const MIN_SIZE: u32 = 18;
const MIN_LOGIC: u32 = 7;
/// The expressions that a block has to share for each point of cost.
const PER_COST: u32 = 5;

/// The runs of statements that one function could hold for both.
pub fn find<'t, 'a>(a: &'t Tree<'a>, b: &'t Tree<'a>) -> Vec<Run<'t, 'a>> {
    let seeds = |tree: &Tree<'_>, block: NodeIndex| -> Vec<u64> {
        tree.kids(block)
            .into_iter()
            .filter(|&kid| tree.size(kid) >= MIN_SEED)
            .map(|kid| tree.shape(kid))
            .collect()
    };
    // The blocks of `b` by the shapes of their statements.
    let mut places: FxHashMap<u64, Vec<NodeIndex>> = FxHashMap::default();
    for block in b.blocks() {
        for shape in seeds(b, block) {
            places.entry(shape).or_default().push(block);
        }
    }
    let mut runs = Vec::new();
    for block in a.blocks() {
        let others: BTreeSet<NodeIndex> = seeds(a, block)
            .iter()
            .filter_map(|shape| places.get(shape))
            .flatten()
            .copied()
            .collect();
        for other in others {
            runs.extend(shared_runs((a, &a.kids(block)), (b, &b.kids(other))));
        }
    }
    runs.sort_by_key(|run| Reverse(run.shared.size));
    runs
}

type Statements<'s, 't, 'a> = (&'t Tree<'a>, &'s [NodeIndex]);

/// The best part of each run of statements that two lists share.
fn shared_runs<'t, 'a>(
    (a, items_a): Statements<'_, 't, 'a>,
    (b, items_b): Statements<'_, 't, 'a>,
) -> Vec<Run<'t, 'a>> {
    let follows = |x: &Pair, y: &Pair| y.at_a == x.at_a + 1 && y.at_b == x.at_b + 1;
    let ends = |last: &Pair| a.is_end(last.a) && b.is_end(last.b);
    Unifier::new(a, b)
        .align(items_a, items_b)
        .chunk_by(follows)
        .filter_map(|run| {
            parts(a, run)
                .into_iter()
                .filter_map(|part| judge(a, b, part, part.last().is_some_and(ends)))
                .filter(|run| is_worth_it(run, &run.params))
                .max_by_key(|run| {
                    let cost = PER_COST * total_cost(&run.params);
                    run.shared.size.saturating_sub(cost)
                })
        })
        .collect()
}

/// The run and the parts of it that are worth a try, largest first: one statement too many can
/// be what keeps the others from being a function.
fn parts<'p>(a: &Tree<'_>, run: &'p [Pair]) -> Vec<&'p [Pair]> {
    const TRIES: usize = 40;
    let size = |part: &[Pair]| part.iter().map(|pair| a.size(pair.a)).sum::<u32>();
    let mut parts: Vec<&[Pair]> = (1..=run.len())
        .rev()
        .take(TRIES)
        .flat_map(|length| (0..=run.len() - length).filter_map(move |at| run.get(at..at + length)))
        .filter(|part| size(part) >= MIN_SIZE)
        .collect();
    parts.sort_by_key(|part| Reverse(size(part)));
    parts.truncate(TRIES);
    parts
}

/// The code of a block takes a function of its own, a call at each place and what goes in and
/// out.
fn is_worth_it(run: &Run<'_, '_>, params: &[Param]) -> bool {
    let inputs = run.shared.locals.len();
    let passed = u32::try_from(inputs + 2 * run.outputs.len()).unwrap_or(u32::MAX);
    run.shared.size >= MIN_SIZE
        && run.shared.logic >= MIN_LOGIC
        && run.outputs.len() <= 1
        && inputs + params.len() <= MAX_PARAMS
        && run.shared.size
            >= total_cost(params)
                .saturating_add(passed)
                .saturating_mul(PER_COST)
}

/// The run, if a function could hold its statements. One that ends both functions may return.
fn judge<'t, 'a>(
    a: &'t Tree<'a>,
    b: &'t Tree<'a>,
    pairs: &[Pair],
    ends_both: bool,
) -> Option<Run<'t, 'a>> {
    let part_a: Vec<NodeIndex> = pairs.iter().map(|pair| pair.a).collect();
    let part_b: Vec<NodeIndex> = pairs.iter().map(|pair| pair.b).collect();
    let returns = part_a.iter().any(|&at| a.returns(at));
    let leaves = |tree: &Tree<'_>, part: &[NodeIndex]| {
        let leaves = |at| tree.kind(at) == CodeKind::Return && !is_failure(tree, at);
        part.iter().any(|&at| tree.jumps(at, &leaves))
    };
    if (!ends_both && (leaves(a, &part_a) || leaves(b, &part_b)))
        || part_a.iter().any(|&at| a.is_tied(at))
        || part_b.iter().any(|&at| b.is_tied(at))
        // What makes it safe is around it.
        || part_a.iter().any(|&at| a.has(at, CodeKind::Unsafe))
        || !has_one_error(a, b, &part_a, returns)
        || (a.is_async() != b.is_async() && part_a.iter().any(|&at| a.awaits(at)))
    {
        return None;
    }
    let outputs_a = outputs(a, &part_a);
    let outputs_b = outputs(b, &part_b);
    let borrows = |tree: &Tree<'_>, part: &[NodeIndex], outputs: &BTreeSet<u32>| {
        outputs
            .iter()
            .any(|&local| borrows_inside(tree, part, local))
    };
    if borrows(a, &part_a, &outputs_a)
        || borrows(b, &part_b, &outputs_b)
        || ends_in_unset(a, &part_a)
        || ends_in_unset(b, &part_b)
        || ends_in_start(a, &part_a)
    {
        return None;
    }
    let names = |tree: &Tree<'a>, outputs: &BTreeSet<u32>| -> Vec<&'a str> {
        outputs
            .iter()
            .map(|&local| tree.local_name(local))
            .collect()
    };
    let more_in_b = outputs_b.len() > outputs_a.len();
    let outputs = if more_in_b {
        names(b, &outputs_b)
    } else {
        names(a, &outputs_a)
    };
    let place = |tree: &'t Tree<'a>, part: &[NodeIndex]| {
        Some(Place {
            tree,
            first: *part.first()?,
            last: *part.last()?,
        })
    };
    let (place_a, place_b) = (place(a, &part_a)?, place(b, &part_b)?);
    let (mut shared, params) = compare(a, b, (place_a.first, place_b.first), |unifier| {
        for pair in pairs {
            unifier.unify(pair.a, pair.b);
        }
    });
    shared
        .locals
        .retain(|&(x, y)| !is_unset_at(a, place_a.first, x) && !is_unset_at(b, place_b.first, y));
    let (mut inputs_a, mut inputs_b): (Vec<u32>, Vec<u32>) = shared.locals.iter().copied().unzip();
    // Of these only a field goes in.
    for hole in shared
        .holes
        .iter()
        .filter(|hole| hole.what == Difference::Field)
    {
        inputs_a.extend(hole.a.and_then(|at| a.base_local(at)));
        inputs_b.extend(hole.b.and_then(|at| b.base_local(at)));
    }
    if lends_twice(&place_a, &inputs_a, &outputs_a)
        || lends_twice(&place_b, &inputs_b, &outputs_b)
        // What the function gives back can be the guard.
        || (outputs.is_empty()
            && (ends_guard(a, place_a.first, place_a.last)
                || ends_guard(b, place_b.first, place_b.last)))
        || splits_changed((a, &part_a), (b, &part_b), &shared)
    {
        return None;
    }
    Some(Run {
        a: place_a,
        b: place_b,
        length: pairs.len(),
        params,
        shared,
        outputs,
        fails: returns && !ends_both,
    })
}

/// Whether one copy has a local that it changes where the other has two: as two inputs they
/// would not change together.
fn splits_changed(
    (a, part_a): (&Tree<'_>, &[NodeIndex]),
    (b, part_b): (&Tree<'_>, &[NodeIndex]),
    shared: &Shared<'_>,
) -> bool {
    let splits = |tree: &Tree<'_>, part: &[NodeIndex], locals: Vec<u32>| {
        part.iter()
            .flat_map(|&at| changed(tree, at))
            .any(|local| locals.iter().filter(|&&other| other == local).count() > 1)
    };
    splits(a, part_a, shared.locals.iter().map(|&(x, _)| x).collect())
        || splits(b, part_b, shared.locals.iter().map(|&(_, y)| y).collect())
}

/// `return Err(..)`, `return None`, or `return` from a function without a value.
fn is_failure(tree: &Tree<'_>, at: NodeIndex) -> bool {
    tree.kids(at).iter().all(|&value| {
        matches!(
            tree.text(value),
            "core::result::Result::Err" | "core::option::Option::None"
        )
    })
}

/// Whether a function with the statements can return one error type: that of both functions,
/// or the only one that `?` meets.
fn has_one_error(a: &Tree<'_>, b: &Tree<'_>, part: &[NodeIndex], returns: bool) -> bool {
    let tried: BTreeSet<&str> = part.iter().flat_map(|&at| a.tried_errors(at)).collect();
    a.error() == b.error() || (!returns && tried.len() <= 1)
}

/// The locals that a function with the statements has to give back.
fn outputs(tree: &Tree<'_>, part: &[NodeIndex]) -> BTreeSet<u32> {
    let (Some(&first), Some(&last)) = (part.first(), part.last()) else {
        return BTreeSet::new();
    };
    part.iter()
        .flat_map(|&at| tree.binds(at))
        .chain(assigned(tree, part).map(|(local, _)| local))
        .filter(|&local| is_used_after(tree, first, tree.end(last), local))
        .collect()
}

/// The locals that the statements assign, each with the assignment.
fn assigned<'t>(
    tree: &'t Tree<'_>,
    part: &'t [NodeIndex],
) -> impl Iterator<Item = (u32, NodeIndex)> + 't {
    part.iter()
        .flat_map(|&at| tree.within(at))
        .filter(|&at| matches!(tree.kind(at), CodeKind::Assign | CodeKind::AssignOp))
        .filter_map(|at| Some((tree.local(*tree.kids(at).first()?)?, at)))
}

/// Whether the local is declared before `first` as `let x;` and nothing gives it a value until
/// there, so that nobody can hand it to a function.
fn is_unset_at(tree: &Tree<'_>, first: NodeIndex, local: u32) -> bool {
    tree.binder(local).is_some_and(|binder| {
        let declaration = tree
            .ancestors(binder)
            .find(|&above| !matches!(tree.kind(above), CodeKind::Binding | CodeKind::Pattern));
        binder < first
            && declaration
                .is_some_and(|at| tree.kind(at) == CodeKind::Let && tree.kids(at).len() == 1)
            && !(binder..first)
                .any(|at| tree.kind(at) == CodeKind::Local && tree.local(at) == Some(local))
    })
}

/// Whether the statements change a value, or write to a field of it, that an input or the loop around
/// them borrows from, or that the code after them uses while an output still borrows from it: fine
/// in one function, but a caller cannot lend the value twice.
pub fn lends_twice(
    &Place { tree, first, last }: &Place<'_, '_>,
    inputs: &[u32],
    outputs: &BTreeSet<u32>,
) -> bool {
    let written: BTreeSet<u32> = (first..tree.end(last))
        .filter(|&at| tree.kind(at) == CodeKind::Field && tree.is_written(at))
        .filter_map(|at| tree.base_local(at))
        // Of a value that does not go in as a whole, only the field does.
        .filter(|owner| inputs.contains(owner))
        .collect();
    let uses = |source: NodeIndex, owner: u32| tree.uses(source).any(|used| used == owner);
    let mut loops = tree
        .ancestors(first)
        .filter(|&above| tree.kind(above) == CodeKind::For)
        .filter_map(|above| tree.kids(above).get(1).copied())
        .filter(|&source| may_borrow(tree.ty_text(source)));
    let borrows = |local: u32, owner: u32| {
        local != owner
            && may_borrow(tree.local_type(local))
            && (tree.source_of(local)).is_some_and(|source| uses(source, owner))
    };
    let uses_of = |local: u32, from: NodeIndex| {
        (from..tree.all().end)
            .filter(move |&at| tree.kind(at) == CodeKind::Local && tree.local(at) == Some(local))
    };
    loops.any(|source| written.iter().any(|&owner| uses(source, owner)))
        || written.iter().any(|&owner| {
            let is_lent_on = |output: u32| {
                let end = tree.end(last);
                let (again, end) = (uses_of(owner, end).next(), uses_of(output, end).next_back());
                borrows(output, owner) && again.is_some() && again < end
            };
            inputs.iter().any(|&input| borrows(input, owner))
                || outputs.iter().any(|&output| is_lent_on(output))
        })
        || inputs.iter().any(|&owner| {
            // What is used after a change of the whole value does not borrow from it, or this
            // would not compile.
            let change =
                (first..tree.end(last)).find(|&at| changed_at(tree, at) == Some((owner, None)));
            inputs
                .iter()
                .any(|&input| borrows(input, owner) && uses_of(input, first).next_back() < change)
        })
}

/// Whether the last of several statements only names a value for the code after them, as
/// `let mut list = Vec::new()` does: the block ends before it.
fn ends_in_start(tree: &Tree<'_>, part: &[NodeIndex]) -> bool {
    let Some((&last, before @ [_, ..])) = part.split_last() else {
        return false;
    };
    let bound: BTreeSet<u32> = before.iter().flat_map(|&at| tree.binds(at)).collect();
    tree.kind(last) == CodeKind::Let
        && tree.size(last) < MIN_SEED
        && !tree.uses(last).any(|local| bound.contains(&local))
}

/// Whether the value that the statements end in borrows from a local that they give its value.
fn ends_in_unset(tree: &Tree<'_>, part: &[NodeIndex]) -> bool {
    let (Some(&first), Some(&last)) = (part.first(), part.last()) else {
        return false;
    };
    may_borrow(tree.ty_text(last))
        && tree.within(last).any(|at| {
            tree.is_lent(at)
                && tree
                    .local(at)
                    .is_some_and(|local| is_unset_at(tree, first, local))
        })
}

/// Whether the value of a local borrows from another one that the statements own, so that a
/// function with the statements could not return it.
fn borrows_inside(tree: &Tree<'_>, part: &[NodeIndex], local: u32) -> bool {
    let binds = |at: NodeIndex, local: u32| tree.binds(at).any(|bound| bound == local);
    let is_own = |local: u32| {
        part.iter().any(|&at| binds(at, local))
            || part
                .first()
                .is_some_and(|&first| is_unset_at(tree, first, local))
    };
    let mut seen = BTreeSet::new();
    let mut stack = vec![local];
    while let Some(local) = stack.pop() {
        if !may_borrow(tree.local_type(local)) || !seen.insert(local) {
            continue;
        }
        let is_closure = tree.local_type(local).contains("{closure");
        for &statement in part {
            // The code that gives the local a value.
            let sources: Vec<NodeIndex> = if binds(statement, local) {
                vec![statement]
            } else {
                // Also `list.push(..)`.
                tree.within(statement)
                    .filter(|&at| tree.local(at) == Some(local) && tree.is_written(at))
                    .filter_map(|at| {
                        tree.ancestors(at).find(|&above| {
                            matches!(
                                tree.kind(above),
                                CodeKind::Assign | CodeKind::AssignOp | CodeKind::Call
                            )
                        })
                    })
                    .collect()
            };
            for at in sources.iter().flat_map(|&source| tree.within(source)) {
                // Nothing that outlives the statement borrows from what it binds itself.
                let Some(used) = tree
                    .local(at)
                    .filter(|&used| used != local && !binds(statement, used))
                else {
                    continue;
                };
                // A closure borrows what it uses, unless it moves.
                let is_captured = is_closure
                    && !may_borrow(tree.local_type(used))
                    && tree
                        .ancestors(at)
                        .take_while(|&above| above != statement)
                        .any(|above| {
                            tree.kind(above) == CodeKind::Closure
                                && !tree.text(above).starts_with("move")
                        });
                if is_captured {
                    return true;
                }
                if is_own(used) {
                    if tree.is_lent(at) {
                        return true;
                    }
                    stack.push(used);
                }
            }
        }
    }
    false
}
