//! `Clone` implementations written by hand that copy everything, like a derived one.

use rustc_hir::def::Res;
use rustc_hir::def_id::LocalDefId;
use rustc_hir::{Arm, Expr, ExprKind, HirId, Pat, PatKind, QPath, StructTailExpr};
use rustc_middle::ty::{self, TyCtxt};

use korsai::wire::CanonicalKey;

use crate::hir_util::{ctor_variant, local_uses_in_expr};
use crate::keys::KeyBuilder;

/// The types of the crate whose hand-written `clone` hands every field on to the copy. One that
/// starts a field afresh (`cache: Cache::new()`) makes a copy that differs from the original.
pub fn collect(tcx: TyCtxt<'_>, keys: &KeyBuilder<'_, '_>) -> Vec<CanonicalKey> {
    let Some(clone) = tcx.lang_items().clone_trait() else {
        return Vec::new();
    };
    let mut faithful: Vec<CanonicalKey> = tcx
        .all_local_trait_impls(())
        .get(&clone)
        .into_iter()
        .flatten()
        .filter(|copy| !tcx.is_automatically_derived(copy.to_def_id()))
        .filter(|&&copy| copies_everything(tcx, copy))
        .filter_map(|copy| {
            let ty = tcx
                .type_of(copy.to_def_id())
                .instantiate_identity()
                .skip_normalization();
            match ty.kind() {
                ty::Adt(adt, _) => keys.key_for_def(adt.did()),
                _ => None,
            }
        })
        .collect();
    faithful.sort();
    faithful.dedup();
    faithful
}

fn copies_everything(tcx: TyCtxt<'_>, copy: LocalDefId) -> bool {
    let Some(method) = tcx
        .associated_items(copy)
        .in_definition_order()
        .find(|item| tcx.item_name(item.def_id).as_str() == "clone")
        .and_then(|item| item.def_id.as_local())
    else {
        return false;
    };
    let body = tcx.hir_body_owned_by(method);
    let [param] = body.params else {
        return false;
    };
    let PatKind::Binding(_, this, _, None) = param.pat.kind else {
        return false;
    };
    hands_on(tcx, body.value, &[this])
}

/// Whether the value of `expr` is built from all that `sources` hold: `self`, or the bindings
/// of a pattern that takes it apart.
fn hands_on<'tcx>(tcx: TyCtxt<'tcx>, expr: &'tcx Expr<'tcx>, sources: &[HirId]) -> bool {
    let mentions = |expr: &'tcx Expr<'tcx>| {
        sources
            .iter()
            .any(|&source| !local_uses_in_expr(tcx, source, expr).is_empty())
    };
    match expr.kind {
        ExprKind::Block(block, _) if block.stmts.is_empty() => {
            block.expr.is_some_and(|tail| hands_on(tcx, tail, sources))
        }
        ExprKind::DropTemps(inner) => hands_on(tcx, inner, sources),
        ExprKind::Struct(_, fields, StructTailExpr::None) => {
            fields.iter().all(|field| mentions(field.expr))
        }
        ExprKind::Call(callee, args) => {
            let ExprKind::Path(QPath::Resolved(_, path)) = callee.kind else {
                // `Self(..)` of an `impl` resolves through the type.
                return false;
            };
            let builds =
                matches!(path.res, Res::SelfCtor(_)) || ctor_variant(tcx, path.res).is_some();
            builds && args.iter().all(mentions)
        }
        ExprKind::Match(value, arms, _) => {
            mentions(value) && arms.iter().all(|arm| arm_hands_on(tcx, arm))
        }
        _ => false,
    }
}

/// Whether the pattern names every field and the arm uses every name.
fn arm_hands_on<'tcx>(tcx: TyCtxt<'tcx>, arm: &'tcx Arm<'tcx>) -> bool {
    let mut names = Vec::new();
    arm.guard.is_none()
        && takes_all(arm.pat, &mut names)
        && names
            .iter()
            .all(|&name| !local_uses_in_expr(tcx, name, arm.body).is_empty())
}

fn takes_all(pat: &Pat<'_>, names: &mut Vec<HirId>) -> bool {
    match pat.kind {
        PatKind::Binding(_, name, _, None) => {
            names.push(name);
            true
        }
        PatKind::Struct(_, fields, None) => fields.iter().all(|field| takes_all(field.pat, names)),
        PatKind::TupleStruct(_, parts, rest) => {
            rest.as_opt_usize().is_none() && parts.iter().all(|part| takes_all(part, names))
        }
        PatKind::Ref(inner, ..) => takes_all(inner, names),
        PatKind::Expr(_) => true,
        _ => false,
    }
}
