use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use super::{GeneratedScope, is_all_generated};
use crate::facts::{
    ItemFlags, ItemId, ItemKind, NodeId, NodeKind, Program, RefFlags, Reference, Tree,
};
use crate::graph::circles;
use crate::lints::report::{Tie, circle_report, clickable, counted, legit, listed};
use crate::lints::{Diagnostic, Lint, Location};

pub fn check(program: &Program) -> Vec<Diagnostic> {
    let tree = &program.tree;
    let mut ties: BTreeMap<NodeId, BTreeMap<(NodeId, NodeId), Tie>> = BTreeMap::new();
    for reference in program
        .references
        .iter()
        .filter(|r| !r.flags.intersects(RefFlags::TEST | RefFlags::FOREIGN_MACRO))
    {
        let Some(item) = program.item(reference.item) else {
            continue;
        };
        if item.in_test_scope() || item.kind == ItemKind::Type {
            continue;
        }
        if let Some((parent, user, used)) = siblings(tree, reference.from, item.owner) {
            if is_split_inherent_method(program, reference.item, user) {
                continue;
            }
            ties.entry(parent)
                .or_default()
                .entry((user, used))
                .or_default()
                .add(program, reference.item, reference, user);
        }
    }
    let mut diagnostics = Vec::new();
    for (parent, ties) in ties {
        let mut children: Vec<NodeId> = ties.keys().flat_map(|&(a, b)| [a, b]).collect();
        children.sort();
        children.dedup();
        let mut uses = vec![Vec::new(); children.len()];
        for &(user, used) in ties.keys() {
            if let (Ok(user), Ok(used)) =
                (children.binary_search(&user), children.binary_search(&used))
                && let Some(list) = uses.get_mut(user)
            {
                list.push(used);
            }
        }
        for circle in circles(&uses) {
            let members: Vec<NodeId> = circle
                .into_iter()
                .filter_map(|at| children.get(at).copied())
                .collect();
            if !is_all_generated(program, &members, GeneratedScope::WithSubmodules) {
                diagnostics.push(diagnostic(program, parent, &members, &ties));
            }
        }
    }
    diagnostics
}

fn is_split_inherent_method(program: &Program, item_id: ItemId, user: NodeId) -> bool {
    let Some(item) = program.item(item_id) else {
        return false;
    };
    if item.kind != ItemKind::Function || item.flags.contains(ItemFlags::TRAIT_IMPL) {
        return false;
    }
    let Some(parent_id) = item.parent else {
        return false;
    };
    let Some(parent) = program.item(parent_id) else {
        return false;
    };
    parent.kind == ItemKind::Type
        && program.tree.package_of(parent.owner) == program.tree.package_of(user)
        && (program.tree.is_within(parent.owner, user)
            || (program.tree.is_within(user, parent.owner)
                && program.tree.is_within(item.owner, parent.owner)))
}

/// Precomputed structural sibling-module edge counts and per-holder reference index for
/// checking whether moving an `impl` block closes a cycle of sibling modules.
pub(super) struct MoveCycleIndex {
    refs_by_holder: HashMap<ItemId, Vec<usize>>,
    edge_counts: HashMap<(NodeId, NodeId), BTreeMap<NodeId, usize>>,
}

pub(super) struct BlockRefs {
    reached: BTreeSet<NodeId>,
    counts: HashMap<(NodeId, NodeId, NodeId), usize>,
}

impl MoveCycleIndex {
    pub(super) fn new(program: &Program) -> Self {
        let mut refs_by_holder: HashMap<ItemId, Vec<usize>> = HashMap::new();
        let mut edge_counts: HashMap<(NodeId, NodeId), BTreeMap<NodeId, usize>> = HashMap::new();
        for (index, reference) in program.references.iter().enumerate() {
            if reference.flags.contains(RefFlags::TEST) {
                continue;
            }
            let Some(holder) = reference.holder else {
                continue;
            };
            refs_by_holder.entry(holder).or_default().push(index);
            if !is_structural(program, reference) {
                continue;
            }
            if let (Some(from), Some(to)) = (home(program, holder), home(program, reference.item))
                && let Some((common, from, to)) = siblings(&program.tree, from, to)
            {
                *edge_counts
                    .entry((common, from))
                    .or_default()
                    .entry(to)
                    .or_default() += 1;
            }
        }
        Self {
            refs_by_holder,
            edge_counts,
        }
    }

    pub(super) fn refs_of(&self, holder: ItemId) -> &[usize] {
        self.refs_by_holder.get(&holder).map_or(&[], Vec::as_slice)
    }

    pub(super) fn block_refs(&self, program: &Program, holders: &[ItemId]) -> BlockRefs {
        let mut reached = BTreeSet::new();
        let mut counts: HashMap<(NodeId, NodeId, NodeId), usize> = HashMap::new();
        for &holder in holders {
            let from = home(program, holder);
            for &ref_index in self.refs_of(holder) {
                let Some(reference) = program.references.get(ref_index) else {
                    continue;
                };
                if !is_structural(program, reference) {
                    continue;
                }
                let Some(to) = home(program, reference.item) else {
                    continue;
                };
                reached.insert(to);
                if let Some(from) = from
                    && let Some((common, from, to)) = siblings(&program.tree, from, to)
                {
                    *counts.entry((common, from, to)).or_default() += 1;
                }
            }
        }
        BlockRefs { reached, counts }
    }

    /// The circle of sibling modules that moving the items of an `impl` block into `destination`
    /// closes, from the module that holds `destination` back to it: a module that the items use
    /// reaches `destination` through the code that stays. A
    /// reference outside an item, such as a `use` line or the header of an `impl`, counts on neither
    /// side. An inherent method counts as code of its type's module, wherever it is written.
    pub(super) fn move_closes_circle(
        &self,
        tree: &Tree,
        destination: NodeId,
        block: &BlockRefs,
    ) -> Option<Vec<NodeId>> {
        let mut tried = BTreeSet::new();
        for &module in &block.reached {
            let Some((parent, target, start)) = siblings(tree, destination, module) else {
                continue;
            };
            if !tried.insert((parent, start)) {
                continue;
            }
            let mut came_from: BTreeMap<NodeId, NodeId> = BTreeMap::new();
            let mut seen = BTreeSet::from([start]);
            let mut queue = VecDeque::from([start]);
            while let Some(at) = queue.pop_front() {
                if at == target {
                    let mut circle = vec![target];
                    let mut back = at;
                    while let Some(&previous) = came_from.get(&back) {
                        circle.push(previous);
                        back = previous;
                    }
                    circle.push(target);
                    circle.reverse();
                    return Some(circle);
                }
                for (&next, &total) in self.edge_counts.get(&(parent, at)).into_iter().flatten() {
                    let excluded = block.counts.get(&(parent, at, next)).copied().unwrap_or(0);
                    if total > excluded && seen.insert(next) {
                        came_from.insert(next, at);
                        queue.push_back(next);
                    }
                }
            }
        }
        None
    }
}

fn is_structural(program: &Program, reference: &Reference) -> bool {
    !reference
        .flags
        .intersects(RefFlags::TEST | RefFlags::FOREIGN_MACRO)
        && reference
            .holder
            .and_then(|holder| program.item(holder))
            .is_some_and(|holder| holder.kind != ItemKind::Impl)
        && program
            .item(reference.item)
            .is_some_and(|item| !item.is_test() && item.kind != ItemKind::Impl)
}

fn home(program: &Program, item_id: ItemId) -> Option<NodeId> {
    let item = program.item(item_id)?;
    let type_home = item
        .parent
        .and_then(|parent| program.item(parent))
        .filter(|parent| {
            item.kind == ItemKind::Function
                && !item.flags.contains(ItemFlags::TRAIT_IMPL)
                && parent.kind == ItemKind::Type
                && program.tree.package_of(parent.owner) == program.tree.package_of(item.owner)
        });
    Some(type_home.map_or(item.owner, |parent| parent.owner))
}

fn siblings(tree: &Tree, a: NodeId, b: NodeId) -> Option<(NodeId, NodeId, NodeId)> {
    let parent = tree.common_ancestor(a, b);
    if parent == a || parent == b || tree.node(parent)?.kind == NodeKind::Workspace {
        return None;
    }
    let child = |of: NodeId| {
        tree.ancestors(of)
            .find(|&node| tree.parent(node) == Some(parent))
    };
    Some((parent, child(a)?, child(b)?))
}

fn diagnostic(
    program: &Program,
    parent: NodeId,
    members: &[NodeId],
    ties: &BTreeMap<(NodeId, NodeId), Tie>,
) -> Diagnostic {
    let tree = &program.tree;
    let name = |module: NodeId| tree.node(module).map(|node| node.name.clone());
    let mut names: Vec<String> = members.iter().filter_map(|&member| name(member)).collect();
    names.sort();
    let mut keys: Vec<String> = members.iter().map(|&m| tree.display(m)).collect();
    keys.sort();
    let inside = ties
        .iter()
        .filter(|((user, used), _)| members.contains(user) && members.contains(used))
        .filter_map(|(&(user, used), tie)| Some((0, (name(user)?, name(used)?), tie)))
        .collect();
    let circle = circle_report(program, "uses", inside);
    let mut evidence = vec![format!("members: {}", listed(&names))];
    evidence.extend(circle.evidence);
    let fix = match circle.thinnest {
        Some(thinnest) => format!(
            "cut the circle where it is thinnest: {thinnest}, so move that into a module both can use, or merge the modules"
        ),
        None => {
            "move the items the modules share into a lower module, or merge the modules".to_owned()
        }
    };
    let mut declarations: Vec<Location> = members
        .iter()
        .filter_map(|member| program.module_declarations.get(member))
        .flatten()
        .map(|(file, at)| Location::at(file.clone(), at.line, at.column))
        .collect();
    declarations.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
    let mut legit_if = legit(
        Lint::ModuleCycle,
        "the modules are one unit split into files and none is used on its own, such as a recursive grammar or a walk over a syntax tree",
    );
    if let Some(first) = declarations.first() {
        legit_if = format!(
            "{legit_if} to the `mod` item of one of them, such as {}",
            clickable(first)
        );
    }
    Diagnostic {
        edits: Vec::new(),
        declarations,
        lint: Lint::ModuleCycle,
        key: keys.join(","),
        message: format!(
            "{} in `{}` use each other in a circle",
            counted(members.len(), "module"),
            tree.display(parent)
        ),
        location: circle.location,
        evidence,
        fix,
        legit_if,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};

    use super::{BlockRefs, MoveCycleIndex};
    use crate::facts::{NodeKind, Tree};

    #[test]
    fn move_closes_circle_finds_shortest_cycle_via_bfs() {
        let mut tree = Tree::new();
        let pkg = tree.child(Tree::root(), NodeKind::Package, "pkg");
        let a = tree.child(pkg, NodeKind::Module, "a");
        let b = tree.child(pkg, NodeKind::Module, "b");
        let c = tree.child(pkg, NodeKind::Module, "c");
        let d = tree.child(pkg, NodeKind::Module, "d");

        // Moving an impl into `a` that reaches `b`:
        // `b` has both a direct edge `b -> a` AND a longer detour `b -> d -> c -> a`.
        // DFS (`Vec::pop`) pops `d` first (larger NodeId) and returns `[a, b, d, c, a]`;
        // BFS (`VecDeque::pop_front`) must return the shortest cycle `[a, b, a]`.
        let mut edge_counts = HashMap::new();
        edge_counts.insert((pkg, b), BTreeMap::from([(a, 1), (d, 1)]));
        edge_counts.insert((pkg, d), BTreeMap::from([(c, 1)]));
        edge_counts.insert((pkg, c), BTreeMap::from([(a, 1)]));

        let index = MoveCycleIndex {
            refs_by_holder: HashMap::new(),
            edge_counts,
        };
        let block = BlockRefs {
            reached: BTreeSet::from([b]),
            counts: HashMap::new(),
        };

        assert_eq!(
            index.move_closes_circle(&tree, a, &block),
            Some(vec![a, b, a])
        );
    }
}
