//! Shared HIR and type-resolution helpers used across multiple driver modules.

use rustc_attr_ir::LangItem;
use rustc_hir::def::{CtorOf, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    self as hir, BodyId, Expr, ExprKind, HirId, MatchSource, Pat, PatKind, QPath, Stmt,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{
    self, GenericArgKind, GenericArgs, Instance, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults,
};
use rustc_span::{BytePos, ExpnData, ExpnKind, Ident, MacroKind, Span};

use crate::keys::KeyBuilder;
use crate::paths;

/// Visits a nested HIR body (e.g. an inline `const { ... }` block or closure) while temporarily
/// swapping the visitor's `typeck` results to the nested body's own `TypeckResults`.
pub fn visit_nested_body<'tcx, V: Visitor<'tcx>>(
    visitor: &mut V,
    tcx: TyCtxt<'tcx>,
    id: BodyId,
    typeck_mut: impl Fn(&mut V) -> &mut &'tcx TypeckResults<'tcx>,
) {
    let owner = tcx.hir_body_owner_def_id(id);
    let root = tcx.typeck_root_def_id_local(owner);
    if !tcx.has_typeck_results(root) {
        return;
    }
    let outer = *typeck_mut(visitor);
    *typeck_mut(visitor) = tcx.typeck_body(id);
    visitor.visit_body(tcx.hir_body(id));
    *typeck_mut(visitor) = outer;
}

/// Resolves the called `DefId` of either a function call (`ExprKind::Call`) or a method call
/// (`ExprKind::MethodCall`).
pub fn call_def_id(typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> Option<DefId> {
    match expr.kind {
        ExprKind::Call(callee, _) => paths::fn_def(typeck, callee),
        ExprKind::MethodCall(..) if typeck.hir_owner == expr.hir_id.owner => {
            typeck.type_dependent_def_id(expr.hir_id)
        }
        _ => None,
    }
}

/// The `Self` type of the inherent `impl` that owns `assoc_did`, if any.
pub fn inherent_impl_self_ty(tcx: TyCtxt<'_>, assoc_did: DefId) -> Option<Ty<'_>> {
    let parent = tcx.opt_parent(assoc_did)?;
    matches!(tcx.def_kind(parent), DefKind::Impl { of_trait: false }).then(|| {
        tcx.type_of(parent)
            .instantiate_identity()
            .skip_normalization()
    })
}

/// The struct or enum of the inherent `impl` that owns `assoc_did`, if any.
pub fn inherent_impl_adt(tcx: TyCtxt<'_>, assoc_did: DefId) -> Option<DefId> {
    match inherent_impl_self_ty(tcx, assoc_did)?.kind() {
        ty::Adt(adt, _) => Some(adt.did()),
        _ => None,
    }
}

/// Peels `DropTemps` and `.await` desugaring wrappers around an expression.
pub fn peel_await_and_drop<'tcx>(mut expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    loop {
        match expr.kind {
            ExprKind::DropTemps(inner) => expr = inner,
            ExprKind::Match(scrutinee, _, MatchSource::AwaitDesugar) => {
                expr = match scrutinee.kind {
                    ExprKind::Call(_, [inner]) => inner,
                    _ => scrutinee,
                };
            }
            _ => return expr,
        }
    }
}

/// The name that a path ends in.
pub fn last_segment_name<'a>(qpath: &'a QPath<'a>) -> Option<&'a str> {
    match qpath {
        QPath::Resolved(_, path) => path.segments.last().map(|s| s.ident.as_str()),
        QPath::TypeRelative(_, seg) => Some(seg.ident.as_str()),
    }
}

/// The variant `DefId` a variant constructor or variant resolution refers to.
pub fn ctor_variant(tcx: TyCtxt<'_>, res: Res) -> Option<DefId> {
    match res {
        Res::Def(DefKind::Ctor(CtorOf::Variant, _), ctor) => Some(tcx.parent(ctor)),
        Res::Def(DefKind::Variant, variant) => Some(variant),
        _ => None,
    }
}

/// Whether `pat` is a tuple-struct pattern for the given lang-item variant (`Ok`, `Err`, `Some`).
pub fn is_variant_pat(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    pat: &Pat<'_>,
    item: LangItem,
) -> bool {
    let PatKind::TupleStruct(ref qpath, ..) = pat.kind else {
        return false;
    };
    typeck.hir_owner == pat.hir_id.owner
        && ctor_variant(tcx, typeck.qpath_res(qpath, pat.hir_id)) == tcx.lang_items().get(item)
}

/// Whether `expr` is a constructor call or path for the given lang-item variant (`Ok`, `Err`, `Some`, `None`).
pub fn is_lang_ctor(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    expr: &Expr<'_>,
    item: LangItem,
) -> bool {
    let callee = match expr.kind {
        ExprKind::Call(callee, _) => callee,
        _ => expr,
    };
    let ExprKind::Path(ref qpath) = callee.kind else {
        return false;
    };
    typeck.hir_owner == callee.hir_id.owner
        && ctor_variant(tcx, typeck.qpath_res(qpath, callee.hir_id)) == tcx.lang_items().get(item)
}

/// Iterates the macro expansion chain of `span` from outermost inward, up to `max_depth` steps.
pub fn expn_chain(mut span: Span, max_depth: usize) -> impl Iterator<Item = ExpnData> {
    let mut remaining = max_depth;
    std::iter::from_fn(move || {
        if remaining == 0 || !span.from_expansion() {
            return None;
        }
        remaining -= 1;
        let expn = span.ctxt().outer_expn_data();
        span = expn.call_site;
        Some(expn)
    })
}

/// Whether `span`'s outermost expansion is the built-in `include!` macro.
pub fn is_include_expansion(span: Span) -> bool {
    span.from_expansion()
        && matches!(
            span.ctxt().outer_expn_data().kind,
            ExpnKind::Macro(MacroKind::Bang, name) if name.as_str() == "include"
        )
}

/// Whether `span` was produced by a macro expansion (proc macro or `macro_rules!`),
/// ignoring compiler desugarings (`async`, `.await`, `?`, `for`) and `include!`.
pub fn is_macro_expansion(span: Span) -> bool {
    expn_chain(span, 16).any(|expn| {
        matches!(
            expn.kind,
            ExpnKind::Macro(MacroKind::Attr | MacroKind::Derive, _)
        ) || matches!(
            expn.kind,
            ExpnKind::Macro(MacroKind::Bang, name) if name.as_str() != "include"
        )
    })
}

/// Whether `span` was produced by a `#[derive(...)]` macro from another crate.
pub fn from_external_derive(span: Span) -> bool {
    expn_chain(span, 16).any(|expn| {
        matches!(expn.kind, ExpnKind::Macro(MacroKind::Derive, _))
            && expn.macro_def_id.is_some_and(|did| !did.is_local())
    })
}

/// A name that a proc macro wrote with the span of another token of its input
/// (`quote_spanned!`), so the code looks written by hand: the source at the span does not
/// read as the name. Names written by a `macro_rules!` keep an expansion span and are not
/// judged here.
pub fn respanned(tcx: TyCtxt<'_>, ident: Ident) -> bool {
    !ident.span.from_expansion()
        && !ident.span.is_dummy()
        && tcx
            .sess
            .source_map()
            .span_to_snippet(ident.span)
            .is_ok_and(|text| text.strip_prefix("r#").unwrap_or(&text) != ident.as_str())
}

/// An item that a proc macro wrote with spans of its input, so that it looks written by hand:
/// its name is [`respanned`], or its `pub` is not written at its span (a wrapper function that
/// gets the span of the user's function, or of its `fn`).
pub fn respanned_item(tcx: TyCtxt<'_>, local_did: LocalDefId) -> bool {
    let (vis, ident) = match tcx.hir_node_by_def_id(local_did) {
        hir::Node::Item(item) => (Some(item.vis_span), item.kind.ident()),
        hir::Node::ImplItem(item) => match item.impl_kind {
            hir::ImplItemImplKind::Inherent { vis_span } => (Some(vis_span), Some(item.ident)),
            hir::ImplItemImplKind::Trait { .. } => (None, Some(item.ident)),
        },
        hir::Node::TraitItem(item) => (None, Some(item.ident)),
        _ => return false,
    };
    let pub_elsewhere = vis.is_some_and(|vis| {
        !vis.is_empty()
            && !vis.from_expansion()
            && tcx
                .sess
                .source_map()
                .span_to_snippet(vis.with_hi(vis.lo() + BytePos(3)))
                .is_ok_and(|text| text != "pub")
    });
    pub_elsewhere || ident.is_some_and(|ident| respanned(tcx, ident))
}

/// `async` blocks and closures: `async {}`, `async move || {}`.
pub fn is_async_closure(kind: hir::ClosureKind) -> bool {
    matches!(
        kind,
        hir::ClosureKind::Coroutine(hir::CoroutineKind::Desugared(
            hir::CoroutineDesugaring::Async,
            _,
        )) | hir::ClosureKind::CoroutineClosure(hir::CoroutineDesugaring::Async)
    )
}

/// The body expression of the first `async` block or closure inside `root`.
pub fn first_async_body<'tcx>(
    tcx: TyCtxt<'tcx>,
    root: &'tcx Expr<'tcx>,
) -> Option<&'tcx Expr<'tcx>> {
    struct AsyncBlockFinder<'tcx> {
        tcx: TyCtxt<'tcx>,
        found: Option<&'tcx Expr<'tcx>>,
    }
    impl<'tcx> Visitor<'tcx> for AsyncBlockFinder<'tcx> {
        type NestedFilter = nested_filter::OnlyBodies;

        fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
            self.tcx
        }

        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            if self.found.is_some() {
                return;
            }
            if let ExprKind::Closure(closure) = expr.kind
                && is_async_closure(closure.kind)
            {
                self.found = Some(self.tcx.hir_body(closure.body).value);
                return;
            }
            intravisit::walk_expr(self, expr);
        }
    }
    let mut finder = AsyncBlockFinder { tcx, found: None };
    finder.visit_expr(root);
    finder.found
}

/// A non-`async` function whose result is a future built from an `async` block in its body
/// (`fn f() -> impl Future`, `-> Pin<Box<dyn Future>>`, `BoxFuture`, `#[async_trait]`):
/// its body runs on the async executor just like an `async fn`.
pub fn is_async_like<'tcx>(
    tcx: TyCtxt<'tcx>,
    local_did: LocalDefId,
    body: &hir::Body<'tcx>,
) -> bool {
    returns_future(tcx, local_did) && first_async_body(tcx, body.value).is_some()
}

fn returns_future(tcx: TyCtxt<'_>, local_did: LocalDefId) -> bool {
    let Some(future_did) = tcx.lang_items().future_trait() else {
        return false;
    };
    let output = tcx
        .fn_sig(local_did)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .output();
    output.walk().any(|arg| {
        let GenericArgKind::Type(ty) = arg.kind() else {
            return false;
        };
        match ty.kind() {
            ty::Dynamic(preds, ..) => preds.principal_def_id() == Some(future_did),
            ty::Alias(_, alias) => match alias.kind {
                ty::Opaque { def_id } => {
                    tcx.explicit_item_bounds(def_id)
                        .skip_binder()
                        .iter()
                        .any(|(clause, _)| {
                            matches!(
                                clause.kind().skip_binder(),
                                ty::ClauseKind::Trait(pred) if pred.def_id() == future_did
                            )
                        })
                }
                _ => false,
            },
            _ => false,
        }
    })
}

struct LocalUses<'tcx> {
    tcx: TyCtxt<'tcx>,
    binding: HirId,
    first_only: bool,
    uses: Vec<&'tcx Expr<'tcx>>,
}

impl<'tcx> Visitor<'tcx> for LocalUses<'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.first_only && !self.uses.is_empty() {
            return;
        }
        if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
            && path.res == Res::Local(self.binding)
        {
            self.uses.push(expr);
            if self.first_only {
                return;
            }
        }
        intravisit::walk_expr(self, expr);
    }
}

/// All expressions reading `binding` in the enclosing root body (nested closures/`async` blocks included).
pub fn local_uses_in_body(tcx: TyCtxt<'_>, binding: HirId) -> Vec<&Expr<'_>> {
    let owner = tcx.hir_enclosing_body_owner(binding);
    let Some(root) = tcx.typeck_root_def_id(owner.to_def_id()).as_local() else {
        return Vec::new();
    };
    let mut finder = LocalUses {
        tcx,
        binding,
        first_only: false,
        uses: Vec::new(),
    };
    finder.visit_body(tcx.hir_body_owned_by(root));
    finder.uses
}

/// All expressions reading `binding` within `expr` (nested closures/`async` blocks included).
pub fn local_uses_in_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    binding: HirId,
    expr: &'tcx Expr<'tcx>,
) -> Vec<&'tcx Expr<'tcx>> {
    let mut finder = LocalUses {
        tcx,
        binding,
        first_only: false,
        uses: Vec::new(),
    };
    finder.visit_expr(expr);
    finder.uses
}

/// The bodies of the functions that a macro did not write, nested functions included.
pub fn written_functions(tcx: TyCtxt<'_>) -> impl Iterator<Item = (LocalDefId, &hir::Body<'_>)> {
    tcx.hir_body_owners()
        .filter(move |&owner| {
            !tcx.is_typeck_child(owner.to_def_id())
                && matches!(tcx.def_kind(owner), DefKind::Fn | DefKind::AssocFn)
                && tcx.has_typeck_results(owner)
        })
        .map(move |owner| (owner, tcx.hir_body_owned_by(owner)))
        .filter(|(_, body)| !body.value.span.from_expansion())
}

/// Whether the function is declared to return `!`.
pub fn never_returns(tcx: TyCtxt<'_>, function: DefId) -> bool {
    tcx.fn_sig(function)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .output()
        .is_never()
}

/// Whether `binding` is read in any of `stmts` or `tail` (nested closures/`async` blocks included).
pub fn has_local_use_in_tail<'tcx>(
    tcx: TyCtxt<'tcx>,
    binding: HirId,
    stmts: &'tcx [Stmt<'tcx>],
    tail: Option<&'tcx Expr<'tcx>>,
) -> bool {
    let mut finder = LocalUses {
        tcx,
        binding,
        first_only: true,
        uses: Vec::new(),
    };
    for stmt in stmts {
        if !finder.uses.is_empty() {
            return true;
        }
        finder.visit_stmt(stmt);
    }
    if finder.uses.is_empty()
        && let Some(tail) = tail
    {
        finder.visit_expr(tail);
    }
    !finder.uses.is_empty()
}

/// The trait that `did` belongs to, whether `did` is the trait item itself or an impl item.
pub fn assoc_trait(tcx: TyCtxt<'_>, did: DefId) -> Option<DefId> {
    tcx.trait_of_assoc(did).or_else(|| {
        let item = tcx.trait_item_of(did)?;
        tcx.trait_of_assoc(item)
    })
}

/// Whether `ret_ty` is `Self` or `&mut Self` (rejecting `&Self`), matching `self_base` by ADT or
/// generic type parameter index.
pub fn returns_self_or_mut_self<'tcx>(self_base: Ty<'tcx>, ret_ty: Ty<'tcx>) -> bool {
    let out_base = match ret_ty.kind() {
        ty::Ref(_, inner, hir::Mutability::Mut) => inner,
        ty::Ref(..) => return false,
        _ => ret_ty,
    };
    match (self_base.kind(), out_base.kind()) {
        (ty::Adt(a, _), ty::Adt(b, _)) => a.did() == b.did(),
        (ty::Param(a), ty::Param(b)) => a.index == b.index,
        _ => false,
    }
}

/// Resolves a trait method call (or `Index` / `IndexMut` op) at `args_hir_id` to a concrete
/// workspace impl method when monomorphizable.
pub fn resolve_workspace_impl<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    typeck: &TypeckResults<'tcx>,
    def_id: DefId,
    args_hir_id: HirId,
) -> Option<DefId> {
    if typeck.hir_owner != args_hir_id.owner {
        return None;
    }
    let args = typeck.node_args_opt(args_hir_id)?;
    resolve_workspace_trait_method(tcx, keys, def_id, args)
}

/// Resolves a trait method `def_id` with explicit `args` to a concrete workspace impl method
/// when monomorphizable.
pub fn resolve_workspace_trait_method<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    def_id: DefId,
    args: GenericArgs<'tcx>,
) -> Option<DefId> {
    if !may_resolve_in_workspace(tcx, keys, def_id, args) {
        return None;
    }
    let callee = resolved_impl(tcx, def_id, args)?;
    keys.is_workspace_def(callee).then_some(callee)
}

/// By Rust's orphan rule, an impl of `trait_did` for `args` can live in a workspace crate
/// only if either the trait or some type/alias/fn/closure/trait-object in `args` is a
/// workspace definition. Skipping `Instance::try_resolve` otherwise avoids expensive trait
/// selection on std/dependency calls.
fn may_resolve_in_workspace<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    def_id: DefId,
    args: GenericArgs<'tcx>,
) -> bool {
    let Some(trait_did) = tcx.trait_of_assoc(def_id) else {
        return false;
    };
    if keys.is_workspace_def(trait_did) {
        return true;
    }
    args.iter().any(|arg| {
        arg.walk().any(|part| {
            let Some(ty) = part.as_type() else {
                return false;
            };
            match ty.kind() {
                ty::Adt(adt, _) => keys.is_workspace_def(adt.did()),
                ty::Dynamic(preds, ..) => preds
                    .iter()
                    .any(|pred| keys.is_workspace_def(pred.def_id())),
                ty::Alias(_, alias) => {
                    let did = match alias.kind {
                        ty::AliasTyKind::Projection { def_id }
                        | ty::AliasTyKind::Inherent { def_id }
                        | ty::AliasTyKind::Opaque { def_id }
                        | ty::AliasTyKind::Free { def_id } => def_id,
                    };
                    keys.is_workspace_def(did)
                }
                ty::FnDef(did, _)
                | ty::Closure(did, _)
                | ty::Coroutine(did, _)
                | ty::CoroutineClosure(did, _)
                | ty::Foreign(did) => keys.is_workspace_def(did),
                _ => false,
            }
        })
    })
}

fn resolved_impl<'tcx>(tcx: TyCtxt<'tcx>, def_id: DefId, args: GenericArgs<'tcx>) -> Option<DefId> {
    if tcx.trait_of_assoc(def_id).is_none() || !matches!(tcx.def_kind(def_id), DefKind::AssocFn) {
        return None;
    }
    if args.has_param() || args.has_infer() || args.references_error() {
        return None;
    }
    let typing_env = ty::TypingEnv::fully_monomorphized();
    let instance = Instance::try_resolve(tcx, typing_env, def_id, args).ok()??;
    let resolved = instance.def_id();
    (resolved != def_id).then_some(resolved)
}
