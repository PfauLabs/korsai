//! Parameters that a function takes by value but only reads.

use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_middle::mir::{Body, Local, Location, TerminatorKind};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::{Symbol, sym};

use crate::hir_util::is_macro_expansion;

use super::types;
use super::uses::PlaceUses;

/// A parameter for which a reference would do.
pub struct ReadParam {
    pub function: LocalDefId,
    pub index: usize,
    pub name: String,
    pub ty: String,
    /// The type to take instead (`&str`).
    pub borrowed: String,
}

/// The argument of a call.
#[derive(Clone, Copy)]
pub struct Argument {
    pub function: DefId,
    pub index: usize,
}

pub fn collect(tcx: TyCtxt<'_>) -> Vec<ReadParam> {
    let mut found = Vec::new();
    for function in tcx.hir_body_owners() {
        if !matches!(tcx.def_kind(function), DefKind::Fn | DefKind::AssocFn)
            || !can_change(tcx, function.to_def_id())
            || is_macro_expansion(tcx.def_span(function))
        {
            continue;
        }
        let inputs = tcx
            .fn_sig(function)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder()
            .inputs();
        let owned: Vec<usize> = (0..inputs.len())
            .filter(|&index| !is_self(tcx, function, index))
            .filter(|&index| types::owns_heap(tcx, inputs[index]))
            .collect();
        if owned.is_empty() {
            continue;
        }
        let (body, _) = tcx.mir_promoted(function);
        if body.is_stolen() {
            continue;
        }
        let body = &*body.borrow();
        if body.tainted_by_errors.is_some() || body.should_skip() {
            continue;
        }
        let place_uses = PlaceUses::new(body);
        for index in owned {
            found.extend(read_param(tcx, function, body, &place_uses, index));
        }
    }
    found
}

fn read_param<'tcx>(
    tcx: TyCtxt<'tcx>,
    function: LocalDefId,
    body: &Body<'tcx>,
    place_uses: &PlaceUses<'tcx>,
    index: usize,
) -> Option<ReadParam> {
    let local = Local::from_usize(index + 1);
    let uses = place_uses.of_copy(body, local)?;
    if !uses.only_read() {
        return None;
    }
    let ty = body.local_decls[local].ty;
    let name = tcx.fn_arg_idents(function).get(index).copied()??;
    let borrowed = if let Some(part) = option_part(tcx, ty) {
        // `as_deref()` and `as_ref()` turn an `Option<String>` into these.
        let part = unsized_form(tcx, part).unwrap_or(part);
        format!("Option<&{}>", types::text(tcx, part))
    } else {
        let lent = unsized_form(tcx, ty)
            .filter(|&form| types::takes_unsized(tcx, body, form, place_uses, &uses))
            .unwrap_or(ty);
        format!("&{}", types::text(tcx, lent))
    };
    Some(ReadParam {
        function,
        index,
        name: name.as_str().to_owned(),
        ty: types::text(tcx, ty),
        borrowed,
    })
}

/// `str` for `String`, `[T]` for `Vec<T>`, `Path` for `PathBuf`: what the type derefs to.
fn unsized_form<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
    let ty::Adt(adt, args) = ty.kind() else {
        return None;
    };
    match tcx.item_name(adt.did()).as_str() {
        _ if !types::is_standard(tcx, adt.did()) => None,
        "String" => Some(tcx.types.str_),
        "Vec" => Some(Ty::new_slice(tcx, args.type_at(0))),
        "PathBuf" => {
            let path = tcx.get_diagnostic_item(Symbol::intern("Path"))?;
            Some(
                tcx.type_of(path)
                    .instantiate_identity()
                    .skip_normalization(),
            )
        }
        _ => None,
    }
}

/// `T` of an `Option<T>`.
fn option_part<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
    match ty.kind() {
        ty::Adt(adt, args) if tcx.is_diagnostic_item(sym::Option, adt.did()) => {
            Some(args.type_at(0))
        }
        _ => None,
    }
}

fn is_self(tcx: TyCtxt<'_>, function: LocalDefId, index: usize) -> bool {
    index == 0
        && tcx
            .opt_associated_item(function.to_def_id())
            .is_some_and(|item| item.is_method())
}

/// Whether a parameter of `function` could become a reference without a trait saying otherwise
/// and without a result, such as a future, that would hold on to it.
fn can_change(tcx: TyCtxt<'_>, function: DefId) -> bool {
    let holds_on = || {
        tcx.fn_sig(function)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder()
            .output()
            .walk()
            .filter_map(ty::GenericArg::as_type)
            .any(|part| matches!(part.kind(), ty::Alias(_, alias) if matches!(alias.kind, ty::Opaque { .. })))
    };
    !tcx.is_const_fn(function)
        && !tcx.asyncness(function).is_async()
        && tcx.trait_of_assoc(function).is_none()
        && tcx.trait_impl_of_assoc(function).is_none()
        && !holds_on()
}

/// The parameter that `local` fills in the call at `location`.
pub fn argument<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    location: Location,
    held: impl Fn(Local) -> bool,
) -> Option<Argument> {
    let data = &body.basic_blocks[location.block];
    if location.statement_index != data.statements.len() {
        return None;
    }
    let TerminatorKind::Call { func, args, .. } = &data.terminator.kind else {
        return None;
    };
    let ty::FnDef(function, _) = func.ty(body, tcx).kind() else {
        return None;
    };
    if types::is_standard(tcx, function) || !can_change(tcx, function) {
        return None;
    }
    let index = args.iter().position(|arg| {
        arg.node
            .place()
            .is_some_and(|place| place.projection.is_empty() && held(place.local))
    })?;
    Some(Argument { function, index })
}
