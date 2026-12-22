//! Discards whose failure shows elsewhere or says nothing new.

use rustc_hir::def::{CtorOf, DefKind, Res};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Expr, ExprKind, Node, Stmt, StmtKind};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{TyCtxt, TypeckResults};
use rustc_span::BytePos;

use super::discards::discarded_stmt_expr;
use crate::panics::places::Place;
use crate::{hir_util, paths};

const MAKE_DIR: &[&str] = &[
    "std::fs::create_dir",
    "std::fs::create_dir_all",
    "tokio::fs::create_dir",
    "tokio::fs::create_dir_all",
];

const MAKE_FILE: &[&str] = &[
    "std::fs::File::create",
    "std::fs::File::create_new",
    "std::fs::OpenOptions::open",
    "std::fs::write",
    "tokio::fs::File::create",
    "tokio::fs::File::create_new",
    "tokio::fs::OpenOptions::open",
    "tokio::fs::write",
];

const KILL: &[&str] = &[
    "std::process::Child::kill",
    "tokio::process::Child::kill",
    "tokio::process::Child::start_kill",
];

const WAIT: &[&str] = &["std::process::Child::wait", "tokio::process::Child::wait"];

/// Whether dropping the error of `expr`, the value `stmt` discards, loses nothing:
///
/// - `let _ = fs::create_dir_all(parent);` before the function creates a file: without the
///   directory that fails too, and says so.
/// - `let _ = child.kill();`, which fails when the child is gone already, and the
///   `let _ = child.wait();` that reaps it afterwards.
pub(super) fn shows_elsewhere<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    stmt: &'tcx Stmt<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let calls = |expr: &Expr<'_>, table| {
        hir_util::call_def_id(typeck, expr).is_some_and(|did| paths::matches(tcx, did, table))
    };
    let call = hir_util::peel_await_and_drop(expr);
    if calls(call, KILL) {
        return true;
    }
    if calls(call, WAIT) {
        return follows_kill(tcx, typeck, stmt, call);
    }
    if !calls(call, MAKE_DIR) {
        return false;
    }
    let Some(body) = tcx.hir_maybe_body_owned_by(typeck.hir_owner.def_id) else {
        return false;
    };
    let mut later = FileMade {
        tcx,
        typeck,
        after: stmt.span.hi(),
        found: false,
    };
    later.visit_expr(body.value);
    later.found
}

fn follows_kill<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    stmt: &Stmt<'tcx>,
    wait: &Expr<'tcx>,
) -> bool {
    let child = |call: &Expr<'tcx>| match call.kind {
        ExprKind::MethodCall(_, receiver, ..) => Place::of(receiver),
        _ => None,
    };
    let (Some(waited), Node::Block(block)) = (child(wait), tcx.parent_hir_node(stmt.hir_id)) else {
        return false;
    };
    block
        .stmts
        .iter()
        .take_while(|earlier| earlier.hir_id != stmt.hir_id)
        .any(|earlier| {
            let value = discarded_stmt_expr(tcx, typeck, earlier).or(match earlier.kind {
                StmtKind::Semi(expr) | StmtKind::Expr(expr) => Some(expr),
                _ => None,
            });
            value
                .map(hir_util::peel_await_and_drop)
                .is_some_and(|call| {
                    hir_util::call_def_id(typeck, call)
                        .is_some_and(|did| paths::matches(tcx, did, KILL))
                        && child(call).as_ref() == Some(&waited)
                })
        })
}

/// Looks for a file that the code after a place creates without dropping that error as well.
struct FileMade<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'a TypeckResults<'tcx>,
    after: BytePos,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for FileMade<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_stmt(&mut self, stmt: &'tcx Stmt<'tcx>) {
        if discarded_stmt_expr(self.tcx, self.typeck, stmt).is_none() {
            intravisit::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        self.found |= expr.span.lo() >= self.after
            && hir_util::call_def_id(self.typeck, expr)
                .is_some_and(|did| paths::matches(self.tcx, did, MAKE_FILE));
        if !self.found {
            intravisit::walk_expr(self, expr);
        }
    }
}

/// Whether the fallback of an `unwrap_or*` holds an enum variant for a failure, such as `Err(..)`
/// or `Literal::new(text, Kind::Err)`: the failure goes on as data.
pub(super) fn falls_back_to_an_error_variant<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    fallback: &'tcx Expr<'tcx>,
) -> bool {
    let mut value = match fallback.kind {
        ExprKind::Closure(closure) => tcx.hir_body(closure.body).value,
        _ => fallback,
    };
    while let ExprKind::Block(block, _) = value.kind
        && let Some(tail) = block.expr
    {
        value = tail;
    }
    let mut variants = ErrorVariant {
        tcx,
        typeck,
        found: false,
    };
    variants.visit_expr(value);
    variants.found
}

struct ErrorVariant<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'a TypeckResults<'tcx>,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for ErrorVariant<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if let ExprKind::Path(ref qpath) = expr.kind
            && self.typeck.hir_owner == expr.hir_id.owner
            && let Res::Def(DefKind::Ctor(CtorOf::Variant, _), ctor) =
                self.typeck.qpath_res(qpath, expr.hir_id)
        {
            let variant = self.tcx.item_name(self.tcx.parent(ctor));
            self.found |= matches!(variant.as_str(), "Err" | "Error");
        }
        intravisit::walk_expr(self, expr);
    }
}
