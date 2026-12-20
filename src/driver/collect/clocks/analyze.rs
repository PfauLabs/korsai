use std::collections::HashSet;

use rustc_ast::LitKind;
use rustc_ast::token::TokenKind;
use rustc_ast::tokenstream::TokenTree;
use rustc_attr_ir::{AttrArgs, Attribute};
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    AssignOpKind, BinOpKind, Block, Expr, ExprKind, HirId, LoopSource, MatchSource, Node, PatKind,
    QPath, StmtKind, UnOp,
};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{ExpnKind, MacroKind, Span, sym};

use korsai::models::schema::ActiveModels;

use crate::{errors, hir_util, paths};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// A real wait: the test synchronizes on wall-clock time.
    Sleep,
    /// A real timestamp: flaky only when a measurement from it is asserted on.
    Now,
    /// `tokio::time::pause` / `advance`: Tokio's clock is fake from here on.
    Fake,
}

const STD_CLOCKS: &[(&str, Clock)] = &[
    ("std::thread::sleep", Clock::Sleep),
    ("std::thread::sleep_ms", Clock::Sleep),
    ("std::thread::park_timeout", Clock::Sleep),
    ("std::time::Instant::now", Clock::Now),
    ("std::time::SystemTime::now", Clock::Now),
];

pub fn keeping_time<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    def_id: DefId,
    call: &Expr<'_>,
    models: &ActiveModels,
) -> Option<(String, Clock)> {
    if tcx.crate_name(def_id.krate) == sym::std
        && let Some(&(path, clock)) = paths::lookup(tcx, def_id, STD_CLOCKS, |(path, _)| path)
    {
        return Some((path.to_owned(), clock));
    }
    if let Some(pat) = paths::lookup_call(tcx, typeck, def_id, call, &models.time_in_test.sleep) {
        return Some((paths::display_matched_call(tcx, def_id, pat), Clock::Sleep));
    }
    if let Some(pat) = paths::lookup_call(tcx, typeck, def_id, call, &models.time_in_test.now) {
        return Some((paths::display_matched_call(tcx, def_id, pat), Clock::Now));
    }
    if let Some(pat) = paths::lookup_call(tcx, typeck, def_id, call, &models.time_in_test.fake) {
        return Some((paths::display_matched_call(tcx, def_id, pat), Clock::Fake));
    }
    None
}

pub fn is_tokio_start_paused_true<'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: DefId,
    args: &[Expr<'tcx>],
) -> bool {
    if tcx.crate_name(def_id.krate).as_str() != "tokio"
        || tcx.item_name(def_id).as_str() != "start_paused"
    {
        return false;
    }
    matches!(
        args.first().map(|arg| &arg.kind),
        Some(ExprKind::Lit(lit)) if matches!(lit.node, LitKind::Bool(true))
    )
}

/// `start.elapsed()` or `later.duration_since(start)` on a std or modeled clock (a
/// `duration_since(UNIX_EPOCH)` timestamp is a nonce, not a measurement).
pub fn is_measurement(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    args: &[Expr<'_>],
    models: &ActiveModels,
) -> bool {
    let krate = tcx.crate_name(def_id.krate);
    let known_clock = krate == sym::std || is_modeled_clock_owner(tcx, def_id, models);
    if !known_clock {
        return false;
    }
    match tcx.item_name(def_id).as_str() {
        "elapsed" => true,
        "duration_since"
        | "checked_duration_since"
        | "saturating_duration_since"
        | "signed_duration_since" => !args.first().is_some_and(references_unix_epoch),
        _ => false,
    }
}

fn is_modeled_clock_owner(tcx: TyCtxt<'_>, def_id: DefId, models: &ActiveModels) -> bool {
    if models.time_in_test.clocks.is_empty() {
        return false;
    }
    let krate = tcx.crate_name(def_id.krate);
    if models.time_in_test.clocks.contains(krate.as_str()) {
        return true;
    }
    let Some(parent) = tcx.opt_parent(def_id) else {
        return false;
    };
    if matches!(tcx.def_kind(parent), DefKind::Impl { .. }) {
        let self_ty = tcx
            .type_of(parent)
            .instantiate_identity()
            .skip_normalization();
        if let ty::Adt(adt, _) = self_ty.peel_refs().kind() {
            return paths::lookup_set(tcx, adt.did(), &models.time_in_test.clocks).is_some();
        }
    }
    false
}

/// Whether the expression sits inside an `assert!`-family macro (`assert_eq!`,
/// `debug_assert!`, `pretty_assertions::assert_eq!`, ...).
pub fn in_assertion(tcx: TyCtxt<'_>, hir_id: HirId) -> bool {
    for (_, node) in tcx.hir_parent_iter(hir_id).take(24) {
        match node {
            Node::Expr(expr) if from_assert_macro(expr.span) => return true,
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            _ => {}
        }
    }
    false
}

fn from_assert_macro(span: Span) -> bool {
    hir_util::expn_chain(span, 8).any(|expn| {
        matches!(
            expn.kind,
            ExpnKind::Macro(MacroKind::Bang, name)
                if name.as_str().starts_with("assert")
                    || name.as_str().starts_with("debug_assert")
        )
    })
}

/// The local a measurement is stored in: `let took = start.elapsed().as_millis();`.
pub fn measured_binding(tcx: TyCtxt<'_>, hir_id: HirId) -> Option<HirId> {
    for (_, node) in tcx.hir_parent_iter(hir_id).take(8) {
        match node {
            Node::Expr(_) => {}
            Node::LetStmt(local) => {
                return match local.pat.kind {
                    PatKind::Binding(_, binding, _, None) => Some(binding),
                    _ => None,
                };
            }
            _ => return None,
        }
    }
    None
}

fn references_unix_epoch(expr: &Expr<'_>) -> bool {
    match &expr.kind {
        ExprKind::Path(qpath) => last_segment_name(qpath) == Some("UNIX_EPOCH"),
        ExprKind::AddrOf(_, _, inner) | ExprKind::DropTemps(inner) => references_unix_epoch(inner),
        _ => false,
    }
}

pub fn waits_zero(args: &[Expr<'_>]) -> bool {
    args.last().is_some_and(written_zero)
}

fn written_zero(expr: &Expr<'_>) -> bool {
    match &expr.kind {
        ExprKind::Lit(lit) => match lit.node {
            LitKind::Int(val, _) => val.get() == 0,
            LitKind::Float(sym, _) => {
                let s = sym.as_str();
                s.contains('0') && s.bytes().all(|b| matches!(b, b'0' | b'.' | b'_'))
            }
            _ => false,
        },
        ExprKind::Path(qpath) => {
            last_segment_name(qpath).is_some_and(|name| matches!(name, "ZERO" | "zero"))
        }
        ExprKind::Field(_, ident) => matches!(ident.as_str(), "ZERO" | "zero"),
        ExprKind::Call(_, args) => matches!(args, [only] if written_zero(only)),
        ExprKind::DropTemps(inner) => written_zero(inner),
        _ => false,
    }
}

fn last_segment_name<'a>(qpath: &'a QPath<'a>) -> Option<&'a str> {
    match qpath {
        QPath::Resolved(_, path) => path.segments.last().map(|s| s.ident.as_str()),
        QPath::TypeRelative(_, seg) => Some(seg.ident.as_str()),
    }
}

/// `#[tokio::test(start_paused = true)]` (or any `#[...::test(..)]` with that argument), read
/// from the attribute's tokens.
pub fn starts_paused_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let Attribute::Tool { item, .. } = attr else {
            return false;
        };
        if item
            .path
            .segments
            .last()
            .is_none_or(|seg| seg.as_str() != "test")
        {
            return false;
        }
        let AttrArgs::Delimited(args) = &item.args else {
            return false;
        };
        let tokens: Vec<&TokenKind> = args
            .tokens
            .iter()
            .filter_map(|tree| match tree {
                TokenTree::Token(token, _) => Some(&token.kind),
                TokenTree::Delimited(..) => None,
            })
            .collect();
        tokens.windows(3).any(|window| {
            matches!(
                window,
                [TokenKind::Ident(key, _), TokenKind::Eq, TokenKind::Ident(value, _)]
                    if key.as_str() == "start_paused" && value.as_str() == "true"
            )
        })
    })
}

/// Real external/concurrent I/O where `#[tokio::test(start_paused = true)]` auto-advances
/// past in-flight work and fires timeouts prematurely.
pub fn real_io_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    def_id: DefId,
    call: &Expr<'_>,
    models: &ActiveModels,
) -> Option<String> {
    const STD_EXACT: &[&str] = &[
        "std::process::Command::spawn",
        "std::process::Command::output",
        "std::process::Command::status",
        "std::thread::spawn",
        "std::thread::Builder::spawn",
    ];
    if tcx.crate_name(def_id.krate) == sym::std {
        if let Some(&hit) = paths::lookup(tcx, def_id, STD_EXACT, |path| *path) {
            return Some(hit.to_owned());
        }
        if errors::in_module(tcx, def_id, "net")
            && let Some(ty) = paths::owner_name(tcx, def_id)
            && matches!(
                ty.as_str(),
                "TcpStream"
                    | "TcpListener"
                    | "TcpSocket"
                    | "UdpSocket"
                    | "UnixStream"
                    | "UnixListener"
                    | "UnixDatagram"
                    | "ToSocketAddrs"
            )
        {
            return Some(format!("std::net::{ty}::{}", tcx.item_name(def_id)));
        }
    }
    paths::lookup_call(tcx, typeck, def_id, call, &models.time_in_test.real_io)
        .map(|pat| paths::display_matched_call(tcx, def_id, pat))
}

/// Whether `hir_id` sits inside a bounded polling loop: a loop with a conditional early exit
/// (`break`/`return` or a non-time `while` condition) and a bound (an `elapsed`/`duration_since`/
/// `Instant::now` deadline check, an enclosing `tokio::time::timeout`, or a `for` range).
pub fn in_bounded_poll_loop<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    hir_id: HirId,
    models: &ActiveModels,
) -> bool {
    for (_, node) in tcx.hir_parent_iter(hir_id) {
        match node {
            Node::Expr(
                loop_expr @ Expr {
                    kind: ExprKind::Loop(block, _, source, _),
                    ..
                },
            ) => {
                if is_bounded_poll_loop(tcx, typeck, loop_expr, block, *source, models) {
                    return true;
                }
            }
            Node::Expr(Expr {
                kind: ExprKind::Closure(closure),
                ..
            }) if !hir_util::is_async_closure(closure.kind) => return false,
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            _ => {}
        }
    }
    false
}

fn is_bounded_poll_loop<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    loop_expr: &'tcx Expr<'tcx>,
    block: &'tcx Block<'tcx>,
    source: LoopSource,
    models: &ActiveModels,
) -> bool {
    match source {
        LoopSource::Loop => {
            let has_time_or_timeout = has_deadline_in_block(tcx, typeck, block, models)
                || enclosed_in_timeout(tcx, typeck, loop_expr.hir_id, models);
            if has_time_or_timeout && has_conditional_exit_block(block, &HashSet::new()) {
                return true;
            }
            let counters = stepped_int_locals_block(typeck, block);
            !counters.is_empty()
                && has_counter_exit_block(typeck, block, &counters)
                && has_conditional_exit_block(block, &counters)
        }
        LoopSource::While => {
            let Some(Expr {
                kind: ExprKind::If(cond, body, _),
                ..
            }) = loop_body_expr(block)
            else {
                return false;
            };
            let counters = stepped_int_locals_expr(typeck, body);
            let has_counter_bound = !counters.is_empty()
                && (expr_compares_any(cond, &counters)
                    || has_counter_exit_expr(typeck, body, &counters));
            let bounded = has_deadline_in_expr(tcx, typeck, cond, models)
                || has_deadline_in_expr(tcx, typeck, body, models)
                || has_counter_bound
                || enclosed_in_timeout(tcx, typeck, loop_expr.hir_id, models);
            let exits_on_condition = (!is_pure_time_cond(tcx, typeck, cond, models)
                && !is_pure_counter_cond(cond, &counters))
                || has_conditional_exit_expr(body, &counters);
            bounded && exits_on_condition
        }
        LoopSource::ForLoop => for_loop_body(block)
            .is_some_and(|body| has_conditional_exit_expr(body, &HashSet::new())),
    }
}

fn loop_body_expr<'tcx>(block: &'tcx Block<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    block.expr.or_else(|| {
        block.stmts.last().and_then(|stmt| match stmt.kind {
            StmtKind::Semi(expr) | StmtKind::Expr(expr) => Some(expr),
            _ => None,
        })
    })
}

/// The user-written body of a desugared `for` loop (`Match(next, [None => break, Some => body])`).
fn for_loop_body<'tcx>(block: &'tcx Block<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let inner = loop_body_expr(block)?;
    let ExprKind::Match(_, arms, MatchSource::ForLoopDesugar) = inner.kind else {
        return None;
    };
    arms.iter()
        .find(|arm| !matches!(arm.body.kind, ExprKind::Break(..)))
        .map(|arm| arm.body)
}

fn has_conditional_exit_block<'tcx>(
    block: &'tcx Block<'tcx>,
    skip_counters: &HashSet<HirId>,
) -> bool {
    let mut finder = ConditionalExit {
        skip_counters,
        in_branch: false,
        found: false,
    };
    finder.visit_block(block);
    finder.found
}

fn has_conditional_exit_expr<'tcx>(expr: &'tcx Expr<'tcx>, skip_counters: &HashSet<HirId>) -> bool {
    let mut finder = ConditionalExit {
        skip_counters,
        in_branch: false,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
}

struct ConditionalExit<'a> {
    skip_counters: &'a HashSet<HirId>,
    in_branch: bool,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for ConditionalExit<'_> {
    fn visit_stmt(&mut self, stmt: &'tcx rustc_hir::Stmt<'tcx>) {
        if self.found {
            return;
        }
        if let StmtKind::Let(local) = stmt.kind
            && let Some(els) = local.els
        {
            if let Some(init) = local.init {
                self.visit_expr(init);
            }
            let prev = self.in_branch;
            self.in_branch = true;
            self.visit_block(els);
            self.in_branch = prev;
            return;
        }
        intravisit::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found {
            return;
        }
        match expr.kind {
            ExprKind::Break(..) | ExprKind::Ret(..) if self.in_branch => {
                self.found = true;
            }
            ExprKind::If(cond, then, otherwise) => {
                self.visit_expr(cond);
                let prev = self.in_branch;
                if !is_pure_counter_cond(cond, self.skip_counters) {
                    self.in_branch = true;
                }
                self.visit_expr(then);
                if let Some(otherwise) = otherwise {
                    self.visit_expr(otherwise);
                }
                self.in_branch = prev;
            }
            ExprKind::Match(scrutinee, arms, MatchSource::Normal) => {
                self.visit_expr(scrutinee);
                let prev = self.in_branch;
                self.in_branch = true;
                for arm in arms {
                    self.visit_expr(arm.body);
                }
                self.in_branch = prev;
            }
            // Do not cross into nested loops or non-async closures.
            ExprKind::Loop(..) | ExprKind::Closure(..) => {}
            _ => intravisit::walk_expr(self, expr),
        }
    }
}

fn local_id(mut expr: &Expr<'_>) -> Option<HirId> {
    loop {
        match expr.kind {
            ExprKind::DropTemps(inner) => expr = inner,
            ExprKind::Path(QPath::Resolved(None, path)) => {
                return match path.res {
                    Res::Local(local) => Some(local),
                    _ => None,
                };
            }
            _ => return None,
        }
    }
}

fn is_int_expr(typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    typeck.hir_owner == expr.hir_id.owner && typeck.expr_ty(expr).is_integral()
}

fn steps_local(expr: &Expr<'_>, local: HirId) -> bool {
    match expr.kind {
        ExprKind::DropTemps(inner) => steps_local(inner, local),
        ExprKind::Binary(op, left, right) => match op.node {
            BinOpKind::Add => local_id(left) == Some(local) || local_id(right) == Some(local),
            BinOpKind::Sub => local_id(left) == Some(local),
            _ => false,
        },
        ExprKind::MethodCall(seg, recv, _, _) => {
            if matches!(
                seg.ident.as_str(),
                "saturating_add"
                    | "wrapping_add"
                    | "checked_add"
                    | "saturating_sub"
                    | "wrapping_sub"
                    | "checked_sub"
            ) {
                local_id(recv) == Some(local)
            } else {
                matches!(seg.ident.as_str(), "unwrap_or" | "unwrap_or_else")
                    && steps_local(recv, local)
            }
        }
        _ => false,
    }
}

struct SteppedLocals<'a, 'tcx> {
    typeck: &'a TypeckResults<'tcx>,
    locals: HashSet<HirId>,
}

impl<'tcx> Visitor<'tcx> for SteppedLocals<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::AssignOp(op, target, _)
                if matches!(op.node, AssignOpKind::AddAssign | AssignOpKind::SubAssign)
                    && is_int_expr(self.typeck, target) =>
            {
                if let Some(local) = local_id(target) {
                    self.locals.insert(local);
                }
            }
            ExprKind::Assign(target, value, _) if is_int_expr(self.typeck, target) => {
                if let Some(local) = local_id(target)
                    && steps_local(value, local)
                {
                    self.locals.insert(local);
                }
            }
            ExprKind::Loop(..) => return,
            ExprKind::Closure(closure) if !hir_util::is_async_closure(closure.kind) => return,
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}

fn stepped_int_locals_block<'tcx>(
    typeck: &TypeckResults<'tcx>,
    block: &'tcx Block<'tcx>,
) -> HashSet<HirId> {
    let mut finder = SteppedLocals {
        typeck,
        locals: HashSet::new(),
    };
    finder.visit_block(block);
    finder.locals
}

fn stepped_int_locals_expr<'tcx>(
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> HashSet<HirId> {
    let mut finder = SteppedLocals {
        typeck,
        locals: HashSet::new(),
    };
    finder.visit_expr(expr);
    finder.locals
}

fn expr_mentions_any<'tcx>(expr: &'tcx Expr<'tcx>, locals: &HashSet<HirId>) -> bool {
    struct Mentions<'a> {
        locals: &'a HashSet<HirId>,
        found: bool,
    }
    impl<'tcx> Visitor<'tcx> for Mentions<'_> {
        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            if self.found {
                return;
            }
            if let Some(local) = local_id(expr)
                && self.locals.contains(&local)
            {
                self.found = true;
                return;
            }
            if matches!(expr.kind, ExprKind::Loop(..) | ExprKind::Closure(..)) {
                return;
            }
            intravisit::walk_expr(self, expr);
        }
    }
    let mut finder = Mentions {
        locals,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
}

fn is_comparison(op: BinOpKind) -> bool {
    matches!(
        op,
        BinOpKind::Lt
            | BinOpKind::Le
            | BinOpKind::Gt
            | BinOpKind::Ge
            | BinOpKind::Eq
            | BinOpKind::Ne
    )
}

fn expr_compares_any<'tcx>(expr: &'tcx Expr<'tcx>, locals: &HashSet<HirId>) -> bool {
    struct Compares<'a> {
        locals: &'a HashSet<HirId>,
        found: bool,
    }
    impl<'tcx> Visitor<'tcx> for Compares<'_> {
        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            if self.found {
                return;
            }
            if let ExprKind::Binary(op, left, right) = expr.kind
                && is_comparison(op.node)
                && (expr_mentions_any(left, self.locals) || expr_mentions_any(right, self.locals))
            {
                self.found = true;
                return;
            }
            if matches!(expr.kind, ExprKind::Loop(..) | ExprKind::Closure(..)) {
                return;
            }
            intravisit::walk_expr(self, expr);
        }
    }
    let mut finder = Compares {
        locals,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
}

fn is_pure_counter_cond<'tcx>(mut cond: &'tcx Expr<'tcx>, locals: &HashSet<HirId>) -> bool {
    if locals.is_empty() {
        return false;
    }
    loop {
        match cond.kind {
            ExprKind::DropTemps(inner) | ExprKind::Unary(UnOp::Not, inner) => cond = inner,
            ExprKind::Binary(op, left, right) => {
                return match op.node {
                    BinOpKind::And | BinOpKind::Or => {
                        is_pure_counter_cond(left, locals) && is_pure_counter_cond(right, locals)
                    }
                    other if is_comparison(other) => {
                        expr_mentions_any(left, locals) || expr_mentions_any(right, locals)
                    }
                    _ => false,
                };
            }
            _ => return false,
        }
    }
}

fn is_terminating(typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    typeck.hir_owner == expr.hir_id.owner && typeck.expr_ty(expr).is_never()
}

struct CounterExit<'a, 'tcx> {
    typeck: &'a TypeckResults<'tcx>,
    counters: &'a HashSet<HirId>,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for CounterExit<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found {
            return;
        }
        match expr.kind {
            ExprKind::If(cond, then, otherwise) => {
                if expr_compares_any(cond, self.counters)
                    && (is_terminating(self.typeck, then)
                        || otherwise.is_some_and(|els| is_terminating(self.typeck, els)))
                {
                    self.found = true;
                    return;
                }
            }
            ExprKind::Match(_, arms, MatchSource::Normal) => {
                for arm in arms {
                    if arm
                        .guard
                        .is_some_and(|guard| expr_compares_any(guard, self.counters))
                        && is_terminating(self.typeck, arm.body)
                    {
                        self.found = true;
                        return;
                    }
                }
            }
            ExprKind::Loop(..) => return,
            ExprKind::Closure(closure) if !hir_util::is_async_closure(closure.kind) => return,
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}

fn has_counter_exit_block<'tcx>(
    typeck: &TypeckResults<'tcx>,
    block: &'tcx Block<'tcx>,
    counters: &HashSet<HirId>,
) -> bool {
    let mut finder = CounterExit {
        typeck,
        counters,
        found: false,
    };
    finder.visit_block(block);
    finder.found
}

fn has_counter_exit_expr<'tcx>(
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    counters: &HashSet<HirId>,
) -> bool {
    let mut finder = CounterExit {
        typeck,
        counters,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
}

fn has_deadline_in_block<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    block: &'tcx Block<'tcx>,
    models: &ActiveModels,
) -> bool {
    let mut finder = DeadlineCheck {
        tcx,
        typeck,
        models,
        found: false,
    };
    finder.visit_block(block);
    finder.found
}

fn has_deadline_in_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let mut finder = DeadlineCheck {
        tcx,
        typeck,
        models,
        found: false,
    };
    finder.visit_expr(expr);
    finder.found
}

struct DeadlineCheck<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'a TypeckResults<'tcx>,
    models: &'a ActiveModels,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for DeadlineCheck<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found {
            return;
        }
        match expr.kind {
            ExprKind::MethodCall(_, receiver, args, _)
                if self.typeck.hir_owner == expr.hir_id.owner
                    && self
                        .typeck
                        .type_dependent_def_id(expr.hir_id)
                        .is_some_and(|did| {
                            is_measurement(self.tcx, did, args, self.models)
                                || is_wrapper_measurement(
                                    self.tcx,
                                    self.typeck,
                                    expr,
                                    receiver,
                                    did,
                                    args,
                                    self.models,
                                )
                        }) =>
            {
                self.found = true;
                return;
            }
            ExprKind::Call(callee, args)
                if paths::fn_def(self.typeck, callee).is_some_and(|did| {
                    matches!(
                        keeping_time(self.tcx, Some(self.typeck), did, expr, self.models),
                        Some((_, Clock::Now))
                    ) || is_wrapper_now(self.tcx, self.typeck, expr, did, args, self.models)
                }) =>
            {
                self.found = true;
                return;
            }
            ExprKind::Closure(_) => return,
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}

/// Whether `ty` is `core::time::Duration` or `Option<Duration>` (for `checked_duration_since`).
fn is_duration_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    let ty::Adt(adt, args) = ty.peel_refs().kind() else {
        return false;
    };
    let did = adt.did();
    if paths::is_std_crate(tcx, did.krate) && tcx.item_name(did).as_str() == "Duration" {
        return true;
    }
    tcx.is_diagnostic_item(sym::Option, did)
        && args
            .types()
            .next()
            .is_some_and(|inner| is_duration_ty(tcx, inner))
}

/// Whether `ty` is a known clock (`std::time::Instant`, `SystemTime`, modeled clock) or a
/// workspace ADT wrapping one (directly or through `Box`/`Rc`/`Arc`).
fn is_clock_wrapper_ty<'tcx>(
    tcx: TyCtxt<'tcx>,
    ty: Ty<'tcx>,
    models: &ActiveModels,
    depth: usize,
) -> bool {
    let ty::Adt(adt, args) = ty.peel_refs().kind() else {
        return false;
    };
    let did = adt.did();
    let krate = tcx.crate_name(did.krate);
    if krate == sym::std && matches!(tcx.item_name(did).as_str(), "Instant" | "SystemTime") {
        return true;
    }
    if !models.time_in_test.clocks.is_empty()
        && (models.time_in_test.clocks.contains(krate.as_str())
            || paths::lookup_set(tcx, did, &models.time_in_test.clocks).is_some())
    {
        return true;
    }
    if depth >= 3 {
        return false;
    }
    if adt.is_box()
        || tcx
            .get_diagnostic_name(did)
            .is_some_and(|name| matches!(name, sym::Rc | sym::Arc))
    {
        return args
            .types()
            .next()
            .is_some_and(|inner| is_clock_wrapper_ty(tcx, inner, models, depth + 1));
    }
    adt.all_fields().any(|field| {
        is_clock_wrapper_ty(
            tcx,
            field.ty(tcx, args).skip_normalization(),
            models,
            depth + 1,
        )
    })
}

fn is_measurement_name(name: &str, args: &[Expr<'_>]) -> bool {
    match name {
        "elapsed" => true,
        "duration_since"
        | "checked_duration_since"
        | "saturating_duration_since"
        | "signed_duration_since" => !args.first().is_some_and(references_unix_epoch),
        _ => false,
    }
}

fn is_wrapper_measurement<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    call: &Expr<'tcx>,
    receiver: &Expr<'tcx>,
    def_id: DefId,
    args: &[Expr<'tcx>],
    models: &ActiveModels,
) -> bool {
    let name = tcx.item_name(def_id);
    if is_measurement_name(name.as_str(), args) {
        return is_duration_ty(tcx, typeck.expr_ty(call))
            || is_clock_wrapper_ty(tcx, typeck.expr_ty(receiver), models, 0);
    }
    name.as_str() == "now"
        && args.is_empty()
        && is_clock_wrapper_ty(tcx, typeck.expr_ty(call), models, 0)
}

fn is_wrapper_now<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    call: &Expr<'tcx>,
    def_id: DefId,
    args: &[Expr<'tcx>],
    models: &ActiveModels,
) -> bool {
    if typeck.hir_owner != call.hir_id.owner {
        return false;
    }
    let name = tcx.item_name(def_id);
    let ret_ty = typeck.expr_ty(call);
    if is_measurement_name(name.as_str(), args) && is_duration_ty(tcx, ret_ty) {
        return true;
    }
    name.as_str() == "now" && is_clock_wrapper_ty(tcx, ret_ty, models, 0)
}

/// Whether a `while` condition only checks a clock deadline (`while start.elapsed() < d` or
/// `while Instant::now() < deadline`), without polling any other state.
fn is_pure_time_cond<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut cond: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    loop {
        match cond.kind {
            ExprKind::DropTemps(inner) => cond = inner,
            ExprKind::Binary(op, left, right) => {
                return match op.node {
                    BinOpKind::And | BinOpKind::Or => {
                        is_pure_time_cond(tcx, typeck, left, models)
                            && is_pure_time_cond(tcx, typeck, right, models)
                    }
                    BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge => {
                        has_deadline_in_expr(tcx, typeck, left, models)
                            || has_deadline_in_expr(tcx, typeck, right, models)
                    }
                    _ => false,
                };
            }
            _ => return false,
        }
    }
}

/// Whether `hir_id` sits inside an argument to a modeled timeout wrapper (`tokio::time::timeout`, ...).
fn enclosed_in_timeout(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    hir_id: HirId,
    models: &ActiveModels,
) -> bool {
    for (_, node) in tcx.hir_parent_iter(hir_id).take(32) {
        match node {
            Node::Expr(Expr {
                kind: ExprKind::Call(callee, _),
                ..
            }) if paths::fn_def(typeck, callee).is_some_and(|did| {
                paths::lookup_set(tcx, did, &models.time_in_test.timeouts).is_some()
            }) =>
            {
                return true;
            }
            Node::Expr(Expr {
                kind: ExprKind::Closure(closure),
                ..
            }) if !hir_util::is_async_closure(closure.kind) => return false,
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => return false,
            _ => {}
        }
    }
    false
}
