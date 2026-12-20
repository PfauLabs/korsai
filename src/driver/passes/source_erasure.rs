//! `error-source-erasure`: walks production function bodies (closures included) and records
//! error conversions (`map_err`, `Err` arms, `if let Err`) that stringify the source error
//! instead of preserving its `source()` chain when the target error type can keep it.

use rustc_attr_ir::LangItem;
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Arm, BodyId, Expr, ExprKind, HirId, MatchSource, Node, PatKind};
use rustc_infer::infer::TyCtxtInferExt;
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{self, CallerBoundsIterator, Ty, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};
use rustc_trait_selection::infer::InferCtxtExt;

use korsai::models::schema::ActiveModels;
use korsai::wire::RawSourceErasure;

use crate::errors;
use crate::files::{FilePathCache, span_end, split_comments};
use crate::keys::KeyBuilder;
use crate::{hir_util, paths, types};

/// Collects `error-source-erasure` facts for the crate being compiled.
pub fn collect<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    models: &ActiveModels,
    paths: &FilePathCache,
) -> Vec<RawSourceErasure> {
    let mut found = Vec::new();
    for owner in tcx.hir_body_owners() {
        if tcx.is_typeck_child(owner.to_def_id())
            || !matches!(tcx.def_kind(owner), DefKind::Fn | DefKind::AssocFn)
            || !tcx.has_typeck_results(owner)
        {
            continue;
        }
        let body = tcx.hir_body_owned_by(owner);
        if body.value.span.from_expansion() {
            continue;
        }
        let mut finder = Finder {
            tcx,
            keys,
            models,
            paths,
            typeck: tcx.typeck(owner),
            out: &mut found,
        };
        finder.visit_body(body);
    }
    found
}

struct Finder<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    models: &'a ActiveModels,
    paths: &'a FilePathCache,
    typeck: &'tcx TypeckResults<'tcx>,
    out: &'a mut Vec<RawSourceErasure>,
}

impl<'tcx> Visitor<'tcx> for Finder<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_nested_body(&mut self, id: BodyId) {
        hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if !expr.span.from_expansion() {
            self.check_expr(expr);
        }
        intravisit::walk_expr(self, expr);
    }
}

/// One place where an error may be rebuilt from its text: a `map_err` closure or an `Err`
/// branch.
struct Conversion<'tcx> {
    /// Where it is reported.
    site: Span,
    /// The expression the error comes from.
    call: &'tcx Expr<'tcx>,
    source: Ty<'tcx>,
    /// The error type built (`map_err`'s); `None` for a branch, where it is the `Err(..)`
    /// built from the text.
    target: Option<Ty<'tcx>>,
    /// The error's binding and the code that sees it.
    binding: HirId,
    scope: &'tcx Expr<'tcx>,
    /// The source searched for comments and `{e:#}`.
    text: Span,
    shape: &'static str,
}

enum Use {
    /// The error is turned into text (`to_string()`, `format!`, `anyhow!("{e}")`, `Error::msg`)
    /// by the expression given.
    Text(String, HirId),
    /// Data is read off the error (`e.kind()`).
    Inspects,
    /// The error itself is passed on: its chain may survive.
    Keeps,
}

impl<'tcx> Finder<'_, 'tcx> {
    fn check_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::Match(scrutinee, arms, MatchSource::Normal) => {
                self.check_err_arms(expr, scrutinee, arms);
            }
            ExprKind::If(cond, then, _) => {
                if let ExprKind::Let(let_expr) = cond.kind {
                    self.check_if_let_err(expr, let_expr, then);
                }
            }
            ExprKind::MethodCall(seg, receiver, args, _) if seg.ident.as_str() == "map_err" => {
                self.check_map_err(expr, receiver, args);
            }
            _ => {}
        }
    }

    /// `.map_err(|e| X(e.to_string()))`, `.map_err(|e| anyhow!("{e}"))`, ...: the closure
    /// only turns the error into text, and the target error type could have kept it.
    fn check_map_err(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        receiver: &'tcx Expr<'tcx>,
        args: &'tcx [Expr<'tcx>],
    ) {
        if !errors::is_result_method(self.tcx, self.typeck, expr) {
            return;
        }
        let [closure_expr] = args else {
            return;
        };
        let ExprKind::Closure(closure) = closure_expr.kind else {
            return;
        };
        let (Some(source), Some(target)) = (
            errors::result_err_ty(self.tcx, self.typeck.expr_ty_adjusted(receiver)),
            errors::result_err_ty(self.tcx, self.typeck.expr_ty(expr)),
        ) else {
            return;
        };
        let body = self.tcx.hir_body(closure.body);
        // `map_err(|_| ...)` replaces an error intentionally without formatting it.
        let [param] = body.params else {
            return;
        };
        let PatKind::Binding(_, binding, _, None) = param.pat.kind else {
            return;
        };
        let conversion = Conversion {
            site: expr.span,
            call: receiver,
            source,
            target: Some(target),
            binding,
            scope: body.value,
            text: closure_expr.span,
            shape: "`map_err`",
        };
        self.judge_erasure(&conversion);
    }

    /// `Err(e) => Err(anyhow!("read: {e}"))`, `Err(e) => return Err(X(e.to_string()))`,
    /// `Err(e) => bail!("{e}")`: an `Err` arm that rebuilds the error from its text.
    fn check_err_arms(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        scrutinee: &'tcx Expr<'tcx>,
        arms: &'tcx [Arm<'tcx>],
    ) {
        let Some(source) = errors::result_err_ty(self.tcx, self.typeck.expr_ty_adjusted(scrutinee))
        else {
            return;
        };
        for arm in arms {
            if arm.guard.is_some() || arm.span.from_expansion() || expr.span.from_expansion() {
                continue;
            }
            let Some(binding) = err_binding(self.tcx, self.typeck, arm.pat) else {
                continue;
            };
            let conversion = Conversion {
                site: arm.span,
                call: scrutinee,
                source,
                target: None,
                binding,
                scope: arm.body,
                text: arm.body.span.source_callsite(),
                shape: "the `Err` arm",
            };
            self.judge_erasure(&conversion);
        }
    }

    /// `if let Err(e) = r { return Err(anyhow!("{e}")) }`.
    fn check_if_let_err(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        let_expr: &'tcx rustc_hir::LetExpr<'tcx>,
        then: &'tcx Expr<'tcx>,
    ) {
        let Some(source) =
            errors::result_err_ty(self.tcx, self.typeck.expr_ty_adjusted(let_expr.init))
        else {
            return;
        };
        let Some(binding) = err_binding(self.tcx, self.typeck, let_expr.pat) else {
            return;
        };
        let conversion = Conversion {
            site: expr.span,
            call: let_expr.init,
            source,
            target: None,
            binding,
            scope: then,
            text: then.span.source_callsite(),
            shape: "the `if let Err` branch",
        };
        self.judge_erasure(&conversion);
    }

    /// Reports a conversion whose only uses of the error turn it into text that becomes an
    /// error type able to keep the error itself.
    fn judge_erasure(&mut self, conversion: &Conversion<'tcx>) {
        let tcx = self.tcx;
        let owner = self.typeck.hir_owner.def_id;
        let source = conversion.source;
        // An error type without values never reaches the conversion.
        if !errors::carries_chain(tcx, owner, source, self.models)
            || errors::is_uninhabited(tcx, source)
            || !self.can_be_kept(owner, source)
        {
            return;
        }
        let uses = hir_util::local_uses_in_expr(tcx, conversion.binding, conversion.scope);
        let root = conversion.scope.hir_id;
        let mut text_use = None;
        for use_expr in uses {
            let use_id = use_expr.hir_id;
            // `warn!("{e}")` beside the conversion only reports it.
            if self.in_logging_macro(use_id, root) {
                continue;
            }
            match self.classify_use(use_id, root) {
                Use::Text(how, at) => {
                    // An `Err` arm must hand the text to an `Err(..)` it builds.
                    let target = conversion.target.or_else(|| self.err_built_from(at, root));
                    if let Some(target) = target {
                        text_use.get_or_insert((how, at, target));
                    }
                }
                Use::Inspects => {}
                Use::Keeps => return,
            }
        }
        let Some((via, at, target)) = text_use else {
            return;
        };
        let sink = self.text_sink(at, root);
        // `redact(&e.to_string())`: the text is worked on before it becomes the error.
        if sink.is_some_and(|sink| errors::is_string_type(tcx, self.typeck.expr_ty(sink))) {
            return;
        }
        let Some(holds) = self
            .holds_source(owner, target, conversion, at, sink, &via)
            .or_else(|| sink.and_then(|sink| self.sibling_taking_error(sink)))
        else {
            return;
        };
        // `format!("{e:#}")` of an `anyhow::Error` / `eyre::Report` renders its whole chain
        // into the text on purpose.
        let renders_chain = matches!(source.kind(), ty::Adt(adt, _) if is_anyhow_like(tcx, adt.did(), self.models))
            && tcx
                .sess
                .source_map()
                .span_to_snippet(conversion.text)
                .is_ok_and(|snippet| snippet.contains(":#}") || snippet.contains(":#?}"));
        if renders_chain
            || errors::explained_by_comment(tcx, conversion.site)
            || self.has_intent_comment(conversion.text)
        {
            return;
        }
        let (Some(file), line, column) = self.paths.span_location(tcx, conversion.site) else {
            return;
        };
        let owner = owner.to_def_id();
        self.out.push(RawSourceErasure {
            file,
            line,
            column,
            end: span_end(tcx, conversion.site),
            module: self.keys.module_path(owner),
            holder: self.keys.holder(owner),
            error: types::path_text(tcx, source),
            call: errors::called(tcx, self.typeck, conversion.call),
            target: types::path_text(tcx, target),
            via,
            holds,
            shape: conversion.shape.to_owned(),
        });
    }

    fn has_intent_comment(&self, span: Span) -> bool {
        self.tcx
            .sess
            .source_map()
            .span_to_snippet(span)
            .is_ok_and(|text| errors::states_intent(&split_comments(&text).comments))
    }

    /// Whether the use sits in the arguments of a logging macro, below `root`.
    fn in_logging_macro(&self, use_id: HirId, root: HirId) -> bool {
        for (parent, node) in self.tcx.hir_parent_iter(use_id) {
            let Node::Expr(expr) = node else {
                return false;
            };
            if errors::logging_macro(self.tcx, expr.span, errors::LogFilter::Any, self.models)
                .is_some()
            {
                return true;
            }
            if parent == root {
                return false;
            }
        }
        false
    }

    /// The error type of the `Err(..)` built around the text made at `at`, below `root`
    /// (by source position: macros such as `anyhow!` pass the text through locals).
    fn err_built_from(&self, at: HirId, root: HirId) -> Option<Ty<'tcx>> {
        let text = self.tcx.hir_span(at).source_callsite();
        for (id, node) in self.tcx.hir_parent_iter(at) {
            if let Node::Expr(expr) = node
                && let ExprKind::Call(_, [arg]) = expr.kind
                && arg.span.source_callsite().contains(text)
                && hir_util::is_lang_ctor(self.tcx, self.typeck, expr, LangItem::ResultErr)
            {
                return Some(self.typeck.expr_ty(arg));
            }
            if id == root {
                return None;
            }
        }
        None
    }

    /// The call the text made at `at` is first handed to (`X::custom_str(&text)`,
    /// `redact(&text)`), past the formatting macro's own code, borrows and method calls on
    /// the text itself.
    fn text_sink(&self, at: HirId, root: HirId) -> Option<&'tcx Expr<'tcx>> {
        let mut text = self.tcx.hir_span(at).source_callsite();
        for (id, node) in self.tcx.hir_parent_iter(at) {
            let span = self.tcx.hir_span(id);
            if !span.from_expansion() {
                let Node::Expr(expr) = node else {
                    return None;
                };
                let holds = |part: &Expr<'_>| part.span.source_callsite().contains(text);
                match expr.kind {
                    ExprKind::AddrOf(..) | ExprKind::DropTemps(_) => {}
                    ExprKind::MethodCall(_, receiver, ..) if holds(receiver) => {}
                    ExprKind::MethodCall(_, _, args, _) if args.iter().any(holds) => {
                        return Some(expr);
                    }
                    ExprKind::Call(callee, args) if args.iter().any(holds) => {
                        return paths::fn_def(self.typeck, callee).map(|_| expr);
                    }
                    _ => return None,
                }
                text = span;
            }
            if id == root {
                return None;
            }
        }
        None
    }

    /// `TransportErrorKind::custom_str(&text)` where the same type's
    /// `custom(err: impl Error + Send + Sync)` builds the same error from the error itself:
    /// an associated function without `self` whose one parameter is bounded by
    /// `std::error::Error` or `Into<Box<dyn Error ..>>`, returning the same type.
    fn sibling_taking_error(&self, sink: &'tcx Expr<'tcx>) -> Option<String> {
        let tcx = self.tcx;
        let did = hir_util::call_def_id(self.typeck, sink)?;
        let self_adt = hir_util::inherent_impl_adt(tcx, did)?;
        let output_adt = |fn_did: DefId| match tcx
            .fn_sig(fn_did)
            .instantiate_identity()
            .skip_normalization()
            .skip_binder()
            .output()
            .kind()
        {
            ty::Adt(adt, _) => Some(adt.did()),
            _ => None,
        };
        let made = output_adt(did)?;
        let error = errors::error_trait(tcx)?;
        let into = tcx.get_diagnostic_item(sym::Into);
        for &other_impl in tcx.inherent_impls(self_adt) {
            for item in tcx.associated_items(other_impl).in_definition_order() {
                if !item.is_fn()
                    || item.is_method()
                    || item.def_id == did
                    || output_adt(item.def_id) != Some(made)
                {
                    continue;
                }
                let sig = tcx
                    .fn_sig(item.def_id)
                    .instantiate_identity()
                    .skip_normalization()
                    .skip_binder();
                let [input] = sig.inputs() else {
                    continue;
                };
                if matches!(input.kind(), ty::Param(_))
                    && self.param_takes_error(item.def_id, *input, error, into)
                {
                    return Some(format!(
                        "`{}` builds it from the error itself",
                        with_no_trimmed_paths!(tcx.def_path_str(item.def_id))
                    ));
                }
            }
        }
        None
    }

    fn param_takes_error(
        &self,
        fn_did: DefId,
        input: Ty<'tcx>,
        error: DefId,
        into: Option<DefId>,
    ) -> bool {
        self.tcx
            .param_env(fn_did)
            .caller_bounds()
            .trait_clauses(self.tcx)
            .with_self_ty(input)
            .iter()
            .any(|clause| {
                let clause = clause.skip_binder();
                let tr = clause.def_id();
                tr == error
                    || (Some(tr) == into
                        && clause
                            .trait_ref
                            .args
                            .types()
                            .nth(1)
                            .is_some_and(|boxed| self.field_holds_error(boxed)))
            })
    }

    /// How one use of the error binding treats the error.
    fn classify_use(&self, use_id: HirId, root: HirId) -> Use {
        let tcx = self.tcx;
        let mut child = use_id;
        for (parent, node) in tcx.hir_parent_iter(use_id) {
            if child == root {
                return Use::Keeps;
            }
            let Node::Expr(expr) = node else {
                return Use::Keeps;
            };
            if let Some(how) = formatting_macro(tcx, expr.span) {
                return Use::Text(how, expr.hir_id);
            }
            match expr.kind {
                ExprKind::AddrOf(..) | ExprKind::DropTemps(_) => {}
                ExprKind::MethodCall(_, receiver, ..) if receiver.hir_id == child => {
                    let Some(did) = self.typeck.type_dependent_def_id(expr.hir_id) else {
                        return Use::Keeps;
                    };
                    if is_to_string(tcx, did) {
                        return Use::Text("`to_string()`".to_owned(), expr.hir_id);
                    }
                    // `e.into()` keeps the error; `e.into_inner()`, `e.root_cause()` give
                    // back an error, followed further; `e.kind()`, `e.status()` read data off
                    // it.
                    if matches!(tcx.item_name(did).as_str(), "into" | "from") {
                        return Use::Keeps;
                    }
                    if !errors::carries_chain(
                        tcx,
                        self.typeck.hir_owner.def_id,
                        self.typeck.expr_ty(expr),
                        self.models,
                    ) {
                        return Use::Inspects;
                    }
                }
                ExprKind::Call(callee, call_args)
                    if call_args.iter().any(|arg| arg.hir_id == child) =>
                {
                    return match paths::fn_def(self.typeck, callee) {
                        Some(did) if is_error_msg(tcx, did, self.models) => Use::Text(
                            format!("`{}`", with_no_trimmed_paths!(tcx.def_path_str(did))),
                            expr.hir_id,
                        ),
                        _ => Use::Keeps,
                    };
                }
                _ => return Use::Keeps,
            }
            child = parent;
        }
        Use::Keeps
    }

    /// Whether a chain-keeping container could take the error: `anyhow::Error`,
    /// `Box<dyn Error + Send + Sync>` and `io::Error::other` need it `Send + Sync + 'static`.
    /// A borrowed error (`ParseError<'a>`) or one holding an `Rc` can only be kept as text.
    fn can_be_kept(&self, owner: LocalDefId, ty: Ty<'tcx>) -> bool {
        let tcx = self.tcx;
        let borrows = ty.walk().any(|arg| match arg.kind() {
            ty::GenericArgKind::Type(part) => match part.kind() {
                ty::Ref(..) => true,
                ty::Adt(adt, _) => tcx.generics_of(adt.did()).own_counts().lifetimes > 0,
                _ => false,
            },
            ty::GenericArgKind::Lifetime(_) | ty::GenericArgKind::Const(_) => false,
        });
        if borrows {
            return false;
        }
        let infcx = tcx.infer_ctxt().build(ty::TypingMode::non_body_analysis());
        let param_env = tcx.param_env(owner);
        [
            tcx.get_diagnostic_item(sym::Send),
            tcx.lang_items().sync_trait(),
        ]
        .into_iter()
        .all(|tr| {
            tr.is_some_and(|tr| {
                infcx
                    .type_implements_trait(tr, [ty], param_env)
                    .must_apply_modulo_regions()
            })
        })
    }

    /// Evidence that the target error type could have held the error as its source, or
    /// `None`: text-only targets (`String`, foreign error types built from a message such
    /// as `serde::de::Error::custom`, `PyErr`, `JsValue`) are a boundary where only text
    /// survives.
    fn holds_source(
        &self,
        owner: LocalDefId,
        target: Ty<'tcx>,
        conversion: &Conversion<'tcx>,
        at: HirId,
        sink: Option<&'tcx Expr<'tcx>>,
        via: &str,
    ) -> Option<String> {
        let tcx = self.tcx;
        let source = conversion.source;
        let ty::Adt(adt, args) = target.kind() else {
            return None;
        };
        if adt.is_box() {
            let inner = args.type_at(0);
            return matches!(inner.kind(), ty::Dynamic(..)).then(|| {
                format!(
                    "`{}` can hold the error itself",
                    types::path_text(tcx, target)
                )
            });
        }
        if is_anyhow_like(tcx, adt.did(), self.models) {
            let name = with_no_trimmed_paths!(tcx.def_path_str(adt.did()));
            return Some(format!(
                "`{name}` keeps the cause chain with `.context(..)` / `.with_context(..)`"
            ));
        }
        if is_io_error(tcx, adt.did()) {
            if self.io_error_preserves_context_or_kind(at, sink, via) {
                return None;
            }
            let name = with_no_trimmed_paths!(tcx.def_path_str(adt.did()));
            return Some(format!(
                "`{name}` can wrap the error as its source (`std::io::Error::other(e)`)"
            ));
        }
        if !self.keys.is_workspace_def(adt.did()) {
            return None;
        }
        let format_held = |variant: &ty::VariantDef, field: &ty::FieldDef, field_ty: Ty<'tcx>| {
            let name = with_no_trimmed_paths!(tcx.def_path_str(adt.did()));
            let owner = if adt.is_enum() {
                format!("{name}::{}", variant.name)
            } else {
                name.clone()
            };
            let held = if field
                .name
                .as_str()
                .starts_with(|c: char| c.is_ascii_digit())
            {
                String::new()
            } else {
                format!(" in `{}`", field.name)
            };
            format!(
                "`{owner}` holds a `{}`{held}, so `{name}` can carry a source",
                types::path_text(tcx, field_ty)
            )
        };
        if !adt.is_enum() {
            for variant in adt.variants() {
                for field in &variant.fields {
                    let field_ty = field.ty(tcx, args).skip_normalization();
                    if self.field_holds_error(field_ty)
                        && (self.is_direct_error_match(field_ty, source)
                            || self.is_dyn_error_wrapper(field_ty)
                            || self.field_accepts(owner, field_ty, source))
                    {
                        return Some(format_held(variant, field, field_ty));
                    }
                }
            }
            return None;
        }
        // Check the actually constructed variant first when known: on the same variant, any
        // error field that accepts the source (including `Option<anyhow::Error>`) is evidence.
        let constructed = self.constructed_variant(at, conversion.scope.hir_id, adt.did());
        if let Some(ctor_did) = constructed
            && let Some(variant) = adt.variants().iter().find(|v| v.def_id == ctor_did)
        {
            for field in &variant.fields {
                let field_ty = field.ty(tcx, args).skip_normalization();
                if self.field_holds_error(field_ty)
                    && (self.is_direct_error_match(field_ty, source)
                        || self.is_dyn_error_wrapper(field_ty)
                        || self.field_accepts(owner, field_ty, source))
                {
                    return Some(format_held(variant, field, field_ty));
                }
            }
        }
        // For sibling enum variants, require a direct match for the source type or a catch-all
        // dynamic error wrapper (`Box<dyn Error>` / `Arc<dyn Error>`), avoiding accidental
        // transitive `Into` matches onto unrelated domain variants.
        for variant in adt.variants() {
            for field in &variant.fields {
                let field_ty = field.ty(tcx, args).skip_normalization();
                if self.field_holds_error(field_ty)
                    && (self.is_direct_error_match(field_ty, source)
                        || self.is_dyn_error_wrapper(field_ty))
                {
                    return Some(format_held(variant, field, field_ty));
                }
            }
        }
        None
    }

    /// `std::io::Error` has no `.context(...)` method, so `format!` adding context text around the
    /// error or `io::Error::new(e.kind(), ...)` preserving a specific `ErrorKind` is intentional;
    /// bare `io::Error::other(e.to_string())` and `io::Error::new(ErrorKind::Other, e.to_string())`
    /// remain flagged.
    fn io_error_preserves_context_or_kind(
        &self,
        at: HirId,
        sink: Option<&'tcx Expr<'tcx>>,
        via: &str,
    ) -> bool {
        if via == "`format!`"
            && self
                .tcx
                .sess
                .source_map()
                .span_to_snippet(self.tcx.hir_span(at).source_callsite())
                .is_ok_and(|snippet| format_adds_context(&snippet))
        {
            return true;
        }
        if let Some(sink) = sink
            && let ExprKind::Call(callee, [kind_arg, _]) = sink.kind
            && let Some(did) = paths::fn_def(self.typeck, callee)
            && self.tcx.item_name(did).as_str() == "new"
            && hir_util::inherent_impl_adt(self.tcx, did)
                .is_some_and(|adt| is_io_error(self.tcx, adt))
            && !is_io_error_kind_other(self.tcx, self.typeck, kind_arg)
        {
            return true;
        }
        false
    }

    /// The enum variant of `target_adt` directly constructed around the text at `at`, if any.
    fn constructed_variant(&self, at: HirId, root: HirId, target_adt: DefId) -> Option<DefId> {
        let text = self.tcx.hir_span(at).source_callsite();
        for (id, node) in self.tcx.hir_parent_iter(at) {
            if let Node::Expr(expr) = node {
                let res = match expr.kind {
                    ExprKind::Call(callee, args)
                        if args
                            .iter()
                            .any(|arg| arg.span.source_callsite().contains(text)) =>
                    {
                        match callee.kind {
                            ExprKind::Path(ref qpath)
                                if self.typeck.hir_owner == callee.hir_id.owner =>
                            {
                                Some(self.typeck.qpath_res(qpath, callee.hir_id))
                            }
                            _ => None,
                        }
                    }
                    ExprKind::Struct(qpath, fields, _)
                        if fields
                            .iter()
                            .any(|f| f.expr.span.source_callsite().contains(text))
                            && self.typeck.hir_owner == expr.hir_id.owner =>
                    {
                        Some(self.typeck.qpath_res(qpath, expr.hir_id))
                    }
                    _ => None,
                };
                if let Some(variant_did) = res.and_then(|res| hir_util::ctor_variant(self.tcx, res))
                    && self.tcx.opt_parent(variant_did) == Some(target_adt)
                {
                    return Some(variant_did);
                }
            }
            if id == root {
                return None;
            }
        }
        None
    }

    /// The field directly holds the source error type (possibly inside `Option`/`Box`/`Arc`/`Rc`).
    fn is_direct_error_match(&self, field_ty: Ty<'tcx>, source: Ty<'tcx>) -> bool {
        let field_inner = peel_error_container(self.tcx, field_ty);
        let source_inner = peel_error_container(self.tcx, source);
        self.tcx.erase_and_anonymize_regions(field_inner)
            == self.tcx.erase_and_anonymize_regions(source_inner)
    }

    /// A catch-all dynamic error field: `Box<dyn Error + ...>` or `Arc<dyn Error + ...>`
    /// (optionally wrapped in `Option`).
    fn is_dyn_error_wrapper(&self, mut ty: Ty<'tcx>) -> bool {
        let tcx = self.tcx;
        if let ty::Adt(adt, args) = ty.kind()
            && tcx.is_diagnostic_item(sym::Option, adt.did())
        {
            ty = args.type_at(0);
        }
        let ty::Adt(adt, args) = ty.kind() else {
            return false;
        };
        if !(adt.is_box() || tcx.is_diagnostic_item(sym::Arc, adt.did())) {
            return false;
        }
        matches!(
            args.type_at(0).kind(),
            ty::Dynamic(preds, ..)
                if preds
                    .principal_def_id()
                    .and_then(|did| tcx.get_diagnostic_name(did))
                    .is_some_and(|name| name.as_str() == "Error")
        )
    }

    /// The field could keep the erased error itself: the error converts into the type the field
    /// holds (`Box<dyn Error>`, its own type, a type it has a `From` for). A variant that holds
    /// an unrelated error type is no evidence for the variant that receives the text.
    fn field_accepts(&self, owner: LocalDefId, field_ty: Ty<'tcx>, source: Ty<'tcx>) -> bool {
        let tcx = self.tcx;
        let held = match field_ty.kind() {
            ty::Adt(adt, args)
                if tcx.is_diagnostic_item(sym::Option, adt.did())
                    || tcx.is_diagnostic_item(sym::Arc, adt.did())
                    || tcx.is_diagnostic_item(sym::Rc, adt.did()) =>
            {
                args.type_at(0)
            }
            _ => field_ty,
        };
        let Some(into) = tcx.get_diagnostic_item(sym::Into) else {
            return false;
        };
        let infcx = tcx.infer_ctxt().build(ty::TypingMode::non_body_analysis());
        infcx
            .type_implements_trait(into, [source, held], tcx.param_env(owner))
            .must_apply_modulo_regions()
    }

    fn field_holds_error(&self, ty: Ty<'tcx>) -> bool {
        let tcx = self.tcx;
        match ty.kind() {
            ty::Dynamic(preds, ..) => preds
                .principal_def_id()
                .and_then(|did| tcx.get_diagnostic_name(did))
                .is_some_and(|name| name.as_str() == "Error"),
            ty::Adt(adt, args)
                if adt.is_box()
                    || tcx.is_diagnostic_item(sym::Option, adt.did())
                    || tcx.is_diagnostic_item(sym::Arc, adt.did())
                    || tcx.is_diagnostic_item(sym::Rc, adt.did()) =>
            {
                self.field_holds_error(args.type_at(0))
            }
            ty::Adt(..) => errors::is_chain_type(tcx, ty, self.models),
            _ => false,
        }
    }
}

/// `Err(e)` of `Result`: the binding of the error.
fn err_binding<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    pat: &rustc_hir::Pat<'_>,
) -> Option<HirId> {
    let PatKind::TupleStruct(_, [only], _) = pat.kind else {
        return None;
    };
    let PatKind::Binding(_, binding, _, None) = only.kind else {
        return None;
    };
    hir_util::is_variant_pat(tcx, typeck, pat, LangItem::ResultErr).then_some(binding)
}

/// When `span` is code a `format_args!` expansion generated (an argument being formatted),
/// the macro the user wrote: `format!`, `anyhow!`, `eyre!`, `format_args!`, ...
fn formatting_macro(tcx: TyCtxt<'_>, span: Span) -> Option<String> {
    let mut formats = false;
    let mut outer = None;
    for expn in hir_util::expn_chain(span, 16) {
        if let Some(did) = expn.macro_def_id {
            formats |= paths::is_std_crate(tcx, did.krate)
                && matches!(
                    tcx.item_name(did).as_str(),
                    "format_args" | "format_args_nl" | "const_format_args"
                );
            outer = Some(did);
        }
    }
    let outer = outer.filter(|_| formats)?;
    let krate = tcx.crate_name(outer.krate);
    let name = tcx.item_name(outer);
    Some(if paths::is_std_crate(tcx, outer.krate) {
        format!("`{name}!`")
    } else {
        format!("`{krate}::{name}!`")
    })
}

/// `ToString::to_string`, the method or its trait's.
fn is_to_string(tcx: TyCtxt<'_>, did: DefId) -> bool {
    tcx.get_diagnostic_name(did)
        .is_some_and(|name| name.as_str() == "to_string_method")
        || tcx
            .trait_of_assoc(did)
            .and_then(|tr| tcx.get_diagnostic_name(tr))
            .is_some_and(|name| name.as_str() == "ToString")
}

/// `anyhow::Error::msg` / `eyre::Report::msg`: builds an error from a message only.
fn is_error_msg(tcx: TyCtxt<'_>, did: DefId, models: &ActiveModels) -> bool {
    tcx.item_name(did).as_str() == "msg"
        && hir_util::inherent_impl_adt(tcx, did).is_some_and(|adt| is_anyhow_like(tcx, adt, models))
}

fn is_anyhow_like(tcx: TyCtxt<'_>, did: DefId, models: &ActiveModels) -> bool {
    paths::lookup_set(tcx, did, &models.silent_error.error_containers).is_some()
}

fn is_io_error(tcx: TyCtxt<'_>, did: DefId) -> bool {
    paths::is_std_crate(tcx, did.krate)
        && tcx.item_name(did).as_str() == "Error"
        && errors::in_module(tcx, did, "io")
}

fn is_io_error_kind_other(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    let ExprKind::Path(ref qpath) = expr.kind else {
        return false;
    };
    if typeck.hir_owner != expr.hir_id.owner {
        return false;
    }
    let Some(variant_did) = hir_util::ctor_variant(tcx, typeck.qpath_res(qpath, expr.hir_id))
    else {
        return false;
    };
    paths::is_std_crate(tcx, variant_did.krate)
        && tcx.item_name(variant_did).as_str() == "Other"
        && tcx.opt_parent(variant_did).is_some_and(|parent| {
            tcx.item_name(parent).as_str() == "ErrorKind" && errors::in_module(tcx, parent, "io")
        })
}

fn peel_error_container<'tcx>(tcx: TyCtxt<'tcx>, mut ty: Ty<'tcx>) -> Ty<'tcx> {
    loop {
        match ty.kind() {
            ty::Adt(adt, args)
                if adt.is_box()
                    || tcx.is_diagnostic_item(sym::Option, adt.did())
                    || tcx.is_diagnostic_item(sym::Arc, adt.did())
                    || tcx.is_diagnostic_item(sym::Rc, adt.did()) =>
            {
                ty = args.type_at(0);
            }
            _ => return ty,
        }
    }
}

/// Whether a `format!(...)` invocation adds context text or extra arguments around the error,
/// rather than only formatting the error alone (`format!("{e}")`, `format!("{}", e)`).
fn format_adds_context(snippet: &str) -> bool {
    let Some(open) = snippet.find(['(', '[', '{']) else {
        return false;
    };
    let rest = snippet[open + 1..].trim_start();
    let Some(fmt_str) = extract_string_literal(rest) else {
        return false;
    };
    let mut placeholders = 0usize;
    let mut chars = fmt_str.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    return true;
                }
                placeholders += 1;
                for inner in chars.by_ref() {
                    if inner == '}' {
                        break;
                    }
                }
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                }
                return true;
            }
            c if !c.is_whitespace() => return true,
            _ => {}
        }
    }
    placeholders != 1
}

fn extract_string_literal(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix('"') {
        let mut escaped = false;
        for (idx, ch) in rest.char_indices() {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return Some(&rest[..idx]);
            }
        }
        return None;
    }
    if let Some(rest) = s.strip_prefix('r') {
        let hashes = rest.bytes().take_while(|&b| b == b'#').count();
        let after_hashes = &rest[hashes..];
        let body = after_hashes.strip_prefix('"')?;
        let closing = format!("\"{}", "#".repeat(hashes));
        let end = body.find(&closing)?;
        return Some(&body[..end]);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::format_adds_context;

    #[test]
    fn format_adds_context_distinguishes_bare_and_contextual_formats() {
        assert!(format_adds_context(r#"format!("{}: {e}", path.display())"#));
        assert!(format_adds_context(r#"format!("read failed: {e}")"#));
        assert!(format_adds_context(r#"format!("{}{}", prefix, e)"#));
        assert!(!format_adds_context(r#"format!("{e}")"#));
        assert!(!format_adds_context(r#"format!("{e:?}")"#));
        assert!(!format_adds_context(r#"format!("{}", e)"#));
    }
}
