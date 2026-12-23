use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::{Expr, ExprKind, HirId, Node};
use rustc_middle::ty::{self, GenericArg, Ty, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::wire::{
    CrateFacts, RawDispatch, RawMacroBody, RawPanicSite, WireAccess, WirePanicKind, WireSpan,
};

use crate::panics::bounds::Bounds;
use crate::panics::{self, Bound};
use crate::walk::{Call, Collector, Cx, Reference};
use crate::{errors, hir_util, paths};

/// Places in production code that panic, and calls of trait methods that run a workspace
/// implementation: with the references, they are the call graph from public functions to
/// panics.
#[derive(Default)]
pub struct Panics {
    sites: Vec<RawPanicSite>,
    dispatches: Vec<RawDispatch>,
}

impl Panics {
    fn site(&mut self, cx: &mut Cx<'_, '_>, at: HirId, span: Span, hit: panics::PanickingCall) {
        let Some(site) = cx.position(span) else {
            return;
        };
        let written_in = panics::written_by_workspace_macro(cx.tcx, span, |def_id| {
            cx.keys.is_workspace_def(def_id)
        })
        .and_then(|(body, name)| {
            let at = cx.sites.text_position(body)?;
            Some(RawMacroBody {
                name,
                file: at.file,
                line: at.line,
                column: at.column,
                end: at.end,
            })
        });
        let declared = hit.kind == WirePanicKind::Macro && ends_diverging_fn(cx, at);
        self.sites.push(RawPanicSite {
            file: site.file,
            line: site.line,
            column: site.column,
            end: site.end,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            kind: hit.kind,
            call: hit.call,
            error_type: hit.error_type,
            expect_with_reason: hit.expect_with_reason,
            const_input: hit.const_input,
            lookup: hit.lookup,
            written_in,
            closure: enclosing_closure(cx, at),
            declared,
            cfg_features: cx.scope.cfg_features(),
        });
    }

    fn dispatch(&mut self, cx: &Cx<'_, '_>, callee: DefId) {
        if let Some(holder) = cx.scope.holder()
            && let Some(callee) = cx.keys.key_for_def(callee)
        {
            self.dispatches.push(RawDispatch { holder, callee });
        }
    }

    /// When a call sorts a slice (`sort`, `sort_unstable`, `sort_by_key`, `sort_unstable_by_key`,
    /// `sort_by_cached_key`), wires the caller to workspace `Ord`/`PartialOrd` impls of the
    /// element or key type so panics inside custom comparators remain reachable.
    fn dispatch_slice_sort<'tcx>(
        &mut self,
        cx: &Cx<'_, 'tcx>,
        call: &Call<'tcx>,
        typeck: &TypeckResults<'tcx>,
        args_at: HirId,
    ) {
        const ELEM_SORTS: &[&str] = &[
            "alloc::slice::sort",
            "core::slice::sort",
            "core::slice::sort_unstable",
            "alloc::slice::sort_unstable",
        ];
        const KEY_SORTS: &[&str] = &[
            "alloc::slice::sort_by_key",
            "core::slice::sort_by_key",
            "core::slice::sort_unstable_by_key",
            "alloc::slice::sort_unstable_by_key",
            "alloc::slice::sort_by_cached_key",
            "core::slice::sort_by_cached_key",
        ];
        let arg_idx = if paths::matches(cx.tcx, call.def_id, ELEM_SORTS) {
            0
        } else if paths::matches(cx.tcx, call.def_id, KEY_SORTS) {
            1
        } else {
            return;
        };
        let target = typeck
            .node_args_opt(args_at)
            .and_then(|args| args.get(arg_idx))
            .and_then(GenericArg::as_type)
            .or_else(|| {
                (arg_idx == 0)
                    .then(|| {
                        let ty = call.receiver?;
                        match ty.peel_refs().kind() {
                            ty::Slice(elem) => Some(elem),
                            _ => None,
                        }
                    })
                    .flatten()
            });
        let Some(target) = target else {
            return;
        };
        let mut types = Vec::new();
        collect_ord_targets(cx.tcx, target, &mut types);
        if types.is_empty() {
            return;
        }
        let ord_cmp = cx
            .tcx
            .get_diagnostic_item(sym::Ord)
            .and_then(|trait_did| trait_method_by_name(cx.tcx, trait_did, "cmp"));
        let partial_ord = cx.tcx.lang_items().partial_ord_trait();
        let partial_cmp = partial_ord
            .and_then(|trait_did| trait_method_by_name(cx.tcx, trait_did, "partial_cmp"));
        let partial_lt =
            partial_ord.and_then(|trait_did| trait_method_by_name(cx.tcx, trait_did, "lt"));
        for ty in types {
            if let Some(cmp_did) = ord_cmp {
                let args = cx.tcx.mk_args(&[ty.into()]);
                if let Some(callee) =
                    hir_util::resolve_workspace_trait_method(cx.tcx, cx.keys, cmp_did, args)
                {
                    self.dispatch(cx, callee);
                }
            }
            for method_did in [partial_cmp, partial_lt].into_iter().flatten() {
                let args = cx.tcx.mk_args(&[ty.into(), ty.into()]);
                if let Some(callee) =
                    hir_util::resolve_workspace_trait_method(cx.tcx, cx.keys, method_did, args)
                {
                    self.dispatch(cx, callee);
                }
            }
        }
    }
}

fn trait_method_by_name(tcx: TyCtxt<'_>, trait_did: DefId, name: &str) -> Option<DefId> {
    tcx.associated_items(trait_did)
        .in_definition_order()
        .find(|item| item.name().as_str() == name)
        .map(|item| item.def_id)
}

fn collect_ord_targets<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, out: &mut Vec<Ty<'tcx>>) {
    let ty = ty.peel_refs();
    match ty.kind() {
        ty::Tuple(elems) => {
            for elem in elems {
                collect_ord_targets(tcx, elem, out);
            }
        }
        ty::Slice(elem) | ty::Array(elem, _) => collect_ord_targets(tcx, elem, out),
        ty::Adt(adt, args) => {
            let is_std_wrapper = adt.is_box()
                || paths::is_std_crate(tcx, adt.did().krate)
                    && matches!(
                        tcx.item_name(adt.did()).as_str(),
                        "Option" | "Result" | "Reverse" | "Vec" | "VecDeque" | "Rc" | "Arc"
                    );
            if is_std_wrapper {
                for arg in args.types() {
                    collect_ord_targets(tcx, arg, out);
                }
            } else {
                out.push(ty);
            }
        }
        _ => {}
    }
}

fn enclosing_closure(cx: &Cx<'_, '_>, at: HirId) -> Option<WireSpan> {
    let span = cx
        .tcx
        .hir_parent_iter(at)
        .find_map(|(_, node)| match node {
            Node::Expr(Expr {
                kind: ExprKind::Closure(_),
                span,
                ..
            }) => Some(Some(*span)),
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => Some(None),
            _ => None,
        })??;
    cx.sites.wire_span(span)
}

/// Whether the call `at` is the last thing that a function declared to return `!` does, so its
/// signature says what the call does: `fn exists(&self) -> ! { unimplemented!() }`.
fn ends_diverging_fn(cx: &Cx<'_, '_>, at: HirId) -> bool {
    let mut last = at;
    loop {
        match cx.tcx.parent_hir_node(last) {
            Node::Block(block) => {
                let ends = match (block.expr, block.stmts.last()) {
                    (Some(tail), _) => tail.hir_id == last,
                    (None, Some(statement)) => statement.hir_id == last,
                    (None, None) => false,
                };
                if !ends {
                    return false;
                }
                last = block.hir_id;
            }
            Node::Stmt(statement) => last = statement.hir_id,
            Node::Expr(expr)
                if matches!(expr.kind, ExprKind::Block(..) | ExprKind::DropTemps(_)) =>
            {
                last = expr.hir_id;
            }
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => break,
            _ => return false,
        }
    }
    let owner = last.owner.def_id;
    // A function inside another one is reported as that one, which does not say `!` for it.
    cx.scope.holder_def() == Some(owner)
        && matches!(cx.tcx.def_kind(owner), DefKind::Fn | DefKind::AssocFn)
        && hir_util::never_returns(cx.tcx, owner.to_def_id())
}

/// Whether the code is in a `static`: a closure there initializes it (`LazyLock::new(|| ..)`),
/// once, and is out of scope.
fn in_static(cx: &Cx<'_, '_>) -> bool {
    cx.scope
        .holder_def()
        .is_some_and(|def| matches!(cx.tcx.def_kind(def), DefKind::Static { .. }))
}

/// Whether the code is in a `const`: a table of functions and closures (`const CHECKS: &[fn(&str)
/// -> bool] = &[..]`) runs them when a function that reads it calls them.
fn in_const_item(cx: &Cx<'_, '_>) -> bool {
    cx.scope
        .holder_def()
        .is_some_and(|def| matches!(cx.tcx.def_kind(def), DefKind::Const | DefKind::AssocConst))
}

fn skipped(cx: &Cx<'_, '_>, span: Span) -> bool {
    cx.scope.is_test()
        || in_static(cx)
        || cx.scope.debug_only()
        || errors::is_proc_macro_crate(cx.tcx)
        || panics::from_dependency_macro(cx.tcx, span, |def_id| cx.keys.is_workspace_def(def_id))
}

impl<'tcx> Collector<'tcx> for Panics {
    fn call(&mut self, cx: &mut Cx<'_, 'tcx>, call: &Call<'tcx>) {
        let written = |span| panics::as_expanded(cx.tcx, call.expr, span);
        if skipped(cx, written(call.expr.span)) {
            return;
        }
        // A call in a closure that a `const` holds runs where the closure is called.
        if in_const_item(cx)
            && !panics::in_const_context(cx.tcx, call.expr.hir_id)
            && cx.keys.is_workspace_def(call.def_id)
        {
            self.dispatch(cx, call.def_id);
        }
        if let Some(hit) = panics::panicking_call(
            cx.tcx,
            cx.scope.typeck_of(call.expr.hir_id),
            call.def_id,
            call.expr,
            cx.models,
        ) {
            if !panics::in_const_context(cx.tcx, call.expr.hir_id) {
                let span = written(call.span.to(call.expr.span));
                self.site(cx, call.expr.hir_id, span, hit);
            }
            return;
        }
        let args_at = match call.expr.kind {
            ExprKind::Call(callee, _) => callee.hir_id,
            _ => call.expr.hir_id,
        };
        if let Some(typeck) = cx.scope.typeck_of(args_at) {
            if let Some(callee) =
                hir_util::resolve_workspace_impl(cx.tcx, cx.keys, typeck, call.def_id, args_at)
            {
                self.dispatch(cx, callee);
            }
            self.dispatch_slice_sort(cx, call, typeck, args_at);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        let ExprKind::Index(base, index, _) = expr.kind else {
            return;
        };
        let span = panics::index_as_expanded(cx.tcx, expr);
        if skipped(cx, span) {
            return;
        }
        let Some(typeck) = cx.scope.typeck_of(expr.hir_id) else {
            return;
        };
        let full_range = panics::is_full_range(cx.tcx, typeck.expr_ty(index));
        if let Some(def_id) = typeck.type_dependent_def_id(expr.hir_id) {
            if let Some(callee) =
                hir_util::resolve_workspace_impl(cx.tcx, cx.keys, typeck, def_id, expr.hir_id)
            {
                self.dispatch(cx, callee);
                return;
            }
            if full_range || panics::json::never_panics(cx.tcx, typeck, expr, base, index) {
                return;
            }
        } else if full_range
            || !panics::panicking_index(cx.tcx, typeck.expr_ty_adjusted(base), index)
        {
            return;
        }
        let bounds = Bounds {
            tcx: cx.tcx,
            typeck,
            at: expr,
            models: cx.models,
        };
        if panics::in_const_context(cx.tcx, expr.hir_id)
            || panics::searched_index(cx.tcx, typeck, base, index, Bound::Below, cx.models)
            || panics::proofs::index_proven(cx.tcx, typeck, base, index, cx.models)
                && bounds.no_wrap(index)
            || bounds.index_fits(base, index)
            || bounds.newtype_index_fits(base, index)
        {
            return;
        }
        self.site(
            cx,
            expr.hir_id,
            span,
            panics::PanickingCall {
                kind: WirePanicKind::Indexing,
                call: "indexing".to_owned(),
                error_type: None,
                expect_with_reason: false,
                const_input: false,
                lookup: None,
            },
        );
    }

    fn reference(&mut self, cx: &mut Cx<'_, 'tcx>, reference: &Reference) {
        // A function or another `const` that a `const` holds as a value, not one it calls while
        // compiling (`const LIMIT: u32 = limit();`).
        if reference.access == WireAccess::CopyOrRead
            && in_const_item(cx)
            && !cx.scope.is_test()
            && let Res::Def(
                DefKind::Fn | DefKind::AssocFn | DefKind::Const | DefKind::AssocConst,
                def_id,
            ) = reference.res
            && cx.keys.is_workspace_def(def_id)
        {
            self.dispatch(cx, def_id);
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.panic_sites = self.sites;
        facts.dispatches.extend(self.dispatches);
    }
}
