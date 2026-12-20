//! `log-and-swallow`: walks production function bodies (closures included) and records errors
//! handled only by logging and continuing or returning a success/fallback value when the
//! enclosing body returns `Result`.

use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::LocalDefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    Arm, Block, BodyId, CoroutineKind, CoroutineSource, Expr, ExprKind, HirId, LetStmt,
    MatchSource, Node, PatKind, QPath, Stmt, StmtKind,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::models::schema::ActiveModels;
use korsai::wire::RawLogSwallow;

use crate::collect::swallowed;
use crate::errors;
use crate::files::{FilePathCache, short_snippet, span_end, split_comments};
use crate::keys::KeyBuilder;
use crate::{hir_util, paths, types};

/// Collects `log-and-swallow` facts for the crate being compiled.
pub fn collect<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    models: &ActiveModels,
    paths: &FilePathCache,
) -> Vec<RawLogSwallow> {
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
    out: &'a mut Vec<RawLogSwallow>,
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

    fn visit_stmt(&mut self, stmt: &'tcx Stmt<'tcx>) {
        if !stmt.span.from_expansion()
            && let StmtKind::Let(local) = stmt.kind
        {
            self.check_let_else(local);
        }
        intravisit::walk_stmt(self, stmt);
    }
}

/// What an error branch does after logging.
#[derive(Clone, Copy)]
enum Then<'tcx> {
    /// Runs on after the `match` / `if` (the branch has type `()`).
    FallsThrough,
    /// `return expr` (`returned: true`), or `expr` as the branch's tail (`returned: false`).
    Value {
        expr: &'tcx Expr<'tcx>,
        returned: bool,
    },
    /// `continue` / `break`: skips one iteration on purpose; or falls through to a fallback
    /// after a success path that left early.
    Skips,
}

struct SwallowSite<'a, 'tcx> {
    site: &'tcx Expr<'tcx>,
    call: &'tcx Expr<'tcx>,
    err_ty: Ty<'tcx>,
    shape: &'a str,
    logger: &'a str,
}

struct Logged<'tcx> {
    inner: &'tcx Expr<'tcx>,
    err_ty: Ty<'tcx>,
    shape: &'static str,
    logger: String,
}

impl<'tcx> Finder<'_, 'tcx> {
    fn check_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::Match(scrutinee, arms, MatchSource::Normal) => {
                self.check_match(expr, scrutinee, arms);
            }
            ExprKind::If(cond, then, otherwise) => {
                if let ExprKind::Let(let_expr) = cond.kind {
                    self.check_if_let(expr, let_expr, then, otherwise);
                }
            }
            ExprKind::MethodCall(seg, receiver, args, _) => {
                let name = seg.ident.as_str();
                match name {
                    "unwrap_or_else" => {
                        if !self.check_logged_fallback(expr, receiver, args, name) {
                            self.check_fallback_closure(expr, receiver, args, name);
                        }
                    }
                    "or_else" => self.check_fallback_closure(expr, receiver, args, name),
                    "unwrap_or" | "unwrap_or_default" => {
                        self.check_logged_fallback(expr, receiver, args, name);
                    }
                    "ok" => self.check_logged_ok(expr, receiver),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn check_match(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        scrutinee: &'tcx Expr<'tcx>,
        arms: &'tcx [Arm<'tcx>],
    ) {
        let Some(err_ty) = self.notable_err_ty(scrutinee) else {
            return;
        };
        if swallowed::detect_expr(self.tcx, self.typeck, expr, self.models).is_some() {
            return;
        }
        // `Ok(v) => return v, Err(e) => warn!(..)`: the success path leaves, so falling
        // through runs the fallback written after the `match`.
        let ok_leaves = arms.iter().any(|arm| {
            !is_err_catch_all(self.tcx, self.typeck, arm.pat)
                && self.typeck.expr_ty(arm.body).is_never()
        });
        for arm in arms {
            if arm.guard.is_some()
                || !is_err_catch_all(self.tcx, self.typeck, arm.pat)
                || self.comment_above(arm.span, self.typeck.hir_owner.def_id)
            {
                continue;
            }
            if let Some((logger, after)) = self.logs_only(arm.body) {
                let swallow = SwallowSite {
                    site: expr,
                    call: scrutinee,
                    err_ty,
                    shape: "`Err` arm",
                    logger: &logger,
                };
                self.judge_swallow(&swallow, falls_back(after, ok_leaves));
            }
        }
    }

    fn check_if_let(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        let_expr: &'tcx rustc_hir::LetExpr<'tcx>,
        then: &'tcx Expr<'tcx>,
        otherwise: Option<&'tcx Expr<'tcx>>,
    ) {
        let Some(err_ty) = self.notable_err_ty(let_expr.init) else {
            return;
        };
        // `if let Err(e) = r { log }` or `if let Ok(v) = r { .. } else { log }`.
        let (branch, shape, ok_leaves) = if is_err_catch_all(self.tcx, self.typeck, let_expr.pat) {
            (then, "`if let Err` branch", false)
        } else if hir_util::is_variant_pat(self.tcx, self.typeck, let_expr.pat, LangItem::ResultOk)
            && let Some(otherwise) = otherwise
        {
            (
                otherwise,
                "`else` branch of `if let Ok`",
                self.typeck.expr_ty(then).is_never(),
            )
        } else {
            return;
        };
        if let Some((logger, after)) = self.logs_only(branch) {
            let swallow = SwallowSite {
                site: expr,
                call: let_expr.init,
                err_ty,
                shape,
                logger: &logger,
            };
            self.judge_swallow(&swallow, falls_back(after, ok_leaves));
        }
    }

    fn check_let_else(&mut self, local: &'tcx LetStmt<'tcx>) {
        let Some(init) = local.init else {
            return;
        };
        // `let _ = r.inspect_err(|e| warn!(..));`
        if local.els.is_none() && matches!(local.pat.kind, PatKind::Wild) {
            self.check_logged_discard(init, init);
            return;
        }
        let Some(els) = local.els else {
            return;
        };
        if !hir_util::is_variant_pat(self.tcx, self.typeck, local.pat, LangItem::ResultOk) {
            return;
        }
        let Some(err_ty) = self.notable_err_ty(init) else {
            return;
        };
        // `let .. else` must diverge, so only a `return` of a success value can swallow.
        if let Some((logger, after @ Then::Value { returned: true, .. })) =
            self.logs_only_block(els, els.span)
        {
            let swallow = SwallowSite {
                site: init,
                call: init,
                err_ty,
                shape: "`else` block of `let Ok(..) = .. else`",
                logger: &logger,
            };
            self.judge_swallow(&swallow, after);
        }
    }

    /// `r.unwrap_or_else(|e| { log; default })`, `r.or_else(|e| { log; Ok(default) })`.
    fn check_fallback_closure(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        receiver: &'tcx Expr<'tcx>,
        args: &'tcx [Expr<'tcx>],
        method: &str,
    ) {
        let Some(err_ty) = self.notable_err_ty(receiver) else {
            return;
        };
        if !errors::is_result_method(self.tcx, self.typeck, expr)
            || swallowed::detect_expr(self.tcx, self.typeck, expr, self.models).is_some()
        {
            return;
        }
        let [closure] = args else {
            return;
        };
        let ExprKind::Closure(closure) = closure.kind else {
            return;
        };
        let body = self.tcx.hir_body(closure.body);
        let Some((logger, Then::Value { expr: value, .. })) = self.logs_only(body.value) else {
            return;
        };
        if method == "unwrap_or_else" {
            let swallow = SwallowSite {
                site: expr,
                call: receiver,
                err_ty,
                shape: "`unwrap_or_else` closure",
                logger: &logger,
            };
            self.judge_swallow(
                &swallow,
                Then::Value {
                    expr: value,
                    returned: false,
                },
            );
        } else if hir_util::is_lang_ctor(self.tcx, self.typeck, value, LangItem::ResultOk) {
            // `or_else` must give back `Ok(..)` to swallow; `Err(..)` re-raises.
            let swallow = SwallowSite {
                site: expr,
                call: receiver,
                err_ty,
                shape: "`or_else` closure",
                logger: &logger,
            };
            if self.returned_directly(expr) {
                self.judge_swallow(
                    &swallow,
                    Then::Value {
                        expr: value,
                        returned: true,
                    },
                );
            } else {
                self.judge_substitute(&swallow, &short_snippet(self.tcx, value.span));
            }
        }
    }

    /// `r.map_err(|e| log).unwrap_or_default()`, `.unwrap_or(x)`, `.unwrap_or_else(|()| x)`.
    /// Returns `true` when it handled a problem-logged receiver with a constant fallback value.
    fn check_logged_fallback(
        &mut self,
        expr: &'tcx Expr<'tcx>,
        receiver: &'tcx Expr<'tcx>,
        args: &'tcx [Expr<'tcx>],
        method: &str,
    ) -> bool {
        if !errors::is_result_method(self.tcx, self.typeck, expr) {
            return false;
        }
        let Some(logged) = self.logged(receiver) else {
            return false;
        };
        let value = match (method, args) {
            ("unwrap_or_default", []) => Some("Default::default()".to_owned()),
            ("unwrap_or", [value]) => success_value(self.tcx, self.typeck, value),
            ("unwrap_or_else", [closure]) => match closure.kind {
                ExprKind::Closure(closure) => {
                    success_value(self.tcx, self.typeck, self.tcx.hir_body(closure.body).value)
                }
                _ => None,
            },
            _ => None,
        };
        let Some(value) = value else {
            return false;
        };
        let shape = format!("{} before `.{method}()`", logged.shape);
        let swallow = SwallowSite {
            site: expr,
            call: logged.inner,
            err_ty: logged.err_ty,
            shape: &shape,
            logger: &logged.logger,
        };
        self.judge_substitute(&swallow, &value);
        true
    }

    /// `r.inspect_err(|e| log).ok()` / `r.map_err(|e| log).ok()`, used as a value or as a
    /// statement.
    fn check_logged_ok(&mut self, expr: &'tcx Expr<'tcx>, receiver: &'tcx Expr<'tcx>) {
        if !errors::is_result_method(self.tcx, self.typeck, expr) {
            return;
        }
        // `.ok()?` turns the failure into `None` for the caller.
        match self.tcx.parent_hir_node(expr.hir_id) {
            Node::Expr(Expr {
                kind: ExprKind::Call(_, _),
                span,
                ..
            }) if span.from_expansion() => return,
            Node::Expr(Expr {
                kind: ExprKind::Match(_, _, MatchSource::TryDesugar(_)),
                ..
            }) => return,
            Node::Stmt(Stmt {
                kind: StmtKind::Semi(_),
                ..
            }) => {
                self.check_logged_discard(expr, receiver);
                return;
            }
            _ => {}
        }
        if self.returned_directly(expr) {
            return;
        }
        let Some(logged) = self.logged(receiver) else {
            return;
        };
        let shape = format!("{} before `.ok()`", logged.shape);
        let swallow = SwallowSite {
            site: expr,
            call: logged.inner,
            err_ty: logged.err_ty,
            shape: &shape,
            logger: &logged.logger,
        };
        self.judge_substitute(&swallow, "None");
    }

    /// `r.inspect_err(|e| log).ok();`, `let _ = r.map_err(|e| log);`: logged, then dropped.
    fn check_logged_discard(&mut self, site: &'tcx Expr<'tcx>, result: &'tcx Expr<'tcx>) {
        let Some(logged) = self.logged(result) else {
            return;
        };
        let swallow = SwallowSite {
            site,
            call: logged.inner,
            err_ty: logged.err_ty,
            shape: logged.shape,
            logger: &logged.logger,
        };
        self.judge_swallow(&swallow, Then::FallsThrough);
    }

    fn notable_err_ty(&self, call: &'tcx Expr<'tcx>) -> Option<Ty<'tcx>> {
        let err_ty = errors::result_err_ty(self.tcx, self.typeck.expr_ty_adjusted(call))?;
        (!self.benign(call, err_ty)).then_some(err_ty)
    }

    /// `r.map_err(|e| log)` / `r.inspect_err(|e| log)` whose closure only logs: `r`, its
    /// error type, the shape and the logging macro.
    fn logged(&self, expr: &'tcx Expr<'tcx>) -> Option<Logged<'tcx>> {
        let ExprKind::MethodCall(seg, inner, [closure], _) = expr.kind else {
            return None;
        };
        let shape = match seg.ident.as_str() {
            "map_err" => "`map_err` closure",
            "inspect_err" => "`inspect_err` closure",
            _ => return None,
        };
        if !errors::is_result_method(self.tcx, self.typeck, expr) || self.has_comment(closure.span)
        {
            return None;
        }
        let ExprKind::Closure(closure) = closure.kind else {
            return None;
        };
        let body = self.tcx.hir_body(closure.body);
        let Some((logger, Then::FallsThrough)) = self.logs_only(body.value) else {
            return None;
        };
        let err_ty = self.notable_err_ty(inner)?;
        Some(Logged {
            inner,
            err_ty,
            shape,
            logger,
        })
    }

    /// Whether the value of `expr` is what its body returns: through blocks, and as the
    /// tail of a `match` arm or an `if` branch.
    fn returned_directly(&self, expr: &Expr<'_>) -> bool {
        let mut child = expr.hir_id;
        for (parent, node) in self.tcx.hir_parent_iter(expr.hir_id) {
            match node {
                Node::Expr(Expr {
                    kind: ExprKind::Ret(_) | ExprKind::Closure(..),
                    ..
                }) => return true,
                Node::Expr(Expr {
                    kind: ExprKind::Block(..) | ExprKind::DropTemps(..),
                    ..
                }) => {}
                Node::Block(block) if block.expr.is_some_and(|tail| tail.hir_id == child) => {}
                Node::Arm(arm) if arm.body.hir_id == child => {}
                Node::Expr(Expr {
                    kind: ExprKind::Match(scrutinee, _, MatchSource::Normal),
                    ..
                }) if scrutinee.hir_id != child => {}
                Node::Expr(Expr {
                    kind: ExprKind::If(cond, _, Some(_)),
                    ..
                }) if cond.hir_id != child => {}
                _ => return matches!(node, Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_)),
            }
            child = parent;
        }
        false
    }

    /// Classifies a branch whose statements only log: what it does once it has logged.
    /// `None` when the branch does anything else (computes, records, exits, re-raises), or
    /// carries a comment.
    fn logs_only(&self, branch: &'tcx Expr<'tcx>) -> Option<(String, Then<'tcx>)> {
        if branch.span.from_expansion() {
            return errors::logging_macro(
                self.tcx,
                branch.span,
                errors::LogFilter::Problems,
                self.models,
            )
            .map(|logger| (logger, Then::FallsThrough));
        }
        match branch.kind {
            ExprKind::Block(block, None) => self.logs_only_block(block, branch.span),
            _ => None,
        }
    }

    fn logs_only_block(
        &self,
        block: &'tcx Block<'tcx>,
        span: Span,
    ) -> Option<(String, Then<'tcx>)> {
        if self.has_comment(span) {
            return None;
        }
        let mut logger = None;
        let mut after = Then::FallsThrough;
        let count = block.stmts.len();
        for (at, stmt) in block.stmts.iter().enumerate() {
            let last = at + 1 == count && block.expr.is_none();
            match stmt.kind {
                StmtKind::Semi(expr) | StmtKind::Expr(expr) => {
                    if let Some(name) = errors::logging_macro(
                        self.tcx,
                        expr.span,
                        errors::LogFilter::Problems,
                        self.models,
                    ) {
                        logger.get_or_insert(name);
                    } else if last {
                        after = terminal(expr)?;
                    } else {
                        return None;
                    }
                }
                StmtKind::Let(local) => {
                    // `let message = format!(..);` before logging it.
                    let init = local.init?;
                    if local.els.is_some() || !is_format(self.tcx, init.span) {
                        return None;
                    }
                }
                StmtKind::Item(_) => {}
            }
        }
        if let Some(tail) = block.expr {
            if let Some(name) = errors::logging_macro(
                self.tcx,
                tail.span,
                errors::LogFilter::Problems,
                self.models,
            ) {
                logger.get_or_insert(name);
            } else {
                after = terminal(tail).unwrap_or(Then::Value {
                    expr: tail,
                    returned: false,
                });
            }
        }
        logger.map(|logger| (logger, after))
    }

    /// Any comment in `span` (but a suppression, left to the suppression pass): the
    /// author wrote down why the branch only logs.
    fn has_comment(&self, span: Span) -> bool {
        self.tcx
            .sess
            .source_map()
            .span_to_snippet(span)
            .is_ok_and(|text| says_something(&split_comments(&text).comments))
    }

    /// A plain `//` comment on the line above `span`, inside the function `owner` (one above
    /// its signature speaks of the function).
    fn comment_above(&self, span: Span, owner: LocalDefId) -> bool {
        let source_map = self.tcx.sess.source_map();
        let (Ok(first), Ok(signature)) = (
            source_map.lookup_line(span.lo()),
            source_map.lookup_line(self.tcx.def_span(owner).lo()),
        ) else {
            return false;
        };
        first
            .line
            .checked_sub(1)
            .filter(|&line| line > signature.line)
            .and_then(|line| first.sf.get_line(line))
            .is_some_and(|text| {
                let text = text.trim_start();
                !text.starts_with("///")
                    && !text.starts_with("//!")
                    && text.strip_prefix("//").is_some_and(says_something)
            })
    }

    /// A stated intent near `site`: a plain comment on the line above it or above the
    /// statement holding it, or a doc comment of the function that speaks of failure.
    fn intent_stated(&self, site: &Expr<'_>, owner: LocalDefId) -> bool {
        let stmt_span = self
            .tcx
            .hir_parent_iter(site.hir_id)
            .take_while(|(_, node)| {
                !matches!(node, Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_))
            })
            .find_map(|(_, node)| match node {
                Node::Stmt(stmt) => Some(stmt.span),
                Node::LetStmt(local) => Some(local.span),
                _ => None,
            });
        self.comment_above(site.span, owner)
            || stmt_span.is_some_and(|span| self.comment_above(span, owner))
            || doc_speaks_of_failure(&self.doc_comment(owner))
    }

    /// The `///` lines above the function's signature.
    fn doc_comment(&self, owner: LocalDefId) -> String {
        let source_map = self.tcx.sess.source_map();
        let Ok(first) = source_map.lookup_line(self.tcx.def_span(owner).lo()) else {
            return String::new();
        };
        let mut lines = Vec::new();
        let mut line = first.line;
        while let Some(above) = line.checked_sub(1).and_then(|at| first.sf.get_line(at)) {
            let text = above.trim();
            if let Some(doc) = text.strip_prefix("///") {
                lines.push(doc.trim().to_owned());
            } else if !text.starts_with("#[") {
                break;
            }
            line -= 1;
        }
        lines.reverse();
        lines.join("\n")
    }

    /// Reports `swallow` when what it does after logging lets the function go on as if the
    /// call had succeeded, in a function that could have propagated the error.
    fn judge_swallow(&mut self, swallow: &SwallowSite<'_, 'tcx>, after: Then<'tcx>) {
        match after {
            Then::Skips => {}
            Then::FallsThrough => {
                // Inside a loop, falling through moves on to the next item or attempt: the
                // loop decides (a retry, or a batch that skips what fails).
                if !self.in_loop(swallow.site.hir_id)
                    && self.main_effect(swallow.site, swallow.call)
                {
                    self.record_swallow(swallow, "continues".to_owned());
                }
            }
            Then::Value {
                expr: value,
                returned,
            } => {
                if returned || self.returned_directly(swallow.site) {
                    // `Ok((None, Err(why)))`: the failure goes on as data.
                    if hir_util::is_lang_ctor(self.tcx, self.typeck, value, LangItem::ResultOk)
                        && !holds_err(self.tcx, self.typeck, value)
                    {
                        let outcome = format!("returns `{}`", short_snippet(self.tcx, value.span));
                        self.record_swallow(swallow, outcome);
                    }
                } else if let Some(substitute) = success_value(self.tcx, self.typeck, value) {
                    self.judge_substitute(swallow, &substitute);
                }
            }
        }
    }

    /// A stand-in value the code goes on with: reported unless one iteration of a loop gets
    /// it (the loop decides, as above) or more fallible work follows.
    fn judge_substitute(&mut self, swallow: &SwallowSite<'_, 'tcx>, substitute: &str) {
        if !self.in_loop(swallow.site.hir_id) && self.main_effect(swallow.site, swallow.call) {
            self.record_swallow(swallow, format!("continues with `{substitute}`"));
        }
    }

    /// Whether the swallowed call is the function's main effect: no other fallible work (a
    /// `?`, or a call returning `Result`) runs after it, so the function's `Ok(..)` reports
    /// this call's success. A call followed by more fallible work is a step among others
    /// (an optional extra, one step of a polling pass, a cache refresh), whose failure the
    /// function may well survive.
    fn main_effect(&self, site: &'tcx Expr<'tcx>, call: &'tcx Expr<'tcx>) -> bool {
        let tcx = self.tcx;
        if !self.unconditional(site.hir_id) {
            return false;
        }
        // A `Result` kept in a local (`let (a, b) = join!(..)`) was made where it was bound.
        let start = if let ExprKind::Path(QPath::Resolved(None, path)) =
            hir_util::peel_await_and_drop(call).kind
            && let Res::Local(binding) = path.res
        {
            tcx.hir_parent_iter(binding)
                .find_map(|(_, node)| match node {
                    Node::LetStmt(local) => Some(local.span.hi()),
                    Node::Param(param) => Some(param.span.hi()),
                    _ => None,
                })
                .unwrap_or_else(|| site.span.lo())
        } else {
            site.span.lo()
        };
        let owner = tcx.hir_enclosing_body_owner(site.hir_id);
        let body = tcx.hir_body_owned_by(owner);
        let mut later = Fallible {
            tcx,
            typeck: self.typeck,
            start,
            site: site.span,
            found: false,
        };
        later.visit_expr(body.value);
        !later.found
    }

    /// Whether `hir_id` runs on every path through its body: not in an `if` branch or a
    /// `match` arm (a step taken only when there is something to do is an extra).
    fn unconditional(&self, hir_id: HirId) -> bool {
        let mut child = hir_id;
        for (parent, node) in self.tcx.hir_parent_iter(hir_id) {
            match node {
                Node::Arm(_) => return false,
                Node::Expr(Expr {
                    kind: ExprKind::If(cond, ..),
                    ..
                }) if cond.hir_id != child => return false,
                Node::Expr(Expr {
                    kind: ExprKind::Closure(..),
                    ..
                })
                | Node::Item(_)
                | Node::ImplItem(_)
                | Node::TraitItem(_) => return true,
                _ => {}
            }
            child = parent;
        }
        true
    }

    fn record_swallow(&mut self, swallow: &SwallowSite<'_, 'tcx>, outcome: String) {
        if !self.propagates(swallow.site.hir_id) {
            return;
        }
        let owner = self.typeck.hir_owner.def_id;
        if errors::explained_by_comment(self.tcx, swallow.site.span)
            || errors::builds_errors(self.tcx, owner, self.models)
            || self.intent_stated(swallow.site, owner)
        {
            return;
        }
        let (Some(file), line, column) = self.paths.span_location(self.tcx, swallow.site.span)
        else {
            return;
        };
        let body_owner = self.tcx.hir_enclosing_body_owner(swallow.site.hir_id);
        self.out.push(RawLogSwallow {
            file,
            line,
            column,
            end: span_end(self.tcx, swallow.site.span),
            module: self.keys.module_path(owner.to_def_id()),
            holder: self.keys.holder(owner.to_def_id()),
            shape: swallow.shape.to_owned(),
            error: types::path_text(self.tcx, swallow.err_ty),
            call: errors::called(self.tcx, self.typeck, swallow.call),
            logger: swallow.logger.to_owned(),
            outcome,
            returns: format!(
                "{} returns `Result`",
                body_owner_name(self.tcx, owner, body_owner)
            ),
        });
    }

    /// Whether the innermost function or closure around `hir_id` returns `Result`, so the
    /// error could have been propagated with `?`. (`Option` is no error channel: `None`
    /// cannot carry the failure.)
    fn propagates(&self, hir_id: HirId) -> bool {
        let owner = self.tcx.hir_enclosing_body_owner(hir_id);
        body_output(self.tcx, owner).is_some_and(|output| {
            matches!(output.kind(), ty::Adt(adt, _) if self.tcx.is_diagnostic_item(sym::Result, adt.did()))
        })
    }

    fn in_loop(&self, hir_id: HirId) -> bool {
        for (_, node) in self.tcx.hir_parent_iter(hir_id) {
            match node {
                Node::Expr(Expr {
                    kind: ExprKind::Loop(..),
                    ..
                }) => return true,
                Node::Expr(Expr {
                    kind: ExprKind::Closure(..),
                    ..
                })
                | Node::Item(_)
                | Node::ImplItem(_)
                | Node::TraitItem(_) => return false,
                _ => {}
            }
        }
        false
    }

    /// Errors not worth reporting when logged: types that are no `std::error::Error`
    /// (`Result<_, &str>` reasons used for control flow), error types whose failure only
    /// means "nothing to do" (`silent-error` skips them too), and calls whose failure is
    /// benign.
    fn benign(&self, call: &'tcx Expr<'tcx>, err_ty: Ty<'tcx>) -> bool {
        !errors::carries_chain(self.tcx, self.typeck.hir_owner.def_id, err_ty, self.models)
            || errors::is_ignored_err_type(self.tcx, err_ty, self.models)
            || errors::is_benign_discarded_expr(self.tcx, self.typeck, call, self.models)
    }
}

/// Whether `value` builds an `Err(..)` somewhere inside.
fn holds_err<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    value: &'tcx Expr<'tcx>,
) -> bool {
    struct HasErr<'tcx> {
        tcx: TyCtxt<'tcx>,
        typeck: &'tcx TypeckResults<'tcx>,
        found: bool,
    }
    impl<'tcx> Visitor<'tcx> for HasErr<'tcx> {
        type NestedFilter = nested_filter::OnlyBodies;

        fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
            self.tcx
        }

        fn visit_nested_body(&mut self, id: BodyId) {
            hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
        }

        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            self.found |= hir_util::is_lang_ctor(self.tcx, self.typeck, expr, LangItem::ResultErr);
            if !self.found {
                intravisit::walk_expr(self, expr);
            }
        }
    }
    let mut finder = HasErr {
        tcx,
        typeck,
        found: false,
    };
    finder.visit_expr(value);
    finder.found
}

/// Fallible work in a body after `start`, outside `site`: a `?`, or a call or `.await`
/// giving a `Result` (but `Ok(..)` / `Err(..)` and adapters of a `Result` or `Option` such as
/// `map_err` or `context`).
struct Fallible<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    start: rustc_span::BytePos,
    site: Span,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for Fallible<'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_nested_body(&mut self, id: BodyId) {
        hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found {
            return;
        }
        if let ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_)) = expr.kind {
            let inner = match scrutinee.kind {
                ExprKind::Call(_, [inner]) => inner,
                _ => scrutinee,
            };
            // `?` on the swallowed result itself: no further work.
            if self.site.contains(inner.span) {
                return;
            }
            // `?` on benign formatting / stdout / stderr output: skip the synthetic
            // `FromResidual::from_residual` break arm, while still checking any fallible
            // sub-expressions evaluated inside the call's arguments.
            if self.is_benign_output(inner) {
                self.visit_expr(inner);
                return;
            }
        }
        let at = expr.span.source_callsite();
        if at.lo() >= self.start && !self.site.contains(at) && self.fallible(expr) {
            self.found = true;
            return;
        }
        intravisit::walk_expr(self, expr);
    }
}

impl<'tcx> Fallible<'tcx> {
    fn fallible(&self, expr: &'tcx Expr<'tcx>) -> bool {
        let is_result = |ty: Ty<'tcx>| matches!(ty.kind(), ty::Adt(adt, _) if self.tcx.is_diagnostic_item(sym::Result, adt.did()));
        match expr.kind {
            ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_)) => {
                let inner = match scrutinee.kind {
                    ExprKind::Call(_, [inner]) => inner,
                    _ => scrutinee,
                };
                !self.is_benign_output(inner)
            }
            ExprKind::Match(_, _, MatchSource::AwaitDesugar) => {
                is_result(self.typeck.expr_ty(expr)) && !self.is_benign_output(expr)
            }
            ExprKind::Call(..) => {
                is_result(self.typeck.expr_ty(expr))
                    && !hir_util::is_lang_ctor(self.tcx, self.typeck, expr, LangItem::ResultOk)
                    && !hir_util::is_lang_ctor(self.tcx, self.typeck, expr, LangItem::ResultErr)
                    && !self.is_benign_output(expr)
            }
            ExprKind::MethodCall(_, receiver, ..) => {
                let receiver = self.typeck.expr_ty_adjusted(receiver).peel_refs();
                is_result(self.typeck.expr_ty(expr))
                    && !matches!(receiver.kind(), ty::Adt(adt, _)
                        if self.tcx.is_diagnostic_item(sym::Result, adt.did())
                            || self.tcx.is_diagnostic_item(sym::Option, adt.did()))
                    && !self.is_benign_output(expr)
            }
            _ => false,
        }
    }

    /// Benign formatting (`std::fmt::Error`) or stdout/stderr writes/flushes do not count as
    /// later fallible work that defeats `main_effect`.
    fn is_benign_output(&self, expr: &'tcx Expr<'tcx>) -> bool {
        let expr = hir_util::peel_await_and_drop(expr);
        if self.typeck.hir_owner == expr.hir_id.owner
            && errors::result_err_ty(self.tcx, self.typeck.expr_ty(expr)).is_some_and(|err_ty| {
                matches!(
                    err_ty.kind(),
                    ty::Adt(adt, _)
                        if paths::is_std_crate(self.tcx, adt.did().krate)
                            && self.tcx.item_name(adt.did()).as_str() == "Error"
                            && errors::in_module(self.tcx, adt.did(), "fmt")
                )
            })
        {
            return true;
        }
        if let ExprKind::MethodCall(seg, receiver, ..) = expr.kind
            && matches!(
                seg.ident.as_str(),
                "write_fmt" | "write" | "write_all" | "flush"
            )
            && self.typeck.hir_owner == receiver.hir_id.owner
        {
            return errors::is_stdout_or_stderr_ty(
                self.tcx,
                self.typeck.expr_ty_adjusted(receiver),
            );
        }
        false
    }
}

/// Comment text with words in it, other than a suppression.
fn says_something(comment: &str) -> bool {
    !errors::is_suppression(comment) && comment.chars().any(char::is_alphanumeric)
}

/// Words of a doc comment that describe what happens on failure (at the start of a word).
const FAILURE_WORDS: [&str; 15] = [
    "fail",
    "error",
    "panic",
    "unread",
    "not read",
    "unavailable",
    "missing",
    "without",
    "fallback",
    "fall back",
    "falls back",
    "best effort",
    "best-effort",
    "ignor",
    "warn",
];

/// Whether a function's doc comment says what a failure does ("a failed read keeps the last
/// price"), outside its `# Errors` / `# Panics` sections, which document what is propagated.
fn doc_speaks_of_failure(doc: &str) -> bool {
    let mut prose = String::new();
    let mut in_section = false;
    for line in doc.lines() {
        if let Some(heading) = line.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            in_section = matches!(heading, "Errors" | "Panics");
            continue;
        }
        if !in_section {
            prose.push_str(&line.to_lowercase());
            prose.push('\n');
        }
    }
    FAILURE_WORDS.iter().any(|word| {
        prose.match_indices(word).any(|(at, _)| {
            !prose[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
        })
    })
}

fn falls_back(then: Then<'_>, ok_leaves: bool) -> Then<'_> {
    if ok_leaves && matches!(then, Then::FallsThrough) {
        Then::Skips
    } else {
        then
    }
}

/// `return v`, `continue`, `break`: how a branch ends after logging. `None` for any other
/// statement (the branch does more than log).
fn terminal<'tcx>(expr: &'tcx Expr<'tcx>) -> Option<Then<'tcx>> {
    match expr.kind {
        ExprKind::Ret(Some(value)) => Some(Then::Value {
            expr: value,
            returned: true,
        }),
        ExprKind::Ret(None) => Some(Then::FallsThrough),
        ExprKind::Continue(_) | ExprKind::Break(..) => Some(Then::Skips),
        _ => None,
    }
}

/// `Err(e)` / `Err(_)`: the arm takes every error.
fn is_err_catch_all<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    pat: &rustc_hir::Pat<'_>,
) -> bool {
    let PatKind::TupleStruct(_, [only], _) = pat.kind else {
        return false;
    };
    hir_util::is_variant_pat(tcx, typeck, pat, LangItem::ResultErr)
        && matches!(only.kind, PatKind::Wild | PatKind::Binding(_, _, _, None))
}

/// A value that stands in for the missing result without computing anything: a literal, a
/// constant or local, `None`, `Default::default()`, a no-argument `new()` / `default()` /
/// `empty()`, `vec![]`, or a tuple, array, struct, `Ok`/`Some`, `.to_string()` /
/// `.to_owned()` / `.clone()` / `.into()` of those.
fn success_value<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<String> {
    constant_like(tcx, typeck, expr, 0).then(|| short_snippet(tcx, expr.span))
}

fn constant_like<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    depth: u32,
) -> bool {
    if depth > 4 {
        return false;
    }
    let all = |exprs: &'tcx [Expr<'tcx>]| {
        exprs
            .iter()
            .all(|e| constant_like(tcx, typeck, e, depth + 1))
    };
    if expr.span.from_expansion() {
        // `vec![]`, `String::new()` written through a macro: only an empty `vec![]`.
        return is_macro_named(tcx, expr.span, "vec_macro")
            && short_snippet(tcx, expr.span).replace(' ', "") == "vec![]";
    }
    match expr.kind {
        ExprKind::Lit(_) => true,
        ExprKind::Path(ref qpath) => matches!(
            typeck.qpath_res(qpath, expr.hir_id),
            Res::Local(_)
                | Res::Def(
                    DefKind::Const
                        | DefKind::AssocConst
                        | DefKind::Static { .. }
                        | DefKind::Ctor(_, rustc_hir::def::CtorKind::Const),
                    _
                )
        ),
        ExprKind::Tup(exprs) | ExprKind::Array(exprs) => all(exprs),
        ExprKind::AddrOf(_, _, inner) => constant_like(tcx, typeck, inner, depth + 1),
        ExprKind::Struct(_, fields, rustc_hir::StructTailExpr::None) => fields
            .iter()
            .all(|field| constant_like(tcx, typeck, field.expr, depth + 1)),
        ExprKind::Call(callee, args) => {
            if let ExprKind::Path(ref qpath) = callee.kind
                && let Res::Def(DefKind::Ctor(..), _) = typeck.qpath_res(qpath, callee.hir_id)
            {
                return all(args);
            }
            args.is_empty()
                && paths::fn_def(typeck, callee).is_some_and(|did| {
                    matches!(tcx.item_name(did).as_str(), "default" | "new" | "empty")
                })
        }
        ExprKind::MethodCall(seg, receiver, [], _) => {
            matches!(
                seg.ident.as_str(),
                "to_string" | "to_owned" | "clone" | "into"
            ) && constant_like(tcx, typeck, receiver, depth + 1)
        }
        _ => false,
    }
}

/// `format!(..)` written by the user (by the macro's diagnostic item).
fn is_format(tcx: TyCtxt<'_>, span: Span) -> bool {
    is_macro_named(tcx, span, "format_macro")
}

fn is_macro_named(tcx: TyCtxt<'_>, span: Span, item: &str) -> bool {
    span.from_expansion()
        && span
            .ctxt()
            .outer_expn_data()
            .macro_def_id
            .and_then(|did| tcx.get_diagnostic_name(did))
            .is_some_and(|name| name.as_str() == item)
}

/// How the note names the body whose return type allows `?`.
fn body_owner_name(tcx: TyCtxt<'_>, owner: LocalDefId, body_owner: LocalDefId) -> &'static str {
    if body_owner == owner {
        return "it";
    }
    match tcx.coroutine_kind(body_owner) {
        Some(CoroutineKind::Desugared(_, CoroutineSource::Fn)) => "it",
        Some(_) => "the `async` block",
        None => "the closure",
    }
}

/// The return type of a function, closure or `async` body.
fn body_output(tcx: TyCtxt<'_>, owner: LocalDefId) -> Option<Ty<'_>> {
    match tcx.def_kind(owner) {
        DefKind::Fn | DefKind::AssocFn => {
            let sig = tcx
                .fn_sig(owner)
                .instantiate_identity()
                .skip_normalization()
                .skip_binder();
            Some(sig.output())
        }
        DefKind::Closure => {
            let ty = tcx
                .type_of(owner)
                .instantiate_identity()
                .skip_normalization();
            match ty.kind() {
                ty::Closure(_, args) => Some(args.as_closure().sig().skip_binder().output()),
                ty::Coroutine(_, args) => Some(args.as_coroutine().return_ty()),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::doc_speaks_of_failure;

    #[test]
    fn doc_speaks_of_failure_reads_missing_and_without() {
        assert!(doc_speaks_of_failure(
            "Loads the settings, or the defaults when the file is missing."
        ));
        assert!(doc_speaks_of_failure(
            "Starts the server, without the cache when it cannot open."
        ));
        assert!(doc_speaks_of_failure("A failed read keeps the last price."));
        assert!(!doc_speaks_of_failure("Loads the settings."));
        assert!(!doc_speaks_of_failure(
            "Loads the settings.\n\n# Errors\n\nWhen the file is missing."
        ));
    }
}
