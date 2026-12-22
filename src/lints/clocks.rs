use std::collections::{BTreeMap, HashMap, HashSet};

use super::report::{Site, ancestors, legit, subject, summarize_sites};
use super::{Diagnostic, Lint};
use crate::facts::{
    ClockContextKind, ClockUse, FileId, Item, ItemFlags, ItemId, ItemKind, Program,
};

const PROPAGATION_DEPTH: usize = 8;

fn is_pausable_clock(call: &str) -> bool {
    call.starts_with("tokio::time::")
        || call.starts_with("madsim::time::")
        || call.starts_with("madsim_tokio::time::")
}

pub fn check(program: &Program) -> Vec<Diagnostic> {
    if program.clock_uses.is_empty() {
        return Vec::new();
    }
    let context = ClockGraph::build(program);
    let mut tests: BTreeMap<(FileId, Option<ItemId>), Vec<&ClockUse>> = BTreeMap::new();
    for clock in &program.clock_uses {
        if clock
            .holder
            .is_some_and(|holder| is_inside_any(program, holder, &context.skipped))
        {
            continue;
        }
        // Pausing / simulation fakes Tokio's or MadSim's clock only: `std::thread::sleep` still waits.
        if is_pausable_clock(&clock.call)
            && clock
                .holder
                .is_some_and(|holder| is_inside_any(program, holder, &context.paused))
        {
            continue;
        }
        tests
            .entry((clock.file, clock.holder))
            .or_default()
            .push(clock);
    }
    tests
        .into_iter()
        .filter_map(|((file, holder), uses)| report(program, &context, file, holder, uses))
        .collect()
}

struct ClockGraph<'a> {
    paused: HashSet<ItemId>,
    skipped: HashSet<ItemId>,
    real_io: HashMap<ItemId, &'a str>,
    wall_clock: HashMap<ItemId, &'a str>,
}

impl<'a> ClockGraph<'a> {
    fn build(program: &'a Program) -> ClockGraph<'a> {
        let incoming = build_incoming_calls(program);
        let mut paused: HashSet<ItemId> = HashSet::new();
        let mut skipped: HashSet<ItemId> = HashSet::new();
        let mut env_helpers: HashSet<ItemId> = HashSet::new();
        let mut env_candidates: HashSet<ItemId> = HashSet::new();
        let mut real_io: HashMap<ItemId, &'a str> = HashMap::new();
        let mut wall_clock: HashMap<ItemId, &'a str> = HashMap::new();

        let is_test_or_helper =
            |id: ItemId| program.item(id).is_some_and(Item::is_test) || is_test_helper(program, id);

        for ctx in &program.clock_contexts {
            match ctx.kind {
                ClockContextKind::Paused => {
                    paused.insert(ctx.holder);
                }
                ClockContextKind::SkippedTest => {
                    if is_test_or_helper(ctx.holder) {
                        skipped.insert(ctx.holder);
                    }
                }
                ClockContextKind::RealIo => {
                    record_smallest(&mut real_io, ctx.holder, &ctx.call);
                }
                ClockContextKind::WallClock => {
                    if program.item(ctx.holder).is_some_and(|item| !item.is_test()) {
                        record_smallest(&mut wall_clock, ctx.holder, &ctx.call);
                    }
                }
                ClockContextKind::EnvGateHelper => {
                    env_helpers.insert(ctx.holder);
                }
                ClockContextKind::EnvGateCandidate => {
                    env_candidates.insert(ctx.holder);
                }
            }
        }
        propagate_up_set(&incoming, &mut env_helpers, |caller, _| {
            env_candidates.contains(&caller)
        });
        loop {
            let mut changed = false;
            for &(caller, helper) in &program.env_gate_calls {
                if (env_helpers.contains(&helper) || skipped.contains(&helper))
                    && is_test_or_helper(caller)
                    && skipped.insert(caller)
                {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        let mut helper_callees: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        for (&callee, callers) in &incoming {
            if is_test_helper(program, callee) {
                for &caller in callers {
                    helper_callees.entry(caller).or_default().push(callee);
                }
            }
        }

        // Upward: a test calling a helper that pauses Tokio's clock runs paused too.
        propagate_up_set(&incoming, &mut paused, |_, callee| {
            program
                .item(callee)
                .is_none_or(|item| !item.flags.contains(ItemFlags::OWN_TEST))
        });
        // Downward: a test helper whose every caller runs paused runs paused too.
        propagate_down_set(&incoming, &helper_callees, &mut paused);
        // Downward: a test helper whose every caller is `#[ignore]` / env-gated is skipped too.
        propagate_down_set(&incoming, &helper_callees, &mut skipped);

        // Upward: callers of functions doing real I/O or reading the wall clock reach them too.
        propagate_up_map(&incoming, &mut real_io);
        propagate_down_map(&incoming, &helper_callees, &mut real_io);
        propagate_up_map(&incoming, &mut wall_clock);

        ClockGraph {
            paused,
            skipped,
            real_io,
            wall_clock,
        }
    }
}

fn build_incoming_calls(program: &Program) -> HashMap<ItemId, Vec<ItemId>> {
    let mut incoming: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
    let is_fn = |id: ItemId| {
        program
            .item(id)
            .is_some_and(|item| item.kind == ItemKind::Function)
    };
    let mut add = |caller: ItemId, callee: ItemId| {
        if caller != callee && is_fn(caller) && is_fn(callee) {
            incoming.entry(callee).or_default().push(caller);
        }
    };
    for reference in &program.references {
        if let Some(caller) = reference.holder {
            add(caller, reference.item);
        }
    }
    for &(caller, callee) in program.dispatches.iter().chain(&program.test_dispatches) {
        add(caller, callee);
    }
    for list in incoming.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    incoming
}

fn is_test_helper(program: &Program, id: ItemId) -> bool {
    let Some(item) = program.item(id) else {
        return false;
    };
    if item.kind != ItemKind::Function || item.flags.contains(ItemFlags::OWN_TEST) {
        return false;
    }
    item.is_test()
        || program
            .tree
            .package_of(item.owner)
            .is_some_and(|pkg| program.dev_only_packages.contains(&pkg))
}

fn propagate_up_set(
    callers_of: &HashMap<ItemId, Vec<ItemId>>,
    set: &mut HashSet<ItemId>,
    can_step: impl Fn(ItemId, ItemId) -> bool,
) {
    let mut frontier: Vec<ItemId> = set.iter().copied().collect();
    for _ in 0..PROPAGATION_DEPTH {
        let mut next = Vec::new();
        for callee in frontier {
            for &caller in callers_of.get(&callee).into_iter().flatten() {
                if can_step(caller, callee) && set.insert(caller) {
                    next.push(caller);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
}

fn propagate_down<S, V>(
    callers_of: &HashMap<ItemId, Vec<ItemId>>,
    helper_callees: &HashMap<ItemId, Vec<ItemId>>,
    state: &mut S,
    mut frontier: Vec<ItemId>,
    has: impl Fn(&S, ItemId) -> bool,
    consensus: impl Fn(&S, &[ItemId]) -> Option<V>,
    mut insert: impl FnMut(&mut S, ItemId, V),
) {
    for _ in 0..PROPAGATION_DEPTH {
        let mut updates = Vec::new();
        let mut checked: HashSet<ItemId> = HashSet::new();
        for caller in frontier {
            for &callee in helper_callees.get(&caller).into_iter().flatten() {
                if has(state, callee) || !checked.insert(callee) {
                    continue;
                }
                let Some(callers) = callers_of.get(&callee).filter(|c| !c.is_empty()) else {
                    continue;
                };
                if let Some(value) = consensus(state, callers) {
                    updates.push((callee, value));
                }
            }
        }
        if updates.is_empty() {
            break;
        }
        frontier = updates.iter().map(|(id, _)| *id).collect();
        for (callee, value) in updates {
            insert(state, callee, value);
        }
    }
}

fn propagate_down_set(
    callers_of: &HashMap<ItemId, Vec<ItemId>>,
    helper_callees: &HashMap<ItemId, Vec<ItemId>>,
    set: &mut HashSet<ItemId>,
) {
    let initial = set.iter().copied().collect();
    propagate_down(
        callers_of,
        helper_callees,
        set,
        initial,
        |s, id| s.contains(&id),
        |s, callers| callers.iter().all(|c| s.contains(c)).then_some(()),
        |s, id, ()| {
            s.insert(id);
        },
    );
}

fn record_smallest<'a>(map: &mut HashMap<ItemId, &'a str>, key: ItemId, call: &'a str) {
    map.entry(key)
        .and_modify(|existing| {
            if call < *existing {
                *existing = call;
            }
        })
        .or_insert(call);
}

fn propagate_up_map<'a>(
    callers_of: &HashMap<ItemId, Vec<ItemId>>,
    reached: &mut HashMap<ItemId, &'a str>,
) {
    let mut frontier: Vec<ItemId> = reached.keys().copied().collect();
    for _ in 0..PROPAGATION_DEPTH {
        let mut updates: HashMap<ItemId, &'a str> = HashMap::new();
        for callee in frontier {
            let Some(&call) = reached.get(&callee) else {
                continue;
            };
            for &caller in callers_of.get(&callee).into_iter().flatten() {
                if reached.get(&caller).is_none_or(|&existing| call < existing) {
                    record_smallest(&mut updates, caller, call);
                }
            }
        }
        if updates.is_empty() {
            break;
        }
        frontier = updates.keys().copied().collect();
        for (caller, call) in updates {
            record_smallest(reached, caller, call);
        }
    }
}

fn propagate_down_map(
    callers_of: &HashMap<ItemId, Vec<ItemId>>,
    helper_callees: &HashMap<ItemId, Vec<ItemId>>,
    reached: &mut HashMap<ItemId, &str>,
) {
    let initial = reached.keys().copied().collect();
    propagate_down(
        callers_of,
        helper_callees,
        reached,
        initial,
        |m, id| m.contains_key(&id),
        |m, callers| {
            callers
                .iter()
                .all(|c| m.contains_key(c))
                .then(|| callers.iter().filter_map(|c| m.get(c)).copied().min())
                .flatten()
        },
        |m, id, call| {
            m.insert(id, call);
        },
    );
}

/// Whether `holder` or one of its enclosing items is in `set`.
fn is_inside_any(program: &Program, holder: ItemId, set: &HashSet<ItemId>) -> bool {
    ancestors(program, holder).any(|id| set.contains(&id))
}

fn report(
    program: &Program,
    context: &ClockGraph<'_>,
    file: FileId,
    holder: Option<ItemId>,
    uses: Vec<&ClockUse>,
) -> Option<Diagnostic> {
    let path = &program.file(file)?.path;
    let test = subject(program, file, holder)?;
    let waits = uses.iter().any(|clock| !clock.is_now);
    let reads = uses.iter().any(|clock| clock.is_now);
    let real_io = holder.and_then(|id| context.real_io.get(&id).copied());
    let wall_clock = holder.and_then(|id| context.wall_clock.get(&id).copied());
    let wait_context = if real_io.is_some() {
        WaitContext::RealIo
    } else if wall_clock.is_some() {
        WaitContext::WallClock
    } else {
        WaitContext::Normal
    };
    let fix = fix(&test, waits, reads, wait_context);
    let sites = uses
        .into_iter()
        .map(|clock| Site {
            line: clock.line,
            column: clock.column,
            end: clock.end,
            label: &clock.call,
            here: if clock.is_now {
                format!(
                    "`{}` reads the system clock, so what the test sees depends on how fast it runs",
                    clock.call
                )
            } else {
                format!(
                    "`{}` waits in real time, so the test takes that long and races what it waits for",
                    clock.call
                )
            },
        })
        .collect();
    let mut summary = summarize_sites(path, sites, "more call");
    if waits {
        if let Some(io) = real_io {
            summary.notes.push(format!(
                "reaches real I/O (`{io}`), where `#[tokio::test(start_paused = true)]` auto-advances past in-flight I/O"
            ));
        } else if let Some(wc) = wall_clock {
            summary.notes.push(format!(
                "code under test reads `{wc}`, which a paused Tokio clock does not advance"
            ));
        }
    } else if let Some(io) = real_io {
        summary.notes.push(format!(
            "reaches real I/O (`{io}`), so wall-clock `elapsed()` asserts can flake under load"
        ));
    }
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::TimeInTest,
        message: format!("`{test}` uses the real clock: {}", summary.labels),
        key: test,
        location: summary.location,
        evidence: summary.notes,
        fix,
        legit_if: legit(
            Lint::TimeInTest,
            "the test measures real time on purpose, such as a timeout guard, and its margin is wide enough that a slow machine cannot fail it",
        ),
    })
}

#[derive(Clone, Copy)]
enum WaitContext {
    Normal,
    RealIo,
    WallClock,
}

fn fix(test: &str, waits: bool, reads: bool, context: WaitContext) -> String {
    let wait = match context {
        WaitContext::RealIo => {
            "wait for the event the test needs (a channel, `tokio::sync::Notify`) or poll the condition in a bounded loop with a deadline instead of a fixed sleep"
        }
        WaitContext::WallClock => {
            "wait for the event the test needs (a channel, `tokio::sync::Notify`), or give the code under test an injectable clock (or switch it to `tokio::time::Instant` with `#[tokio::test(start_paused = true)]`)"
        }
        WaitContext::Normal => {
            "wait for the event the test needs (a channel, `tokio::sync::Notify`) instead of sleeping, or pause Tokio's clock with `#[tokio::test(start_paused = true)]`"
        }
    };
    let read = if matches!(context, WaitContext::RealIo) {
        "wrap the call in `tokio::time::timeout` with a generous upper bound, or assert on the fast-fail error or request counter instead of wall-clock `elapsed()`"
    } else {
        "give the code under test a clock the test controls instead of reading the system clock"
    };
    match (waits, reads) {
        (true, true) => format!("in `{test}`, {wait}; {read}"),
        (true, false) => format!("in `{test}`, {wait}"),
        _ => format!("in `{test}`, {read}"),
    }
}
