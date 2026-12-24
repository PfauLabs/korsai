//! Where code that several functions share can live.

use std::collections::BTreeSet;

use crate::facts::{ItemFlags, ItemId, NodeId, Program};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home {
    /// All are methods of one type.
    Type(ItemId),
    /// The innermost module that holds them all, in one package.
    Module(NodeId),
    /// A package that all the other packages depend on, which may hold one of the functions.
    Package(NodeId),
}

/// The closest place that all of `items` can use, if there is one without a new crate.
pub fn closest(program: &Program, items: &[ItemId]) -> Option<Home> {
    closest_for(program, items, &BTreeSet::new())
}

/// The closest place that all of `items` can use for code that needs the packages `needed`.
pub fn closest_for(program: &Program, items: &[ItemId], needed: &BTreeSet<NodeId>) -> Option<Home> {
    let &first = items.first()?;
    let parent = program.item(first)?.parent;
    if let Some(parent) = parent
        && items.iter().all(|&item| {
            program
                .item(item)
                .is_some_and(|item| item.parent == Some(parent))
        })
    {
        return Some(Home::Type(parent));
    }
    let packages = packages(program, items);
    if packages.len() == 1 {
        if !one_target(program, items) {
            return None;
        }
        let common = items
            .iter()
            .filter_map(|&item| program.item(item).map(|item| item.owner))
            .reduce(|a, b| program.tree.common_ancestor(a, b))?;
        return Some(Home::Module(common));
    }
    // Every package that a member's package can use, itself included.
    let mut usable = packages.iter().map(|&package| {
        let mut all = program.dependencies(package);
        all.insert(package);
        all
    });
    let mut shared = usable.next()?;
    for other in usable {
        shared.retain(|package| other.contains(package));
    }
    // A package that already has a copy comes first.
    packages
        .iter()
        .copied()
        .find(|package| shared.contains(package))
        .or_else(|| {
            let can_name = |&package: &NodeId| {
                let known = program.dependencies(package);
                exports_code(program, package)
                    && needed
                        .iter()
                        .all(|other| *other == package || known.contains(other))
            };
            // The one that the code is about, if there is one.
            let fitting: Vec<NodeId> = shared.iter().copied().filter(can_name).collect();
            fitting
                .iter()
                .copied()
                .find(|package| needed.contains(package))
                .or_else(|| fitting.first().copied())
        })
        .map(Home::Package)
}

pub fn package(program: &Program, item: ItemId) -> Option<NodeId> {
    program.tree.package_of(program.item(item)?.owner)
}

pub fn packages(program: &Program, items: &[ItemId]) -> BTreeSet<NodeId> {
    items
        .iter()
        .filter_map(|&item| package(program, item))
        .collect()
}

/// Whether other packages can use a function of the package; the ones with procedural macros
/// export nothing else.
fn exports_code(program: &Program, package: NodeId) -> bool {
    program.items.iter().any(|item| {
        item.in_lib
            && item.flags.contains(ItemFlags::EXPORTED)
            && !item.flags.contains(ItemFlags::ENTRY_OR_FFI)
            && program.tree.package_of(item.owner) == Some(package)
    })
}

/// Whether the functions of one package can call one another: a binary can use the library
/// and itself, a build script only itself.
fn one_target(program: &Program, items: &[ItemId]) -> bool {
    let targets: BTreeSet<Option<NodeId>> = items
        .iter()
        .filter_map(|&item| program.item(item))
        .map(|item| {
            program.tree.ancestors(item.owner).find(|&node| {
                program
                    .tree
                    .node(node)
                    .is_some_and(|node| node.name.contains(':'))
            })
        })
        .collect();
    targets.len() == 1
        || (items
            .iter()
            .any(|&item| program.item(item).is_some_and(|item| item.in_lib))
            && !targets.iter().flatten().any(|&target| {
                program
                    .tree
                    .node(target)
                    .is_some_and(|node| node.name.starts_with("build-script:"))
            }))
}
