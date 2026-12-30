//! Code that is written more than once: copies of functions (`duplicate-body`), getters and
//! forwarders that do the same (`synonym-function`), functions that differ in a few places,
//! and code that several functions repeat (`repeated-logic`).

mod blocks;
mod dispatch;
pub mod duplicates;
mod exact;
mod existing;
mod families;
mod home;
mod names;
mod order;
mod pairs;
mod params;
mod render;
mod tree;
mod unify;
mod wording;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::report::{bare_name, handwritten, item_display, leaf_name};
use super::{Diagnostic, Lint};
use crate::facts::{FileId, ItemFlags, ItemId, Program};
use crate::wire::{CodeFlags, CodeKind};
use blocks::{Cluster, Place};
use dispatch::Reach;
use existing::Repeat;
use families::Family;
use home::{Home, packages};
use pairs::Candidates;
use tree::{ROOT, Tree};

/// Places that repeat the body of a function.
struct Repeats<'t, 'a> {
    helper: &'t Tree<'a>,
    reach: Reach,
    hosts: Vec<(&'t Tree<'a>, Repeat<'a>)>,
}

/// What `repeated-logic` finds, before it is worded.
struct Found<'t, 'a> {
    repeats: Vec<Repeats<'t, 'a>>,
    families: Vec<Family<'t, 'a>>,
    blocks: Vec<Cluster<'t, 'a>>,
}

/// The code of the functions that people maintain and that may share code.
fn trees(program: &Program) -> Vec<Tree<'_>> {
    let mut trees: Vec<Tree<'_>> = program
        .code
        .codes
        .iter()
        .map(|code| Tree::new(&program.code, code))
        .collect();
    let sure: Vec<&Tree<'_>> = trees
        .iter()
        .filter(|tree| !is_default(program, tree.item))
        .collect();
    let habits = Arc::new(order::habits(&sure));
    trees.retain(|tree| {
        program
            .item(tree.item)
            .is_some_and(|item| handwritten(program, item))
            && !tree
                .flags
                .intersects(CodeFlags::DEPRECATED | CodeFlags::TARGET_FEATURE)
            && !tree.has_state()
    });
    for tree in &mut trees {
        tree.learn(&habits);
    }
    trees.sort_unstable();
    // Crates can share a source file, whose functions are written once.
    let mut places = BTreeSet::new();
    trees.retain(|tree| places.insert(place(program, tree.item)));
    trees
}

/// Whether the function is a trait's default method, for which a type may have another body.
fn is_default(program: &Program, item: ItemId) -> bool {
    program
        .item(item)
        .and_then(|item| item.parent)
        .is_some_and(|parent| program.trait_ids.contains(&parent))
}

/// Where a function is written.
pub fn place(program: &Program, item: ItemId) -> Option<(Option<FileId>, u32, u32)> {
    let item = program.item(item)?;
    Some((item.file, item.line, item.column))
}

/// `duplicate-body` and `repeated-logic`, those of them that are `selected`.
pub fn check(program: &Program, selected: &BTreeSet<Lint>) -> Vec<Diagnostic> {
    let mut trees = trees(program);
    let classes = exact::classes(&mut trees, |item| is_default(program, item));
    let by_item: BTreeMap<ItemId, &Tree<'_>> = trees.iter().map(|tree| (tree.item, tree)).collect();
    let mut diagnostics = Vec::new();
    if selected.contains(&Lint::DuplicateBody) {
        diagnostics.extend(
            copies(program, &by_item, &classes)
                .iter()
                .filter_map(|copies| duplicates::body_diagnostic(program, copies)),
        );
    }
    if selected.contains(&Lint::RepeatedLogic) {
        let kept = speakers(program, &classes, &by_item);
        let copies: BTreeSet<ItemId> = kept
            .iter()
            .flat_map(|(original, class)| class.iter().filter(move |&item| item != original))
            .copied()
            .collect();
        trees.retain(|tree| !copies.contains(&tree.item));
        let twins = classes
            .iter()
            .filter_map(|class| Some((class, *class.first()?)))
            .flat_map(|(class, first)| class.iter().map(move |&item| (item, first)))
            .collect();
        diagnostics.extend(repeated(program, &trees, &kept, &twins));
    }
    diagnostics
}

/// The functions that speak for their exact copies, each with the ones that can call what it can:
/// the one that the others are told to call, where `duplicate-body` reports them.
fn speakers(
    program: &Program,
    classes: &[Vec<ItemId>],
    by_item: &BTreeMap<ItemId, &Tree<'_>>,
) -> BTreeMap<ItemId, Vec<ItemId>> {
    let mut kept = BTreeMap::new();
    for class in classes {
        let mut left = class.clone();
        while let Some(original) =
            duplicates::original(program, &Copies::new(program, left.clone(), by_item))
        {
            let speaks_for = |&item: &ItemId| {
                item == original
                    || (by_item.get(&original).zip(by_item.get(&item)))
                        .is_some_and(|(original, copy)| may_share(program, original, copy))
            };
            let (copies, rest) = left.into_iter().partition(speaks_for);
            kept.insert(original, copies);
            left = rest;
        }
    }
    kept
}

/// Functions that are the same but for a few places, code that repeats the body of an existing
/// function, and blocks that several functions share.
fn repeated(
    program: &Program,
    trees: &[Tree<'_>],
    kept: &BTreeMap<ItemId, Vec<ItemId>>,
    twins: &BTreeMap<ItemId, ItemId>,
) -> Vec<Diagnostic> {
    let mut found = search(program, trees, kept);
    // Copies that cannot call one another, as in two binaries, have the same to say.
    let mut told: BTreeSet<BTreeSet<ItemId>> = BTreeSet::new();
    let mut is_new = |items: &mut dyn Iterator<Item = ItemId>| {
        told.insert(
            items
                .map(|item| twins.get(&item).copied().unwrap_or(item))
                .collect(),
        )
    };
    found.repeats.retain(|repeats| {
        let hosts = repeats.hosts.iter().map(|(host, _)| host.item);
        is_new(&mut hosts.chain([repeats.helper.item]))
    });
    found
        .families
        .retain(|family| is_new(&mut family.trees().iter().map(|tree| tree.item)));
    found
        .blocks
        .retain(|block| is_new(&mut block.places.iter().map(|place| place.tree.item)));
    let repeats = found
        .repeats
        .iter()
        .filter_map(|repeats| wording::of_repeats(program, repeats));
    let families = found
        .families
        .iter()
        .filter_map(|family| wording::of_family(program, family));
    let blocks = found
        .blocks
        .iter()
        .filter_map(|cluster| wording::of_block(program, cluster));
    repeats.chain(families).chain(blocks).collect()
}

/// A copy worth reporting as such.
const MIN_COPY: u32 = 8;
const MIN_COPY_LOGIC: u32 = 3;
/// A copy in another package is one that nobody sees when they change this one.
const MIN_FAR_COPY: u32 = 6;
/// Shorter functions that answer with a `bool` and have a number, or call nothing, may state two
/// facts that happen to be equal today, such as `version() >= 2` or `hurt && !saved`, unless their
/// names have a word in common.
const CERTAIN_COPY: u32 = 12;
/// Implementations of one trait look alike for the trait's sake.
const MIN_TRAIT_COPY: u32 = 20;
const MIN_TRAIT_COPY_LOGIC: u32 = 6;

/// Functions with the same signature and body.
struct Copies {
    items: Vec<ItemId>,
    /// Those that take every type which the others take; all of them when their bounds are the
    /// same, none when each asks for something else.
    widest: Vec<ItemId>,
    /// A call of one can stand for a call of another: no trait asks for them, and none needs a
    /// `self` of another type that it does not even use.
    are_free: bool,
}

impl Copies {
    fn new(program: &Program, items: Vec<ItemId>, by_item: &BTreeMap<ItemId, &Tree<'_>>) -> Self {
        let bounds = |item: &ItemId| {
            by_item
                .get(item)
                .map_or_else(BTreeSet::new, |tree| tree.bounds())
        };
        let is_widest = |item: &&ItemId| {
            let own = bounds(item);
            items.iter().all(|other| own.is_subset(&bounds(other)))
        };
        let widest = items.iter().filter(is_widest).copied().collect();
        let trees: Vec<&Tree<'_>> = (items.iter())
            .filter_map(|item| by_item.get(item).copied())
            .collect();
        let owners: BTreeSet<Option<ItemId>> = (items.iter())
            .filter_map(|&item| program.item(item).map(|item| item.parent))
            .collect();
        let are_free = !trees.iter().any(|tree| {
            is_default(program, tree.item)
                || tree.flags.contains(CodeFlags::TRAIT_IMPL)
                || (owners.len() > 1 && dispatch::ignores_self(tree))
        });
        Self {
            items,
            widest,
            are_free,
        }
    }
}

/// What `duplicate-body` reports.
fn copies(
    program: &Program,
    by_item: &BTreeMap<ItemId, &Tree<'_>>,
    classes: &[Vec<ItemId>],
) -> Vec<Copies> {
    let name = |item: ItemId| program.item(item).map_or("", |item| leaf_name(&item.name));
    // An entry point goes by its name.
    let is_entry = |item: ItemId| {
        program
            .item(item)
            .is_some_and(|item| item.flags.contains(ItemFlags::ENTRY_OR_FFI))
    };
    let tree_of = |class: &[ItemId]| by_item.get(class.first()?).copied();
    classes
        .iter()
        .map(|class| {
            let mut class = class.clone();
            class.retain(|&item| !is_entry(item));
            if let Some(&first) = class.first()
                && tree_of(&class).is_some_and(states_a_value)
            {
                class.retain(|&item| share_a_word(name(first), name(item)));
            }
            class
        })
        .filter(|class| {
            let is_far = packages(program, class).len() > 1;
            class.len() > 1
                && (is_far || home::closest(program, class).is_some())
                && is_copy_worth_it(by_item, class, is_far)
        })
        .map(|items| Copies::new(program, items, by_item))
        .collect()
}

/// Whether the function is short and answers with a `bool` that may be right by chance.
fn states_a_value(tree: &Tree<'_>) -> bool {
    tree.size(ROOT) < CERTAIN_COPY
        && tree.ty_text(ROOT) == "bool"
        && (tree.has_setting() || !tree.has(ROOT, CodeKind::Call))
}

fn is_copy_worth_it(by_item: &BTreeMap<ItemId, &Tree<'_>>, class: &[ItemId], is_far: bool) -> bool {
    let trees: Vec<&Tree<'_>> = class
        .iter()
        .filter_map(|item| by_item.get(item).copied())
        .collect();
    let is_in_impl = |tree: &&Tree<'_>| tree.flags.contains(CodeFlags::TRAIT_IMPL);
    let (size, logic) = if trees.iter().all(is_in_impl) {
        (MIN_TRAIT_COPY, MIN_TRAIT_COPY_LOGIC)
    } else if is_far {
        (MIN_FAR_COPY, 0)
    } else {
        (MIN_COPY, MIN_COPY_LOGIC)
    };
    trees
        .first()
        .is_some_and(|tree| tree.size(ROOT) >= size && tree.logic(ROOT) >= logic)
}

fn share_a_word(a: &str, b: &str) -> bool {
    a.split('_')
        .any(|word| word.len() > 2 && b.split('_').any(|other| other == word))
}

/// Where to keep one of `copies`, when they are in one package.
fn home_of_copies(program: &Program, copies: &[ItemId]) -> Option<String> {
    match home::closest(program, copies)? {
        Home::Type(owner) => Some(format!("in `{}`", bare_name(program, owner)?)),
        Home::Module(module) => Some(format!("in `{}`", program.tree.display(module))),
        Home::Package(_) => None,
    }
}

/// A line or two in two long functions of two packages, such as one that adds vectors, are no
/// reason to share.
const MIN_FAR_BLOCK: u32 = 24;

/// Compares the functions; the ones in `kept` have copies that are to become calls of them.
fn search<'t, 'a>(
    program: &Program,
    trees: &'t [Tree<'a>],
    kept: &BTreeMap<ItemId, Vec<ItemId>>,
) -> Found<'t, 'a> {
    let Candidates {
        alike: mut pairs,
        mut large,
    } = pairs::candidates(trees);
    pairs.retain(|(a, b)| may_share(program, a, b));
    let copies_of = |tree: &Tree<'_>| kept.get(&tree.item).map_or(&[][..], Vec::as_slice);
    // Functions that would be nothing but a call of the helper.
    let mut emptied: BTreeSet<&Tree<'_>> = BTreeSet::new();
    let mut hosts: Hosts<'_, '_> = BTreeMap::new();
    // Only what the two have in common can become a function, if they are not alike as a whole.
    let mut apart: BTreeMap<(&Tree<'_>, &Tree<'_>), (&Tree<'_>, &Tree<'_>, Repeat<'_>)> =
        BTreeMap::new();
    pairs.retain(|&(a, b)| {
        let ways = if kept.contains_key(&a.item) && !kept.contains_key(&b.item) {
            [(b, a), (a, b)]
        } else {
            [(a, b), (b, a)]
        };
        for (host, helper) in ways {
            if !emptied.contains(helper)
                && can_call(program, host, helper)
                && let Some(repeat) = existing::find(host, helper)
                && dispatch::meets_bounds(host, helper, &repeat)
                && is_repeat_worth_it(program, host, (helper, copies_of(helper)), &repeat)
                && !lends_twice(host, &repeat)
                && let Some(reach) = dispatch::reach(program, host, helper, &repeat)
            {
                if reach == Reach::Apart {
                    apart.entry((a, b)).or_insert((host, helper, repeat));
                    continue;
                }
                if repeat.shared.size * 5 >= host.size(ROOT) * 4 {
                    emptied.insert(host);
                }
                hosts
                    .entry((helper, reach))
                    .or_default()
                    .push((host, repeat));
                return false;
            }
        }
        true
    });
    pairs.retain(|(a, b)| !emptied.contains(a) && !emptied.contains(b));
    let whole: Vec<(&Tree<'_>, &Tree<'_>)> = pairs
        .iter()
        .copied()
        .filter(|(a, b)| {
            a.is_async() == b.is_async() && !a.is_statement_of_fact() && !b.is_statement_of_fact()
        })
        .collect();
    // Two functions that can share code with a third need not be able to share it with each other.
    let together = |known: &[&Tree<'_>], more: &Tree<'_>| {
        let mut items: Vec<ItemId> = known.iter().map(|tree| tree.item).collect();
        items.push(more.item);
        known.iter().all(|known| may_share(program, known, more))
            && home::closest(program, &items).is_some()
    };
    let families = families::find(trees, &whole, &together);
    // One member of a family stands for the others.
    let represented: BTreeSet<&Tree<'_>> = families
        .iter()
        .flat_map(|family| family.others.iter().map(|member| member.tree))
        .collect();
    let is_left = |&(a, b): &(&Tree<'_>, &Tree<'_>)| {
        [a, b]
            .iter()
            .all(|tree| !emptied.contains(tree) && !represented.contains(tree))
    };
    pairs.retain(is_left);
    let mut compared = Vec::new();
    for (a, b) in pairs {
        if let Some((host, helper, repeat)) = apart.remove(&(a, b)) {
            let hosts = hosts.entry((helper, Reach::Apart)).or_default();
            hosts.push((host, repeat));
        } else {
            compared.push((a, b));
        }
    }
    large.retain(|pair| is_left(pair) && may_share(program, pair.0, pair.1));
    compared.extend(&large);
    let runs = crate::parallel_map(&compared, |&(a, b)| blocks::find(a, b))
        .into_iter()
        .flatten()
        .collect();
    let mut blocks = blocks::cluster(runs, &together);
    blocks.retain(|cluster| {
        let mut functions: Vec<ItemId> =
            (cluster.places.iter().map(|place| place.tree.item)).collect();
        functions.dedup();
        let is_line = functions.len() == 2 && cluster.best.shared.size < MIN_FAR_BLOCK;
        let pair = (cluster.best.a.tree, cluster.best.b.tree);
        !(is_line && packages(program, &functions).len() > 1 && large.binary_search(&pair).is_ok())
    });
    Found {
        repeats: by_helper(hosts),
        families,
        blocks,
    }
}

type Hosts<'t, 'a> = BTreeMap<(&'t Tree<'a>, Reach), Vec<(&'t Tree<'a>, Repeat<'a>)>>;

/// One finding for each way to reach a helper, but one for all where some of the hosts need a new
/// function: the others can call that one too.
fn by_helper<'t, 'a>(hosts: Hosts<'t, 'a>) -> Vec<Repeats<'t, 'a>> {
    let mut repeats: Vec<Repeats<'_, '_>> = Vec::new();
    for ((helper, reach), hosts) in hosts {
        match repeats.last_mut() {
            Some(known)
                if reach == Reach::Apart
                    && known.helper == helper
                    && known.reach != Reach::Default =>
            {
                known.reach = reach;
                known.hosts.extend(hosts);
                known.hosts.sort_by_key(|&(host, _)| host);
            }
            _ => repeats.push(Repeats {
                helper,
                reach,
                hosts,
            }),
        }
    }
    repeats
}

/// Whether one piece of code can serve both functions.
fn may_share(program: &Program, a: &Tree<'_>, b: &Tree<'_>) -> bool {
    let kind = |tree: &Tree<'_>| {
        let mut flags = tree.flags;
        flags.set(CodeFlags::ASYNC, false);
        flags.set(CodeFlags::TRAIT_IMPL, false);
        flags.set(CodeFlags::FOREIGN_TRAIT, false);
        flags
    };
    let foreign = |tree: &Tree<'_>| tree.flags.contains(CodeFlags::FOREIGN_TRAIT);
    kind(a) == kind(b)
        && !(foreign(a) && foreign(b))
        // Under different `cfg`s one of them may be the variant for another platform.
        && a.inner_gate() == b.inner_gate()
        && (a.is_there_with(b) || b.is_there_with(a))
        && !are_versions(program, a.item, b.item)
        && home::closest(program, &[a.item, b.item]).is_some()
}

/// Whether the paths of the functions differ in a version, as `v1::parse` and `v2::parse` do:
/// each version of a format has to stay as it is.
fn are_versions(program: &Program, a: ItemId, b: ItemId) -> bool {
    let (Some(a), Some(b)) = (item_display(program, a), item_display(program, b)) else {
        return false;
    };
    let is_number = |word: &str| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit());
    let is_version = |word: &str| {
        (word.rsplit_once('v')).is_some_and(|(_, number)| number.split('_').all(is_number))
    };
    let words = |path: &str| -> Vec<String> {
        let mut words: Vec<String> = Vec::new();
        for word in path.split([':', '_', '<', '>', ' ']) {
            // `v1_20_2` is one.
            match words.last_mut() {
                Some(known) if is_number(word) && is_version(known) => {
                    known.push('_');
                    known.push_str(word);
                }
                _ if word.is_empty() => {}
                _ => words.push(word.to_ascii_lowercase()),
            }
        }
        words
    };
    let (a, b) = (words(&a), words(&b));
    a.len() == b.len()
        && a.iter()
            .zip(&b)
            .any(|(x, y)| x != y && is_version(x) && is_version(y))
}

fn can_call(program: &Program, host: &Tree<'_>, helper: &Tree<'_>) -> bool {
    // Async code can call a function that is not, if nothing in the code awaits.
    let same_kind =
        host.is_async() == helper.is_async() || (host.is_async() && !helper.awaits(helper.body()));
    same_kind
        && !helper.flags.contains(CodeFlags::FOREIGN_TRAIT)
        && home::can_call(program, host.item, helper.item)
}

/// Whether the call would need a value that something else borrows from.
fn lends_twice(host: &Tree<'_>, repeat: &Repeat<'_>) -> bool {
    let place = Place {
        tree: host,
        first: repeat.first,
        last: repeat.last,
    };
    let inputs: Vec<u32> = repeat.shared.locals.iter().map(|&(ours, _)| ours).collect();
    blocks::lends_twice(&place, &inputs, &BTreeSet::new())
}

/// A short helper is only worth a call when it, or a copy of it, is close by.
fn is_repeat_worth_it(
    program: &Program,
    host: &Tree<'_>,
    (helper, copies): (&Tree<'_>, &[ItemId]),
    repeat: &Repeat<'_>,
) -> bool {
    let (size, logic) = (repeat.shared.size, repeat.shared.logic);
    let is_close = |&item: &ItemId| match home::closest(program, &[host.item, item]) {
        Some(Home::Type(_)) => true,
        Some(Home::Module(module)) => program.item(item).is_some_and(|item| item.owner == module),
        _ => false,
    };
    let is_near = is_close(&helper.item) || copies.iter().any(is_close);
    let enough = if is_near {
        (size >= 8 && logic >= 2) || size >= 12
    } else {
        (size >= 12 && logic >= 4) || (size >= 20 && logic >= 3)
    };
    let arguments = u32::try_from(repeat.arguments.len()).unwrap_or(u32::MAX);
    enough && size >= arguments.saturating_mul(2).saturating_add(4)
}
