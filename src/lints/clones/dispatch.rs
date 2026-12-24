//! Which body a call of a trait's method runs.

use super::existing::Repeat;
use super::names::plain_type;
use super::tree::Tree;
use super::unify::Shared;
use crate::facts::{Item, ItemFlags, ItemId, ItemKind, Program};
use crate::lints::report::leaf_name;
use crate::wire::CodeKind;

/// How the code that repeats a function can reach it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    /// By its name, or as a method.
    Name,
    /// As `Trait::method(value)`: `value.method()` finds another method first.
    Through(ItemId),
    /// By leaving out the method that overrides it with the same code.
    Default,
    /// Not at all: it asks for a value that it does not use and the host may not have. Both can
    /// call a new function with the code.
    Apart,
}

/// How `host` can run the body of `helper`. None when the call may run another one: a type can
/// replace the default method of a trait, and generic code and trait objects do not say which
/// type there is.
pub fn reach(
    program: &Program,
    host: &Tree<'_>,
    helper: &Tree<'_>,
    repeat: &Repeat<'_>,
) -> Option<Reach> {
    let (host_item, method) = (program.item(host.item)?, program.item(helper.item)?);
    // A `self` behind a `&` cannot be moved, or lent as `&mut`.
    let (ours, theirs) = (self_type(host), self_type(helper));
    let is_shared = |ty: &str| ty.starts_with('&') && !ty.starts_with("&mut");
    let is_too_little = is_shared(ours) && !(is_shared(theirs) || theirs.is_empty());
    let lacks_self = ignores_self(helper)
        && (is_too_little || value_for_self(program, host_item, method).is_none());
    if repeat.wants_more || lacks_self {
        return Some(Reach::Apart);
    }
    if is_too_little && !theirs.starts_with('&') {
        return None;
    }
    let Some(owner) = method
        .parent
        .filter(|parent| program.trait_ids.contains(parent))
    else {
        let hidden = method
            .parent
            .filter(|_| is_implementation(method))
            .is_some_and(|ty| namesakes(program, ty, method).any(|other| other != helper.item));
        // Then the type has a method of its own, or of another trait, with the name.
        return (!hidden).then_some(Reach::Name);
    };
    let receiver = helper.params().first().copied()?;
    let receiver = helper.binds(receiver).next()?;
    let on_self = repeat
        .arguments
        .iter()
        .any(|argument| argument.param == receiver && argument.code.as_deref() == Some("self"));
    // In a trait `self` may be of any type.
    let ty = host_item
        .parent
        .filter(|parent| on_self && !program.trait_ids.contains(parent))?;
    // The facts do not say which `Wrapper<..>` has the trait.
    if plain_type(ours).contains('<') && !ours.contains('$') {
        return None;
    }
    let implements = program.trait_impls.iter().any(|implemented| {
        implemented.trait_item == owner
            && implemented.self_key == Some(ty)
            && !(implemented.is_blanket || implemented.test || implemented.cfg_gated)
    });
    if !implements {
        return None;
    }
    // `<Raw as Area>::area` or `<Raw as Area<u8>>::area`.
    let part = format!(" as {}", leaf_name(&program.item(owner)?.name));
    let replaces = |&other: &ItemId| {
        program.item(other).is_some_and(|other| {
            other
                .name
                .split_once(&part)
                .is_some_and(|(_, rest)| rest.starts_with(['>', '<']))
        })
    };
    let (trait_path, _) = helper.label_text(helper.token).rsplit_once("::")?;
    match namesakes(program, ty, method).find(replaces) {
        // Another module can have a trait of the same name.
        Some(other) if other == host.item && host.implements(trait_path) => {
            is_whole(host, repeat).then_some(Reach::Default)
        }
        Some(_) => None,
        None if namesakes(program, ty, method).next().is_some() => Some(Reach::Through(owner)),
        None => Some(Reach::Name),
    }
}

/// The type of the function's `self`; empty without one.
fn self_type<'a>(tree: &Tree<'a>) -> &'a str {
    let first = tree
        .params()
        .first()
        .and_then(|&first| tree.binds(first).next());
    let own = first.filter(|&local| tree.local_name(local) == "self");
    own.map_or("", |local| tree.local_type(local))
}

pub fn ignores_self(helper: &Tree<'_>) -> bool {
    helper.params().first().is_some_and(|&param| {
        helper
            .binds(param)
            .any(|local| helper.local_name(local) == "self" && !helper.is_used(local))
    })
}

/// What a caller can write for the `self` of a method that does not use it: its own, or a value
/// of a type without fields.
pub fn value_for_self<'p>(program: &'p Program, host: &Item, method: &Item) -> Option<&'p str> {
    let ty = method.parent?;
    if host.parent == Some(ty) {
        return host.flags.contains(ItemFlags::TAKES_SELF).then_some("self");
    }
    let item = program.item(ty)?;
    (item.kind == ItemKind::Type && !program.with_members.contains(&ty))
        .then(|| leaf_name(&item.name))
}

/// `<Disk as Store>::load`.
fn is_implementation(method: &Item) -> bool {
    method.name.starts_with('<')
}

/// The methods of the type `ty` that are called like `method`.
fn namesakes<'p>(
    program: &'p Program,
    ty: ItemId,
    method: &'p Item,
) -> impl Iterator<Item = ItemId> + 'p {
    let name = leaf_name(&method.name);
    program.children(ty).iter().copied().filter(move |&other| {
        program
            .item(other)
            .is_some_and(|other| leaf_name(&other.name) == name)
    })
}

/// Whether the repeated code is all that the function does.
fn is_whole(host: &Tree<'_>, repeat: &Repeat<'_>) -> bool {
    let items = host.body_items();
    items.first() == Some(&repeat.first) && items.last() == Some(&repeat.last)
}

/// Whether the types that the code of `host` has there meet the bounds of `helper`.
pub fn meets_bounds(host: &Tree<'_>, helper: &Tree<'_>, repeat: &Repeat<'_>) -> bool {
    let is_generic = |ty: &str| ty.contains('$');
    // A generic parameter of the helper stands for a type that is none.
    let is_concrete = repeat
        .shared
        .types
        .iter()
        .any(|&(ours, theirs)| is_generic(theirs) && !is_generic(ours));
    if is_concrete || host.bounds().is_empty() {
        uses_its_bounds(helper, &repeat.shared)
    } else {
        // Generic code can only pass on what its own bounds promise.
        helper.bounds().is_subset(&host.bounds())
    }
}

/// Whether the code of a generic function shows that each type it works for meets its bounds:
/// then a type that the same code works for elsewhere meets them too.
fn uses_its_bounds(helper: &Tree<'_>, shared: &Shared<'_>) -> bool {
    // A function of another crate that gets the value may be the one that asks for it.
    let is_handed_on = helper.all().any(|at| {
        helper.kind(at) == CodeKind::Call
            && !["core::", "alloc::", "std::", "~"]
                .iter()
                .any(|start| helper.text(at).starts_with(start))
            && helper
                .kids(at)
                .into_iter()
                .any(|kid| helper.ty_text(kid).contains('$'))
    });
    helper.bounds().into_iter().all(|bound| {
        let bound = bound.trim_start_matches("bound ");
        let path = bound.split('<').next().unwrap_or(bound);
        let name = path.rsplit("::").next().unwrap_or(path);
        let is_called = || {
            helper
                .all()
                .any(|at| helper.kind(at) == CodeKind::Call && helper.text(at).starts_with(path))
        };
        let has = |marks: &[&str]| {
            helper
                .all()
                .any(|at| helper.kind(at) == CodeKind::Binary && marks.contains(&helper.text(at)))
        };
        let is_printed = || {
            helper.all().any(|at| {
                helper.kind(at) == CodeKind::Macro || helper.text(at).ends_with("::to_string")
            })
        };
        let keeps = |collections: [&str; 2]| {
            helper.all().any(|at| {
                collections
                    .iter()
                    .any(|name| helper.ty_text(at).contains(name))
            })
        };
        let is_copied = || {
            let param = bound
                .split_once('<')
                .and_then(|(_, args)| args.strip_suffix('>'));
            param.is_some_and(|param| stands_for_copies(helper, shared, param))
                || helper.all().any(|at| helper.text(at).ends_with("::copied"))
        };
        let is_hashed = || keeps(["HashMap", "HashSet"]);
        let is_ordered = || {
            keeps(["BTreeMap", "BTreeSet"])
                || helper.all().any(|at| {
                    helper.kind(at) == CodeKind::Call
                        && matches!(
                            helper.text(at).rsplit("::").next(),
                            Some("sort" | "sort_unstable" | "binary_search" | "max" | "min")
                        )
                })
        };
        // What an operator or a call needs shows; what only a signature asks for does not.
        match name {
            "Sized" | "MetaSized" | "PointeeSized" | "Fn" | "FnMut" | "FnOnce" => true,
            "Copy" => is_copied(),
            // That function may be what asks for the bound; for `Copy` the caller has to.
            _ if is_handed_on => true,
            "Display" | "Debug" => is_printed(),
            "Hash" => is_called() || is_hashed(),
            "Eq" => is_hashed() || is_ordered(),
            "Ord" => is_called() || is_ordered(),
            "PartialEq" => is_called() || has(&["==", "!="]) || is_hashed() || is_ordered(),
            "PartialOrd" => is_called() || has(&["<", ">", "<=", ">="]) || is_ordered(),
            "Clone" => {
                is_called()
                    || helper
                        .bounds()
                        .iter()
                        .any(|other| other.contains("::Copy<"))
            }
            _ => bound.contains(" = ") || is_called(),
        }
    })
}

/// Whether the host has values that surely are `Copy` wherever the helper has some of its
/// generic parameter `param`.
fn stands_for_copies(host: &Tree<'_>, shared: &Shared<'_>, param: &str) -> bool {
    let mut types = shared
        .types
        .iter()
        .filter_map(|(ours, theirs)| ours.strip_prefix(theirs.strip_suffix(param)?))
        .peekable();
    types.peek().is_some() && types.all(|ty| host.is_copy(ty))
}
