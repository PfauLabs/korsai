//! Code that tells the errors of a workspace function apart by their text: `contains`,
//! `starts_with`, `ends_with`, `==` or a `match` on string literals, applied to an `Err` value
//! or its `to_string()`.

use std::collections::HashMap;

use rustc_ast::LitKind;
use rustc_attr_ir::LangItem;
use rustc_hir::def::Res;
use rustc_hir::def_id::DefId;
use rustc_hir::{
    self as hir, BinOpKind, Expr, ExprKind, HirId, MatchSource, Pat, PatExprKind, PatKind, QPath,
    StmtKind, UnOp,
};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::wire::{CrateFacts, RawErrorTextCall, RawErrorTextMatch, RawErrorTextParamMatch};

use crate::access;
use crate::errors;
use crate::files::one_line;
use crate::hir_util;
use crate::paths;
use crate::types;
use crate::walk::{Collector, Cx, Function};

/// How much of an inspection the finding quotes.
const QUOTED: usize = 60;

/// `str` methods that look for a piece of text.
const SEARCHES: [&str; 3] = ["contains", "starts_with", "ends_with"];

/// Methods that keep the text of their receiver.
const KEEPS_TEXT: [&str; 10] = [
    "to_string",
    "as_str",
    "as_ref",
    "to_owned",
    "clone",
    "borrow",
    "deref",
    "trim",
    "to_lowercase",
    "to_ascii_lowercase",
];

/// `Result` methods whose closure gets the error.
const ERROR_CLOSURES: [&str; 4] = ["map_err", "unwrap_or_else", "or_else", "inspect_err"];

/// Where an error came from: the workspace function that returned it, and its type.
#[derive(Clone, Copy)]
struct Origin<'tcx> {
    producer: DefId,
    error: Ty<'tcx>,
}

#[derive(Default)]
pub struct ErrorTextMatches<'tcx> {
    /// Locals bound to a `Result` of a workspace function.
    results: HashMap<HirId, Origin<'tcx>>,
    /// Locals bound to such an error, a workspace error parameter, or their text.
    errors: HashMap<HirId, Origin<'tcx>>,
    /// Locals bound to a `&str`/`String` parameter of a workspace function (or derived text).
    text_params: HashMap<HirId, (DefId, u32)>,
    found: Vec<RawErrorTextMatch>,
    helper_calls: Vec<RawErrorTextCall>,
    param_matches: Vec<RawErrorTextParamMatch>,
}

impl<'tcx> ErrorTextMatches<'tcx> {
    /// The `Result` of a workspace function that `expr` is: a call, its `.await`, or a local
    /// bound to one.
    fn result_origin(
        &self,
        cx: &Cx<'_, 'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
    ) -> Option<Origin<'tcx>> {
        let error = errors::result_err_ty(cx.tcx, typeck.expr_ty(expr))?;
        let inner = access::peel_try_or_await(expr).unwrap_or(expr);
        let producer = match inner.kind {
            ExprKind::MethodCall(segment, receiver, [], _)
                if matches!(segment.ident.as_str(), "as_ref" | "as_mut") =>
            {
                return self.result_origin(cx, typeck, receiver);
            }
            ExprKind::Call(..) | ExprKind::MethodCall(..) => hir_util::call_def_id(typeck, inner),
            ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
                Res::Local(binding) => return self.results.get(&binding).copied(),
                _ => None,
            },
            _ => None,
        }?;
        cx.keys
            .key_for_def(producer)
            .map(|_| Origin { producer, error })
    }

    /// The error of a workspace function, or its text, that `expr` is.
    fn text_origin(
        &self,
        cx: &Cx<'_, 'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
    ) -> Option<Origin<'tcx>> {
        match expr.kind {
            ExprKind::AddrOf(_, _, inner)
            | ExprKind::Unary(UnOp::Deref, inner)
            | ExprKind::DropTemps(inner) => self.text_origin(cx, typeck, inner),
            ExprKind::MethodCall(segment, receiver, args, _) => {
                match (segment.ident.as_str(), args.len()) {
                    ("unwrap_err", 0) | ("expect_err", 1) => {
                        self.result_origin(cx, typeck, receiver)
                    }
                    (name, 0) if KEEPS_TEXT.contains(&name) => {
                        self.text_origin(cx, typeck, receiver)
                    }
                    _ => None,
                }
            }
            ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
                Res::Local(binding) => self.errors.get(&binding).copied(),
                _ => None,
            },
            _ => None,
        }
    }

    /// The error or text of a workspace function that `expr` is, when its type is text.
    fn inspected_text(
        &self,
        cx: &Cx<'_, 'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
    ) -> Option<Origin<'tcx>> {
        if !is_text(cx.tcx, typeck.expr_ty_adjusted(expr)) {
            return None;
        }
        self.text_origin(cx, typeck, expr)
    }

    fn bind_err(
        &mut self,
        cx: &Cx<'_, 'tcx>,
        typeck: &TypeckResults<'tcx>,
        pat: &Pat<'_>,
        origin: Origin<'tcx>,
    ) {
        if let Some(binding) = err_binding(cx.tcx, typeck, pat) {
            self.errors.insert(binding, origin);
        }
    }

    /// The parameter of a closure passed to `map_err` and the like, which is the error.
    fn bind_closure_param(&mut self, cx: &Cx<'_, 'tcx>, arg: &Expr<'_>, origin: Origin<'tcx>) {
        if let ExprKind::Closure(closure) = arg.kind
            && let Some(param) = cx.tcx.hir_body(closure.body).params.first()
            && let PatKind::Binding(_, binding, _, None) = param.pat.kind
        {
            self.errors.insert(binding, origin);
        }
    }

    /// The `&str`/`String` parameter of a workspace function that `expr` is derived from.
    fn text_param_origin(&self, expr: &'tcx Expr<'tcx>) -> Option<(DefId, u32)> {
        match expr.kind {
            ExprKind::AddrOf(_, _, inner)
            | ExprKind::Unary(UnOp::Deref, inner)
            | ExprKind::DropTemps(inner) => self.text_param_origin(inner),
            ExprKind::MethodCall(segment, receiver, args, _)
                if args.is_empty() && KEEPS_TEXT.contains(&segment.ident.as_str()) =>
            {
                self.text_param_origin(receiver)
            }
            ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
                Res::Local(binding) => self.text_params.get(&binding).copied(),
                _ => None,
            },
            _ => None,
        }
    }

    /// The `&str`/`String` parameter of a workspace function that `expr` is, when its type is text.
    fn inspected_text_param(
        &self,
        cx: &Cx<'_, 'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
    ) -> Option<(DefId, u32)> {
        if !is_text(cx.tcx, typeck.expr_ty_adjusted(expr)) {
            return None;
        }
        self.text_param_origin(expr)
    }

    fn record_helper_call(
        &mut self,
        cx: &mut Cx<'_, 'tcx>,
        at: Span,
        callee: DefId,
        param_index: u32,
        origin: Origin<'tcx>,
    ) {
        let (Some(callee), Some(producer), Some(site)) = (
            cx.keys.key_for_def(callee),
            cx.keys.key_for_def(origin.producer),
            cx.position(at),
        ) else {
            return;
        };
        self.helper_calls.push(RawErrorTextCall {
            file: site.file,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            callee,
            param_index,
            producer,
            error: types::path_text(cx.tcx, origin.error),
        });
    }

    fn record_param_match(
        &mut self,
        cx: &mut Cx<'_, 'tcx>,
        at: Span,
        callee: DefId,
        param_index: u32,
        method: &str,
    ) {
        let (Some(callee), Some(site)) = (cx.keys.key_for_def(callee), cx.position(at)) else {
            return;
        };
        self.param_matches.push(RawErrorTextParamMatch {
            file: site.file,
            line: site.line,
            column: site.column,
            end: site.end,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            callee,
            param_index,
            method: method.to_owned(),
            code: one_line(cx.tcx, at, QUOTED).unwrap_or_default(),
        });
    }

    fn record(&mut self, cx: &mut Cx<'_, 'tcx>, at: Span, origin: Origin<'tcx>, method: &str) {
        let Some(producer) = cx.keys.key_for_def(origin.producer) else {
            return;
        };
        let Some(site) = cx.position(at) else {
            return;
        };
        self.found.push(RawErrorTextMatch {
            file: site.file,
            line: site.line,
            column: site.column,
            end: site.end,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            producer,
            method: method.to_owned(),
            code: one_line(cx.tcx, at, QUOTED).unwrap_or_default(),
            error: types::path_text(cx.tcx, origin.error),
        });
    }
}

impl<'tcx> Collector<'tcx> for ErrorTextMatches<'tcx> {
    fn function(&mut self, cx: &mut Cx<'_, 'tcx>, function: &Function<'_, 'tcx>) {
        if cx.scope.is_test() || !cx.tcx.has_typeck_results(function.def_id) {
            return;
        }
        let typeck = cx.tcx.typeck(function.def_id);
        let fn_did = function.def_id.to_def_id();
        let fn_has_key = cx.keys.key_for_def(fn_did).is_some();
        for (idx, param) in function.body.params.iter().enumerate() {
            let PatKind::Binding(_, binding, _, None) = param.pat.kind else {
                continue;
            };
            let param_ty = typeck.pat_ty(param.pat);
            if let Some((producer, error)) = workspace_error_param(cx, param_ty) {
                self.errors.insert(binding, Origin { producer, error });
            } else if fn_has_key
                && is_text(cx.tcx, param_ty)
                && let Ok(param_index) = u32::try_from(idx)
            {
                self.text_params.insert(binding, (fn_did, param_index));
            }
        }
    }

    fn stmt(&mut self, cx: &mut Cx<'_, 'tcx>, stmt: &'tcx hir::Stmt<'tcx>) {
        let StmtKind::Let(local) = stmt.kind else {
            return;
        };
        if cx.scope.is_test() {
            return;
        }
        let (Some(init), Some(typeck)) = (local.init, cx.scope.typeck_of(stmt.hir_id)) else {
            return;
        };
        if local.els.is_some() {
            if let Some(origin) = self.result_origin(cx, typeck, init) {
                self.bind_err(cx, typeck, local.pat, origin);
            }
            return;
        }
        let PatKind::Binding(_, binding, _, None) = local.pat.kind else {
            return;
        };
        if let Some(origin) = self.text_origin(cx, typeck, init) {
            self.errors.insert(binding, origin);
        } else if let Some(origin) = self.result_origin(cx, typeck, init) {
            self.results.insert(binding, origin);
        } else if let Some(param_origin) = self.text_param_origin(init) {
            self.text_params.insert(binding, param_origin);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        if cx.scope.is_test() || cx.sites.written_by_another_package(expr.span) {
            return;
        }
        let Some(typeck) = cx.scope.typeck_of(expr.hir_id) else {
            return;
        };
        match expr.kind {
            ExprKind::Match(scrutinee, arms, MatchSource::Normal) => {
                if let Some(origin) = self.result_origin(cx, typeck, scrutinee) {
                    for arm in arms {
                        self.bind_err(cx, typeck, arm.pat, origin);
                    }
                } else if arms.iter().any(|arm| has_str_literal(arm.pat)) {
                    let head = expr.span.with_hi(scrutinee.span.hi());
                    if let Some(origin) = self.inspected_text(cx, typeck, scrutinee) {
                        self.record(cx, head, origin, "match");
                    } else if let Some((callee, param_idx)) =
                        self.inspected_text_param(cx, typeck, scrutinee)
                    {
                        self.record_param_match(cx, head, callee, param_idx, "match");
                    }
                }
            }
            ExprKind::Let(let_expr) => {
                if let Some(origin) = self.result_origin(cx, typeck, let_expr.init) {
                    self.bind_err(cx, typeck, let_expr.pat, origin);
                }
            }
            ExprKind::Call(callee, args) => {
                if let Some(callee_did) = resolve_workspace_callee(cx, typeck, expr, Some(callee)) {
                    for (idx, arg) in args.iter().enumerate() {
                        if let Some(origin) = self.inspected_text(cx, typeck, arg)
                            && let Ok(param_index) = u32::try_from(idx)
                        {
                            self.record_helper_call(cx, expr.span, callee_did, param_index, origin);
                        }
                    }
                }
            }
            ExprKind::MethodCall(segment, receiver, args, _) => {
                let name = segment.ident.as_str();
                if ERROR_CLOSURES.contains(&name)
                    && let [arg] = args
                    && let Some(origin) = self.result_origin(cx, typeck, receiver)
                {
                    self.bind_closure_param(cx, arg, origin);
                } else if SEARCHES.contains(&name) {
                    if let Some(origin) = self.inspected_text(cx, typeck, receiver) {
                        self.record(cx, expr.span, origin, name);
                    } else if let Some((callee, param_idx)) =
                        self.inspected_text_param(cx, typeck, receiver)
                    {
                        self.record_param_match(cx, expr.span, callee, param_idx, name);
                    }
                } else if let Some(callee_did) = resolve_workspace_callee(cx, typeck, expr, None) {
                    if let Some(origin) = self.inspected_text(cx, typeck, receiver) {
                        self.record_helper_call(cx, expr.span, callee_did, 0, origin);
                    }
                    for (idx, arg) in args.iter().enumerate() {
                        if let Some(origin) = self.inspected_text(cx, typeck, arg)
                            && let Ok(param_index) = u32::try_from(idx + 1)
                        {
                            self.record_helper_call(cx, expr.span, callee_did, param_index, origin);
                        }
                    }
                }
            }
            ExprKind::Binary(op, left, right) => {
                let method = match op.node {
                    BinOpKind::Eq => "==",
                    BinOpKind::Ne => "!=",
                    _ => return,
                };
                let target = if is_str_literal(right) {
                    Some(left)
                } else if is_str_literal(left) {
                    Some(right)
                } else {
                    None
                };
                if let Some(target) = target {
                    if let Some(origin) = self.inspected_text(cx, typeck, target) {
                        self.record(cx, expr.span, origin, method);
                    } else if let Some((callee, param_idx)) =
                        self.inspected_text_param(cx, typeck, target)
                    {
                        self.record_param_match(cx, expr.span, callee, param_idx, method);
                    }
                }
            }
            _ => {}
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.error_text_matches = self.found;
        facts.error_text_calls = self.helper_calls;
        facts.error_text_param_matches = self.param_matches;
    }
}

/// If `ty` (after peeling `&`, `&mut`, `Box`, `Arc`) is a workspace type implementing
/// `std::error::Error`, returns its `DefId` and peeled type. External crate errors return `None`.
fn workspace_error_param<'tcx>(cx: &Cx<'_, 'tcx>, mut ty: Ty<'tcx>) -> Option<(DefId, Ty<'tcx>)> {
    loop {
        ty = ty.peel_refs();
        match ty.kind() {
            ty::Adt(adt, args)
                if adt.is_box() || cx.tcx.is_diagnostic_item(sym::Arc, adt.did()) =>
            {
                ty = args.type_at(0);
            }
            _ => break,
        }
    }
    let ty::Adt(adt, _) = ty.kind() else {
        return None;
    };
    let did = adt.did();
    if !cx.keys.is_workspace_def(did)
        || !errors::is_chain_type(cx.tcx, ty, cx.models)
        || cx.keys.key_for_def(did).is_none()
    {
        return None;
    }
    Some((did, ty))
}

/// Resolves a function or method call to a workspace function definition (including monomorphic
/// workspace trait impls).
fn resolve_workspace_callee<'tcx>(
    cx: &Cx<'_, 'tcx>,
    typeck: &TypeckResults<'tcx>,
    call_expr: &'tcx Expr<'tcx>,
    callee_expr: Option<&'tcx Expr<'tcx>>,
) -> Option<DefId> {
    let raw_did = match callee_expr {
        Some(callee) => paths::fn_def(typeck, callee)?,
        None => hir_util::call_def_id(typeck, call_expr)?,
    };
    let args_hir_id = callee_expr.map_or(call_expr.hir_id, |c| c.hir_id);
    if let Some(resolved) =
        hir_util::resolve_workspace_impl(cx.tcx, cx.keys, typeck, raw_did, args_hir_id)
    {
        return Some(resolved);
    }
    cx.keys.is_workspace_def(raw_did).then_some(raw_did)
}

/// The local that an `Err(e)` pattern binds.
fn err_binding(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, pat: &Pat<'_>) -> Option<HirId> {
    let PatKind::TupleStruct(_, [inner], _) = &pat.kind else {
        return None;
    };
    if !hir_util::is_variant_pat(tcx, typeck, pat, LangItem::ResultErr) {
        return None;
    }
    match inner.kind {
        PatKind::Binding(_, binding, _, None) => Some(binding),
        _ => None,
    }
}

fn is_text<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    match ty.peel_refs().kind() {
        ty::Str => true,
        ty::Adt(adt, _) => tcx.is_lang_item(adt.did(), LangItem::String),
        _ => false,
    }
}

fn is_str_literal(expr: &Expr<'_>) -> bool {
    match expr.kind {
        ExprKind::Lit(lit) => matches!(lit.node, LitKind::Str(..)),
        ExprKind::AddrOf(_, _, inner) => is_str_literal(inner),
        _ => false,
    }
}

fn has_str_literal(pat: &Pat<'_>) -> bool {
    let mut found = false;
    pat.walk_always(|part| {
        if let PatKind::Expr(pat_expr) = part.kind
            && let PatExprKind::Lit { lit, .. } = pat_expr.kind
            && matches!(lit.node, LitKind::Str(..))
        {
            found = true;
        }
    });
    found
}
