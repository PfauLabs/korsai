//! Statement and expression heuristics for `silent-error`: discarding `Result`s via `let _`,
//! unused `_x`, `drop()`, `.ok()`, `unwrap_or*`, silent `Err(_)` arms, and `if let Ok(..)`
//! without `else`.

use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    Arm, Block, BodyId, Expr, ExprKind, HirId, MatchSource, Node, Pat, PatKind, QPath, Stmt,
    StmtKind,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::models::schema::ActiveModels;

use super::reported::callee_reports;
use crate::errors::{
    self, LogFilter, builds_errors, closure_logs, explained_by_comment, in_module,
    is_benign_discarded_expr, is_ignored_err_type, logged_result, result_err_ty, states_intent,
};
use crate::files::{SplitSource, split_comments};
use crate::panics::places::Place;
use crate::{hir_util, paths};

/// Checks statements for `let _ = result_expr;`, `let _x = result_expr;` with `_x` never used,
/// `drop(result_expr);` and `result_expr.ok();`. Gives the error type discarded.
pub fn check_stmt<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    stmt: &'tcx Stmt<'tcx>,
    models: &ActiveModels,
) -> Option<Ty<'tcx>> {
    if stmt.span.from_expansion() {
        return None;
    }
    let error = detect_stmt(tcx, typeck, stmt, models)?;
    let deliberate = is_deliberate(tcx, typeck, stmt.hir_id, stmt.span, models)
        || explained_by_group_comment(tcx, typeck, stmt);
    (!deliberate).then_some(error)
}

/// Checks expressions for `Result::unwrap_or[_default|_else(|_| ...)]`, silent `Err(_) => {}`
/// arms, `Err(_) => return Ok(..)`-style success on failure, and `if let Ok(..) = fallible()`
/// without an `else`. Gives the error type discarded.
pub fn check_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Ty<'tcx>> {
    if expr.span.from_expansion() {
        return None;
    }
    let error = detect_expr(tcx, typeck, expr, models)?;
    (!is_deliberate(tcx, typeck, expr.hir_id, expr.span, models)).then_some(error)
}

/// A fallible `Result`'s error type when worth reporting if discarded: not an ignored error
/// type, and not a call whose failure is benign.
fn discarded_result<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Ty<'tcx>> {
    if expr.span.from_expansion() && !is_std_write_macro(tcx, expr.span) {
        return None;
    }
    let result_ty = typeck.expr_ty_adjusted(expr);
    let err_ty = result_err_ty(tcx, result_ty)?;
    if errors::is_unit_channel_recv(tcx, result_ty, err_ty, models) {
        return None;
    }
    (!is_ignored_err_type(tcx, err_ty, models)
        && !is_benign_discarded_expr(tcx, typeck, expr, models)
        && !logged_result(tcx, expr, models)
        && !callee_reports(tcx, typeck, expr, err_ty))
    .then_some(err_ty)
}

/// Whether `span` expands exclusively from `std::write!` / `std::writeln!` (or `core::write!` /
/// `core::writeln!`), not from a user-defined macro wrapping them.
fn is_std_write_macro(tcx: TyCtxt<'_>, span: Span) -> bool {
    let mut saw_write = false;
    for expn in hir_util::expn_chain(span, 16) {
        let Some(did) = expn.macro_def_id else {
            return false;
        };
        if paths::is_std_crate(tcx, did.krate)
            && matches!(tcx.item_name(did).as_str(), "write" | "writeln")
        {
            saw_write = true;
        } else {
            return false;
        }
    }
    saw_write
}

fn detect_stmt<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    stmt: &'tcx Stmt<'tcx>,
    models: &ActiveModels,
) -> Option<Ty<'tcx>> {
    if let StmtKind::Let(local) = stmt.kind
        && let (Some(init), Some(els)) = (local.init, local.els)
    {
        return detect_let_ok_else(tcx, typeck, local.pat, init, els, models);
    }
    let expr = discarded_stmt_expr(tcx, typeck, stmt)?;
    let error = discarded_result(tcx, typeck, expr, models)?;
    (!aborted_join_handle(tcx, stmt, expr, error)).then_some(error)
}

/// `let Ok(..) = fallible() else { continue; }` / `else { return; }` / `else { return Ok(..); }`
/// / `else { return Default::default(); }` (or `Vec::new()` / `String::new()`): applies the same
/// error-type bar as `if let Ok` and never flags `break`, `return None`, `return Err(..)`,
/// multi-statement blocks, logging macros, or commented intent.
fn detect_let_ok_else<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    pat: &Pat<'_>,
    init: &'tcx Expr<'tcx>,
    els: &'tcx Block<'tcx>,
    models: &ActiveModels,
) -> Option<Ty<'tcx>> {
    if !hir_util::is_variant_pat(tcx, typeck, pat, LangItem::ResultOk)
        || !matches!(
            hir_util::peel_await_and_drop(init).kind,
            ExprKind::Call(..) | ExprKind::MethodCall(..)
        )
        || lists_a_directory(tcx, typeck, init)
        || els.span.from_expansion()
    {
        return None;
    }
    let err_ty = discarded_result(tcx, typeck, init, models)?;
    if !(is_poison_error(tcx, err_ty) || is_io_or_parse_error(tcx, err_ty, models)) {
        return None;
    }
    let inner = uncommented_block_inner(tcx, els.span)?;
    let single = match (els.stmts, els.expr) {
        ([], Some(expr)) => expr,
        ([stmt], None) => match stmt.kind {
            StmtKind::Semi(expr) | StmtKind::Expr(expr) => expr,
            _ => return None,
        },
        _ => return None,
    };
    is_silent_control_or_return(tcx, typeck, single, &inner).then_some(err_ty)
}

/// Consecutive discard statements (`let _ =`, `.ok();`, `drop(..)`) in the same block with no
/// blank line between them inherit a shared `//` intent comment directly above the group.
fn explained_by_group_comment<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    stmt: &'tcx Stmt<'tcx>,
) -> bool {
    if discarded_stmt_expr(tcx, typeck, stmt).is_none() {
        return false;
    }
    let Node::Block(block) = tcx.parent_hir_node(stmt.hir_id) else {
        return false;
    };
    let Some(idx) = block.stmts.iter().position(|s| s.hir_id == stmt.hir_id) else {
        return false;
    };
    let mut cur_span = stmt.span;
    for prev in block.stmts[..idx].iter().rev() {
        if discarded_stmt_expr(tcx, typeck, prev).is_none()
            || has_blank_line_between(tcx, prev.span, cur_span)
        {
            return false;
        }
        if explained_by_comment(tcx, prev.span) {
            return true;
        }
        cur_span = prev.span;
    }
    false
}

/// The discarded expression of `let _ = expr;`, `let _unused = expr;`, `expr.ok();`, or
/// `mem::drop(expr);`.
fn discarded_stmt_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    stmt: &'tcx Stmt<'tcx>,
) -> Option<&'tcx Expr<'tcx>> {
    match stmt.kind {
        StmtKind::Let(local) if local.els.is_none() => {
            let init = local.init?;
            match local.pat.kind {
                PatKind::Wild => Some(init),
                PatKind::Binding(_, binding, ident, None)
                    if ident.as_str().starts_with('_')
                        && !is_used_after(tcx, stmt, binding, ident.as_str()) =>
                {
                    Some(init)
                }
                _ => None,
            }
        }
        StmtKind::Semi(expr) => match expr.kind {
            ExprKind::MethodCall(seg, receiver, [], _) if seg.ident.as_str() == "ok" => {
                Some(receiver)
            }
            ExprKind::Call(callee, [arg]) if is_mem_drop(tcx, typeck, callee) => Some(arg),
            _ => None,
        },
        _ => None,
    }
}

fn has_blank_line_between(tcx: TyCtxt<'_>, earlier: Span, later: Span) -> bool {
    let source_map = tcx.sess.source_map();
    let (Ok(prev_end), Ok(next_start)) = (
        source_map.lookup_line(earlier.hi()),
        source_map.lookup_line(later.lo()),
    ) else {
        return true;
    };
    if prev_end.sf.start_pos != next_start.sf.start_pos {
        return true;
    }
    (prev_end.line + 1..next_start.line).any(|line| {
        prev_end
            .sf
            .get_line(line)
            .is_none_or(|text| text.trim().is_empty())
    })
}

pub fn detect_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Ty<'tcx>> {
    match expr.kind {
        ExprKind::MethodCall(seg, receiver, args, _) => {
            let name = seg.ident.as_str();
            if !matches!(name, "unwrap_or_default" | "unwrap_or" | "unwrap_or_else") {
                return None;
            }
            let err_ty = result_err_ty(tcx, typeck.expr_ty_adjusted(receiver))?;
            // `.map_err(|e| warn!(..)).unwrap_or_default()` and
            // `.unwrap_or_else(|_| { warn!(..); x })` log the error: `log-and-swallow`'s.
            if is_ignored_err_type(tcx, err_ty, models)
                || is_benign_fallback_receiver(tcx, typeck, receiver, models)
                || logged_result(tcx, receiver, models)
                || callee_reports(tcx, typeck, receiver, err_ty)
                || in_log_macro(tcx, expr.hir_id, models)
                || borrowed_result_handled_later(tcx, typeck, expr, receiver, models)
                || (name == "unwrap_or_else"
                    && args
                        .first()
                        .is_some_and(|arg| closure_logs(tcx, arg, models)))
            {
                return None;
            }
            let silent = match name {
                "unwrap_or" => {
                    let arg = args.first()?;
                    !(hir_util::is_lang_ctor(tcx, typeck, arg, LangItem::ResultErr)
                        || (err_ty.is_unit() && is_error_sentinel_expr(arg)))
                }
                "unwrap_or_else" => {
                    let arg = args.first()?;
                    closure_ignores_param(tcx, arg)
                        && !closure_returns_err(tcx, typeck, arg)
                        && !closure_diverges(tcx, typeck, arg)
                }
                _ => true,
            };
            silent.then_some(err_ty)
        }
        ExprKind::Match(scrutinee, arms, MatchSource::Normal) => {
            let err_ty = result_err_ty(tcx, typeck.expr_ty_adjusted(scrutinee))?;
            if is_ignored_err_type(tcx, err_ty, models) {
                return None;
            }
            find_silent_err_arm(tcx, typeck, scrutinee, arms, models).map(|_| err_ty)
        }
        ExprKind::If(cond, then, None) => {
            let ExprKind::Let(let_expr) = cond.kind else {
                return None;
            };
            if handled_below(tcx, typeck, expr, then) {
                return None;
            }
            let init = hir_util::peel_await_and_drop(let_expr.init);
            // `if let Some(g) = m.lock().ok()` drops a `PoisonError` just like `if let Ok(g)`.
            let (variant, init, via_ok) = match init.kind {
                ExprKind::MethodCall(seg, receiver, [], _)
                    if seg.ident.as_str() == "ok"
                        && hir_util::is_variant_pat(
                            tcx,
                            typeck,
                            let_expr.pat,
                            LangItem::OptionSome,
                        ) =>
                {
                    (LangItem::OptionSome, receiver, true)
                }
                _ => (LangItem::ResultOk, let_expr.init, false),
            };
            if !hir_util::is_variant_pat(tcx, typeck, let_expr.pat, variant)
                || !matches!(
                    hir_util::peel_await_and_drop(init).kind,
                    ExprKind::Call(..) | ExprKind::MethodCall(..)
                )
                || lists_a_directory(tcx, typeck, init)
            {
                return None;
            }
            let err_ty = discarded_result(tcx, typeck, init, models)?;
            (is_poison_error(tcx, err_ty) || (!via_ok && is_io_or_parse_error(tcx, err_ty, models)))
                .then_some(err_ty)
        }
        _ => None,
    }
}

/// `if let Ok(x) = parse(line) { return use(x); }` with more statements below: they run for the
/// failure only, like an `else`. A fallback value alone (`Config::default()`) is not enough.
fn handled_below<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &Expr<'tcx>,
    then: &Expr<'tcx>,
) -> bool {
    if typeck.hir_owner != then.hir_id.owner || !typeck.expr_ty(then).is_never() {
        return false;
    }
    let Node::Stmt(stmt) = tcx.parent_hir_node(expr.hir_id) else {
        return false;
    };
    let Node::Block(block) = tcx.parent_hir_node(stmt.hir_id) else {
        return false;
    };
    block
        .stmts
        .iter()
        .skip_while(|other| other.hir_id != stmt.hir_id)
        .skip(1)
        .any(|below| match below.kind {
            StmtKind::Semi(expr) | StmtKind::Expr(expr) => {
                !matches!(expr.kind, ExprKind::Ret(_) | ExprKind::Continue(_))
            }
            StmtKind::Let(_) => true,
            StmtKind::Item(_) => false,
        })
}

/// A discard the author chose visibly: explained by a comment on the same or the previous
/// line, made while already returning another error, or inside a function that builds errors.
fn is_deliberate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    hir_id: HirId,
    span: Span,
    models: &ActiveModels,
) -> bool {
    explained_by_comment(tcx, span)
        || on_error_path(tcx, typeck, hir_id)
        || builds_errors(tcx, typeck.hir_owner.def_id, models)
}

/// Cleanup whose failure is dropped because the block is about to return another error
/// (`let _ = self.resolve_pending(m); return Err(..)`), inside an `Err(..)` constructor,
/// inside a guarded `Err` match arm with a later arm that propagates `Err`, inside an `Err` arm
/// whose tail propagates via `.ok_or(..)` / `.ok_or_else(..)`, or inside an error handler closure
/// (`.inspect_err(|_| { let _ = rollback(); })`).
fn on_error_path<'tcx>(tcx: TyCtxt<'tcx>, typeck: &TypeckResults<'tcx>, hir_id: HirId) -> bool {
    let mut child = hir_id;
    let mut innermost_block = true;
    for (parent, node) in tcx.hir_parent_iter(hir_id) {
        match node {
            Node::Block(block) if innermost_block => {
                innermost_block = false;
                if returns_err_after(tcx, typeck, block, child) {
                    return true;
                }
            }
            Node::Expr(expr) if hir_util::is_lang_ctor(tcx, typeck, expr, LangItem::ResultErr) => {
                return true;
            }
            Node::Arm(arm) => {
                if arm.guard.is_some_and(|guard| guard.hir_id == child)
                    && pat_matches_result_err(tcx, typeck, arm.pat)
                    && let Node::Expr(Expr {
                        kind: ExprKind::Match(_, arms, MatchSource::Normal),
                        ..
                    }) = tcx.parent_hir_node(parent)
                    && let Some(idx) = arms.iter().position(|a| a.hir_id == arm.hir_id)
                    && arms[idx + 1..]
                        .iter()
                        .any(|later| arm_propagates_err(tcx, typeck, later))
                {
                    return true;
                }
                if arm.body.hir_id == child
                    && pat_matches_result_err(tcx, typeck, arm.pat)
                    && arm_tail_propagates_via_ok_or(tcx, typeck, arm.body)
                {
                    return true;
                }
            }
            Node::Expr(expr) if matches!(expr.kind, ExprKind::Closure(_)) => {
                return matches!(
                    tcx.parent_hir_node(parent),
                    Node::Expr(Expr { kind: ExprKind::MethodCall(seg, ..), .. })
                        if matches!(
                            seg.ident.as_str(),
                            "inspect_err" | "map_err" | "or_else" | "unwrap_or_else"
                        )
                );
            }
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            _ => {}
        }
        child = parent;
    }
    false
}

fn returns_err_after<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    block: &Block<'tcx>,
    child: HirId,
) -> bool {
    let Some(at) = block.stmts.iter().position(|stmt| {
        stmt.hir_id == child
            || matches!(stmt.kind, StmtKind::Semi(expr) | StmtKind::Expr(expr) if expr.hir_id == child)
    }) else {
        return false;
    };
    let is_if_let_fallback = matches!(
        block.stmts[at].kind,
        StmtKind::Semi(expr) | StmtKind::Expr(expr)
            if matches!(
                expr.kind,
                ExprKind::If(cond, _, None) if matches!(cond.kind, ExprKind::Let(_))
            )
    );
    for stmt in &block.stmts[at + 1..] {
        if let StmtKind::Semi(expr) | StmtKind::Expr(expr) = stmt.kind {
            match expr.kind {
                ExprKind::Ret(Some(value)) => {
                    return hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultErr);
                }
                ExprKind::Ret(None) => return false,
                _ if hir_util::is_lang_ctor(tcx, typeck, expr, LangItem::ResultErr) => {
                    return true;
                }
                _ => {}
            }
        }
        if !is_if_let_fallback && stmt_has_non_err_ret(tcx, typeck, stmt) {
            return false;
        }
    }
    block.expr.is_some_and(|expr| match expr.kind {
        ExprKind::Ret(Some(value)) => {
            hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultErr)
        }
        ExprKind::Ret(None) => false,
        _ => hir_util::is_lang_ctor(tcx, typeck, expr, LangItem::ResultErr),
    })
}

struct RetFinder<'a, 'tcx> {
    filter: Option<(TyCtxt<'tcx>, &'a TypeckResults<'tcx>)>,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for RetFinder<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found || matches!(expr.kind, ExprKind::Closure(_)) {
            return;
        }
        let matches = match (expr.kind, self.filter) {
            (ExprKind::Ret(..), None) | (ExprKind::Ret(None), Some(_)) => true,
            (ExprKind::Ret(Some(value)), Some((tcx, typeck))) => {
                !hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultErr)
            }
            _ => false,
        };
        if matches {
            self.found = true;
            return;
        }
        intravisit::walk_expr(self, expr);
    }
}

/// Whether `stmt` contains a `return` that does not return `Err(..)` (ignoring nested closures
/// and items), meaning execution after the earlier discard can succeed without hitting a later
/// `return Err(..)`.
fn stmt_has_non_err_ret<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    stmt: &'tcx Stmt<'tcx>,
) -> bool {
    let mut finder = RetFinder {
        filter: Some((tcx, typeck)),
        found: false,
    };
    finder.visit_stmt(stmt);
    finder.found
}

fn pat_matches_result_err(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, pat: &Pat<'_>) -> bool {
    match pat.kind {
        PatKind::Or(pats) => pats
            .iter()
            .any(|part| pat_matches_result_err(tcx, typeck, part)),
        _ => hir_util::is_variant_pat(tcx, typeck, pat, LangItem::ResultErr),
    }
}

/// Whether a match arm propagates/returns an `Err` (or forwards a catch-all `Result` binding).
fn arm_propagates_err<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    arm: &'tcx Arm<'tcx>,
) -> bool {
    let forwarded_binding = match arm.pat.kind {
        PatKind::Binding(_, id, _, None) => Some(id),
        _ => None,
    };
    expr_propagates_err(tcx, typeck, arm.body, forwarded_binding)
}

fn expr_propagates_err<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    forwarded_binding: Option<HirId>,
) -> bool {
    let is_forwarded = |e: &Expr<'_>| {
        forwarded_binding.is_some_and(|id| {
            matches!(
                e.kind,
                ExprKind::Path(QPath::Resolved(None, path)) if path.res == Res::Local(id)
            )
        })
    };
    let value_propagates = |value: &'tcx Expr<'tcx>| {
        hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultErr)
            || is_ok_or_call(tcx, typeck, value)
            || is_forwarded(value)
    };
    match expr.kind {
        ExprKind::Ret(Some(value)) => value_propagates(value),
        ExprKind::Block(block, _) => {
            if let Some(tail) = block.expr
                && expr_propagates_err(tcx, typeck, tail, forwarded_binding)
            {
                return true;
            }
            block.stmts.iter().any(|stmt| match stmt.kind {
                StmtKind::Semi(e) | StmtKind::Expr(e) => {
                    matches!(e.kind, ExprKind::Ret(Some(value)) if value_propagates(value))
                }
                _ => false,
            })
        }
        ExprKind::Match(_, _, MatchSource::TryDesugar(_)) => true,
        _ => value_propagates(expr),
    }
}

fn is_ok_or_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
) -> bool {
    for _ in 0..4 {
        expr = hir_util::peel_await_and_drop(expr);
        let ExprKind::MethodCall(seg, receiver, ..) = expr.kind else {
            return false;
        };
        let name = seg.ident.as_str();
        if matches!(name, "ok_or" | "ok_or_else") {
            return typeck.hir_owner == expr.hir_id.owner
                && result_err_ty(tcx, typeck.expr_ty(expr)).is_some();
        }
        if matches!(name, "map_err" | "context" | "with_context") {
            expr = receiver;
        } else {
            return false;
        }
    }
    false
}

fn arm_tail_propagates_via_ok_or<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    body: &'tcx Expr<'tcx>,
) -> bool {
    let tail = match body.kind {
        ExprKind::Block(block, _) => {
            if let Some(tail) = block.expr {
                tail
            } else if let Some(last) = block.stmts.last() {
                match last.kind {
                    StmtKind::Semi(e) | StmtKind::Expr(e) => e,
                    _ => return false,
                }
            } else {
                return false;
            }
        }
        _ => body,
    };
    let tail = match tail.kind {
        ExprKind::Ret(Some(value)) => value,
        _ => tail,
    };
    is_ok_or_call(tcx, typeck, tail)
}

/// `std::sync::PoisonError`: another holder panicked under the lock, so the data it guards may be
/// half updated. `try_lock` reports `TryLockError`, whose `WouldBlock` is a normal outcome.
fn is_poison_error<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    let ty::Adt(adt, _) = ty.kind() else {
        return false;
    };
    paths::is_std_crate(tcx, adt.did().krate) && tcx.item_name(adt.did()).as_str() == "PoisonError"
}

/// `std::io::Error`, the standard parse errors, and modeled third-party I/O, network, database and
/// parse errors: the failures an `if let Ok(..)` without `else` hides from the user.
fn is_io_or_parse_error<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, models: &ActiveModels) -> bool {
    let ty::Adt(adt, _) = ty.kind() else {
        return false;
    };
    let name = tcx.item_name(adt.did());
    let name = name.as_str();
    if paths::is_std_crate(tcx, adt.did().krate) {
        return matches!(
            name,
            "ParseIntError"
                | "ParseFloatError"
                | "ParseBoolError"
                | "ParseCharError"
                | "AddrParseError"
                | "Utf8Error"
                | "FromUtf8Error"
                | "FromUtf16Error"
        ) || (name == "Error" && in_module(tcx, adt.did(), "io"));
    }
    paths::lookup_set(tcx, adt.did(), &models.silent_error.strict_errors).is_some()
}

/// `if let Ok(entries) = fs::read_dir(dir) { .. }`: walk what exists; a missing directory
/// means there is nothing to do.
fn lists_a_directory<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let expr = hir_util::peel_await_and_drop(expr);
    hir_util::call_def_id(typeck, expr).is_some_and(|did| {
        matches!(tcx.crate_name(did.krate).as_str(), "std" | "tokio")
            && tcx.item_name(did).as_str() == "read_dir"
    })
}

fn is_mem_drop(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, callee: &Expr<'_>) -> bool {
    let ExprKind::Path(ref qpath) = callee.kind else {
        return false;
    };
    typeck.hir_owner == callee.hir_id.owner
        && matches!(
            typeck.qpath_res(qpath, callee.hir_id),
            Res::Def(DefKind::Fn, did) if tcx.is_diagnostic_item(sym::mem_drop, did)
        )
}

/// Whether the `_`-prefixed local is read later in its block, in the compiled code or in the
/// source (a logging macro may expand to nothing when its feature is off).
fn is_used_after<'tcx>(tcx: TyCtxt<'tcx>, stmt: &Stmt<'tcx>, binding: HirId, name: &str) -> bool {
    let Node::Block(block) = tcx.parent_hir_node(stmt.hir_id) else {
        return true;
    };
    let rest_stmts = block
        .stmts
        .iter()
        .position(|later| later.hir_id == stmt.hir_id)
        .map_or(&[][..], |idx| &block.stmts[idx + 1..]);
    hir_util::has_local_use_in_tail(tcx, binding, rest_stmts, block.expr)
        || tcx
            .sess
            .source_map()
            .span_to_snippet(stmt.span.between(block.span.shrink_to_hi()))
            .is_ok_and(|rest| mentions(&rest, name))
}

/// `name` appears in `text` as a whole identifier.
fn mentions(text: &str, name: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// `handle.abort(); let _ = handle.await;`: awaiting a `tokio::task::JoinHandle` after
/// aborting it on the same path expects cancellation (`JoinError`).
fn aborted_join_handle<'tcx>(
    tcx: TyCtxt<'tcx>,
    stmt: &Stmt<'tcx>,
    expr: &'tcx Expr<'tcx>,
    error: Ty<'tcx>,
) -> bool {
    let ty::Adt(adt, _) = error.kind() else {
        return false;
    };
    if tcx.crate_name(adt.did().krate).as_str() != "tokio"
        || tcx.item_name(adt.did()).as_str() != "JoinError"
    {
        return false;
    }
    let mut awaited = expr;
    while let ExprKind::DropTemps(inner) = awaited.kind {
        awaited = inner;
    }
    if !matches!(
        awaited.kind,
        ExprKind::Match(_, _, MatchSource::AwaitDesugar)
    ) {
        return false;
    }
    let Some(handle) =
        Place::of(hir_util::peel_await_and_drop(awaited)).filter(|p| p.fields.is_empty())
    else {
        return false;
    };
    let Node::Block(block) = tcx.parent_hir_node(stmt.hir_id) else {
        return false;
    };
    block
        .stmts
        .iter()
        .take_while(|earlier| earlier.hir_id != stmt.hir_id)
        .any(|earlier| match earlier.kind {
            StmtKind::Semi(call) | StmtKind::Expr(call) => matches!(
                call.kind,
                ExprKind::MethodCall(seg, recv, [], _)
                    if seg.ident.as_str() == "abort"
                        && Place::of(recv).as_ref() == Some(&handle)
            ),
            _ => false,
        })
}

/// A fallback evaluated directly as an argument of a diagnostic logging macro (`log`/`tracing`/
/// `eprintln!`/`dbg!`) is diagnostic formatting only and cannot affect program behavior.
/// (`println!`/`print!` are intentionally excluded because they write program stdout.)
fn in_log_macro(tcx: TyCtxt<'_>, hir_id: HirId, models: &ActiveModels) -> bool {
    for (_, node) in tcx.hir_parent_iter(hir_id).take(32) {
        match node {
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            Node::Expr(parent) => {
                if matches!(parent.kind, ExprKind::Closure(_)) && !parent.span.from_expansion() {
                    return false;
                }
                if errors::logging_macro(tcx, parent.span, LogFilter::Diagnostic, models).is_some()
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// `r.as_ref().map(..).unwrap_or_default()` (or `p.read.as_ref()...`) only borrows the place;
/// when that same place is handled later in the enclosing block (`match p.read`, `r?`,
/// `return r`, ...), its error is not lost.
fn borrowed_result_handled_later<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    mut receiver: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let mut place = None;
    for _ in 0..8 {
        receiver = hir_util::peel_await_and_drop(receiver);
        let ExprKind::MethodCall(seg, inner, _, _) = receiver.kind else {
            break;
        };
        let name = seg.ident.as_str();
        if matches!(name, "as_ref" | "as_mut" | "as_deref" | "as_deref_mut")
            && result_err_ty(tcx, typeck.expr_ty_adjusted(inner).peel_refs()).is_some()
        {
            if let Some(found) = Place::of(inner) {
                place = Some(found);
                break;
            }
            receiver = inner;
            continue;
        }
        if matches!(name, "map" | "and_then" | "map_err" | "copied" | "cloned") {
            receiver = inner;
        } else {
            break;
        }
    }
    let Some(place) = place else {
        return false;
    };

    let mut child = expr.hir_id;
    for (parent, node) in tcx.hir_parent_iter(expr.hir_id) {
        match node {
            Node::Block(block) => {
                if let Some(at) = block.stmts.iter().position(|stmt| stmt.hir_id == child) {
                    let mut finder = HandledPlaceUse {
                        tcx,
                        typeck,
                        models,
                        place: &place,
                        found: false,
                    };
                    for later in &block.stmts[at + 1..] {
                        finder.visit_stmt(later);
                    }
                    if let Some(tail) = block.expr {
                        finder.visit_expr(tail);
                    }
                    if finder.found {
                        return true;
                    }
                }
            }
            Node::Expr(Expr {
                hir_id: closure_id,
                kind: ExprKind::Closure(closure),
                ..
            }) => return borrowed_in_key_extractor(tcx, *closure_id, closure, place.local),
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            _ => {}
        }
        child = parent;
    }
    false
}

/// A borrowed `Result` inside a read-only key/comparator closure (`sort_by_key`, `min_by_key`,
/// ...) whose base is a parameter of that closure does not discard the error: the collection
/// keeps every `Err` element intact. A fresh fallible call inside the same closure (such as
/// `fs::metadata(p).unwrap_or_default()`) has no parameter-rooted `.as_ref()` place and is still
/// reported.
fn borrowed_in_key_extractor(
    tcx: TyCtxt<'_>,
    closure_id: HirId,
    closure: &rustc_hir::Closure<'_>,
    local: HirId,
) -> bool {
    let params = tcx.hir_body(closure.body).params;
    let mut from_param = false;
    for param in params {
        param.pat.each_binding(|_, id, _, _| {
            if id == local {
                from_param = true;
            }
        });
    }
    if !from_param {
        return false;
    }
    let mut child = closure_id;
    for (parent, node) in tcx.hir_parent_iter(closure_id).take(4) {
        match node {
            Node::Expr(Expr {
                kind: ExprKind::DropTemps(_) | ExprKind::AddrOf(..),
                ..
            }) => {
                child = parent;
            }
            Node::Expr(Expr {
                kind: ExprKind::MethodCall(seg, _, args, _),
                ..
            }) => {
                return args.iter().any(|arg| arg.hir_id == child)
                    && matches!(
                        seg.ident.as_str(),
                        "sort_by_key"
                            | "sort_unstable_by_key"
                            | "sort_by_cached_key"
                            | "sort_by"
                            | "sort_unstable_by"
                            | "min_by_key"
                            | "max_by_key"
                            | "min_by"
                            | "max_by"
                            | "binary_search_by_key"
                            | "binary_search_by"
                            | "partition_point"
                            | "is_sorted_by_key"
                            | "is_sorted_by"
                    );
            }
            _ => return false,
        }
    }
    false
}

struct HandledPlaceUse<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    models: &'a ActiveModels,
    place: &'a Place,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for HandledPlaceUse<'_, 'tcx> {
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
        if matches!(expr.kind, ExprKind::Field(..) | ExprKind::Path(..))
            && Place::of(expr).as_ref() == Some(self.place)
            && local_use_handles_result(self.tcx, self.typeck, expr.hir_id, self.models)
        {
            self.found = true;
            return;
        }
        intravisit::walk_expr(self, expr);
    }
}

/// Whether a reference to a `Result` local handles or forwards it (not a borrow projection,
/// `is_ok`, `ok()`, `unwrap_or*`, `drop`, `let _ =`, or a silent `Err(_)` arm).
fn local_use_handles_result<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    hir_id: HirId,
    models: &ActiveModels,
) -> bool {
    let mut child = hir_id;
    for (parent, node) in tcx.hir_parent_iter(hir_id).take(8) {
        match node {
            Node::Expr(Expr {
                kind: ExprKind::DropTemps(_) | ExprKind::AddrOf(..),
                ..
            }) => {
                child = parent;
            }
            Node::Expr(expr) => match expr.kind {
                ExprKind::MethodCall(seg, recv, _, _) if recv.hir_id == child => {
                    return !matches!(
                        seg.ident.as_str(),
                        "as_ref"
                            | "as_mut"
                            | "as_deref"
                            | "as_deref_mut"
                            | "is_ok"
                            | "is_ok_and"
                            | "ok"
                            | "unwrap_or"
                            | "unwrap_or_default"
                            | "unwrap_or_else"
                    );
                }
                ExprKind::Call(callee, _) if is_mem_drop(tcx, typeck, callee) => return false,
                ExprKind::Match(scrutinee, arms, MatchSource::Normal)
                    if scrutinee.hir_id == child =>
                {
                    return find_silent_err_arm(tcx, typeck, scrutinee, arms, models).is_none();
                }
                ExprKind::Let(let_expr) if let_expr.init.hir_id == child => {
                    if let Node::Expr(Expr {
                        kind: ExprKind::If(_, _, None),
                        ..
                    }) = tcx.parent_hir_node(parent)
                    {
                        return !hir_util::is_variant_pat(
                            tcx,
                            typeck,
                            let_expr.pat,
                            LangItem::ResultOk,
                        );
                    }
                    return true;
                }
                _ => return true,
            },
            Node::LetStmt(local) => {
                let ignored_binding = matches!(
                    local.pat.kind,
                    PatKind::Binding(_, _, ident, None) if ident.as_str().starts_with('_')
                );
                return local.els.is_some()
                    || (!matches!(local.pat.kind, PatKind::Wild) && !ignored_binding);
            }
            Node::Block(block) => return block.expr.is_some_and(|tail| tail.hir_id == child),
            Node::Arm(arm) => return arm.body.hir_id == child,
            Node::Stmt(stmt) => return !matches!(stmt.kind, StmtKind::Semi(_)),
            _ => return false,
        }
    }
    false
}

fn is_benign_fallback_receiver<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    for _ in 0..4 {
        expr = hir_util::peel_await_and_drop(expr);
        match expr.kind {
            ExprKind::MethodCall(seg, receiver, _, _) => {
                let name = seg.ident.as_str();
                if matches!(name, "map" | "and_then" | "map_err") {
                    expr = receiver;
                    continue;
                }
                if let Some(did) = typeck.type_dependent_def_id(expr.hir_id) {
                    if matches!(name, "canonicalize" | "metadata" | "symlink_metadata")
                        && tcx.crate_name(did.krate) == sym::std
                    {
                        return true;
                    }
                    if paths::lookup_call(
                        tcx,
                        Some(typeck),
                        did,
                        expr,
                        &models.silent_error.optional_api,
                    )
                    .is_some()
                    {
                        return true;
                    }
                }
                return false;
            }
            ExprKind::Call(callee, args) => {
                if let Some(did) = paths::fn_def(typeck, callee) {
                    let krate = tcx.crate_name(did.krate);
                    let name = tcx.item_name(did);
                    if krate == sym::std
                        && (matches!(
                            name.as_str(),
                            "available_parallelism"
                                | "canonicalize"
                                | "metadata"
                                | "symlink_metadata"
                        ) || (name.as_str() == "absolute" && in_module(tcx, did, "path")))
                    {
                        return true;
                    }
                    if matches!(krate.as_str(), "fs_err" | "dunce")
                        && name.as_str() == "canonicalize"
                    {
                        return true;
                    }
                    if krate.as_str() == "serde_json"
                        && matches!(name.as_str(), "to_string" | "to_string_pretty" | "to_vec")
                        && args
                            .first()
                            .is_some_and(|arg| is_serde_json_value(tcx, typeck, arg))
                    {
                        return true;
                    }
                    if paths::lookup_call(
                        tcx,
                        Some(typeck),
                        did,
                        expr,
                        &models.silent_error.optional_api,
                    )
                    .is_some()
                    {
                        return true;
                    }
                }
                return false;
            }
            _ => return false,
        }
    }
    false
}

fn is_serde_json_value<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let ty = typeck.expr_ty_adjusted(expr).peel_refs();
    matches!(
        ty.kind(),
        ty::Adt(adt, _)
            if tcx.crate_name(adt.did().krate).as_str() == "serde_json"
                && tcx.item_name(adt.did()).as_str() == "Value"
    )
}

fn is_error_sentinel_expr(expr: &Expr<'_>) -> bool {
    let ExprKind::Path(ref qpath) = expr.kind else {
        return false;
    };
    let last = match qpath {
        QPath::Resolved(_, path) => path.segments.last().map(|s| s.ident.as_str()),
        QPath::TypeRelative(_, seg) => Some(seg.ident.as_str()),
    };
    last.is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("error") || lower.contains("invalid") || lower.contains("unknown")
    })
}

/// `|_| panic!(..)` / `|_| std::process::exit(1)`: a diverging closure terminates rather than
/// silently fabricating a fallback value. Excludes closures with `return value` (whose `Ret` expr
/// has type `!` while the closure itself returns `value`).
fn closure_diverges<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &Expr<'_>,
) -> bool {
    let ExprKind::Closure(closure) = expr.kind else {
        return false;
    };
    let value = tcx.hir_body(closure.body).value;
    typeck.hir_owner == value.hir_id.owner
        && matches!(typeck.expr_ty(value).kind(), ty::Never)
        && !expr_contains_ret(value)
}

fn expr_contains_ret<'tcx>(expr: &'tcx Expr<'tcx>) -> bool {
    let mut finder = RetFinder {
        filter: None,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
}

/// `|_| Err(..)`: the failure of an outer wrapper (a join, a budget) becomes a typed error.
fn closure_returns_err<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &Expr<'_>,
) -> bool {
    let ExprKind::Closure(closure) = expr.kind else {
        return false;
    };
    let mut value = tcx.hir_body(closure.body).value;
    while let ExprKind::Block(block, _) = value.kind {
        match (block.stmts, block.expr) {
            ([], Some(tail)) => value = tail,
            _ => break,
        }
    }
    hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultErr)
}

/// `|_| ..` or `|_e| ..` where `_e` is not mentioned in the closure's source.
fn closure_ignores_param(tcx: TyCtxt<'_>, expr: &Expr<'_>) -> bool {
    let ExprKind::Closure(closure) = expr.kind else {
        return false;
    };
    let body = tcx.hir_body(closure.body);
    let Some(param) = body.params.first() else {
        return false;
    };
    pat_is_ignored(tcx, param.pat, body.value.span)
}

/// `_`, or a `_`-prefixed binding that the source of `scope` never mentions (a mention inside a
/// macro that expands to nothing still counts as a use).
fn pat_is_ignored(tcx: TyCtxt<'_>, pat: &Pat<'_>, scope: Span) -> bool {
    match pat.kind {
        PatKind::Wild => true,
        PatKind::Binding(_, _, ident, None) => {
            ident.as_str().starts_with('_')
                && !tcx
                    .sess
                    .source_map()
                    .span_to_snippet(scope)
                    .is_ok_and(|text| mentions(&text, ident.as_str()))
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SilentArmKind {
    Control,
    Fallback,
}

/// First silent `Err(_)` arm in `arms`, respecting earlier guarded/propagating `Err` arms and
/// benign fallback receivers (`canonicalize`, `metadata`, ...).
pub fn find_silent_err_arm<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    scrutinee: &'tcx Expr<'tcx>,
    arms: &'tcx [Arm<'tcx>],
    models: &ActiveModels,
) -> Option<&'tcx Arm<'tcx>> {
    for (idx, arm) in arms.iter().enumerate() {
        let Some(kind) = silent_err_arm_kind(tcx, typeck, arm) else {
            continue;
        };
        if kind == SilentArmKind::Fallback
            && is_benign_fallback_receiver(tcx, typeck, scrutinee, models)
        {
            continue;
        }
        // Do not flag a trailing catch-all `Err(_) => {}` / `continue` when an earlier `Err` arm
        // in the same `match` has a guard or propagates/returns an `Err`.
        let handled_earlier = arms[..idx].iter().any(|earlier| {
            pat_matches_result_err(tcx, typeck, earlier.pat)
                && (earlier.guard.is_some() || arm_propagates_err(tcx, typeck, earlier))
        });
        if handled_earlier {
            continue;
        }
        return Some(arm);
    }
    None
}

/// `Err(_) => {}` / `=> ()` / `=> continue` / `=> return`, `Err(_) => return Ok(..)` /
/// `return Default::default()` / `Vec::new()` / `String::new()`, and expression-position
/// `Err(_) => Default::default()` / `Vec::new()` / `String::new()` / `Ok(..)`, which turn a
/// failure into success. Judged on HIR plus source comments/compiled-out macros, so a logging
/// macro that expands to nothing or a comment stating intent makes the arm deliberate.
/// (`Err(_) => return None` / `=> None` is left alone: in a function returning `Option`, `None`
/// already is the failure.)
fn silent_err_arm_kind<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    arm: &'tcx Arm<'tcx>,
) -> Option<SilentArmKind> {
    if arm.guard.is_some() || !hir_util::is_variant_pat(tcx, typeck, arm.pat, LangItem::ResultErr) {
        return None;
    }
    let PatKind::TupleStruct(_, [only], _) = arm.pat.kind else {
        return None;
    };
    if !pat_is_ignored(tcx, only, arm.body.span) || arm.body.span.from_expansion() {
        return None;
    }
    let inner = uncommented_block_inner(tcx, arm.body.span)?;
    if is_empty_continue_or_bare_return(arm.body) {
        // Guard against a logging macro that expanded to nothing in HIR (`{ trace!("..."); }`).
        let ok = matches!(
            inner.as_str(),
            "" | "()" | "{}" | "continue" | "continue;" | "return" | "return;"
        ) || (starts_with_keyword(&inner, "continue")
            && !inner.trim_end_matches(';').contains(';'));
        return ok.then_some(SilentArmKind::Control);
    }
    // Single `return value` in HIR; ensure no compiled-out macro preceded `return` in source.
    if let Some(value) = returned_value(arm.body) {
        if starts_with_keyword(&inner, "return")
            && (hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultOk)
                || is_default_or_empty_call(tcx, typeck, value))
        {
            return Some(SilentArmKind::Fallback);
        }
        return None;
    }
    // Single-expression fallback value (never multi-statement blocks, `None`, or `Ok((input, None))`).
    if !inner.contains(';')
        && let Some(value) = single_expr_body(arm.body)
        && (is_unit_ok(tcx, typeck, value) || is_default_or_empty_call(tcx, typeck, value))
    {
        return Some(SilentArmKind::Fallback);
    }
    None
}

/// Source text inside `span` with comments and outer `{ ... }` stripped, or `None` when comments
/// already state intent.
fn uncommented_block_inner(tcx: TyCtxt<'_>, span: Span) -> Option<String> {
    let text = tcx.sess.source_map().span_to_snippet(span).ok()?;
    let SplitSource { code, comments } = split_comments(&text);
    if states_intent(&comments) {
        return None;
    }
    let code = code.trim();
    let inner = code
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(code)
        .trim();
    Some(inner.to_owned())
}

fn is_silent_control_or_return<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    inner: &str,
) -> bool {
    match expr.kind {
        ExprKind::Continue(_) => {
            starts_with_keyword(inner, "continue") && !inner.trim_end_matches(';').contains(';')
        }
        ExprKind::Ret(None) => matches!(inner, "return" | "return;"),
        ExprKind::Ret(Some(value)) => {
            starts_with_keyword(inner, "return")
                && (hir_util::is_lang_ctor(tcx, typeck, value, LangItem::ResultOk)
                    || is_default_or_empty_call(tcx, typeck, value))
        }
        _ => false,
    }
}

fn is_unit_ok<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    hir_util::is_lang_ctor(tcx, typeck, expr, LangItem::ResultOk)
        && matches!(expr.kind, ExprKind::Call(_, [arg]) if matches!(arg.kind, ExprKind::Tup([])))
}

fn starts_with_keyword(text: &str, keyword: &str) -> bool {
    text.strip_prefix(keyword)
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

fn is_empty_continue_or_bare_return(body: &Expr<'_>) -> bool {
    match body.kind {
        ExprKind::Tup([]) | ExprKind::Continue(_) | ExprKind::Ret(None) => true,
        ExprKind::Block(block, None) => match (block.stmts, block.expr) {
            ([], None) => true,
            ([], Some(tail)) => is_empty_continue_or_bare_return(tail),
            ([stmt], None) => match stmt.kind {
                StmtKind::Semi(expr) | StmtKind::Expr(expr) => {
                    is_empty_continue_or_bare_return(expr)
                }
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

fn single_expr_body<'tcx>(body: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    match body.kind {
        ExprKind::Block(block, None) => match (block.stmts, block.expr) {
            ([], Some(tail)) => Some(tail),
            _ => None,
        },
        ExprKind::Block(_, Some(_)) => None,
        _ => Some(body),
    }
}

/// The value of `return value` when it is the whole arm body.
fn returned_value<'tcx>(body: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let expr = match body.kind {
        ExprKind::Block(block, _) => match (block.stmts, block.expr) {
            ([], Some(tail)) => tail,
            ([stmt], None) => match stmt.kind {
                StmtKind::Semi(expr) | StmtKind::Expr(expr) => expr,
                _ => return None,
            },
            _ => return None,
        },
        _ => body,
    };
    match expr.kind {
        ExprKind::Ret(Some(value)) => Some(value),
        _ => None,
    }
}

fn is_default_or_empty_call(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    let ExprKind::Call(callee, []) = expr.kind else {
        return false;
    };
    let Some(did) = paths::fn_def(typeck, callee) else {
        return false;
    };
    let trait_did = hir_util::assoc_trait(tcx, did);
    if trait_did.is_some_and(|tr| tcx.is_diagnostic_item(sym::Default, tr)) {
        return true;
    }
    tcx.item_name(did).as_str() == "new"
        && hir_util::inherent_impl_adt(tcx, did).is_some_and(|adt| {
            tcx.is_diagnostic_item(sym::Vec, adt) || tcx.lang_items().string() == Some(adt)
        })
}
