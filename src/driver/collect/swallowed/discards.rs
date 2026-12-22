//! The statements that throw a value away.

use rustc_hir::def::{DefKind, Res};
use rustc_hir::{Expr, ExprKind, HirId, Node, PatKind, Stmt, StmtKind};
use rustc_middle::ty::{TyCtxt, TypeckResults};
use rustc_span::sym;

use crate::hir_util;

/// The discarded expression of `let _ = expr;`, `let _unused = expr;`, `expr.ok();`, or
/// `mem::drop(expr);`.
pub(super) fn discarded_stmt_expr<'tcx>(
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

pub(super) fn is_mem_drop(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, callee: &Expr<'_>) -> bool {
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
pub(super) fn mentions(text: &str, name: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}
