//! Parameters that a function takes by value but only reads.

use std::collections::BTreeSet;

use rustc_attr_ir::LangItem;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_middle::mir::{
    AggregateKind, Body, Local, Location, Operand, ProjectionElem, Rvalue, StatementKind,
    TerminatorKind,
};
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
        if tcx.asyncness(function).is_async() {
            found.extend(async_params(tcx, function, body, &owned));
            continue;
        }
        let place_uses = PlaceUses::new(body);
        for index in owned {
            let local = Local::from_usize(index + 1);
            found.extend(read_param(tcx, function, body, &place_uses, index, local));
        }
    }
    found
}

/// The parameters of an `async fn`, whose code is in the coroutine that `outer` returns.
fn async_params(
    tcx: TyCtxt<'_>,
    function: LocalDefId,
    outer: &Body<'_>,
    owned: &[usize],
) -> Vec<ReadParam> {
    let mut found = Vec::new();
    let Some((coroutine, captures)) = coroutine(outer) else {
        return found;
    };
    let (body, _) = tcx.mir_promoted(coroutine);
    if body.is_stolen() {
        return found;
    }
    let body = &*body.borrow();
    if body.tainted_by_errors.is_some() || body.should_skip() {
        return found;
    }
    let place_uses = PlaceUses::new(body);
    for data in body.basic_blocks.iter() {
        for statement in &data.statements {
            // `let name = name;`, which moves a capture into the variable of the parameter.
            if let StatementKind::Assign(assign) = &statement.kind
                && let (to, Rvalue::Use(Operand::Move(from), _)) = &**assign
                && let (Some(local), [ProjectionElem::Field(field, _)]) =
                    (to.as_local(), from.projection.as_slice())
                && from.local == Local::from_u32(1)
                && let Some(&Some(param)) = captures.get(field.as_usize())
                && let Some(index) = param.as_usize().checked_sub(1)
                && owned.contains(&index)
                && !is_pattern(tcx, function, index)
                // The future must stay `Send` with a reference in it.
                && types::is_sync(tcx, function, body.local_decls[local].ty)
            {
                found.extend(read_param(tcx, function, body, &place_uses, index, local));
            }
        }
    }
    found
}

/// Whether the parameter of an `async fn` is a pattern, which the compiler names `__arg0`.
fn is_pattern(tcx: TyCtxt<'_>, function: LocalDefId, index: usize) -> bool {
    let name = tcx.fn_arg_idents(function).get(index).copied().flatten();
    name.is_some_and(|name| name.as_str() == format!("__arg{index}"))
}

/// The coroutine that the body of an `async fn` makes, and the parameter in each capture.
fn coroutine(outer: &Body<'_>) -> Option<(LocalDefId, Vec<Option<Local>>)> {
    let place_uses = PlaceUses::new(outer);
    outer.basic_blocks.iter().find_map(|data| {
        data.statements.iter().find_map(|statement| {
            let StatementKind::Assign(assign) = &statement.kind else {
                return None;
            };
            let Rvalue::Aggregate(kind, values) = &assign.1 else {
                return None;
            };
            let AggregateKind::Coroutine(coroutine, _) = **kind else {
                return None;
            };
            let captures = values
                .iter()
                .map(|value| {
                    let local = value.place()?.as_local()?;
                    place_uses.moved_from(outer, local)
                })
                .collect();
            Some((coroutine.as_local()?, captures))
        })
    })
}

fn read_param<'tcx>(
    tcx: TyCtxt<'tcx>,
    function: LocalDefId,
    body: &Body<'tcx>,
    place_uses: &PlaceUses<'tcx>,
    index: usize,
    local: Local,
) -> Option<ReadParam> {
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
/// and without a result, such as an iterator, that would hold on to it.
fn can_change(tcx: TyCtxt<'_>, function: DefId) -> bool {
    let output = tcx
        .fn_sig(function)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .output();
    let holds_on = if tcx.asyncness(function).is_async() {
        // The future itself holds a reference only until the `.await` of the call is over.
        opaque(output).is_none_or(|future| {
            tcx.explicit_item_bounds(future)
                .iter_identity_copied()
                .map(ty::Unnormalized::skip_normalization)
                .filter_map(|(bound, _)| bound.as_projection_clause())
                .filter_map(|bound| bound.skip_binder().term.as_type())
                .any(|output| opaque(output).is_some())
        })
    } else {
        opaque(output).is_some()
    };
    !tcx.is_const_fn(function)
        && tcx.trait_of_assoc(function).is_none()
        && tcx.trait_impl_of_assoc(function).is_none()
        && !holds_on
}

/// The `impl Trait` in a type.
fn opaque(ty: Ty<'_>) -> Option<DefId> {
    ty.walk()
        .filter_map(ty::GenericArg::as_type)
        .find_map(|part| match part.kind() {
            ty::Alias(_, alias) => match alias.kind {
                ty::Opaque { def_id } => Some(def_id),
                _ => None,
            },
            _ => None,
        })
}

/// The locals that hold the future of the `async` call at `location` until its `.await` is
/// over. `None` when something else happens to it, such as `tokio::spawn`.
pub fn awaited<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    place_uses: &PlaceUses<'tcx>,
    location: Location,
) -> Option<BTreeSet<Local>> {
    let result = |location: Location| {
        let data = &body.basic_blocks[location.block];
        match &data.terminator.kind {
            TerminatorKind::Call {
                func, destination, ..
            } if location.statement_index == data.statements.len() => {
                let ty::FnDef(function, _) = func.ty(body, tcx).kind() else {
                    return None;
                };
                Some((function, destination.as_local()?))
            }
            _ => None,
        }
    };
    let (_, future) = result(location)?;
    let made = place_uses.of_copy(body, future)?;
    let (function, polled) = result(made.only_passed()?)?;
    if !tcx.is_lang_item(function, LangItem::IntoFutureIntoFuture) {
        return None;
    }
    let mut locals = made.locals;
    locals.extend(place_uses.of_copy(body, polled)?.locals);
    Some(locals)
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
