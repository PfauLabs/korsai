use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::report::{
    bare_name, clickable, delete_items, handwritten, item_display, item_location, legit, listed,
};
use super::{Diagnostic, Lint, Location};
use crate::diagnostic::{Change, Edit};
use crate::facts::{
    BodyHash, Callee, ItemFlags, ItemId, NodeId, Program, RefFlags, Reference, Wrapper,
};

/// Bodies with fewer expressions are too small to call a copy (`self.items.len()`).
const MIN_EXACT_SIZE: u32 = 8;
/// With literal values ignored, small bodies of one shape are common, so a near copy needs more.
const MIN_NEAR_SIZE: u32 = 16;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reading {
    Copy,
    Borrow,
}

/// What a getter reads. Two getters are synonyms when all of it is equal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Getter {
    owner: ItemId,
    field: ItemId,
    reading: Reading,
    /// It panics on a `None` or an `Err` that a plain read hands to the caller.
    unwraps: bool,
}

/// The field a getter reads, and how: `&self` in, one field of `self` out, nothing stored.
fn getter_reading(program: &Program, getter: ItemId) -> Option<Getter> {
    let Some(Wrapper::Accessor {
        lent,
        copied,
        stored,
        to_read: true,
        unwraps,
    }) = program.wrappers.get(&getter)
    else {
        return None;
    };
    let (field, reading) = match (lent.as_slice(), copied.as_slice()) {
        ([field], []) => (*field, Reading::Borrow),
        ([], [field]) => (*field, Reading::Copy),
        _ => return None,
    };
    let owner = program.item(getter)?.parent?;
    stored.is_empty().then_some(Getter {
        owner,
        field,
        reading,
        unwraps: *unwraps,
    })
}

/// Getters of one type that read the same field the same way under different names, and
/// functions that make the same call with the same arguments.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    let mut getters: BTreeMap<Getter, Vec<ItemId>> = BTreeMap::new();
    for &getter in program.wrappers.keys() {
        if let Some(reading) = getter_reading(program, getter)
            && program
                .item(getter)
                .is_some_and(|item| handwritten(program, item))
        {
            getters.entry(reading).or_default().push(getter);
        }
    }
    let groups: Vec<(Getter, Vec<ItemId>)> = getters
        .into_iter()
        .filter(|(_, getters)| getters.len() > 1)
        .collect();
    let refs_by_item = if groups.is_empty() {
        HashMap::new()
    } else {
        let getter_set: HashSet<ItemId> = groups
            .iter()
            .flat_map(|(_, list)| list.iter().copied())
            .collect();
        let mut by_item: HashMap<ItemId, Vec<&Reference>> = HashMap::new();
        for reference in &program.references {
            if getter_set.contains(&reference.item) {
                by_item.entry(reference.item).or_default().push(reference);
            }
        }
        by_item
    };
    let mut diagnostics: Vec<Diagnostic> = groups
        .into_iter()
        .filter_map(|(Getter { owner, field, .. }, getters)| {
            let owner_name = item_display(program, owner)?;
            let field = bare_name(program, field)?;
            let shared = Shared {
                act: format!("read the field `{field}`"),
                does: format!("reads `{field}`"),
                scope: owner_name.clone(),
                members: Members::OfOneType,
                keep: format!(" on `{owner_name}` and have callers use it; delete the others"),
                legit: format!(
                    "the getters of `{owner_name}` are the same read under names that callers of different layers use, and they cannot be merged"
                ),
            };
            let edits = merge_getters(program, &refs_by_item, field, &getters);
            diagnostic(program, &shared, getters).map(|found| Diagnostic { edits, ..found })
        })
        .collect();
    diagnostics.extend(forwarders(program));
    diagnostics
}

/// Keeps one of `getters` and points the callers of the others at it, then deletes them. It
/// keeps an exported getter over one that is not, then the one named after the field, then
/// the most called. None when a macro of another package calls one, or a getter cannot go.
fn merge_getters(
    program: &Program,
    refs_by_item: &HashMap<ItemId, Vec<&Reference>>,
    field: &str,
    getters: &[ItemId],
) -> Vec<Edit> {
    let calls = |id: ItemId| refs_by_item.get(&id).map_or(&[][..], Vec::as_slice);
    let Some(keep) = getters.iter().copied().max_by_key(|&id| {
        let item = program.item(id);
        (
            item.is_some_and(|item| item.flags.contains(ItemFlags::EXPORTED)),
            bare_name(program, id) == Some(field),
            calls(id).len(),
            std::cmp::Reverse(id),
        )
    }) else {
        return Vec::new();
    };
    let Some(to) = bare_name(program, keep) else {
        return Vec::new();
    };
    let mut edits = Vec::new();
    for &other in getters.iter().filter(|&&other| other != keep) {
        let Some(from) = bare_name(program, other) else {
            return Vec::new();
        };
        for &call in calls(other) {
            let Some(file) = program
                .file(call.file)
                .filter(|_| !call.flags.contains(RefFlags::FOREIGN_MACRO))
            else {
                return Vec::new();
            };
            edits.push(Edit {
                file: file.path.clone(),
                start: (call.line, call.column),
                end: (call.line, call.column),
                change: Change::Rename {
                    from: from.to_owned(),
                    to: to.to_owned(),
                },
            });
        }
        let deleted = delete_items(program, &[other]);
        if deleted.is_empty() {
            return Vec::new();
        }
        edits.extend(deleted);
    }
    edits.sort();
    edits.dedup();
    edits
}

/// The type a forwarder is a method of, and its call.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CallKey<'a> {
    parent: Option<ItemId>,
    target: &'a Callee,
    instance: u64,
    arg_map: &'a [u32],
    fields: &'a [ItemId],
}

/// Forwarders that call one function instance with the same arguments through the same
/// fields. A getter of the getter half is left to it.
fn forwarders(program: &Program) -> Vec<Diagnostic> {
    let mut calls: BTreeMap<CallKey<'_>, Vec<ItemId>> = BTreeMap::new();
    for forwarder in &program.forwarders {
        let Some(item) = program.item(forwarder.item) else {
            continue;
        };
        // An entry point goes by its name (a proc macro, an exported symbol), and a body that
        // only panics is a stub, not a second name for what it calls.
        if getter_reading(program, forwarder.item).is_some()
            || !handwritten(program, item)
            || item.flags.contains(ItemFlags::ENTRY_OR_FFI)
            || panics(&forwarder.target)
        {
            continue;
        }
        calls
            .entry(CallKey {
                parent: item.parent,
                target: &forwarder.target,
                instance: forwarder.instance,
                arg_map: &forwarder.arg_map,
                fields: &forwarder.fields,
            })
            .or_default()
            .push(forwarder.item);
    }
    calls
        .into_iter()
        .filter(|(_, callers)| callers.len() > 1)
        .filter_map(|(key, callers)| {
            let (target, keep) = match key.target {
                Callee::Workspace(item) => {
                    let target = item_display(program, *item)?;
                    let keep = format!(
                        ", or call `{target}` directly; change the callers of the others and delete them"
                    );
                    (target, keep)
                }
                Callee::External(path) => (
                    path.clone(),
                    " and have callers use it; delete the others".to_owned(),
                ),
            };
            let through: Vec<&str> = key
                .fields
                .iter()
                .map(|&field| bare_name(program, field))
                .collect::<Option<_>>()?;
            let on = if through.is_empty() {
                String::new()
            } else {
                format!(" on `self.{}`", through.join("."))
            };
            let shared = Shared {
                act: format!("call `{target}`{on}"),
                does: format!("calls `{target}`{on}"),
                scope: target.clone(),
                members: Members::Anywhere,
                keep,
                legit: format!(
                    "the functions are the same call of `{target}` under names that callers of different layers use, and they cannot be merged"
                ),
            };
            diagnostic(program, &shared, callers)
        })
        .collect()
}

/// A call of what `panic!`, `todo!` and `unimplemented!` expand to.
fn panics(target: &Callee) -> bool {
    matches!(target, Callee::External(path)
        if path.starts_with("core::panicking::") || path.starts_with("std::panicking::"))
}

/// How far apart the members of a group can be, which decides how the key names them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Members {
    /// Methods of one type: the key names them without the type, which `scope` holds.
    OfOneType,
    /// Functions anywhere in the workspace: the key names each with its module.
    Anywhere,
}

/// What the members of one synonym group share, worded for the finding.
struct Shared {
    /// What the members do, as ``read the field `bits` ``.
    act: String,
    /// What one member does, as ``reads `bits` ``.
    does: String,
    /// The type or callee the key starts with.
    scope: String,
    members: Members,
    /// The rest of the fix after "keep one of" and the members.
    keep: String,
    legit: String,
}

fn diagnostic(program: &Program, shared: &Shared, members: Vec<ItemId>) -> Option<Diagnostic> {
    let Shared { act, does, .. } = shared;
    let mut placed: Vec<(Option<Location>, ItemId)> = members
        .into_iter()
        .map(|member| (item_location(program, member), member))
        .collect();
    placed.sort();
    let bare: BTreeSet<&str> = placed
        .iter()
        .map(|&(_, member)| Some(program.item(member)?.name.as_str()))
        .collect::<Option<_>>()?;
    // Free functions of one name in two modules are told apart by their module.
    let name_of = |member: ItemId| {
        if bare.len() == placed.len() {
            Some(program.item(member)?.name.clone())
        } else {
            item_display(program, member)
        }
    };
    let mut names: Vec<String> = placed
        .iter()
        .map(|&(_, member)| {
            if shared.members == Members::OfOneType && bare.len() == placed.len() {
                bare_name(program, member).map(str::to_owned)
            } else {
                item_display(program, member)
            }
        })
        .collect::<Option<_>>()?;
    let quoted: Vec<String> = placed
        .iter()
        .map(|&(_, member)| Some(format!("`{}`", name_of(member)?)))
        .collect::<Option<_>>()?;
    // The first member is the finding's location, so it needs none of its own.
    let evidence = placed
        .iter()
        .enumerate()
        .filter_map(|(index, (at, member))| {
            let name = name_of(*member)?;
            at.as_ref().map(|at| {
                if index == 0 {
                    format!("here: `{name}` {does}")
                } else {
                    format!("{}: `{name}` {does}", clickable(at))
                }
            })
        })
        .collect();
    let location = placed.first().and_then(|(at, _)| at.clone());
    names.sort();
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::SynonymFunction,
        key: format!("{}::{}", shared.scope, names.join(",")),
        message: format!("{} all {act} the same way", listed(&quoted)),
        location,
        evidence,
        fix: format!("keep one of {}{}", listed(&quoted), shared.keep),
        legit_if: legit(Lint::SynonymFunction, &shared.legit),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Likeness {
    Identical,
    Near,
}

/// Functions of different packages whose signature and body are the same, up to local names,
/// and for large bodies also up to literal values and the order of commutative operands.
pub fn bodies(program: &Program) -> Vec<Diagnostic> {
    let mut near: BTreeMap<u64, Vec<BodyHash>> = BTreeMap::new();
    let mut eligible: Vec<BodyHash> = Vec::new();
    for body in &program.body_hashes {
        if body.size >= MIN_EXACT_SIZE
            && program
                .item(body.item)
                .is_some_and(|item| handwritten(program, item))
        {
            near.entry(body.near).or_default().push(*body);
            eligible.push(*body);
        }
    }
    let mut diagnostics = Vec::new();
    let mut covered: HashSet<ItemId> = HashSet::new();
    for group in near.into_values() {
        if group.len() < 2 {
            continue;
        }
        let Some(head) = group.first().copied() else {
            continue;
        };
        let identical = group.iter().all(|body| body.exact == head.exact);
        if group.iter().all(|body| body.size >= MIN_NEAR_SIZE)
            && packages(program, &group).len() > 1
        {
            let likeness = if identical {
                Likeness::Identical
            } else {
                Likeness::Near
            };
            if let Some(diag) = body_diagnostic(program, &group, likeness) {
                covered.extend(group.iter().map(|body| body.item));
                diagnostics.push(diag);
            }
        }
    }
    let mut exact: BTreeMap<u64, Vec<BodyHash>> = BTreeMap::new();
    for body in eligible {
        if !covered.contains(&body.item) {
            exact.entry(body.exact).or_default().push(body);
        }
    }
    for copies in exact.into_values() {
        if copies.len() >= 2 && packages(program, &copies).len() > 1 {
            diagnostics.extend(body_diagnostic(program, &copies, Likeness::Identical));
        }
    }
    diagnostics
}

fn package(program: &Program, item: ItemId) -> Option<NodeId> {
    program.tree.package_of(program.item(item)?.owner)
}

fn packages(program: &Program, bodies: &[BodyHash]) -> BTreeSet<NodeId> {
    bodies
        .iter()
        .filter_map(|body| package(program, body.item))
        .collect()
}

fn transitive_deps(program: &Program, root: NodeId) -> HashSet<NodeId> {
    let mut seen = HashSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        for &dep in program.workspace_deps.get(&node).into_iter().flatten() {
            if dep != root && seen.insert(dep) {
                stack.push(dep);
            }
        }
    }
    seen
}

/// The copy that others can call: the one in the package transitively depended on by the most
/// other packages in `copies`, with the copies in those dependent packages.
fn original_and_callers(program: &Program, copies: &[ItemId]) -> Option<(ItemId, Vec<ItemId>)> {
    let mut deps_by_pkg: HashMap<NodeId, HashSet<NodeId>> = HashMap::new();
    for &copy in copies {
        if let Some(pkg) = package(program, copy) {
            deps_by_pkg
                .entry(pkg)
                .or_insert_with(|| transitive_deps(program, pkg));
        }
    }
    copies
        .iter()
        .enumerate()
        .filter_map(|(idx, &original)| {
            let home = package(program, original)?;
            let mut dep_pkgs = HashSet::new();
            let callers: Vec<ItemId> = copies
                .iter()
                .copied()
                .filter(|&copy| {
                    let Some(from) = package(program, copy) else {
                        return false;
                    };
                    if deps_by_pkg
                        .get(&from)
                        .is_some_and(|deps| deps.contains(&home))
                    {
                        dep_pkgs.insert(from);
                        true
                    } else {
                        false
                    }
                })
                .collect();
            (!callers.is_empty()).then_some((dep_pkgs.len(), callers.len(), idx, original, callers))
        })
        .max_by_key(|&(pkg_count, caller_count, idx, _, _)| {
            (pkg_count, caller_count, std::cmp::Reverse(idx))
        })
        .map(|(_, _, _, original, callers)| (original, callers))
}

fn body_diagnostic(
    program: &Program,
    bodies: &[BodyHash],
    likeness: Likeness,
) -> Option<Diagnostic> {
    let mut placed: Vec<(Option<Location>, ItemId)> = bodies
        .iter()
        .map(|body| (item_location(program, body.item), body.item))
        .collect();
    placed.sort();
    let copies: Vec<ItemId> = placed.iter().map(|&(_, item)| item).collect();
    let reuse = original_and_callers(program, &copies);
    let first = reuse
        .as_ref()
        .and_then(|(_, callers)| callers.first().copied())
        .or_else(|| copies.first().copied())?;
    let location = item_location(program, first);
    let quoted = |items: &[ItemId]| -> Vec<String> {
        items
            .iter()
            .filter_map(|&item| Some(format!("`{}`", item_display(program, item)?)))
            .collect()
    };
    let mut evidence = vec![format!("here: `{}`", item_display(program, first)?)];
    evidence.extend(
        placed
            .iter()
            .filter(|&&(_, item)| item != first)
            .filter_map(|(at, item)| {
                Some(format!(
                    "{}: `{}`",
                    clickable(at.as_ref()?),
                    item_display(program, *item)?
                ))
            }),
    );
    let same = match likeness {
        Likeness::Identical => "the same signature and body",
        Likeness::Near => "the same signature and body up to literal values and operand order",
    };
    let fix = match (&reuse, likeness) {
        (Some((original, callers)), Likeness::Identical) => format!(
            "delete {} and call `{}` from the dependency instead{}",
            listed(&quoted(callers)),
            item_display(program, *original)?,
            exported_note(program, *original)
        ),
        (Some((original, callers)), Likeness::Near) => format!(
            "give `{}` parameters for the values that differ, then delete {} and call it{}",
            item_display(program, *original)?,
            listed(&quoted(callers)),
            exported_note(program, *original)
        ),
        (None, _) => format!(
            "keep one of {} in a crate that all of their packages depend on, and call it from the others",
            listed(&quoted(&copies))
        ),
    };
    let mut names: Vec<String> = copies
        .iter()
        .filter_map(|&item| item_display(program, item))
        .collect();
    names.sort();
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::DuplicateBody,
        key: names.join(","),
        message: format!("{} have {same}", listed(&quoted(&copies))),
        location,
        evidence,
        fix,
        legit_if: legit(
            Lint::DuplicateBody,
            "the copies must be able to change apart, for example because each follows its own external format",
        ),
    })
}

fn exported_note(program: &Program, original: ItemId) -> &'static str {
    if program
        .item(original)
        .is_some_and(|item| item.flags.contains(ItemFlags::EXPORTED))
    {
        ""
    } else {
        " (make it public first)"
    }
}
