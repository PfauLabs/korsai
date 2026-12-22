use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::diagnostic::Location;
use crate::facts::{FileId, ItemFlags, ItemId, ItemKind, NodeId, Program, ReexportKind, RefFlags};
use crate::lints::report::{ancestors, clickable, item_display, item_location, legit};
use crate::lints::{Diagnostic, Lint};

/// A normal dependency on another workspace package of which production code uses one item.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    let uses = Uses::collect(program);
    let reach = Reach::collect(program);
    let mut diagnostics = Vec::new();
    for (&package, deps) in &program.workspace_deps {
        if program.dev_only_packages.contains(&package) {
            continue;
        }
        for &dep in deps {
            if uses.whole.contains(&(package, dep)) {
                continue;
            }
            let Some(items) = uses.items.get(&(package, dep)) else {
                continue;
            };
            let unindexed = program
                .unindexed_cross_pkg_refs
                .get(&(package, dep))
                .copied()
                .unwrap_or(0);
            if items.len() + unindexed == 1
                && let Some((&item, first)) = items.iter().next()
                && uses.sole_user(item, package)
                && !reach.wires_whole(program, dep, item)
                && !reach.coupled_in_dep(program, dep, item)
            {
                diagnostics.extend(diagnostic(program, package, dep, item, first));
            }
        }
    }
    diagnostics
}

#[derive(Default)]
struct Uses {
    /// The items of a dependency that a package uses, with the first use.
    items: BTreeMap<(NodeId, NodeId), BTreeMap<ItemId, Location>>,
    /// Pairs where the package re-exports a module or the whole dependency.
    whole: HashSet<(NodeId, NodeId)>,
    /// The packages whose production code uses each item.
    users: BTreeMap<ItemId, BTreeSet<NodeId>>,
}

impl Uses {
    fn collect(program: &Program) -> Uses {
        let mut uses = Uses::default();
        let tree = &program.tree;
        let at = |file: FileId, line: u32, column: u32| {
            Some(Location::at(program.file(file)?.path.clone(), line, column))
        };
        for reference in &program.references {
            if reference.flags.contains(RefFlags::TEST) || tree.is_test(reference.from) {
                continue;
            }
            if let (Some(from), Some(dep)) = (
                tree.package_of(reference.from),
                program
                    .item(reference.item)
                    .and_then(|item| tree.package_of(item.owner)),
            ) && from != dep
            {
                uses.add((from, dep), reference.item, || {
                    at(reference.file, reference.line, reference.column)
                });
            }
        }
        for import in program.import_paths.iter().filter(|import| !import.test) {
            if let (Some(from), Some(file)) = (tree.package_of(import.from), import.file) {
                uses.add((from, import.via), import.target, || {
                    at(file, import.line, import.column)
                });
            }
        }
        for reexport in &program.reexports {
            let Some(from) = tree.package_of(reexport.owner) else {
                continue;
            };
            let pair = (from, reexport.target_package);
            match (reexport.kind, reexport.target, reexport.file) {
                (ReexportKind::Glob, _, _) => {
                    uses.whole.insert(pair);
                }
                (_, Some(target), Some(file)) => {
                    uses.add(pair, target, || at(file, reexport.line, reexport.column));
                }
                _ => {}
            }
        }
        uses
    }

    fn sole_user(&self, item: ItemId, package: NodeId) -> bool {
        self.users
            .get(&item)
            .is_none_or(|users| users.iter().all(|&user| user == package))
    }

    fn add(&mut self, pair: (NodeId, NodeId), item: ItemId, at: impl FnOnce() -> Option<Location>) {
        self.users.entry(item).or_default().insert(pair.0);
        if let Entry::Vacant(slot) = self.items.entry(pair).or_default().entry(item)
            && let Some(location) = at()
        {
            slot.insert(location);
        }
    }
}

fn diagnostic(
    program: &Program,
    package: NodeId,
    dep: NodeId,
    item: ItemId,
    first: &Location,
) -> Option<Diagnostic> {
    let tree = &program.tree;
    let here = &tree.node(package)?.name;
    let there = &tree.node(dep)?.name;
    let path = item_display(program, item)?;
    let mut evidence = vec![format!(
        "the only item of `{there}` that production code of `{here}` uses is `{path}`"
    )];
    if let Some(at) = item_location(program, item) {
        evidence.push(format!("`{path}` is defined at {}", clickable(&at)));
    }
    evidence.push(format!("no other workspace crate uses `{path}`"));
    evidence.push(format!(
        "`{there}` exports items that `{path}` does not reach"
    ));
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::DependencyForOneItem,
        key: format!("{here} -> {there}"),
        message: format!("`{here}` depends on `{there}` for one item, `{path}`"),
        location: Some(first.clone()),
        evidence,
        fix: format!(
            "move `{path}` into `{here}` and remove `{there}` from the `[dependencies]` of `{here}`"
        ),
        legit_if: legit(
            Lint::DependencyForOneItem,
            &format!(
                "`{there}` is a small crate that owns `{path}`, and `{here}` depends on it on purpose"
            ),
        ),
    })
}

/// Production edges between items: an item to its members and to the items its body names,
/// plus direct production reference edges in both directions for checking whether moving an
/// item out of its dependency crate is self-contained.
struct Reach {
    edges: HashMap<ItemId, Vec<ItemId>>,
    prod_refs_out: HashMap<ItemId, Vec<ItemId>>,
    prod_refs_in: HashMap<ItemId, Vec<ItemId>>,
}

impl Reach {
    fn collect(program: &Program) -> Reach {
        let mut edges: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        let mut prod_refs_out: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        let mut prod_refs_in: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
        let tree = &program.tree;
        for (id, item) in program.iter_items() {
            if let Some(parent) = item.parent {
                edges.entry(parent).or_default().push(id);
            }
        }
        for reference in &program.references {
            if let Some(holder) = reference.holder
                && !reference.flags.contains(RefFlags::TEST)
            {
                edges.entry(holder).or_default().push(reference.item);
                if !tree.is_test(reference.from)
                    && program.item(holder).is_some_and(|item| !item.is_test())
                {
                    prod_refs_out
                        .entry(holder)
                        .or_default()
                        .push(reference.item);
                    prod_refs_in.entry(reference.item).or_default().push(holder);
                }
            }
        }
        for &(caller, implementation) in &program.dispatches {
            edges.entry(caller).or_default().push(implementation);
            if program.item(caller).is_some_and(|item| !item.is_test()) {
                prod_refs_out
                    .entry(caller)
                    .or_default()
                    .push(implementation);
                prod_refs_in.entry(implementation).or_default().push(caller);
            }
        }
        for (&owner, sig_types) in &program.item_sig_types {
            if program.item(owner).is_some_and(|item| !item.is_test()) {
                for &sig_ty in sig_types {
                    prod_refs_out.entry(owner).or_default().push(sig_ty);
                    prod_refs_in.entry(sig_ty).or_default().push(owner);
                }
            }
        }
        Reach {
            edges,
            prod_refs_out,
            prod_refs_in,
        }
    }

    /// Whether `item` is coupled to non-descendant items inside `dep`, so moving it out of
    /// `dep` would either break `dep` or still require depending on `dep`.
    fn coupled_in_dep(&self, program: &Program, dep: NodeId, item: ItemId) -> bool {
        let tree = &program.tree;
        let in_dep = |id: ItemId| {
            program
                .item(id)
                .and_then(|candidate| tree.package_of(candidate.owner))
                == Some(dep)
        };
        if program
            .item(item)
            .and_then(|it| it.parent)
            .is_some_and(in_dep)
        {
            return true;
        }
        let mut subtree = HashSet::from([item]);
        let mut stack = vec![item];
        while let Some(current) = stack.pop() {
            for &child in program.children(current) {
                if program.item(child).is_some_and(|it| !it.is_test()) && subtree.insert(child) {
                    stack.push(child);
                }
            }
        }
        for &member in &subtree {
            if self
                .prod_refs_out
                .get(&member)
                .into_iter()
                .flatten()
                .any(|&target| in_dep(target) && !subtree.contains(&target))
            {
                return true;
            }
            if self
                .prod_refs_in
                .get(&member)
                .into_iter()
                .flatten()
                .any(|&holder| in_dep(holder) && !subtree.contains(&holder))
            {
                return true;
            }
        }
        false
    }

    /// Whether `item` reaches, within `dep`, every other item that `dep` exports: the item is
    /// the entry point of `dep`, or the only item it exports.
    fn wires_whole(&self, program: &Program, dep: NodeId, item: ItemId) -> bool {
        let tree = &program.tree;
        let in_dep = |id: ItemId| {
            program
                .item(id)
                .and_then(|item| tree.package_of(item.owner))
                == Some(dep)
        };
        let mut reached = HashSet::from([root(program, item)]);
        let mut stack = vec![item];
        let mut seen = HashSet::from([item]);
        while let Some(current) = stack.pop() {
            for &next in self.edges.get(&current).into_iter().flatten() {
                if in_dep(next) && seen.insert(next) {
                    reached.insert(root(program, next));
                    stack.push(next);
                }
            }
        }
        program.iter_items().all(|(id, candidate)| {
            candidate.parent.is_some()
                || !candidate.flags.contains(ItemFlags::EXPORTED)
                || candidate.is_test()
                || candidate.kind == ItemKind::Impl
                || !in_dep(id)
                || reached.contains(&id)
        })
    }
}

fn root(program: &Program, item: ItemId) -> ItemId {
    ancestors(program, item).last().unwrap_or(item)
}
