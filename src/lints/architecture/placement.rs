use std::collections::HashMap;

use crate::facts::{Item, ItemFlags, ItemId, ItemKind, NodeId, Program, Visibility, Wrapper};
use crate::graph::Graph;
use crate::lints::architecture::cycles::MoveCycleIndex;
use crate::lints::report::{
    bare_name, clickable, handwritten, item_display, item_location, legit, narrow_pub,
};
use crate::lints::{Diagnostic, Lint};

pub fn impls_away(program: &Program, graph: &Graph) -> Vec<Diagnostic> {
    let local_traits: HashMap<ItemId, ItemId> = program
        .trait_impls
        .iter()
        .filter(|imp| !imp.test)
        .filter_map(|imp| Some((imp.impl_item?, imp.trait_item)))
        .collect();
    let mut move_index: Option<MoveCycleIndex> = None;
    let mut diagnostics = Vec::new();
    for (id, item) in program.iter_items() {
        if let Some(found) = check_impl(program, graph, &local_traits, &mut move_index, id, item) {
            diagnostics.push(found);
        }
    }
    diagnostics
}

fn check_impl(
    program: &Program,
    graph: &Graph,
    local_traits: &HashMap<ItemId, ItemId>,
    move_index: &mut Option<MoveCycleIndex>,
    id: ItemId,
    item: &Item,
) -> Option<Diagnostic> {
    if item.kind != ItemKind::Impl || !handwritten(program, item) {
        return None;
    }
    let self_type = item.parent.filter(|&parent| {
        program
            .item(parent)
            .is_some_and(|parent| parent.kind == ItemKind::Type)
    })?;
    let self_def = program.item(self_type)?;
    if self_def
        .file
        .and_then(|file| program.file(file))
        .is_some_and(|file| file.generated)
    {
        return None;
    }
    let type_home = self_def.owner;
    // A module inside the type's own sees its private fields: splitting a long `impl`
    // into files under the type's module is not moving it away.
    if program.tree.is_within(item.owner, type_home) {
        return None;
    }
    let is_trait_impl = item.flags.contains(ItemFlags::TRAIT_IMPL);
    let trait_item = if is_trait_impl {
        let &trait_item = local_traits.get(&id)?;
        if program
            .item(trait_item)
            .is_none_or(|trait_def| program.tree.is_within(item.owner, trait_def.owner))
        {
            return None;
        }
        Some(trait_item)
    } else {
        None
    };
    let move_index = move_index.get_or_insert_with(|| MoveCycleIndex::new(program));
    let holders = block_holders(program, self_type, item, is_trait_impl);
    let tangled = tangled_with_type(program, graph, move_index, self_type, &holders);
    let block_refs = (!tangled).then(|| move_index.block_refs(program, &holders));
    let closes = |destination| {
        block_refs
            .as_ref()
            .and_then(|block| move_index.move_closes_circle(&program.tree, destination, block))
    };
    let type_circle = closes(type_home);
    let placement = match trait_item {
        None => Placement::Inherent {
            circle: type_circle.map(|modules| format_circle(program, &modules)),
        },
        Some(trait_item) => {
            let trait_home = program.item(trait_item).map(|trait_def| trait_def.owner);
            let trait_blocked = trait_home.is_none_or(|trait_home| {
                program.tree.package_of(trait_home) != program.tree.package_of(item.owner)
                    || closes(trait_home).is_some()
            });
            let open = match (type_circle, trait_blocked) {
                (Some(modules), true) => Open::Neither(format_circle(program, &modules)),
                (Some(_), false) => Open::Trait,
                (None, true) => Open::Type,
                (None, false) => Open::Both,
            };
            Placement::Trait { trait_item, open }
        }
    };
    diagnostic(program, id, self_type, placement)
}

fn block_holders(
    program: &Program,
    self_type: ItemId,
    item: &Item,
    is_trait_impl: bool,
) -> Vec<ItemId> {
    program
        .children(self_type)
        .iter()
        .copied()
        .filter(|&holder| {
            program.item(holder).is_some_and(|member| {
                member.parent == Some(self_type)
                    && member.owner == item.owner
                    && member.kind != ItemKind::Impl
                    && member.flags.contains(ItemFlags::TRAIT_IMPL) == is_trait_impl
                    && member
                        .name
                        .strip_prefix(item.name.as_str())
                        .is_some_and(|rest| rest.starts_with("::"))
                        == is_trait_impl
            })
        })
        .collect()
}

fn format_circle(program: &Program, modules: &[NodeId]) -> String {
    let mut names: Vec<String> = Vec::new();
    for &module in modules {
        let name = format!("`{}`", program.tree.display(module));
        if names.last() != Some(&name) {
            names.push(name);
        }
    }
    names.join(" -> ")
}

/// Whether the items of an `impl` block use a part of a type in one tangle with the block's own
/// type. Such a block hides the tangle from `module-cycle`, so a circle on its move is no reason
/// to keep it away from its type.
fn tangled_with_type(
    program: &Program,
    graph: &Graph,
    move_index: &MoveCycleIndex,
    self_type: ItemId,
    block_holders: &[ItemId],
) -> bool {
    let Some(own) = graph.thing_of(self_type) else {
        return false;
    };
    let Some(tangle) = graph.tangle_of(own) else {
        return false;
    };
    block_holders.iter().any(|&holder| {
        move_index.refs_of(holder).iter().any(|&ref_index| {
            program
                .references
                .get(ref_index)
                .and_then(|reference| graph.thing_of(reference.item))
                .is_some_and(|thing| thing != own && graph.tangle_of(thing) == Some(tangle))
        })
    })
}

enum Placement {
    Inherent { circle: Option<String> },
    Trait { trait_item: ItemId, open: Open },
}

/// The modules a trait `impl` can move into without closing a circle of modules.
enum Open {
    Both,
    Type,
    Trait,
    Neither(String),
}

fn diagnostic(
    program: &Program,
    impl_item: ItemId,
    self_type: ItemId,
    placement: Placement,
) -> Option<Diagnostic> {
    let tree = &program.tree;
    let item = program.item(impl_item)?;
    let here = tree.display(item.owner);
    let self_def = program.item(self_type)?;
    let type_name = &self_def.name;
    let defined = |id: ItemId| {
        let path = item_display(program, id)?;
        Some(item_location(program, id).map_or_else(
            || format!("`{path}`"),
            |at| format!("`{path}` at {}", clickable(&at)),
        ))
    };
    let type_path = item_display(program, self_type)?;
    let type_home_path = tree.display(self_def.owner);
    let mut evidence = vec![format!("the type is {}", defined(self_type)?)];
    let (message, fix, legit_if) = match placement {
        Placement::Inherent { circle } => (
            format!(
                "`{}` is written in `{here}`, away from its type `{type_name}`",
                item.name
            ),
            match circle {
                Some(circle) => wrong_layering(&circle, &item.name),
                None => format!(
                    "move `{}` into `{type_home_path}`, beside `{type_name}`; if its methods need items of `{here}`, write them there as functions that take `{type_name}` and use its public API",
                    item.name
                ),
            },
            legit(
                Lint::ImplAwayFromType,
                &format!(
                    "`{here}` is meant to extend `{type_path}`, such as a module that adds the type's operations for one feature"
                ),
            ),
        ),
        Placement::Trait { trait_item, open } => {
            evidence.push(format!("the trait is {}", defined(trait_item)?));
            let trait_def = program.item(trait_item)?;
            let trait_home_path = tree.display(trait_def.owner);
            (
                format!(
                    "`{}` is written in `{here}`, a module of neither the type `{type_name}` nor the trait `{}`",
                    item.name, trait_def.name
                ),
                match open {
                    Open::Type => format!(
                        "move `{}` into `{type_home_path}` beside `{type_name}`; the module of the trait `{}` would close a circle of modules",
                        item.name, trait_def.name
                    ),
                    Open::Trait => format!(
                        "move `{}` into `{trait_home_path}` beside `{}`; the module of the type `{type_name}` would close a circle of modules",
                        item.name, trait_def.name
                    ),
                    Open::Neither(circle) => wrong_layering(&circle, &item.name),
                    Open::Both => format!(
                        "move `{}` into `{type_home_path}` beside `{type_name}`, or into `{trait_home_path}` beside `{}`",
                        item.name, trait_def.name
                    ),
                },
                legit(
                    Lint::ImplAwayFromType,
                    &format!(
                        "`{here}` is where `{type_path}` is bound to the trait on purpose, such as an adapter module for one feature"
                    ),
                ),
            )
        }
    };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::ImplAwayFromType,
        key: item_display(program, impl_item)?,
        message,
        location: item_location(program, impl_item),
        evidence,
        fix,
        legit_if,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    Same,
    FieldWider,
}

/// How `field`'s visibility covers `accessor`: `None` if `accessor` reaches farther than `field`,
/// `Some(Coverage::Same)` if they have equal reach, or `Some(Coverage::FieldWider)` if `field`
/// reaches strictly farther than `accessor`.
fn field_coverage(program: &Program, field: &Item, accessor: &Item) -> Option<Coverage> {
    let field_exported = field.flags.contains(ItemFlags::EXPORTED);
    let accessor_exported = accessor.flags.contains(ItemFlags::EXPORTED);
    if accessor_exported && !field_exported {
        return None;
    }
    let accessor_scope = effective_scope(program, accessor)?;
    let field_scope = effective_scope(program, field)?;
    if !program.tree.is_within(accessor_scope, field_scope) {
        return None;
    }
    let wider = (field_exported && !accessor_exported)
        || accessor_scope != field_scope
        || (field.visibility == Visibility::Public && accessor.visibility != Visibility::Public);
    Some(if wider {
        Coverage::FieldWider
    } else {
        Coverage::Same
    })
}

fn effective_scope(program: &Program, item: &Item) -> Option<NodeId> {
    let mut scope = visibility_scope(program, item)?;
    if let Some(parent) = item.parent.and_then(|parent| program.item(parent))
        && let Some(parent_scope) = visibility_scope(program, parent)
        && program.tree.is_within(parent_scope, scope)
    {
        scope = parent_scope;
    }
    Some(scope)
}

fn visibility_scope(program: &Program, item: &Item) -> Option<NodeId> {
    match item.visibility {
        Visibility::Public | Visibility::Crate => program.tree.package_of(item.owner),
        Visibility::Restricted => item.vis_scope,
        Visibility::Private => Some(item.owner),
    }
}

/// Pure getters that hand out a field which reaches at least as far as the getter itself.
pub fn accessors_beside_pub_fields(program: &Program) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (&accessor_id, wrapper) in &program.wrappers {
        let Wrapper::Accessor {
            lent,
            copied,
            to_read: true,
            ..
        } = wrapper
        else {
            continue;
        };
        let field = match (lent.as_slice(), copied.as_slice()) {
            ([field], []) | ([], [field]) => *field,
            _ => continue,
        };
        let Some(accessor) = program.item(accessor_id) else {
            continue;
        };
        if !handwritten(program, accessor)
            || !program.field(field).may_escape
            || program
                .tree
                .package_of(accessor.owner)
                .is_some_and(|pkg| program.dev_only_packages.contains(&pkg))
        {
            continue;
        }
        let Some(field_item) = program.item(field) else {
            continue;
        };
        let Some(coverage) = field_coverage(program, field_item, accessor) else {
            continue;
        };
        let Some(bare) = bare_name(program, field) else {
            continue;
        };
        let Some(accessor_path) = item_display(program, accessor_id) else {
            continue;
        };
        let at = item_location(program, field)
            .map_or_else(String::new, |at| format!(" at {}", clickable(&at)));
        let evidence = vec![format!(
            "the field `{}`{at} is not private, so callers reach it without `{}`",
            field_item.name, accessor.name
        )];
        let (edits, fix) = match coverage {
            Coverage::Same => (
                narrow_pub(program, field, ""),
                format!(
                    "make the field `{bare}` private and keep `{accessor_path}`, or delete `{accessor_path}` and let callers use the field"
                ),
            ),
            Coverage::FieldWider => (
                Vec::new(),
                format!(
                    "delete the redundant narrower accessor `{accessor_path}` and let callers read the field `{bare}` directly"
                ),
            ),
        };
        diagnostics.push(Diagnostic {
            edits,
            declarations: Vec::new(),
            lint: Lint::AccessorBesidePubField,
            key: accessor_path.clone(),
            message: format!(
                "`{}` hands out the field `{bare}`, which its callers can already reach without it",
                accessor.name
            ),
            location: item_location(program, accessor_id),
            evidence,
            fix,
            legit_if: legit(
                Lint::AccessorBesidePubField,
                &format!(
                    "the field is open on purpose, such as for construction or pattern matching, and `{}` is a deliberate second path",
                    accessor.name
                ),
            ),
        });
    }
    diagnostics
}

fn wrong_layering(circle: &str, impl_name: &str) -> String {
    format!(
        "moving `{impl_name}` beside its type would close the circle {circle}, so the impl and its type are in the wrong layering; resolve the dependency (move the code the impl uses down, split the module of the type, or move the type), and do not keep the impl away from its type"
    )
}
