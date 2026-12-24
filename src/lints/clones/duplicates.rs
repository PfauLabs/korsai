use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::Copies;
use super::home::dependencies;
use crate::diagnostic::{Change, Edit};
use crate::facts::{Callee, ItemFlags, ItemId, NodeId, Program, RefFlags, Reference, Wrapper};
use crate::lints::report::{
    bare_name, clickable, delete_items, handwritten, item_display, item_location, legit, listed,
};
use crate::lints::{Diagnostic, Lint, Location};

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

/// Functions whose signature and body are the same, up to local names.
pub fn bodies(program: &Program) -> Vec<Diagnostic> {
    super::copies(program)
        .iter()
        .filter_map(|copies| body_diagnostic(program, copies))
        .collect()
}

fn package(program: &Program, item: ItemId) -> Option<NodeId> {
    program.tree.package_of(program.item(item)?.owner)
}

fn is_exported(program: &Program, item: ItemId) -> bool {
    program
        .item(item)
        .is_some_and(|item| item.flags.contains(ItemFlags::EXPORTED))
}

/// The copy to keep: the one that the most others can call, or the first.
pub fn original(program: &Program, copies: &[ItemId]) -> Option<ItemId> {
    let all = Copies {
        items: copies.to_vec(),
        widest: Vec::new(),
    };
    original_and_callers(program, &all)
        .map(|(original, _)| original)
        .or_else(|| copies.first().copied())
}

/// The copy that others can call, with the copies in the packages that depend on its own. It
/// serves as many packages as one can, best one that they can use as it is.
fn original_and_callers(program: &Program, copies: &Copies) -> Option<(ItemId, Vec<ItemId>)> {
    let mut deps_by_pkg: HashMap<NodeId, BTreeSet<NodeId>> = HashMap::new();
    for &copy in &copies.items {
        if let Some(pkg) = package(program, copy) {
            deps_by_pkg
                .entry(pkg)
                .or_insert_with(|| dependencies(program, pkg));
        }
    }
    // Code under a feature is not there for every caller, and only libraries can be called.
    let can_call = |copy| {
        program
            .item(copy)
            .is_some_and(|item| item.in_lib && item.cfg_features.is_empty())
    };
    let candidates = if copies.widest.is_empty() {
        &copies.items
    } else {
        &copies.widest
    };
    candidates
        .iter()
        .enumerate()
        .filter(|&(_, &copy)| can_call(copy))
        .filter_map(|(idx, &original)| {
            let home = package(program, original)?;
            let mut dep_pkgs = BTreeSet::new();
            let callers: Vec<ItemId> = copies
                .items
                .iter()
                .copied()
                .filter(|&copy| {
                    let Some(from) = package(program, copy) else {
                        return false;
                    };
                    let depends = deps_by_pkg
                        .get(&from)
                        .is_some_and(|deps| deps.contains(&home));
                    if depends {
                        dep_pkgs.insert(from);
                    }
                    depends
                })
                .collect();
            let direct = dep_pkgs
                .iter()
                .filter(|&&from| depends_directly(program, from, home))
                .count();
            let rank = (
                dep_pkgs.len(),
                callers.len(),
                is_exported(program, original),
                direct,
                std::cmp::Reverse(idx),
            );
            (!callers.is_empty()).then_some((rank, original, callers))
        })
        .max_by_key(|&(rank, ..)| rank)
        .map(|(_, original, callers)| (original, callers))
}

fn depends_directly(program: &Program, from: NodeId, on: NodeId) -> bool {
    program
        .workspace_deps
        .get(&from)
        .is_some_and(|deps| deps.contains(&on))
}

fn body_diagnostic(program: &Program, copies: &Copies) -> Option<Diagnostic> {
    let mut placed: Vec<(Option<Location>, ItemId)> = copies
        .items
        .iter()
        .map(|&body| (item_location(program, body), body))
        .collect();
    placed.sort();
    let items: Vec<ItemId> = placed.iter().map(|&(_, item)| item).collect();
    let sorted = Copies {
        widest: items
            .iter()
            .copied()
            .filter(|item| copies.widest.contains(item))
            .collect(),
        items: items.clone(),
    };
    let reuse = original_and_callers(program, &sorted);
    let first = reuse
        .as_ref()
        .and_then(|(_, callers)| callers.first().copied())
        .or_else(|| items.first().copied())?;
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
    let bounds = if sorted.widest.is_empty() {
        ", with bounds that all callers meet"
    } else {
        ""
    };
    let fix = if let Some((original, callers)) = &reuse {
        format!(
            "delete {} and call `{}` from the dependency instead{bounds}{}",
            listed(&quoted(callers)),
            item_display(program, *original)?,
            reach_note(program, *original, callers)
        )
    } else {
        let home = super::home_of_copies(program, &items)
            .unwrap_or_else(|| "in a crate that all of their packages can depend on".to_owned());
        match sorted.widest.first() {
            Some(&widest) if sorted.widest.len() < items.len() => format!(
                "keep `{}`, whose bounds ask for the least, {home}, and call it from the others",
                item_display(program, widest)?
            ),
            _ => format!(
                "keep one of {} {home}{bounds}, and call it from the others",
                listed(&quoted(&items))
            ),
        }
    };
    let mut names: Vec<String> = items
        .iter()
        .filter_map(|&item| item_display(program, item))
        .collect();
    names.sort();
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::DuplicateBody,
        key: names.join(","),
        message: format!(
            "{} have the same signature and body",
            listed(&quoted(&items))
        ),
        location,
        evidence,
        fix,
        legit_if: legit(
            Lint::DuplicateBody,
            "the copies must be able to change apart, for example because each follows its own external format",
        ),
    })
}

/// What has to change before the callers can use the original.
fn reach_note(program: &Program, original: ItemId, callers: &[ItemId]) -> String {
    let Some(home) = package(program, original) else {
        return String::new();
    };
    let name = program.tree.display(home);
    let mut steps = Vec::new();
    if !is_exported(program, original) {
        steps.push(format!("export it from `{name}`"));
    }
    let is_direct = |&caller: &ItemId| {
        package(program, caller).is_some_and(|from| depends_directly(program, from, home))
    };
    if !callers.iter().all(is_direct) {
        steps.push(format!("depend on `{name}` directly"));
    }
    if steps.is_empty() {
        String::new()
    } else {
        format!(" ({} first)", steps.join(" and "))
    }
}
