use std::collections::{BTreeMap, BTreeSet};

use super::{GeneratedScope, is_all_generated};
use crate::facts::{ItemKind, NodeId, Program, Visibility};
use crate::graph::{Graph, ThingId};
use crate::lints::report::{HELD_IN_MIND, Tie, circle_report, counted, full_name, legit, listed};
use crate::lints::{Diagnostic, Lint};

#[derive(Default)]
struct Written {
    modules: BTreeSet<NodeId>,
    ties: BTreeMap<(ThingId, ThingId), Tie>,
}

pub fn check(program: &Program, graph: &Graph) -> Vec<Diagnostic> {
    if graph.tangles.is_empty() {
        return Vec::new();
    }
    let mut written: Vec<Written> = graph
        .tangles
        .iter()
        .map(|members| Written {
            modules: members
                .iter()
                .filter_map(|&member| graph.thing(member))
                .map(|thing| thing.home)
                .collect(),
            ties: BTreeMap::new(),
        })
        .collect();
    for usage in &graph.uses {
        if program
            .item(usage.item)
            .is_none_or(|item| item.kind == ItemKind::Type)
        {
            continue;
        }
        let Some(from) = usage.user else { continue };
        let Some(to) = graph.thing_of(usage.item) else {
            continue;
        };
        let Some(tangle) = graph
            .tangle_of(from)
            .filter(|&t| from != to && graph.tangle_of(to) == Some(t))
        else {
            continue;
        };
        let Some(reference) = program.references.get(usage.reference) else {
            continue;
        };
        let Some(written) = written.get_mut(tangle.index()) else {
            continue;
        };
        written.modules.insert(reference.from);
        let tie = written.ties.entry((from, to)).or_default();
        tie.add(program, usage.item, reference, reference.from);
    }
    let mut diagnostics = Vec::new();
    for (members, written) in graph.tangles.iter().zip(written) {
        let non_helper_members = members
            .iter()
            .filter(|&&member| !is_private_free_fn(program, graph, member))
            .count();
        if !is_all_generated(program, &written.modules, GeneratedScope::Direct)
            && !is_single_module_recursion(program, graph, &written.modules, members)
            && !is_static_lookup_table(program, graph, members)
            && (written.modules.len() > 1 || non_helper_members > HELD_IN_MIND)
        {
            diagnostics.push(diagnostic(program, graph, members, &written));
        }
    }
    diagnostics
}

fn is_single_module_recursion(
    program: &Program,
    graph: &Graph,
    modules: &BTreeSet<NodeId>,
    members: &[ThingId],
) -> bool {
    modules.len() == 1
        && members.iter().all(|&member| {
            let Some(item_id) = graph.thing(member).map(|thing| thing.item) else {
                return false;
            };
            program.item(item_id).is_some_and(|item| {
                matches!(item.kind, ItemKind::Function | ItemKind::Constant)
                    || (item.kind == ItemKind::Type && program.trait_ids.contains(&item_id))
            })
        })
}

fn is_private_free_fn(program: &Program, graph: &Graph, member: ThingId) -> bool {
    graph
        .thing(member)
        .and_then(|thing| program.item(thing.item))
        .is_some_and(|item| {
            item.kind == ItemKind::Function && item.visibility == Visibility::Private
        })
}

/// Lower rank is preferred when choosing the thinnest edge to report and cut:
/// cross-module edges first, then same-module non-helper edges, then ties
/// involving a module-private free helper function.
fn tie_rank(program: &Program, graph: &Graph, from: ThingId, to: ThingId) -> u8 {
    let same_module = graph
        .thing(from)
        .zip(graph.thing(to))
        .is_some_and(|(a, b)| a.home == b.home);
    if !same_module {
        0
    } else if is_private_free_fn(program, graph, from) || is_private_free_fn(program, graph, to) {
        2
    } else {
        1
    }
}

fn is_static_lookup_table(program: &Program, graph: &Graph, members: &[ThingId]) -> bool {
    let mut types = 0usize;
    for &member in members {
        match graph
            .thing(member)
            .and_then(|thing| program.item(thing.item))
            .map(|item| item.kind)
        {
            Some(ItemKind::Type) => types += 1,
            Some(ItemKind::Constant) => {}
            _ => return false,
        }
    }
    types <= 1
}

fn diagnostic(
    program: &Program,
    graph: &Graph,
    members: &[ThingId],
    written: &Written,
) -> Diagnostic {
    let mut names: Vec<String> = members
        .iter()
        .filter_map(|&member| full_name(program, graph, member))
        .collect();
    names.sort();
    let ties = written
        .ties
        .iter()
        .filter_map(|(&(from, to), tie)| {
            let names = (
                full_name(program, graph, from)?,
                full_name(program, graph, to)?,
            );
            Some((tie_rank(program, graph, from, to), names, tie))
        })
        .collect();
    let circle = circle_report(program, "knows", ties);
    let mut evidence = vec![format!("members: {}", listed(&names))];
    if written.modules.len() > 1 {
        let mut modules: Vec<String> = written
            .modules
            .iter()
            .map(|&module| program.tree.display(module))
            .collect();
        modules.sort();
        evidence.push(format!("written in: {}", listed(&modules)));
    }
    evidence.extend(circle.evidence);
    let fix = match circle.thinnest {
        Some(thinnest) => format!(
            "cut the circle where it is thinnest: {thinnest}, so move that, or invert the dependency behind a trait or a callback"
        ),
        None => "break the circle: pull the shared core into its own module, or invert one dependency behind a trait or a callback".to_owned(),
    };
    let count = names.len();
    let message = match (written.modules.len(), written.modules.first()) {
        (1, Some(&only)) => format!(
            "{count} things know each other in a circle, all in `{}`",
            program.tree.display(only)
        ),
        _ => format!(
            "{count} things know each other in a circle, across {}",
            counted(written.modules.len(), "module")
        ),
    };
    Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::Tangle,
        key: names.join(","),
        message,
        location: circle.location,
        evidence,
        fix,
        legit_if: legit(
            Lint::Tangle,
            "the circle is one concept, such as a recursive data structure and the functions that walk it",
        ),
    }
}
