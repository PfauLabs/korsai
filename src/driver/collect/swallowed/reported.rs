//! Functions that deal with a failure themselves and return a bare `Err(())` as a flag for it.

use rustc_attr_ir::LangItem;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Block, Expr, ExprKind, HirId, MatchSource, Stmt, StmtKind};
use rustc_middle::ty::{Ty, TyCtxt, TypeckResults};

use crate::hir_util;

/// Whether `expr` calls a function of this crate that returns `Result<_, ()>` and does something
/// about every failure before it returns: it hands the failure to a reporter, records it or logs
/// it. The caller then has nothing left to lose.
pub(super) fn callee_reports<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &Expr<'tcx>,
    error: Ty<'tcx>,
) -> bool {
    if !error.is_unit() {
        return false;
    }
    let Some(callee) = hir_util::call_def_id(typeck, hir_util::peel_await_and_drop(expr))
        .and_then(rustc_hir::def_id::DefId::as_local)
    else {
        return false;
    };
    let Some(body) = tcx.hir_maybe_body_owned_by(callee) else {
        return false;
    };
    let mut scan = FailurePaths {
        tcx,
        typeck: tcx.typeck(callee),
        after_work: Vec::new(),
        reports: false,
        silent: false,
    };
    scan.visit_expr(body.value);
    scan.reports && !scan.silent
}

struct FailurePaths<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    /// The `Err(())` expressions that follow a call in their block.
    after_work: Vec<HirId>,
    reports: bool,
    silent: bool,
}

impl FailurePaths<'_> {
    fn is_err(&self, expr: &Expr<'_>) -> bool {
        matches!(expr.kind, ExprKind::Call(..))
            && hir_util::is_lang_ctor(self.tcx, self.typeck, expr, LangItem::ResultErr)
    }

    /// `self.report(..);`, or a logging macro.
    fn is_work(&self, stmt: &Stmt<'_>) -> bool {
        match stmt.kind {
            StmtKind::Semi(expr) | StmtKind::Expr(expr) => {
                expr.span.from_expansion()
                    || (matches!(expr.kind, ExprKind::Call(..) | ExprKind::MethodCall(..))
                        && !self.is_err(expr))
            }
            _ => false,
        }
    }

    fn works(&self, expr: &Expr<'_>) -> bool {
        match expr.kind {
            ExprKind::Block(block, _) => {
                block.stmts.iter().any(|stmt| self.is_work(stmt))
                    || block.expr.is_some_and(|tail| self.works(tail))
            }
            // The branch of a statement `if`, without a `;`: `{ self.report(..) }`.
            ExprKind::Call(..) | ExprKind::MethodCall(..) => {
                self.typeck.expr_ty(expr).is_unit() && !self.is_err(expr)
            }
            _ => false,
        }
    }

    /// `result.is_err()`, or `let Err(..) = result`.
    fn tests_for_err(&self, cond: &Expr<'_>) -> bool {
        match hir_util::peel_await_and_drop(cond).kind {
            ExprKind::MethodCall(method, ..) => method.ident.as_str() == "is_err",
            ExprKind::Let(tested) => {
                hir_util::is_variant_pat(self.tcx, self.typeck, tested.pat, LangItem::ResultErr)
            }
            _ => false,
        }
    }
}

impl<'tcx> Visitor<'tcx> for FailurePaths<'tcx> {
    fn visit_block(&mut self, block: &'tcx Block<'tcx>) {
        let mut worked = false;
        for stmt in block.stmts {
            if let StmtKind::Semi(expr) | StmtKind::Expr(expr) = stmt.kind
                && let ExprKind::Ret(Some(value)) = expr.kind
                && worked
            {
                self.after_work.push(value.hir_id);
            }
            worked |= self.is_work(stmt);
        }
        if worked && let Some(tail) = block.expr {
            let value = match tail.kind {
                ExprKind::Ret(Some(value)) => value,
                _ => tail,
            };
            self.after_work.push(value.hir_id);
        }
        intravisit::walk_block(self, block);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::If(cond, then, _) if self.tests_for_err(cond) => {
                self.reports |= self.works(then);
            }
            ExprKind::Match(_, _, MatchSource::TryDesugar(_)) => self.silent = true,
            ExprKind::Match(_, arms, MatchSource::Normal) => {
                self.reports |= arms.iter().any(|arm| {
                    hir_util::is_variant_pat(self.tcx, self.typeck, arm.pat, LangItem::ResultErr)
                        && self.works(arm.body)
                });
            }
            ExprKind::MethodCall(method, ..) => match method.ident.as_str() {
                "inspect_err" => self.reports = true,
                "ok_or" => self.silent = true,
                _ => {}
            },
            ExprKind::Call(..) if self.is_err(expr) => {
                if self.after_work.contains(&expr.hir_id) {
                    self.reports = true;
                } else {
                    self.silent = true;
                }
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}
