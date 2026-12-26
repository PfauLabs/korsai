use std::collections::{HashMap, HashSet};

use crate::diagnostic::Location;
use crate::facts::{ItemFlags, ItemId, ItemKind, Program, RefFlags, TargetKind, Visibility};
use crate::lints::report::{
    ancestors, clickable, handwritten, item_display, item_location, legit, narrow_pub,
};
use crate::lints::{Diagnostic, Lint};

/// `pub` items that an unpublished library exports and that only the library itself uses.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    let uses = Uses::collect(program);
    let candidate = |id: ItemId| {
        let Some(item) = program.item(id) else {
            return false;
        };
        item.visibility == Visibility::Public
            && item.flags.contains(ItemFlags::EXPORTED)
            && item.in_lib
            && !item
                .flags
                .intersects(ItemFlags::TRAIT_IMPL | ItemFlags::ENTRY_OR_FFI)
            && matches!(
                item.kind,
                ItemKind::Function | ItemKind::Type | ItemKind::Constant
            )
            && handwritten(program, item)
            && item.parent.is_none_or(|parent| {
                !program.trait_ids.contains(&parent)
                    && program
                        .item(parent)
                        .is_some_and(|parent| parent.visibility == Visibility::Public)
            })
            && program
                .tree
                .package_of(item.owner)
                .is_some_and(|pkg| !program.is_external_api_package(pkg))
            && uses.inside.contains_key(&id)
            && !uses.outside.contains(&id)
    };
    let mut diagnostics = Vec::new();
    for (id, item) in program.iter_items() {
        if !candidate(id) || item.parent.is_some_and(candidate) {
            continue;
        }
        diagnostics.extend(diagnostic(program, id, uses.inside.get(&id)));
    }
    diagnostics
}

#[derive(Default)]
struct Uses {
    /// The first production use of an item or one of its members from elsewhere in its own
    /// library.
    inside: HashMap<ItemId, Location>,
    /// Items used, or with a member used, from another crate or another target.
    outside: HashSet<ItemId>,
}

impl Uses {
    fn collect(program: &Program) -> Self {
        let mut uses = Self::default();
        for reference in &program.references {
            let Some(owner) = program.item(reference.item).map(|item| item.owner) else {
                continue;
            };
            let foreign = reference.unit != TargetKind::Lib
                || program.tree.package_of(reference.from) != program.tree.package_of(owner);
            if foreign {
                uses.mark_outside(program, reference.item);
            } else if let Some(holder) = reference.holder
                && !reference.flags.contains(RefFlags::TEST)
                && program.item(holder).is_some_and(|holder| !holder.is_test())
                && let Some(file) = program.file(reference.file)
            {
                for id in ancestors(program, reference.item) {
                    if uses.inside.contains_key(&id) || ancestors(program, holder).any(|h| h == id)
                    {
                        continue;
                    }
                    uses.inside.insert(
                        id,
                        Location::at(file.path.clone(), reference.line, reference.column),
                    );
                }
            }
        }
        for target in program.reexports.iter().filter_map(|r| r.target) {
            uses.mark_outside(program, target);
        }
        uses.reach_through_signatures(program);
        uses
    }

    /// Marks the types that the signatures of items used outside name, until nothing changes: of
    /// a function that is used itself, and of a type alias, a constant, a `pub` field, a trait or
    /// a trait member when it or what it belongs to is used.
    fn reach_through_signatures(&mut self, program: &Program) {
        let functions = program.layer_fns.iter().filter_map(|function| {
            let id = program.item_ids.get(&function.item)?;
            Some((*id, function))
        });
        let of_functions: Vec<(ItemId, ItemId)> = functions
            .flat_map(|(id, function)| {
                let named = function.sig_types.iter();
                named.filter_map(move |key| Some((id, *program.item_ids.get(key)?)))
            })
            .collect();
        let of_items: Vec<(ItemId, ItemId)> = program
            .item_sig_types
            .iter()
            .flat_map(|(&id, named)| named.iter().map(move |&named| (id, named)))
            .collect();
        let mut changed = true;
        while changed {
            changed = false;
            for &(function, named) in &of_functions {
                if !self.outside.contains(&named) && self.outside.contains(&function) {
                    self.mark_outside(program, named);
                    changed = true;
                }
            }
            for &(item, named) in &of_items {
                if !self.outside.contains(&named)
                    && ancestors(program, item).any(|id| self.outside.contains(&id))
                {
                    self.mark_outside(program, named);
                    changed = true;
                }
            }
        }
    }

    fn mark_outside(&mut self, program: &Program, id: ItemId) {
        self.outside.extend(ancestors(program, id));
    }
}

fn diagnostic(program: &Program, id: ItemId, first_use: Option<&Location>) -> Option<Diagnostic> {
    let item = program.item(id)?;
    let path = item_display(program, id)?;
    let pkg_id = program.tree.package_of(item.owner);
    let package = pkg_id
        .and_then(|pkg| program.tree.node(pkg))
        .map_or_else(String::new, |node| node.name.clone());
    let reason = if pkg_id.is_some_and(|pkg| program.publishable_packages.contains(&pkg)) {
        format!(
            "`{package}` lacks `description`/`license` metadata for crates.io, so no crate outside the workspace is assumed to use `{}`",
            item.name
        )
    } else {
        format!(
            "`{package}` sets `publish = false`, so no crate outside the workspace can use `{}`",
            item.name
        )
    };
    let mut evidence = vec![reason];
    if let Some(at) = first_use {
        evidence.push(format!("first used at {}", clickable(at)));
    }
    evidence.push(format!(
        "no other workspace crate and no binary, test or example target uses `{}` or its members",
        item.name
    ));
    Some(Diagnostic {
        edits: narrow_pub(program, id, "pub(crate)"),
        declarations: Vec::new(),
        lint: Lint::PubWithoutWorkspaceUser,
        key: path.clone(),
        message: format!("`{path}` is `pub`, but only its own library uses it"),
        location: item_location(program, id),
        evidence,
        fix: format!(
            "change `pub` to `pub(crate)` on `{}`, and widen it again when another crate needs it",
            item.name
        ),
        legit_if: legit(
            Lint::PubWithoutWorkspaceUser,
            &format!("`{package}` is used outside this workspace, for example as a git dependency"),
        ),
    })
}
