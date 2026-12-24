//! Where code that several functions share can live.

use std::collections::BTreeSet;

use crate::facts::{ItemId, NodeId, Program};
use crate::wire::TargetKind;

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
    let has_script = items.iter().any(|&item| is_build_script(program, item));
    if (has_script || packages.len() == 1) && !one_target(program, items) {
        return None;
    }
    if packages.len() == 1 {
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
        .find(|package| shared.contains(package) && !program.macro_packages.contains(package))
        .or_else(|| {
            let can_name = |&package: &NodeId| {
                let known = program.dependencies(package);
                !program.macro_packages.contains(&package)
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

fn is_build_script(program: &Program, item: ItemId) -> bool {
    let code = program.code.of(item);
    code.is_some_and(|code| code.target.1 == TargetKind::BuildScript)
}

/// Whether both are written in one library, binary or build script.
pub fn in_one_target(program: &Program, a: ItemId, b: ItemId) -> bool {
    let target = |item| program.code.of(item).map(|code| code.target);
    target(a) == target(b)
}

/// Whether the code of `from` can call the function `to`, once `to` is visible there: it is in the
/// same target or in a library that `from` can use, and in every build that has `from`.
pub fn can_call(program: &Program, from: ItemId, to: ItemId) -> bool {
    let (Some(home), Some(away)) = (package(program, to), package(program, from)) else {
        return false;
    };
    let gates = |item| -> BTreeSet<&str> {
        let context = program.code.of(item).map_or(&[][..], |code| &code.context);
        let texts = context.iter().map(|&label| program.code.text(label));
        texts.filter(|text| text.starts_with("cfg(")).collect()
    };
    let known = gates(from);
    let is_there = |gate: &str| known.contains(gate) && (home == away || is_of_system(gate));
    let is_reached = in_one_target(program, from, to)
        // What a build script depends on is not in the facts.
        || (!is_build_script(program, from)
            && !program.macro_packages.contains(&home)
            && program.item(to).is_some_and(|item| item.in_lib)
            && (home == away || program.dependencies(away).contains(&home)));
    is_reached && gates(to).into_iter().all(is_there)
}

/// Whether the `cfg` asks only for the system that the code is built for, which is one for all
/// packages. A feature, or a flag that a build script sets, says nothing about another package.
fn is_of_system(gate: &str) -> bool {
    // What a name has to be is in quotes.
    let mut outside = gate.split('"').step_by(2);
    let is_known = |name: &str| {
        matches!(
            name,
            "" | "cfg"
                | "all"
                | "any"
                | "not"
                | "unix"
                | "windows"
                | "target_abi"
                | "target_arch"
                | "target_endian"
                | "target_env"
                | "target_family"
                | "target_feature"
                | "target_has_atomic"
                | "target_os"
                | "target_pointer_width"
                | "target_vendor"
        )
    };
    outside.all(|part| {
        part.split(|char: char| !(char == '_' || char.is_alphanumeric()))
            .all(is_known)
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
    let in_lib = |&item: &ItemId| program.item(item).is_some_and(|item| item.in_lib);
    if items.iter().any(|&item| is_build_script(program, item)) {
        items.is_sorted_by(|&a, &b| in_one_target(program, a, b))
    } else {
        targets.len() == 1 || items.iter().any(in_lib)
    }
}
