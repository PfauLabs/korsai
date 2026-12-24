//! Whether code does the same when it runs earlier or later than it is written.

use std::collections::BTreeSet;

use rustc_hash::{FxHashMap, FxHashSet};

use super::names::{may_borrow, type_parts};
use super::tree::{Habits, NodeIndex, ROOT, Tree};
use crate::wire::{CodeFlags, CodeKind, DROPS_TEMPORARY, DROPS_VALUE};

/// Modules of the standard library whose functions only work with what they are given.
const PLAIN: [&str; 8] = [
    "~string",
    "core::",
    "alloc::",
    "std::collections::",
    "std::path::",
    "std::ffi::",
    "std::f32::",
    "std::f64::",
];
/// Those among them that read or change what other code holds too.
const SHARED: [&str; 7] = [
    "core::cell::",
    "core::sync::",
    "core::future::",
    "core::task::",
    "core::ptr::",
    "core::intrinsics::",
    "core::hint::",
];
/// Functions that ask the file system, count owners, or end a value on purpose.
const ASKING: [&str; 15] = [
    "drop",
    "forget",
    "exists",
    "try_exists",
    "is_file",
    "is_dir",
    "is_symlink",
    "metadata",
    "symlink_metadata",
    "canonicalize",
    "read_dir",
    "read_link",
    "strong_count",
    "weak_count",
    "try_unwrap",
];
/// Methods that run code of the type they make.
const CONVERTING: [&str; 7] = [
    "default", "from", "into", "try_from", "try_into", "from_str", "parse",
];
const PANICKING: [&str; 10] = [
    "unwrap",
    "expect",
    "unwrap_err",
    "expect_err",
    "split_at",
    "chunks",
    "chunks_exact",
    "windows",
    "step_by",
    "copy_from_slice",
];

/// Methods of `Command` that only fill it in.
const PREPARING: [&str; 9] = [
    "new",
    "arg",
    "args",
    "env",
    "envs",
    "current_dir",
    "stdin",
    "stdout",
    "stderr",
];

/// Reads what calls do off `trees`, the functions of the workspace that a call surely runs.
pub fn habits<'a>(trees: &[&Tree<'a>]) -> Habits<'a> {
    let labels: FxHashSet<u32> = trees.iter().map(|tree| tree.token).collect();
    let mut callers: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    let (mut acting, mut timing, mut panicking) = (Vec::new(), Vec::new(), Vec::new());
    for tree in trees {
        let body = tree.body();
        let is_own =
            |at: NodeIndex| tree.kind(at) == CodeKind::Call && labels.contains(&tree.label(at));
        for at in tree.within(body).filter(|&at| is_own(at)) {
            callers.entry(tree.label(at)).or_default().push(tree.token);
        }
        let is_quiet = |at: NodeIndex| {
            is_own(at)
                // They leave this function, not the one that calls it.
                || matches!(
                    tree.kind(at),
                    CodeKind::Try
                        | CodeKind::Return
                        | CodeKind::Break
                        | CodeKind::Continue
                        | CodeKind::LetElse
                )
                || is_quiet_at(tree, at, body)
        };
        if !tree.within(body).all(is_quiet) {
            acting.push(tree.token);
        }
        if reads_clock(tree, body) {
            timing.push(tree.token);
        }
        if may_panic(tree, body) {
            panicking.push(tree.token);
        }
    }
    // What calls such a function does the same.
    let spread = |from: Vec<u32>| {
        let mut found: FxHashSet<u32> = from.iter().copied().collect();
        let mut stack = from;
        while let Some(callee) = stack.pop() {
            for &caller in callers.get(&callee).into_iter().flatten() {
                if found.insert(caller) {
                    stack.push(caller);
                }
            }
        }
        found
    };
    let acting = spread(acting);
    let busy = trees
        .iter()
        .filter(|tree| {
            tree.flags.contains(CodeFlags::FOREIGN_TRAIT) && acting.contains(&tree.token)
        })
        .map(|tree| made_type(tree.ty_text(ROOT)))
        .collect();
    Habits {
        plain: trees
            .iter()
            .filter(|tree| !acting.contains(&tree.token))
            .map(|tree| tree.label_text(tree.token))
            .collect(),
        timing: spread(timing),
        panicking: spread(panicking),
        copies: trees.iter().flat_map(|tree| copied_types(tree)).collect(),
        busy,
    }
}

fn copied_types<'t, 'a>(tree: &'t Tree<'a>) -> impl Iterator<Item = &'a str> + 't {
    let is_behind = |&at: &NodeIndex| {
        let is_part = matches!(tree.kind(at), CodeKind::Field | CodeKind::Index);
        let base = tree.base_local(at);
        (is_part || tree.is_deref(at))
            && base.is_some_and(|local| tree.local_type(local).starts_with('&'))
    };
    let places = tree.all().filter(is_behind);
    let copied = places.filter(|&at| tree.is_moved(at) && !tree.ty_text(at).contains("&mut"));
    copied.map(|at| tree.ty_text(at))
}

/// Whether the code only computes a value from locals and constants: run twice, or never, it
/// changes nothing, and what it gives depends on nothing out of sight. A panic aside.
pub fn only_reads(tree: &Tree<'_>, index: NodeIndex) -> bool {
    tree.within(index).all(|at| is_quiet_at(tree, at, index))
}

/// Whether the node itself changes nothing but locals of the code at `whole`, and asks
/// nothing outside.
fn is_quiet_at(tree: &Tree<'_>, at: NodeIndex, whole: NodeIndex) -> bool {
    match tree.kind(at) {
        CodeKind::Call => is_plain_call(tree, at),
        CodeKind::Macro => {
            let text = tree.text(at);
            ["alloc::", "core::macros::matches", "serde_json::"]
                .iter()
                .any(|start| text.starts_with(start))
        }
        // It runs when something calls it.
        CodeKind::Local | CodeKind::Field | CodeKind::Index => {
            let ty = tree.ty_text(at);
            !(ty.contains("{closure") || ty.contains("fn(") || hands_on(tree, at))
        }
        CodeKind::FunctionPath => {
            let text = tree.text(at);
            tree.is_plain(at) || PLAIN.iter().any(|start| text.starts_with(start))
        }
        CodeKind::Constant => !["Cell", "Atomic", "Mutex", "RwLock", "Lock", "Once"]
            .iter()
            .any(|name| tree.ty_text(at).contains(name)),
        CodeKind::Borrow if tree.text(at) == "&" => true,
        CodeKind::Borrow | CodeKind::Assign | CodeKind::AssignOp => tree
            .kids(at)
            .first()
            .is_some_and(|&place| is_own(tree, place, whole)),
        CodeKind::Let => tree.text(at).is_empty(),
        CodeKind::LetElse
        | CodeKind::CallValue
        | CodeKind::Await
        | CodeKind::Try
        | CodeKind::Return
        | CodeKind::Break
        | CodeKind::Continue
        | CodeKind::Unsafe
        | CodeKind::Other
        | CodeKind::Item => false,
        _ => true,
    }
}

/// Whether the place is a part of a value that the code at `whole` makes itself: a local of
/// its own, or a value without a name that methods fill in.
fn is_own(tree: &Tree<'_>, place: NodeIndex, whole: NodeIndex) -> bool {
    if let Some(local) = tree.base_local(place) {
        return tree
            .binder(local)
            .is_some_and(|binder| tree.within(whole).contains(&binder))
            && !may_borrow(tree.local_type(local));
    }
    let mut at = place;
    loop {
        let is_made = matches!(tree.kind(at), CodeKind::Call | CodeKind::Build);
        if is_made && !may_borrow(tree.ty_text(at)) {
            return true;
        }
        match (tree.kind(at), tree.kids(at).first()) {
            (CodeKind::Call | CodeKind::Borrow, Some(&first)) => at = first,
            _ => return false,
        }
    }
}

/// Whether a call does nothing but give a value.
fn is_plain_call(tree: &Tree<'_>, call: NodeIndex) -> bool {
    if tree.is_plain(call) {
        return true;
    }
    let text = tree.text(call);
    let name = text.rsplit("::").next().unwrap_or(text);
    let starts = |list: &[&str]| list.iter().any(|start| text.starts_with(start));
    if text.starts_with("std::process::") {
        return PREPARING.contains(&name);
    }
    if !starts(&PLAIN) || starts(&SHARED) || ASKING.contains(&name) {
        return false;
    }
    if CONVERTING.contains(&name) {
        let made = tree.ty_text(call);
        return !made.contains('$') && !tree.is_busy(made_type(made));
    }
    // An iterator of somebody else does its work here.
    !text.starts_with("core::iter::")
        || tree
            .kids(call)
            .iter()
            .all(|&kid| tree.kind(kid) == CodeKind::Closure || is_known(tree.ty_text(kid)))
}

/// Whether the code can run at any time, or never, and nobody would know.
pub fn is_harmless(tree: &Tree<'_>, index: NodeIndex) -> bool {
    only_reads(tree, index) && !may_panic(tree, index)
}

/// Whether the code may stop the function by a panic, overflows aside.
fn may_panic(tree: &Tree<'_>, index: NodeIndex) -> bool {
    tree.within(index).any(|at| may_panic_at(tree, at))
}

fn has_panicking_call(tree: &Tree<'_>, index: NodeIndex) -> bool {
    tree.within(index)
        .any(|at| tree.kind(at) == CodeKind::Call && may_panic_at(tree, at))
}

fn may_panic_at(tree: &Tree<'_>, at: NodeIndex) -> bool {
    match tree.kind(at) {
        CodeKind::Index => true,
        CodeKind::Call => {
            let name = tree.text(at).rsplit("::").next().unwrap_or_default();
            PANICKING.contains(&name) || tree.is_panicking(at)
        }
        CodeKind::Binary | CodeKind::AssignOp => {
            tree.text(at).starts_with(['/', '%'])
                && !tree.ty_text(at).starts_with('f')
                && tree
                    .kids(at)
                    .last()
                    .is_none_or(|&by| tree.kind(by) != CodeKind::Literal || tree.text(by) == "0")
        }
        _ => false,
    }
}

/// A local, and the field of it that the code goes to, if it goes to one.
type Part = (u32, Option<u32>);

/// Whether the parts have something in common.
fn overlap((x, field_x): Part, (y, field_y): Part) -> bool {
    x == y
        && match (field_x, field_y) {
            (Some(field_x), Some(field_y)) => field_x == field_y,
            _ => true,
        }
}

/// The part of a local that the code around its use at `leaf` is about.
fn part_at(tree: &Tree<'_>, leaf: NodeIndex) -> Option<Part> {
    let local = tree.local(leaf)?;
    let field = tree
        .ancestors(leaf)
        .skip(1)
        .find(|&above| !tree.is_deref(above))
        .filter(|&above| tree.kind(above) == CodeKind::Field)
        .map(|field| tree.label(field));
    Some((local, field))
}

/// The parts of locals that the code uses.
fn used<'t>(tree: &'t Tree<'_>, index: NodeIndex) -> impl Iterator<Item = Part> + 't {
    tree.within(index)
        .filter(|&at| tree.kind(at) == CodeKind::Local)
        .filter_map(|at| part_at(tree, at))
}

/// The parts of locals whose values the code may change, or what they point to.
fn changed_parts(tree: &Tree<'_>, index: NodeIndex) -> BTreeSet<Part> {
    tree.within(index)
        // A place alone is only looked up.
        .filter(|&at| at != index || tree.is_written(at))
        .filter_map(|at| changed_at(tree, at))
        .collect()
}

/// The locals whose values the code may change, or what they point to.
pub fn changed(tree: &Tree<'_>, index: NodeIndex) -> BTreeSet<u32> {
    changed_parts(tree, index)
        .into_iter()
        .map(|(local, _)| local)
        .collect()
}

/// The part of a local that is changed through the use of it at the node.
pub fn changed_at(tree: &Tree<'_>, at: NodeIndex) -> Option<Part> {
    let is_place = matches!(
        tree.kind(at),
        CodeKind::Local | CodeKind::Field | CodeKind::Index
    );
    if !is_place || !(tree.is_written(at) || hands_on(tree, at)) {
        return None;
    }
    // The first leaf of a place is its local, when it has one.
    tree.base_local(at)?;
    let leaf = tree
        .within(at)
        .find(|&leaf| tree.kind(leaf) == CodeKind::Local)?;
    part_at(tree, leaf)
}

/// Whether code after `end` uses the local, or the next round of a loop around `first` does.
pub fn is_used_after(tree: &Tree<'_>, first: NodeIndex, end: NodeIndex, local: u32) -> bool {
    let is_use = |at: NodeIndex| tree.kind(at) == CodeKind::Local && tree.local(at) == Some(local);
    let binder = tree.binder(local);
    (end..tree.all().end).any(is_use)
        || tree.ancestors(first).skip(1).any(|above| {
            matches!(
                tree.kind(above),
                CodeKind::Loop | CodeKind::While | CodeKind::For | CodeKind::Closure
            ) && binder.is_none_or(|binder| !tree.within(above).contains(&binder))
        })
}

/// Whether a function with the statements from `first` to `last` would end a lock guard or the
/// like before code that runs while it lives now.
pub fn ends_guard(tree: &Tree<'_>, first: NodeIndex, last: NodeIndex) -> bool {
    let end = tree.end(last);
    let around = tree.kids(tree.parent(first));
    let is_kept = |local: u32| {
        !is_used_after(tree, first, end, local)
            && !(first..end).any(|at| tree.local(at) == Some(local) && tree.is_moved(at))
    };
    let is_guard = |&at: &NodeIndex| {
        let (pattern, text) = (tree.kids(at).first().copied(), tree.text(at));
        // `lock().unwrap()` has another guard on the way, and a plain value of it is none.
        let holds = |local| {
            text == DROPS_VALUE || (text == DROPS_TEMPORARY && may_borrow(tree.local_type(local)))
        };
        (first..end).contains(&at)
            && tree.kind(at) == CodeKind::Let
            && pattern
                .is_some_and(|names| tree.binds(names).any(|name| holds(name) && is_kept(name)))
    };
    (around.iter()).any(|&at| at >= end && !only_reads(tree, at)) && around.iter().any(is_guard)
}

/// Whether the place is a `&mut`, or holds one, that something else gets.
fn hands_on(tree: &Tree<'_>, place: NodeIndex) -> bool {
    tree.ty_text(place).contains("&mut")
        && tree.ancestors(place).nth(1).is_none_or(|above| {
            let goes_on = matches!(tree.kind(above), CodeKind::Field | CodeKind::Index);
            !goes_on && !tree.is_deref(above)
        })
}

/// Whether the code uses none of the `changed` parts.
fn are_apart(tree: &Tree<'_>, index: NodeIndex, changed: &BTreeSet<Part>) -> bool {
    used(tree, index).all(|part| !changed.iter().any(|&other| overlap(part, other)))
}

/// Whether `x` and `y` do the same in either order: neither uses what the other binds, and
/// at most one of them does more than read, nothing that the other needs. Two that only read may
/// both panic, which stops the function either way, but not both in a call with a message of its
/// own.
pub fn can_swap(tree: &Tree<'_>, x: NodeIndex, y: NodeIndex) -> bool {
    let uses = |by: NodeIndex, of: NodeIndex| {
        let bound: BTreeSet<u32> = tree.binds(of).collect();
        tree.uses(by).any(|local| bound.contains(&local))
    };
    let passes = |reader: NodeIndex, other: NodeIndex| {
        is_harmless(tree, reader) && are_apart(tree, reader, &changed_parts(tree, other))
    };
    // What a clock is there to measure must stay on its side.
    let times = |clock: NodeIndex, other: NodeIndex| {
        reads_clock(tree, clock)
            && tree.within(other).any(|at| {
                matches!(
                    tree.kind(at),
                    CodeKind::Call
                        | CodeKind::Macro
                        | CodeKind::Loop
                        | CodeKind::While
                        | CodeKind::For
                )
            })
    };
    !uses(x, y)
        && !uses(y, x)
        && !times(x, y)
        && !times(y, x)
        && (passes(x, y)
            || passes(y, x)
            || (only_reads(tree, x)
                && only_reads(tree, y)
                && !(has_panicking_call(tree, x) && has_panicking_call(tree, y))))
}

fn reads_clock(tree: &Tree<'_>, index: NodeIndex) -> bool {
    tree.within(index).any(|at| {
        tree.kind(at) == CodeKind::Call
            // One that only waits hands out no time.
            && (tree.is_timing(at) && !gives_nothing(tree.ty_text(at))
                || matches!(
                    tree.text(at).rsplit("::").next(),
                    Some("now" | "elapsed" | "now_utc" | "now_local")
                ))
    })
}

/// Whether the code gives the same wherever the function runs it, whatever other steps the
/// function gets: nothing can change what it reads.
pub fn is_fixed(tree: &Tree<'_>, index: NodeIndex) -> bool {
    let is_open = |local: u32| tree.local_type(local).contains("&mut");
    is_harmless(tree, index)
        && !tree.uses(index).any(is_open)
        && are_apart(tree, index, &changed_parts(tree, tree.body()))
}

/// Whether the statement is a `let` that writes nothing and leaves nothing.
pub fn only_names(tree: &Tree<'_>, statement: NodeIndex) -> bool {
    tree.kind(statement) == CodeKind::Let
        && tree.kids(statement).len() == 2
        && !tree
            .within(statement)
            .any(|at| writes_at(tree, at) || tree.kind(at) == CodeKind::Try)
}

fn writes_at(tree: &Tree<'_>, index: NodeIndex) -> bool {
    match tree.kind(index) {
        CodeKind::Assign
        | CodeKind::AssignOp
        | CodeKind::Return
        | CodeKind::Break
        | CodeKind::Continue
        | CodeKind::Await
        | CodeKind::Unsafe => true,
        CodeKind::Borrow => tree.text(index) != "&",
        _ => false,
    }
}

/// The code that runs after the statement or expression before `from` and before `at`.
pub fn run_between(tree: &Tree<'_>, from: NodeIndex, at: NodeIndex) -> Vec<NodeIndex> {
    let mut passed = Vec::new();
    let mut below = at;
    for above in tree.ancestors(at).skip(1) {
        let kids = tree.kids(above);
        let place = kids.iter().position(|&kid| kid == below).unwrap_or(0);
        let earlier = kids.iter().enumerate().filter(|&(other, &kid)| {
            kid >= from
                && match tree.kind(above) {
                    // The right side runs first.
                    CodeKind::Assign => other > place,
                    CodeKind::AssignOp => other != place,
                    // One branch runs.
                    CodeKind::If => other == 0 && place != 0,
                    _ => other < place,
                }
        });
        for (_, &kid) in earlier {
            if tree.kind(kid) == CodeKind::Arm {
                // The guards of the arms before this one ran, their code did not.
                let parts = tree.kids(kid);
                passed.extend(
                    parts
                        .get(1..parts.len().saturating_sub(1))
                        .into_iter()
                        .flatten(),
                );
            } else if tree.kind(kid) != CodeKind::Pattern {
                passed.push(kid);
            }
        }
        if above < from {
            break;
        }
        below = above;
    }
    passed
}

/// Whether the code at `at` gives the same when it runs right before `from`, once: `from`
/// starts a statement or expression around it or before it. A name that a `let` between them
/// gives has to be computed there too. The code `with` it moves along and still runs before it.
pub fn can_run_at(tree: &Tree<'_>, from: NodeIndex, at: NodeIndex, with: &[NodeIndex]) -> bool {
    runs_at(tree, from, at, with, &mut BTreeSet::new())
}

/// [`can_run_at`]; the `seen` names are looked at already.
fn runs_at(
    tree: &Tree<'_>,
    from: NodeIndex,
    at: NodeIndex,
    with: &[NodeIndex],
    seen: &mut BTreeSet<NodeIndex>,
) -> bool {
    let names_used: BTreeSet<u32> = tree.uses(at).collect();
    let reads = is_harmless(tree, at);
    let is_name = |statement: NodeIndex| {
        tree.kind(statement) == CodeKind::Let
            && tree
                .binds(statement)
                .any(|local| names_used.contains(&local))
    };
    let (names, passed): (Vec<_>, Vec<_>) = run_between(tree, from, at)
        .into_iter()
        .partition(|&statement| is_name(statement));
    let is_kept = if runs_with(tree, from, at, !reads) {
        passed
            .into_iter()
            .all(|passed| passes(tree, at, passed, with))
    } else {
        // In a loop, all of it may run before the code does.
        let around = tree.parent(from);
        let changed: BTreeSet<Part> = tree
            .kids(around)
            .into_iter()
            .filter(|&kid| kid >= from && kid <= at)
            .flat_map(|kid| changed_parts(tree, kid))
            .collect();
        reads && are_apart(tree, at, &changed)
    };
    is_kept
        && names.into_iter().all(|statement| {
            !seen.insert(statement)
                || (tree.kids(statement).last())
                    .is_some_and(|&value| runs_at(tree, from, value, with, seen))
        })
}

/// Whether the code at `at` can go before `other`, a part of which may go `with` it.
fn passes(tree: &Tree<'_>, at: NodeIndex, other: NodeIndex, with: &[NodeIndex]) -> bool {
    let only_holds = matches!(
        tree.kind(other),
        CodeKind::Build | CodeKind::FieldInit | CodeKind::Sequence
    );
    with.contains(&other)
        || (only_holds && (tree.kids(other).into_iter()).all(|kid| passes(tree, at, kid, with)))
        || can_swap(tree, at, other)
}

/// Whether the value of `let name = value` can stand at the one place `used_at` that uses the
/// name.
pub fn can_stand_at(tree: &Tree<'_>, statement: NodeIndex, used_at: NodeIndex) -> bool {
    let Some(&value) = tree.kids(statement).last() else {
        return false;
    };
    let reads = is_harmless(tree, value) && tree.text(statement).is_empty();
    // It would be dropped at the end of the statement, not of the block; what a call takes
    // is the call's to drop.
    let is_taken = || {
        let above = tree.parent(used_at);
        match tree.kind(above) {
            CodeKind::Call => tree.kids(above).first() != Some(&used_at),
            CodeKind::Build | CodeKind::FieldInit | CodeKind::Return => true,
            _ => false,
        }
    };
    let drops_the_same = match tree.text(statement) {
        DROPS_TEMPORARY => false,
        DROPS_VALUE => is_taken(),
        _ => true,
    };
    drops_the_same
        && !tree.within(value).any(|at| writes_at(tree, at))
        && runs_with(tree, statement, used_at, !reads)
        && run_between(tree, tree.end(statement), used_at)
            .into_iter()
            .all(|passed| can_swap(tree, value, passed))
}

/// Whether `inner`, somewhere after the start of `first`, runs once when `first` does: it is
/// in no loop or closure and, if it `acts`, in no branch either.
pub fn runs_with(tree: &Tree<'_>, first: NodeIndex, inner: NodeIndex, acts: bool) -> bool {
    let around = tree.parent(first);
    let mut below = inner;
    for above in tree
        .ancestors(inner)
        .skip(1)
        .take_while(|&above| above != around)
    {
        let is_first = tree.kids(above).first() == Some(&below);
        let apart = match tree.kind(above) {
            CodeKind::Loop | CodeKind::While | CodeKind::Closure => true,
            CodeKind::For => tree.kids(above).get(1) != Some(&below),
            CodeKind::If | CodeKind::Match => acts && !is_first,
            CodeKind::LetElse => acts && tree.kids(above).get(2) == Some(&below),
            CodeKind::Binary => acts && !is_first && matches!(tree.text(above), "&&" | "||"),
            _ => false,
        };
        if apart {
            return false;
        }
        below = above;
    }
    true
}

/// The type that a conversion makes, without `Result` around it and without arguments.
fn made_type(ty: &str) -> &str {
    let ty = ty.strip_prefix("core::result::Result<").unwrap_or(ty);
    ty.split(['<', ',']).next().unwrap_or(ty)
}

fn gives_nothing(ty: &str) -> bool {
    ty == "()" || ty.starts_with("core::result::Result<(),")
}

/// Whether the type is made of types of the standard library that hold no way to the outside.
fn is_known(ty: &str) -> bool {
    ![
        "dyn ",
        "impl ",
        "std::io::",
        "std::fs::",
        "std::net::",
        "std::process::",
        "std::sync::",
    ]
    .iter()
    .any(|mark| ty.contains(mark))
        && type_parts(ty).into_iter().all(|part| {
            !part.starts_with('$')
                && (!part.contains("::")
                    || part.starts_with('{')
                    || ["core::", "alloc::", "std::"]
                        .iter()
                        .any(|krate| part.starts_with(krate)))
        })
}
