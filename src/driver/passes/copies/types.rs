//! Which types are worth a finding, and which code takes `&str` as well as `&String`.

use std::collections::HashSet;

use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_infer::infer::TyCtxtInferExt as _;
use rustc_middle::mir::{
    Body, Local, Location, Operand, ProjectionElem, Rvalue, StatementKind, TerminatorKind,
};
use rustc_middle::ty::{self, CallerBoundsIterator as _, Ty, TyCtxt};
use rustc_span::sym;
use rustc_trait_selection::infer::InferCtxtExt as _;

use crate::hir_util::is_macro_expansion;

use super::uses::{PlaceUses, Uses};

/// Handles whose copy shares the data of the original instead of copying it.
const HANDLES: [&str; 6] = ["Rc", "Arc", "Weak", "Sender", "SyncSender", "Bytes"];

/// Crates whose types with a destructor own the memory they free.
const CONTAINERS: [&str; 6] = ["alloc", "std", "core", "hashbrown", "indexmap", "smallvec"];

const MAX_DEPTH: usize = 8;

/// `ty` as a finding names it.
pub fn text<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> String {
    // Every `HashMap` has a `RandomState`.
    crate::types::text(tcx, ty).replace(", RandomState>", ">")
}

/// Whether copying a value of type `ty` allocates.
pub fn owns_heap<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    owns(tcx, ty, 0, &mut HashSet::new())
}

fn owns<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, depth: usize, seen: &mut HashSet<Ty<'tcx>>) -> bool {
    if depth > MAX_DEPTH || !seen.insert(ty) {
        return false;
    }
    match ty.kind() {
        ty::Adt(adt, args) => {
            let did = adt.did();
            if HANDLES.contains(&tcx.item_name(did).as_str()) || adt.is_union() {
                return false;
            }
            if tcx.adt_destructor(did).is_some() {
                return CONTAINERS.contains(&tcx.crate_name(did.krate).as_str());
            }
            adt.all_fields().any(|field| {
                owns(
                    tcx,
                    field.ty(tcx, args).skip_normalization(),
                    depth + 1,
                    seen,
                )
            })
        }
        ty::Tuple(parts) => parts.iter().any(|part| owns(tcx, part, depth + 1, seen)),
        ty::Array(element, _) => owns(tcx, element, depth + 1, seen),
        _ => false,
    }
}

/// What makes a copy differ from its original, or drift away from it.
#[derive(Default)]
pub struct Differences {
    /// The value holds a `Cell`, a `RefCell`, a lock or an atomic of its own: the original can
    /// change behind a shared reference while the copy keeps the old value.
    pub interior_mutability: bool,
    /// Types in it whose `Clone` somebody wrote by hand.
    pub hand_cloned: Vec<DefId>,
}

/// Looks through everything that a copy of `ty` copies, the elements of collections included.
pub fn differences<'tcx>(tcx: TyCtxt<'tcx>, env: ty::TypingEnv<'tcx>, ty: Ty<'tcx>) -> Differences {
    let mut found = Differences::default();
    let mut seen = HashSet::new();
    let limit = crate::types::growth_limit(ty);
    let mut stack = vec![ty];
    while let Some(ty) = stack.pop() {
        if !seen.insert(ty) || crate::types::outgrows(ty, limit) {
            continue;
        }
        match ty.kind() {
            ty::Adt(adt, args) => {
                if HANDLES.contains(&tcx.item_name(adt.did()).as_str()) {
                    continue;
                }
                // Behind a pointer lies data that the copy shares, or that a field of the
                // pointer's owner names again.
                if tcx.item_name(adt.did()).as_str() == "NonNull" {
                    continue;
                }
                stack.extend(args.types());
                if is_standard(tcx, adt.did()) {
                    found.interior_mutability |= !ty.is_freeze(tcx, env);
                    continue;
                }
                if hand_cloned(tcx, ty) {
                    found.hand_cloned.push(adt.did());
                }
                stack.extend(
                    adt.all_fields()
                        .map(|field| field.ty(tcx, args).skip_normalization()),
                );
            }
            ty::Tuple(parts) => stack.extend(parts.iter()),
            ty::Array(element, _) | ty::Slice(element) => stack.push(element),
            _ => {}
        }
    }
    found
}

fn hand_cloned<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    tcx.lang_items().clone_trait().is_some_and(|clone| {
        tcx.non_blanket_impls_for_ty(clone, ty)
            .any(|copy| !tcx.is_automatically_derived(copy))
    })
}

/// Whether another thread may hold a reference to a `ty`, as the futures of a multi-threaded
/// runtime need.
pub fn is_sync<'tcx>(tcx: TyCtxt<'tcx>, owner: LocalDefId, ty: Ty<'tcx>) -> bool {
    let Some(sync) = tcx.get_diagnostic_item(sym::Sync) else {
        return false;
    };
    let ty = tcx.erase_and_anonymize_regions(ty);
    tcx.infer_ctxt()
        .build(ty::TypingMode::non_body_analysis())
        .type_implements_trait(sync, [ty], tcx.param_env(owner))
        .must_apply_modulo_regions()
}

/// Whether the code that borrows the whole copy, a `String` made from a `&str`, takes the
/// `&str` too.
pub fn takes_unsized<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    original: Ty<'tcx>,
    place_uses: &PlaceUses<'tcx>,
    uses: &Uses,
) -> bool {
    let mut followed = HashSet::new();
    let mut references: Vec<Local> = Vec::new();
    for &borrow in &uses.borrows {
        match assigned(body, borrow) {
            Some((to, Rvalue::Ref(..))) => references.push(to),
            _ => return false,
        }
    }
    while let Some(reference) = references.pop() {
        if !followed.insert(reference) {
            continue;
        }
        for site in place_uses.of(reference) {
            if !site.reads() {
                continue;
            }
            // `(*reference)[..]` and fields do not depend on the type of the whole.
            if matches!(
                site.place.projection.as_slice(),
                [ProjectionElem::Deref, _, ..]
            ) {
                return false;
            }
            match assigned(body, site.location) {
                Some((to, Rvalue::Use(..) | Rvalue::Ref(..))) => references.push(to),
                Some(_) if in_macro(body, site.location) => {}
                Some(_) => return false,
                None if !argument_fits(tcx, body, original, reference, site.location) => {
                    return false;
                }
                None => {}
            }
        }
    }
    true
}

fn in_macro(body: &Body<'_>, location: Location) -> bool {
    is_macro_expansion(body.source_info(location).span)
}

fn assigned<'a, 'tcx>(
    body: &'a Body<'tcx>,
    location: Location,
) -> Option<(Local, &'a Rvalue<'tcx>)> {
    let statement = body.basic_blocks[location.block]
        .statements
        .get(location.statement_index)?;
    let StatementKind::Assign(assign) = &statement.kind else {
        return None;
    };
    let (to, value) = &**assign;
    Some((to.as_local()?, value))
}

/// Whether the call at `location` takes a reference to the unsized type for the argument that
/// `reference` fills.
fn argument_fits<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    original: Ty<'tcx>,
    reference: Local,
    location: Location,
) -> bool {
    let data = &body.basic_blocks[location.block];
    if location.statement_index != data.statements.len() {
        return false;
    }
    let TerminatorKind::Call { func, args, .. } = &data.terminator.kind else {
        return false;
    };
    let ty::FnDef(callee, _) = func.ty(body, tcx).kind() else {
        return false;
    };
    let is_it = |operand: &Operand<'_>| {
        operand
            .place()
            .is_some_and(|place| place.local == reference)
    };
    args.iter()
        .enumerate()
        .filter(|(_, arg)| is_it(&arg.node))
        .all(|(index, _)| parameter_fits(tcx, body, original, callee, index))
}

/// A parameter that takes any type the function's own generics allow, or that a method of a
/// standard trait or type takes as `self`: those exist for `str`, `Path` and slices alike.
fn parameter_fits<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    original: Ty<'tcx>,
    callee: DefId,
    index: usize,
) -> bool {
    let standard = is_standard(tcx, callee);
    let signature = tcx
        .fn_sig(callee)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    let Some(input) = signature.inputs().get(index) else {
        return false;
    };
    let generics = tcx.generics_of(callee);
    let taken = input.peel_refs();
    match taken.kind() {
        ty::Param(param) => {
            // The parameters of the trait or `impl` come first; `Vec<String>::contains` takes
            // one of those, and it is `String`.
            let own = usize::try_from(param.index).is_ok_and(|at| at >= generics.parent_count);
            if own {
                meets_bounds(tcx, body, original, callee, taken)
            } else {
                standard && tcx.trait_of_assoc(callee).is_some()
            }
        }
        _ => standard && index == 0 && tcx.impl_of_assoc(callee).is_some(),
    }
}

/// Whether `original`, or a reference to it, has the traits that `callee` asks of `param`.
/// Those of the standard library hold for text and slices as they do for `String` and `Vec`.
fn meets_bounds<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    original: Ty<'tcx>,
    callee: DefId,
    param: Ty<'tcx>,
) -> bool {
    let env = tcx.param_env(tcx.typeck_root_def_id(body.source.def_id()));
    let original = tcx.erase_and_anonymize_regions(original);
    let reference = Ty::new_imm_ref(tcx, tcx.lifetimes.re_erased, original);
    let infcx = tcx.infer_ctxt().build(ty::TypingMode::non_body_analysis());
    let has = |wanted: DefId, ty: Ty<'tcx>| {
        infcx
            .type_implements_trait(wanted, [ty], env)
            .must_apply_modulo_regions()
    };
    tcx.param_env(callee)
        .caller_bounds()
        .trait_clauses(tcx)
        .with_self_ty(param)
        .iter()
        .all(|clause| {
            let bound = clause.skip_binder().trait_ref;
            is_standard(tcx, bound.def_id)
                || (bound.args.len() == 1
                    && (has(bound.def_id, original) || has(bound.def_id, reference)))
        })
}

pub fn is_standard(tcx: TyCtxt<'_>, item: DefId) -> bool {
    matches!(
        tcx.crate_name(item.krate).as_str(),
        "core" | "alloc" | "std"
    )
}
