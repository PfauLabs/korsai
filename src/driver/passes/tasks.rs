//! `detached-fallible-task` facts: spawned tasks and threads whose fallible output is lost
//! because their handle is dropped.

use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{self as hir, BodyId, Expr, ExprKind, MatchSource, Node, PatKind, QPath, StmtKind};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::models::schema::ActiveModels;
use korsai::wire::RawDetachedTask;

use crate::errors;
use crate::files::{FilePathCache, one_based, span_end};
use crate::hir_util;
use crate::keys::KeyBuilder;
use crate::paths;
use crate::types;

const SPAWNERS: [&str; 3] = ["spawn", "spawn_local", "spawn_blocking"];

pub fn collect(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    models: &ActiveModels,
    paths: &FilePathCache,
) -> Vec<RawDetachedTask> {
    let mut found = Vec::new();
    for owner in tcx.hir_body_owners() {
        if !tcx.has_typeck_results(owner) {
            continue;
        }
        let body = tcx.hir_body_owned_by(owner);
        let mut finder = Finder {
            tcx,
            typeck: tcx.typeck(owner),
            models,
            sites: Vec::new(),
        };
        finder.visit_body(body);
        for site in finder.sites {
            let (Some(file), line, column) = paths.span_location(tcx, site.span) else {
                continue;
            };
            found.push(RawDetachedTask {
                file,
                line,
                column,
                end: span_end(tcx, site.span),
                module: keys.module_path(owner.to_def_id()),
                holder: keys.holder(owner.to_def_id()),
                spawner: site.spawner,
                output: site.output,
                dropped: site.dropped,
                runs: site.runs,
                option_failure: site.option_failure,
            });
        }
    }
    found
}

struct Site {
    span: Span,
    spawner: String,
    output: String,
    dropped: String,
    runs: Option<String>,
    option_failure: Option<u32>,
}

struct Finder<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    models: &'a ActiveModels,
    sites: Vec<Site>,
}

impl<'tcx> Visitor<'tcx> for Finder<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        self.check(expr);
        intravisit::walk_expr(self, expr);
    }
}

impl<'tcx> Finder<'_, 'tcx> {
    fn check(&mut self, expr: &'tcx Expr<'tcx>) {
        let (callee, args) = match expr.kind {
            ExprKind::Call(callee, args) => (self.callee(callee), args),
            ExprKind::MethodCall(_, receiver, args, _) => {
                let callee = self.typeck.type_dependent_def_id(expr.hir_id);
                if let Some(detach) = callee.filter(|&did| is_detach(self.tcx, did, self.models)) {
                    self.record_detach(expr, detach, receiver);
                    return;
                }
                (callee, args)
            }
            _ => return,
        };
        let Some(callee) = callee.filter(|&did| is_spawner(self.tcx, did, self.models)) else {
            return;
        };
        let Some(output) = join_output(self.tcx, self.typeck.expr_ty(expr), self.models) else {
            return;
        };
        let Some(dropped) = drop_site(self.tcx, self.typeck, expr, self.models) else {
            return;
        };
        self.record(expr.span, callee, output, dropped, args);
    }

    /// `smol::spawn(fut).detach()` / `cx.spawn(fut).detach()`: a task detached on purpose.
    fn record_detach(&mut self, expr: &'tcx Expr<'tcx>, detach: DefId, receiver: &'tcx Expr<'tcx>) {
        let ty::Adt(_, generics) = self.typeck.expr_ty(receiver).kind() else {
            return;
        };
        let Some(output) = generics.types().next() else {
            return;
        };
        let source = immutable_let_init(self.tcx, receiver).unwrap_or(receiver);
        let (spawner, args) = match source.kind {
            ExprKind::Call(callee, args) => (self.callee(callee), args),
            ExprKind::MethodCall(_, _, args, _) => {
                (self.typeck.type_dependent_def_id(source.hir_id), args)
            }
            _ => (None, &[][..]),
        };
        self.record(
            expr.span,
            spawner.unwrap_or(detach),
            output,
            "detached by `.detach()`".to_owned(),
            args,
        );
    }

    fn record(
        &mut self,
        span: Span,
        spawner: DefId,
        output: Ty<'tcx>,
        dropped: String,
        args: &'tcx [Expr<'tcx>],
    ) {
        let task = args
            .iter()
            .find(|arg| matches!(arg.kind, ExprKind::Closure(_)))
            .or_else(|| args.first());
        let option_failure = if is_fallible(self.tcx, output, self.models) {
            if task.is_some_and(|task| self.only_normal_err_sources(task)) {
                return;
            }
            None
        } else if is_option(self.tcx, output) {
            // An `Option` output is a failure only when the task bails out with `?` on one.
            let Some(line) = task.and_then(|task| self.option_try(task)) else {
                return;
            };
            Some(line)
        } else {
            return;
        };
        self.sites.push(Site {
            span,
            spawner: plain_path(self.tcx, spawner),
            output: types::text(self.tcx, output),
            dropped,
            runs: task.and_then(|task| self.runs(task)),
            option_failure,
        });
    }

    /// Whether an inline task body's `Result` errors come solely from `models.silent_error.normal_err`
    /// calls (such as `gpui::WeakEntity::update` / `AsyncWindowContext::update`).
    fn only_normal_err_sources(&self, task: &'tcx Expr<'tcx>) -> bool {
        if self.models.silent_error.normal_err.is_empty() {
            return false;
        }
        let Some(body) = task_result_body(self.tcx, task) else {
            return false;
        };
        let mut checker = NormalErrCheck {
            tcx: self.tcx,
            typeck: self.typeck,
            models: self.models,
            saw_normal_err: false,
            saw_other_err: false,
        };
        checker.check_exit_expr(body);
        if !checker.saw_other_err {
            checker.visit_expr(body);
        }
        checker.saw_normal_err && !checker.saw_other_err
    }

    fn callee(&self, callee: &'tcx Expr<'tcx>) -> Option<DefId> {
        let ExprKind::Path(qpath) = &callee.kind else {
            return None;
        };
        self.typeck.qpath_res(qpath, callee.hir_id).opt_def_id()
    }

    /// The function the task runs when it is a call (`tokio::spawn(worker.run())`).
    fn runs(&self, task: &'tcx Expr<'tcx>) -> Option<String> {
        let callee = match task.kind {
            ExprKind::Call(callee, _) => self.callee(callee),
            ExprKind::MethodCall(..) => self.typeck.type_dependent_def_id(task.hir_id),
            _ => None,
        }?;
        Some(plain_path(self.tcx, callee))
    }

    /// The line of the first `?` applied to an `Option` inside an inline task body.
    fn option_try(&self, task: &'tcx Expr<'tcx>) -> Option<u32> {
        let ExprKind::Closure(closure) = task.kind else {
            return None;
        };
        let mut finder = OptionTry {
            tcx: self.tcx,
            typeck: self.typeck,
            found: None,
        };
        finder.visit_body(self.tcx.hir_body(closure.body));
        let span = finder.found?;
        let loc = self.tcx.sess.source_map().lookup_char_pos(span.lo());
        Some(one_based(loc.line))
    }
}

struct OptionTry<'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    found: Option<Span>,
}

impl<'tcx> Visitor<'tcx> for OptionTry<'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_nested_body(&mut self, id: BodyId) {
        hir_util::visit_nested_body(self, self.tcx, id, |v| &mut v.typeck);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found.is_some() {
            return;
        }
        if let ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_)) = expr.kind
            && let ExprKind::Call(_, [tried]) = scrutinee.kind
            && self
                .typeck
                .node_type_opt(tried.hir_id)
                .is_some_and(|ty| is_option(self.tcx, ty))
        {
            self.found = Some(expr.span);
            return;
        }
        intravisit::walk_expr(self, expr);
    }
}

/// `def_path_str` without generic arguments: `async_task::Task::detach`, not
/// `async_task::Task::<T, M>::detach`.
fn plain_path(tcx: TyCtxt<'_>, did: DefId) -> String {
    let full = with_no_trimmed_paths!(tcx.def_path_str(did));
    let mut plain = String::with_capacity(full.len());
    let mut depth = 0usize;
    for ch in full.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => plain.push(ch),
            _ => {}
        }
    }
    plain.replace("::::", "::")
}

fn is_spawner_crate(krate: &str, models: &ActiveModels) -> bool {
    krate == "std" || models.tasks.spawner_crates.contains(krate)
}

fn is_spawner(tcx: TyCtxt<'_>, did: DefId, models: &ActiveModels) -> bool {
    matches!(tcx.def_kind(did), DefKind::Fn | DefKind::AssocFn)
        && is_spawner_crate(tcx.crate_name(did.krate).as_str(), models)
        && SPAWNERS.contains(&tcx.item_name(did).as_str())
}

/// Unwraps a spawned closure, `async` block, `async ||` closure, or `|cx| async move { .. }`
/// to the body expression that produces the task's output.
fn task_result_body<'tcx>(tcx: TyCtxt<'tcx>, task: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let ExprKind::Closure(mut closure) = task.kind else {
        return None;
    };
    for _ in 0..3 {
        let val = tcx.hir_body(closure.body).value;
        match closure.kind {
            hir::ClosureKind::Coroutine(_) => return Some(val),
            hir::ClosureKind::CoroutineClosure(_) => {
                let tail = match val.kind {
                    ExprKind::Block(block, _) => block.expr?,
                    _ => val,
                };
                let ExprKind::Closure(inner) = tail.kind else {
                    return None;
                };
                closure = inner;
            }
            hir::ClosureKind::Closure => {
                let tail = match val.kind {
                    ExprKind::Block(block, _) => block.expr,
                    _ => Some(val),
                };
                if let Some(tail) = tail
                    && let ExprKind::Closure(inner) = tail.kind
                    && hir_util::is_async_closure(inner.kind)
                {
                    closure = inner;
                } else {
                    return Some(val);
                }
            }
        }
    }
    None
}

struct NormalErrCheck<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    models: &'a ActiveModels,
    saw_normal_err: bool,
    saw_other_err: bool,
}

impl<'tcx> NormalErrCheck<'_, 'tcx> {
    fn check_exit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.saw_other_err {
            return;
        }
        match expr.kind {
            ExprKind::DropTemps(inner) => self.check_exit_expr(inner),
            ExprKind::Block(block, _) => {
                if let Some(tail) = block.expr {
                    self.check_exit_expr(tail);
                }
            }
            ExprKind::If(_, then, Some(else_)) => {
                self.check_exit_expr(then);
                self.check_exit_expr(else_);
            }
            ExprKind::Match(_, arms, MatchSource::Normal) => {
                for arm in arms {
                    self.check_exit_expr(arm.body);
                }
            }
            _ => {
                if self
                    .typeck
                    .node_type_opt(expr.hir_id)
                    .is_some_and(|ty| matches!(ty.kind(), ty::Never))
                {
                    return;
                }
                if is_ok_expr(self.tcx, self.typeck, expr) {
                    return;
                }
                if is_normal_err_expr(self.tcx, self.typeck, expr, self.models) {
                    self.saw_normal_err = true;
                } else {
                    self.saw_other_err = true;
                }
            }
        }
    }
}

impl<'tcx> Visitor<'tcx> for NormalErrCheck<'_, 'tcx> {
    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.saw_other_err {
            return;
        }
        match expr.kind {
            // Nested closures and async blocks have their own `?` and `return` targets.
            ExprKind::Closure(_) | ExprKind::Ret(None) => return,
            ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_)) => {
                if let ExprKind::Call(_, [tried]) = scrutinee.kind {
                    if is_normal_err_expr(self.tcx, self.typeck, tried, self.models) {
                        self.saw_normal_err = true;
                    } else {
                        self.saw_other_err = true;
                        return;
                    }
                    self.visit_expr(tried);
                    return;
                }
                self.saw_other_err = true;
                return;
            }
            ExprKind::Ret(Some(val)) => {
                self.check_exit_expr(val);
                self.visit_expr(val);
                return;
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}

fn is_ok_expr(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    let expr = hir_util::peel_await_and_drop(expr);
    if hir_util::is_lang_ctor(tcx, typeck, expr, LangItem::ResultOk) {
        return true;
    }
    let ExprKind::Call(callee, _) = expr.kind else {
        return false;
    };
    paths::fn_def(typeck, callee).is_some_and(|did| {
        tcx.item_name(did).as_str() == "Ok"
            && matches!(tcx.crate_name(did.krate).as_str(), "anyhow" | "eyre")
    })
}

fn is_normal_err_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let mut expr = hir_util::peel_await_and_drop(expr);
    for _ in 0..4 {
        if let ExprKind::MethodCall(seg, receiver, ..) = expr.kind
            && matches!(seg.ident.as_str(), "map" | "inspect")
        {
            expr = hir_util::peel_await_and_drop(receiver);
        } else {
            break;
        }
    }
    hir_util::call_def_id(typeck, expr).is_some_and(|did| {
        paths::lookup_call(
            tcx,
            Some(typeck),
            did,
            expr,
            &models.silent_error.normal_err,
        )
        .is_some()
    })
}

/// The initializer of an immutable `let name = init;` binding when `expr` names `name`.
fn immutable_let_init<'tcx>(tcx: TyCtxt<'tcx>, expr: &Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let binding = let_local(tcx, expr)?;
    let Node::Pat(pat) = tcx.hir_node(binding) else {
        return None;
    };
    if !matches!(
        pat.kind,
        PatKind::Binding(hir::BindingMode(hir::ByRef::No, hir::Mutability::Not), ..)
    ) {
        return None;
    }
    let Node::LetStmt(local) = tcx.parent_hir_node(binding) else {
        return None;
    };
    local.init
}

/// `async_task::Task::detach` (what `smol::spawn` and `async_executor` return), or any
/// modeled detach method (`gpui::Task::detach`, ...).
fn is_detach(tcx: TyCtxt<'_>, did: DefId, models: &ActiveModels) -> bool {
    (tcx.crate_name(did.krate).as_str() == "async_task"
        && tcx.item_name(did).as_str() == "detach"
        && hir_util::inherent_impl_adt(tcx, did)
            .is_some_and(|adt| tcx.item_name(adt).as_str() == "Task"))
        || paths::lookup_set(tcx, did, &models.tasks.detach_methods).is_some()
}

fn is_join_handle(tcx: TyCtxt<'_>, adt: DefId, models: &ActiveModels) -> bool {
    is_spawner_crate(tcx.crate_name(adt.krate).as_str(), models)
        && tcx.item_name(adt).as_str() == "JoinHandle"
}

/// `T` of the `JoinHandle<T>` a spawner returns, also inside `std::thread::Builder::spawn`'s
/// `io::Result<JoinHandle<T>>`.
fn join_output<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, models: &ActiveModels) -> Option<Ty<'tcx>> {
    let handle = match ty.kind() {
        ty::Adt(adt, generics) if tcx.is_diagnostic_item(sym::Result, adt.did()) => {
            generics.types().next()?
        }
        _ => ty,
    };
    let ty::Adt(adt, generics) = handle.kind() else {
        return None;
    };
    if is_join_handle(tcx, adt.did(), models) {
        generics.types().next()
    } else {
        None
    }
}

/// A `Result` whose error is a real failure (not `Infallible`, `!` or a channel's
/// "the other side is gone").
fn is_fallible<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, models: &ActiveModels) -> bool {
    errors::result_err_ty(tcx, ty).is_some_and(|err| !errors::is_ignored_err_type(tcx, err, models))
}

fn is_option<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    matches!(ty.kind(), ty::Adt(adt, _) if tcx.is_diagnostic_item(sym::Option, adt.did()))
}

/// What becomes of a handle, or of a local that holds handles.
enum Fate {
    /// Awaited, joined, aborted, returned, passed to a function, stored: someone can see the
    /// task's output.
    Kept,
    /// Thrown away; the text says how ("dropped at the end of its statement").
    Lost(String),
    /// Touched by a method that neither keeps nor drops it (`.len()`, `.is_finished()`).
    Touched(String),
}

/// How the handle produced by `expr` is thrown away, following its value through `?`,
/// `.unwrap()`, `.expect(..)`, block tails, `if` and `match` arms, `let` bindings (any name,
/// also in a tuple pattern and when moved to another local), a local `Vec` it is pushed into
/// and a `.map(..).collect()` it is collected by. `None` when the handle is kept.
fn drop_site<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<String> {
    match fate(tcx, typeck, expr, models) {
        Fate::Kept => None,
        Fate::Lost(how) => Some(how),
        Fate::Touched(method) => Some(format!("only used by `.{method}()`")),
    }
}

fn fate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Fate {
    loop {
        expr = match tcx.parent_hir_node(expr.hir_id) {
            Node::Stmt(stmt) => {
                return if matches!(stmt.kind, StmtKind::Semi(_)) {
                    Fate::Lost("dropped at the end of its statement".to_owned())
                } else {
                    Fate::Kept
                };
            }
            Node::LetStmt(local) if local.init.is_some_and(|init| init.hir_id == expr.hir_id) => {
                return pattern_fate(tcx, typeck, local.pat, "discarded by `let _ =`", models);
            }
            Node::Block(block) if block.expr.is_some_and(|tail| tail.hir_id == expr.hir_id) => {
                let Node::Expr(outer) = tcx.parent_hir_node(block.hir_id) else {
                    return Fate::Kept;
                };
                outer
            }
            Node::Arm(arm) if arm.body.hir_id == expr.hir_id => {
                let Node::Expr(outer) = tcx.parent_hir_node(arm.hir_id) else {
                    return Fate::Kept;
                };
                outer
            }
            Node::Expr(parent) => match parent.kind {
                ExprKind::If(_, then, otherwise)
                    if then.hir_id == expr.hir_id
                        || otherwise.is_some_and(|other| other.hir_id == expr.hir_id) =>
                {
                    parent
                }
                ExprKind::DropTemps(_) => parent,
                ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_))
                    if scrutinee.hir_id == expr.hir_id =>
                {
                    parent
                }
                ExprKind::MethodCall(segment, receiver, _, _) if receiver.hir_id == expr.hir_id => {
                    let Some(did) = typeck.type_dependent_def_id(parent.hir_id) else {
                        return Fate::Kept;
                    };
                    if matches!(segment.ident.as_str(), "unwrap" | "expect")
                        && tcx.crate_name(did.krate) == sym::core
                    {
                        parent
                    } else if is_touch(tcx, did, models) {
                        return Fate::Touched(segment.ident.to_string());
                    } else {
                        return Fate::Kept;
                    }
                }
                ExprKind::MethodCall(_, receiver, [arg], _) if arg.hir_id == expr.hir_id => {
                    return pushed_fate(tcx, typeck, parent, receiver, models);
                }
                ExprKind::Call(callee, [arg]) if arg.hir_id == expr.hir_id => {
                    let ExprKind::Path(qpath) = &callee.kind else {
                        return Fate::Kept;
                    };
                    let Some(did) = typeck.qpath_res(qpath, callee.hir_id).opt_def_id() else {
                        return Fate::Kept;
                    };
                    if tcx.is_diagnostic_item(sym::mem_drop, did) {
                        return Fate::Lost("passed to `drop`".to_owned());
                    }
                    if !tcx.is_lang_item(did, LangItem::TryTraitBranch) {
                        return Fate::Kept;
                    }
                    parent
                }
                ExprKind::Tup(elements) => {
                    return tuple_fate(tcx, typeck, parent, elements, expr, models);
                }
                ExprKind::Closure(closure)
                    if tcx.hir_body(closure.body).value.hir_id == expr.hir_id =>
                {
                    return collected_fate(tcx, typeck, parent, models);
                }
                _ => return Fate::Kept,
            },
            _ => return Fate::Kept,
        };
    }
}

/// What a `let` pattern does with the value bound to it: `_` drops it, a binding by value
/// hands it to the binding's uses.
fn pattern_fate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    pat: &'tcx hir::Pat<'tcx>,
    wild: &str,
    models: &ActiveModels,
) -> Fate {
    match pat.kind {
        PatKind::Wild => Fate::Lost(wild.to_owned()),
        PatKind::Binding(hir::BindingMode(hir::ByRef::No, _), binding, ident, None) => {
            match binding_fate(tcx, typeck, binding, models) {
                Fate::Lost(how) => Fate::Lost(format!("bound to `{ident}`, {how}")),
                kept => kept,
            }
        }
        _ => Fate::Kept,
    }
}

/// `let (a, b) = (spawn(..), x);`: the element goes to the matching sub-pattern.
fn tuple_fate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    tuple: &'tcx Expr<'tcx>,
    elements: &'tcx [Expr<'tcx>],
    element: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Fate {
    let Node::LetStmt(local) = tcx.parent_hir_node(tuple.hir_id) else {
        return Fate::Kept;
    };
    let PatKind::Tuple(pats, dot_dot) = local.pat.kind else {
        return Fate::Kept;
    };
    if local.init.is_none_or(|init| init.hir_id != tuple.hir_id)
        || dot_dot.as_opt_usize().is_some()
        || pats.len() != elements.len()
    {
        return Fate::Kept;
    }
    let index = elements
        .iter()
        .position(|part| part.hir_id == element.hir_id);
    match index.and_then(|index| pats.get(index)) {
        Some(pat) => pattern_fate(tcx, typeck, pat, "discarded by a `_` pattern", models),
        None => Fate::Kept,
    }
}

/// `tasks.push(spawn(..))` into a `Vec` held in a local: the handle shares the local's fate.
fn pushed_fate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    call: &'tcx Expr<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Fate {
    let is_push = typeck
        .type_dependent_def_id(call.hir_id)
        .is_some_and(|did| tcx.item_name(did).as_str() == "push" && is_vec_method(tcx, did));
    let Some(binding) = let_local(tcx, receiver).filter(|_| is_push) else {
        return Fate::Kept;
    };
    match binding_fate(tcx, typeck, binding, models) {
        Fate::Lost(how) => Fate::Lost(format!("pushed into `{}`, {how}", tcx.hir_name(binding))),
        kept => kept,
    }
}

/// `iter.map(|i| spawn(..)).collect()`: the handles share the fate of the collection.
fn collected_fate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    closure: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Fate {
    let Node::Expr(map) = tcx.parent_hir_node(closure.hir_id) else {
        return Fate::Kept;
    };
    let Node::Expr(collect) = tcx.parent_hir_node(map.hir_id) else {
        return Fate::Kept;
    };
    let is_map = matches!(map.kind, ExprKind::MethodCall(_, _, [arg], _) if arg.hir_id == closure.hir_id)
        && is_iterator_method(tcx, typeck, map, "map");
    let is_collect = matches!(collect.kind, ExprKind::MethodCall(_, receiver, [], _) if receiver.hir_id == map.hir_id)
        && is_iterator_method(tcx, typeck, collect, "collect");
    if !(is_map && is_collect) {
        return Fate::Kept;
    }
    match fate(tcx, typeck, collect, models) {
        Fate::Lost(how) => Fate::Lost(format!("collected and {how}")),
        other => other,
    }
}

/// What the uses of a local do with it: kept if any use keeps it; otherwise lost, saying
/// how the first use that drops it does so, or which methods touch it.
fn binding_fate<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    binding: hir::HirId,
    models: &ActiveModels,
) -> Fate {
    let mut lost = None;
    let mut touched: Vec<String> = Vec::new();
    for found in hir_util::local_uses_in_body(tcx, binding) {
        match fate(tcx, typeck, found, models) {
            Fate::Kept => return Fate::Kept,
            Fate::Lost(how) => {
                lost.get_or_insert(how);
            }
            Fate::Touched(method) => {
                let method = format!("`.{method}()`");
                if !touched.contains(&method) {
                    touched.push(method);
                }
            }
        }
    }
    Fate::Lost(match (lost, touched.as_slice()) {
        (Some(how), _) => format!("then {how}"),
        (None, []) => "which is never used".to_owned(),
        (None, [only]) => format!("which is only used by {only}"),
        (None, [rest @ .., final_method]) => {
            format!(
                "which is only used by {} and {final_method}",
                rest.join(", ")
            )
        }
    })
}

/// The local a `let` statement binds, when `expr` names it.
fn let_local(tcx: TyCtxt<'_>, expr: &Expr<'_>) -> Option<hir::HirId> {
    let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind else {
        return None;
    };
    let Res::Local(binding) = path.res else {
        return None;
    };
    matches!(tcx.parent_hir_node(binding), Node::LetStmt(_)).then_some(binding)
}

/// A method that reads a handle or a `Vec` of handles without keeping or dropping it:
/// `JoinHandle::is_finished`, `Vec::push`, `len`, `is_empty`, `capacity`, `reserve`.
fn is_touch(tcx: TyCtxt<'_>, did: DefId, models: &ActiveModels) -> bool {
    let name = tcx.item_name(did);
    match name.as_str() {
        "is_finished" => hir_util::inherent_impl_adt(tcx, did)
            .is_some_and(|adt| is_join_handle(tcx, adt, models)),
        "push" | "len" | "is_empty" | "capacity" | "reserve" => is_vec_method(tcx, did),
        _ => false,
    }
}

fn is_vec_method(tcx: TyCtxt<'_>, did: DefId) -> bool {
    hir_util::inherent_impl_adt(tcx, did).is_some_and(|adt| tcx.is_diagnostic_item(sym::Vec, adt))
}

/// A call of `Iterator::<name>`.
fn is_iterator_method(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    call: &Expr<'_>,
    name: &str,
) -> bool {
    typeck
        .type_dependent_def_id(call.hir_id)
        .is_some_and(|did| {
            tcx.item_name(did).as_str() == name
                && tcx
                    .trait_of_assoc(did)
                    .is_some_and(|trait_did| tcx.is_diagnostic_item(sym::Iterator, trait_did))
        })
}
