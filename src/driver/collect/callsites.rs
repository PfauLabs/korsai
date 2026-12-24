//! Facts about the values that calls of workspace functions pass.

use std::collections::{BTreeSet, HashMap};

use rustc_ast::LitKind;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::{
    self as hir, BindingMode, Expr, ExprKind, HirId, LetStmt, MatchSource, Node, PatKind, QPath,
    StmtKind,
};
use rustc_middle::ty::{self, TyCtxt};
use rustc_span::{Ident, kw, sym};

use korsai::wire::{BoolArgVia, CanonicalKey, CrateFacts, RawBoolArg, RawTupleIndex};

use crate::errors::async_output_ty;
use crate::walk::{Call, Collector, Cx};

/// Calls of workspace functions, by what their arguments are.
#[derive(Default)]
pub struct CallSites {
    bool_args: Vec<RawBoolArg>,
    /// Immutable locals bound to a `bool` written in the code.
    bool_locals: HashMap<HirId, BoolArgVia>,
    tuple_indexes: Vec<RawTupleIndex>,
    /// Immutable locals bound to the tuple a workspace function returns, by that function.
    tuple_locals: HashMap<HirId, CanonicalKey>,
    fn_values: BTreeSet<CanonicalKey>,
}

impl<'tcx> Collector<'tcx> for CallSites {
    fn stmt(&mut self, cx: &mut Cx<'_, 'tcx>, stmt: &'tcx hir::Stmt<'tcx>) {
        let StmtKind::Let(local) = stmt.kind else {
            return;
        };
        if let PatKind::Binding(BindingMode::NONE, hir_id, _, None) = local.pat.kind
            && let Some(init) = local.init
            && init.span.ctxt() == local.span.ctxt()
            && self.written_bool(cx, init).is_some()
        {
            self.bool_locals.insert(hir_id, BoolArgVia::Local);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        if let ExprKind::Field(base, ident) = expr.kind
            && let ExprKind::Path(QPath::Resolved(None, path)) = base.kind
            && let Res::Local(hir_id) = path.res
            && let Some(callee) = self.tuple_locals.get(&hir_id)
        {
            let callee = callee.clone();
            self.tuple_index(cx, expr, ident, callee);
        }
        // The callee of a call is not visited as an expression.
        if let ExprKind::Path(qpath) = &expr.kind
            && let Some(typeck) = cx.scope.typeck_of(expr.hir_id)
            && let Res::Def(DefKind::Fn | DefKind::AssocFn, function) =
                typeck.qpath_res(qpath, expr.hir_id)
            && cx.keys.is_workspace_def(function)
            && let Some(key) = cx.keys.key_for_def(function)
        {
            self.fn_values.insert(key);
        }
    }

    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        // `spawn(read(name))` may need a future that borrows nothing.
        if cx.keys.is_workspace_def(call.def_id)
            && cx.tcx.asyncness(call.def_id).is_async()
            && !matches!(unwrap_layer(cx.tcx, call.expr), Some((_, Layer::Await)))
        {
            self.fn_values.extend(cx.keys.key_for_def(call.def_id));
        }
        if !cx.keys.is_workspace_def(call.def_id) || cx.sites.written_by_another_package(call.span)
        {
            return;
        }
        let Some(callee) = cx.keys.key_for_def(call.def_id) else {
            return;
        };
        self.tuple_result(cx, call, &callee);
        let tcx = cx.tcx;
        let sig = tcx
            .fn_sig(call.def_id)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder();
        let inputs = sig.inputs();
        let names = tcx.fn_arg_idents(call.def_id);
        if is_single_bool_builder_or_setter(tcx, call.def_id, sig, names) {
            return;
        }
        // A method call's arguments leave out the receiver, which the signature counts.
        let offset = usize::from(call.receiver.is_some());
        let call_span = call.span.to(call.expr.span);
        let mut site = None;
        for (index, arg) in call.args.iter().enumerate() {
            let param_index = index + offset;
            if !inputs
                .get(param_index)
                .is_some_and(|ty| matches!(ty.kind(), ty::Bool))
                || arg.span.ctxt() != call.expr.span.ctxt()
            {
                continue;
            }
            let Some(via) = self.written_bool(cx, arg) else {
                continue;
            };
            let Some(ident) = names
                .get(param_index)
                .copied()
                .flatten()
                .filter(|ident| ident.name != kw::Underscore)
            else {
                continue;
            };
            let Ok(code) = tcx.sess.source_map().span_to_snippet(arg.span) else {
                continue;
            };
            // `let signed = false; to_ty(signed)` says what the value means.
            if matches!(via, BoolArgVia::Local)
                && code.trim_start_matches('_') == ident.name.as_str().trim_start_matches('_')
            {
                continue;
            }
            let Ok(param_index) = u32::try_from(param_index) else {
                continue;
            };
            if site.is_none() {
                let Some(found) = cx.position(call_span) else {
                    return;
                };
                site = Some(found);
            }
            let Some(site) = site.as_ref() else {
                return;
            };
            self.bool_args.push(RawBoolArg {
                file: site.file.clone(),
                line: site.line,
                column: site.column,
                module: cx.scope.module(),
                holder: cx.scope.holder(),
                callee: callee.clone(),
                param_index,
                param_name: ident.name.to_string(),
                code,
                via,
                test: cx.scope.is_test(),
            });
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.bool_args = self.bool_args;
        facts.tuple_indexes = self.tuple_indexes;
        facts.fn_values = self.fn_values.into_iter().collect();
    }
}

impl CallSites {
    /// Follows the tuple that `call` returns, through `?` and `.await`, into a positional field
    /// read, or into an immutable local that later reads may index.
    fn tuple_result<'tcx>(
        &mut self,
        cx: &mut Cx<'_, 'tcx>,
        call: &Call<'tcx>,
        callee: &CanonicalKey,
    ) {
        let mut layers = Vec::new();
        let mut current = call.expr;
        while let Some((outer, layer)) = unwrap_layer(cx.tcx, current) {
            layers.push(layer);
            current = outer;
        }
        if !declares_tuple(cx.tcx, call.def_id, &layers) {
            return;
        }
        match cx.tcx.parent_hir_node(current.hir_id) {
            Node::Expr(parent) => {
                if let ExprKind::Field(base, ident) = parent.kind
                    && base.hir_id == current.hir_id
                {
                    self.tuple_index(cx, parent, ident, callee.clone());
                }
            }
            Node::LetStmt(LetStmt {
                pat,
                init: Some(init),
                ..
            }) if init.hir_id == current.hir_id => {
                if let PatKind::Binding(BindingMode::NONE, hir_id, _, None) = pat.kind {
                    self.tuple_locals.insert(hir_id, callee.clone());
                }
            }
            _ => {}
        }
    }

    /// A read of field `ident` of a returned tuple, written as `field`.
    fn tuple_index(
        &mut self,
        cx: &mut Cx<'_, '_>,
        field: &Expr<'_>,
        ident: Ident,
        callee: CanonicalKey,
    ) {
        // Ignore non-numeric field names; only positional tuple indices apply here.
        let Ok(index) = ident.name.as_str().parse::<u32>() else {
            return;
        };
        if ident.span.ctxt() != field.span.ctxt() || cx.sites.written_by_another_package(field.span)
        {
            return;
        }
        let Some(site) = cx.position(field.span) else {
            return;
        };
        self.tuple_indexes.push(RawTupleIndex {
            file: site.file,
            line: site.line,
            column: site.column,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            callee,
            index,
            test: cx.scope.is_test(),
        });
    }

    /// How `expr` is a `bool` written in the code: a literal, a local bound to one, or a
    /// constant of this crate whose value is one. A value that comes from data is none of these.
    fn written_bool(&self, cx: &Cx<'_, '_>, expr: &Expr<'_>) -> Option<BoolArgVia> {
        match &expr.kind {
            ExprKind::Lit(lit) if matches!(lit.node, LitKind::Bool(_)) => Some(BoolArgVia::Literal),
            ExprKind::Path(qpath) => {
                let res = match qpath {
                    QPath::Resolved(None, path) => path.res,
                    _ => cx
                        .scope
                        .typeck_of(expr.hir_id)?
                        .qpath_res(qpath, expr.hir_id),
                };
                match res {
                    Res::Local(hir_id) => self.bool_locals.get(&hir_id).copied(),
                    Res::Def(DefKind::Const | DefKind::AssocConst, def_id) => {
                        literal_const(cx.tcx, def_id).then_some(BoolArgVia::Const)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Generic parameter names used by single-`bool` setters whose method name already names the flag.
const GENERIC_BOOL_PARAMS: [&str; 6] = ["yes", "val", "value", "enable", "enabled", "on"];

/// Whether `def_id` is a single-`bool` chaining builder (`-> Self` / `-> &mut Self`) or a
/// `&mut self` setter (`-> ()`) whose method name starts with `set_` or whose parameter is a
/// generic `bool` placeholder.
fn is_single_bool_builder_or_setter<'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: DefId,
    sig: ty::FnSig<'tcx>,
    names: &[Option<Ident>],
) -> bool {
    if tcx.def_kind(def_id) != DefKind::AssocFn || !tcx.associated_item(def_id).is_method() {
        return false;
    }
    let [self_ty, arg_ty] = sig.inputs() else {
        return false;
    };
    if !matches!(arg_ty.kind(), ty::Bool) {
        return false;
    }
    let output = sig.output();
    if crate::hir_util::returns_self_or_mut_self(self_ty.peel_refs(), output) {
        return true;
    }
    if matches!(self_ty.kind(), ty::Ref(_, _, hir::Mutability::Mut)) && output.is_unit() {
        if tcx.item_name(def_id).as_str().starts_with("set_") {
            return true;
        }
        if let Some(ident) = names.get(1).copied().flatten() {
            let param_name = ident.name.as_str().trim_start_matches('_');
            if GENERIC_BOOL_PARAMS.contains(&param_name) {
                return true;
            }
        }
    }
    false
}

/// A constant of this crate, outside a trait, whose value is a `bool` literal.
fn literal_const(tcx: TyCtxt<'_>, def_id: DefId) -> bool {
    let Some(local) = def_id.as_local() else {
        return false;
    };
    if tcx.def_kind(tcx.parent(def_id)) == DefKind::Trait {
        return false;
    }
    tcx.hir_maybe_body_owned_by(local).is_some_and(|body| {
        matches!(body.value.kind, ExprKind::Lit(lit) if matches!(lit.node, LitKind::Bool(_)))
            && !body.value.span.from_expansion()
    })
}

/// What a desugared postfix operator takes off the type of its operand.
#[derive(Clone, Copy)]
enum Layer {
    Try,
    Await,
}

/// The `?` or `.await` expression whose operand is `expr`, with its operator.
fn unwrap_layer<'tcx>(tcx: TyCtxt<'tcx>, expr: &Expr<'tcx>) -> Option<(&'tcx Expr<'tcx>, Layer)> {
    let Node::Expr(operator) = tcx.parent_hir_node(expr.hir_id) else {
        return None;
    };
    if !matches!(operator.kind, ExprKind::Call(_, [arg]) if arg.hir_id == expr.hir_id) {
        return None;
    }
    let Node::Expr(outer) = tcx.parent_hir_node(operator.hir_id) else {
        return None;
    };
    let ExprKind::Match(scrutinee, _, source) = outer.kind else {
        return None;
    };
    if scrutinee.hir_id != operator.hir_id {
        return None;
    }
    match source {
        MatchSource::TryDesugar(_) => Some((outer, Layer::Try)),
        MatchSource::AwaitDesugar => Some((outer, Layer::Await)),
        _ => None,
    }
}

/// Whether the declared return type of `def_id`, with `layers` taken off from the inside out,
/// is a tuple of two or more values. The declared type decides: a generic return that a call
/// fills with a tuple is not the function's tuple.
fn declares_tuple(tcx: TyCtxt<'_>, def_id: DefId, layers: &[Layer]) -> bool {
    let mut ty = tcx
        .fn_sig(def_id)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .output();
    for layer in layers {
        let next = match layer {
            Layer::Await => async_output_ty(tcx, ty),
            Layer::Try => match ty.kind() {
                ty::Adt(adt, args)
                    if tcx.is_diagnostic_item(sym::Result, adt.did())
                        || tcx.is_diagnostic_item(sym::Option, adt.did()) =>
                {
                    args.types().next()
                }
                _ => None,
            },
        };
        let Some(next) = next else {
            return false;
        };
        ty = next;
    }
    matches!(ty.kind(), ty::Tuple(fields) if fields.len() >= 2)
}
