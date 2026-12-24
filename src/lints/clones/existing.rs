//! Code that repeats what a function of the workspace already does.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use super::order::{
    can_run_at, can_swap, changed_at, ends_guard, is_used_after, only_reads, run_between, runs_with,
};
use super::params::{fits, type_differences};
use super::render::exact;
use super::tree::{NodeIndex, ROOT, Tree};
use super::unify::{Difference, Shared, Unifier};
use crate::wire::CodeKind;

/// A place in one function whose code is the body of another.
pub struct Repeat<'a> {
    /// The first and the last node that the call would replace.
    pub first: NodeIndex,
    pub last: NodeIndex,
    /// What the call would give, which `last` is or has in it.
    value: NodeIndex,
    pub shared: Shared<'a>,
    /// What the call would pass for each parameter that the helper uses.
    pub arguments: Vec<Argument>,
    /// The helper asks for a parameter that it does not use, for which nothing here says what to
    /// pass.
    pub wants_more: bool,
}

pub struct Argument {
    /// The parameter's local.
    pub param: u32,
    /// Where the host has the value, unless it is a local.
    at: Option<NodeIndex>,
    /// None for code that the facts do not have word for word.
    pub code: Option<String>,
}

/// A place in `host` where the whole body of `helper` is written out, with other code only
/// where `helper` uses a parameter.
pub fn find<'a>(host: &Tree<'a>, helper: &Tree<'a>) -> Option<Repeat<'a>> {
    let body = helper.body();
    // `?` in the helper turns an error into the helper's type first.
    if helper.is_tied(body)
        || (!helper.tried_errors(body).is_empty() && helper.error() != host.error())
    {
        return None;
    }
    let mut gives_nothing = helper.gives_nothing();
    let mut items = helper.body_items();
    if let [.., _, last] = items.as_slice()
        && is_plain_success(helper, *last)
    {
        items.pop();
        gives_nothing = true;
    }
    let (&last, before) = items.split_last()?;
    let repeat = if before.is_empty() {
        expression(host, helper, last)
    } else {
        host.blocks()
            .find_map(|block| statements(host, helper, block, before, last))
    }?;
    // Only async code can await the helper, and a value is no use where it gives none.
    let is_in_closure =
        |at| (host.ancestors(at)).any(|above| host.kind(above) == CodeKind::Closure);
    // How the lifetimes of the signatures are tied matters when the host gives what the helper
    // gives. One that has to outlive another is written with a `:`.
    let is_whole = repeat.first == host.body_items().first().copied().unwrap_or(ROOT);
    let is_tied_otherwise = host.is_end(repeat.value)
        && host.text(ROOT) != helper.text(ROOT)
        && !helper.takes_any_lifetimes()
        && (is_whole || helper.text(ROOT).contains(':'));
    // The host cannot promise what the helper asks of the lifetimes of its `Self`.
    let is_tied_to_self = helper.text(ROOT).contains("self:") && !host.text(ROOT).contains("self:");
    let is_impossible =
        is_tied_otherwise || is_tied_to_self || (helper.is_async() && is_in_closure(repeat.first));
    let is_usable = !is_impossible
        && (!gives_nothing || is_discarded(host, repeat.value))
        && (host.ty_text(repeat.value) != "!" || host.ty(ROOT) == helper.ty(ROOT));
    is_usable.then_some(repeat)
}

/// Whether nothing takes the value of the code.
fn is_discarded(tree: &Tree<'_>, at: NodeIndex) -> bool {
    let above = tree.parent(at);
    let is_last = tree.kids(above).last() == Some(&at);
    match tree.kind(above) {
        CodeKind::Block => !is_last || tree.ty_text(above) == "()",
        _ => tree.ty_text(at) == "()",
    }
}

/// `Ok(())` or `()`.
fn is_plain_success(tree: &Tree<'_>, at: NodeIndex) -> bool {
    let kids = tree.kids(at);
    match tree.kind(at) {
        CodeKind::Sequence => tree.text(at) == "()" && kids.is_empty(),
        CodeKind::Build => {
            tree.text(at) == "core::result::Result::Ok"
                && kids.into_iter().all(|kid| is_plain_success(tree, kid))
        }
        _ => false,
    }
}

fn expression<'a>(host: &Tree<'a>, helper: &Tree<'a>, code: NodeIndex) -> Option<Repeat<'a>> {
    let mut unifier = Unifier::new(host, helper);
    let place = most_alike(&mut unifier, host.body(), code)
        .filter(|&place| unifier.estimate(place, code) * 2 >= helper.size(code))?;
    unifier.unify(place, code);
    let shared = unifier.finish();
    let arguments = one_sided(host, helper, &shared, place..=place)?;
    let wants_more = wants_more(helper, &arguments);
    // The code would leave the host, which a call cannot do; `?` can go after the call.
    (place == host.body() || !host.returns(place)).then_some(Repeat {
        first: place,
        last: place,
        value: place,
        shared,
        arguments,
        wants_more,
    })
}

/// The code in the subtree of the host with the head of `code` and the most in common with it.
fn most_alike(
    unifier: &mut Unifier<'_, '_>,
    from: NodeIndex,
    code: NodeIndex,
) -> Option<NodeIndex> {
    let mut best: Option<(u32, Reverse<NodeIndex>)> = None;
    for at in unifier.a.within(from) {
        if unifier.same_head(at, code) {
            best = best.max(Some((unifier.estimate(at, code), Reverse(at))));
        }
    }
    best.map(|(_, Reverse(at))| at)
}

/// The statements `before` and `last` of the helper in one block of the host.
fn statements<'a>(
    host: &Tree<'a>,
    helper: &Tree<'a>,
    block: NodeIndex,
    before: &[NodeIndex],
    last: NodeIndex,
) -> Option<Repeat<'a>> {
    let kids = host.kids(block);
    let mut from = kids.as_slice();
    loop {
        let (start, rest) = from.split_at_checked(before.len())?;
        let (&first, &end) = (start.first()?, rest.first()?);
        from = from.get(1..)?;
        let mut unifier = Unifier::new(host, helper);
        if !start
            .iter()
            .zip(before)
            .all(|(&x, &y)| unifier.estimate(x, y) * 2 >= helper.size(y))
        {
            continue;
        }
        // The value of the helper may be a part of a statement here.
        let value = result_of(&mut unifier, end, last);
        if unifier.estimate(value, last) * 2 < helper.size(last) {
            continue;
        }
        for (&x, &y) in start.iter().zip(before) {
            unifier.unify(x, y);
        }
        unifier.unify(value, last);
        let acts = start.iter().any(|&at| !only_reads(host, at));
        let ends_the_host = kids.last() == Some(&end) && block == host.body();
        let leaves = start.iter().chain([&end]).any(|&at| host.returns(at));
        if (leaves && !ends_the_host)
            || used_elsewhere(host, start, value)
            || ends_guard(host, first, end)
            || !runs_with(host, first, value, acts)
            // What the last statement does before the value would run before all of it.
            || run_between(host, end, value)
                .into_iter()
                .any(|passed| !start.iter().all(|&at| can_swap(host, at, passed)))
        {
            continue;
        }
        let shared = unifier.finish();
        if let Some(arguments) = one_sided(host, helper, &shared, first..=value) {
            return Some(Repeat {
                first,
                last: end,
                value,
                shared,
                wants_more: wants_more(helper, &arguments),
                arguments,
            });
        }
    }
}

/// The part of a statement of the host that stands for the last expression of the helper.
fn result_of(unifier: &mut Unifier<'_, '_>, statement: NodeIndex, last: NodeIndex) -> NodeIndex {
    let host = unifier.a;
    if unifier.same_head(statement, last) {
        return statement;
    }
    // What a `let` or an assignment takes, not where it puts it.
    let from = match (host.kind(statement), host.kids(statement).last()) {
        (CodeKind::Let | CodeKind::Assign, Some(&value)) => value,
        _ => statement,
    };
    most_alike(unifier, from, last).unwrap_or(statement)
}

/// Whether the host needs a local that the statements before the value bind for anything else
/// than the value.
fn used_elsewhere(host: &Tree<'_>, before: &[NodeIndex], value: NodeIndex) -> bool {
    let bound: BTreeSet<u32> = before.iter().flat_map(|&at| host.binds(at)).collect();
    let after = before.last().map_or(0, |&last| host.end(last));
    (after..host.all().end)
        .filter(|at| !host.within(value).contains(at) && host.kind(*at) == CodeKind::Local)
        .any(|at| host.local(at).is_some_and(|local| bound.contains(&local)))
}

/// What goes before the argument for a parameter, which has the type `ty`: a method call borrows
/// its receiver without a `&`, a function call does not.
fn borrow_for(helper: &Tree<'_>, param: u32, ty: &str) -> &'static str {
    let wanted = helper.local_type(param);
    if helper.local_name(param) == "self" || ty.starts_with('&') || !wanted.starts_with('&') {
        ""
    } else if wanted.starts_with("&mut ") {
        "&mut "
    } else {
        "&"
    }
}

/// Whether the call only borrows or copies what it gets for a parameter.
fn is_lent(helper: &Tree<'_>, param: u32, ty: &str) -> bool {
    helper.local_type(param).starts_with('&') || helper.is_copy(ty)
}

/// What the helper's parameters stand for, if they are all that differs and the call can
/// compute them before the code in `region` runs.
fn one_sided(
    host: &Tree<'_>,
    helper: &Tree<'_>,
    shared: &Shared<'_>,
    region: RangeInclusive<NodeIndex>,
) -> Option<Vec<Argument>> {
    // A generic helper serves a type of the host.
    if type_differences(&shared.types)
        .iter()
        .any(|(_, ty)| ty != "T")
    {
        return None;
    }
    let (first, last) = region.into_inner();
    let end = host.end(last);
    let changed: BTreeSet<u32> = (first..end)
        .filter_map(|at| changed_at(host, at))
        .map(|(local, _)| local)
        .collect();
    // The helper would change a copy of its own.
    let is_lost = |local: u32| {
        changed.contains(&local)
            && !host.local_type(local).contains("&mut")
            && is_used_after(host, first, end, local)
    };
    // Nor would two parameters change together, or can two get one value by `&mut`.
    let is_split = |local: u32| {
        let params = || shared.locals.iter().filter(|&&(x, _)| x == local);
        let is_lent = || params().any(|&(_, y)| helper.local_type(y).starts_with("&mut "));
        params().count() > 1 && (changed.contains(&local) || is_lent())
    };
    let mut arguments: BTreeMap<u32, Argument> = BTreeMap::new();
    for &(x, y) in &shared.locals {
        let borrow = borrow_for(helper, y, host.local_type(x));
        let argument = Argument {
            param: y,
            at: None,
            code: Some(format!("{borrow}{}", host.local_name(x))),
        };
        let uses = |at: &NodeIndex| host.local(*at) == Some(x);
        let is_given = (first..end).filter(uses).any(|at| host.is_moved(at))
            || !is_used_after(host, first, end, x);
        if !helper.is_param(y)
            || !(is_given || is_lent(helper, y, host.local_type(x)))
            || is_lost(x)
            || is_split(x)
            || arguments.insert(y, argument).is_some()
        {
            return None;
        }
    }
    for hole in &shared.holes {
        let (Some(a), Some(b)) = (hole.a, hole.b) else {
            return None;
        };
        let param = helper.local(b).filter(|&local| helper.is_param(local))?;
        // The parameter has one value, however often the helper uses it.
        let is_another = |known: &Argument| {
            !only_reads(host, a)
                || known
                    .at
                    .is_none_or(|at| host.meaning(at) != host.meaning(a))
        };
        // A part of another value stays there.
        let is_given = host.is_moved(a)
            || !matches!(
                host.kind(a),
                CodeKind::Local | CodeKind::Field | CodeKind::Index | CodeKind::Unary
            );
        let ty = host.ty_text(a);
        if hole.what != Difference::Value
            || !fits(ty, helper.local_type(param))
            || !(is_given || is_lent(helper, param, ty))
            || hole.is_inner
            || !can_run_at(host, first, a, &given_before(helper, shared, param))
            || arguments.get(&param).is_some_and(is_another)
        {
            return None;
        }
        arguments.entry(param).or_insert_with(|| Argument {
            param,
            at: Some(a),
            code: exact(host, a)
                .map(|code| format!("{}{code}", borrow_for(helper, param, host.ty_text(a)))),
        });
    }
    Some(arguments.into_values().collect())
}

/// What the call computes before the argument for `param`, as the code does.
fn given_before(helper: &Tree<'_>, shared: &Shared<'_>, param: u32) -> Vec<NodeIndex> {
    let is_before =
        |b| (helper.local(b)).is_some_and(|other| helper.binder(other) < helper.binder(param));
    shared
        .holes
        .iter()
        .filter(|hole| hole.b.is_some_and(is_before))
        .filter_map(|hole| hole.a)
        .collect()
}

/// Whether the helper has a parameter besides `self` that none of the arguments is for.
fn wants_more(helper: &Tree<'_>, arguments: &[Argument]) -> bool {
    let is_passed = |param: NodeIndex| {
        let local = helper.only_kid(param).and_then(|name| helper.local(name));
        local.is_some_and(|local| {
            helper.local_name(local) == "self"
                || arguments.iter().any(|argument| argument.param == local)
        })
    };
    !helper.params().into_iter().all(is_passed)
}
