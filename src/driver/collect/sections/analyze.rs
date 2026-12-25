//! The code that runs under the guard of a standard library lock: which lock it is, where the
//! guard lives, and whether every expression there is of a kind that cannot panic.
//!
//! The analysis reads the HIR with the type checker's results. A shape it does not handle
//! blocks the proof with a reason: an unknown shape is never taken for clean code.

use std::collections::HashMap;

use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    self as hir, BinOpKind, Block, ByRef, Expr, ExprKind, HirId, MatchSource, Node, Pat, PatKind,
    QPath, Stmt, StmtKind, UnOp,
};
use rustc_middle::ty::adjustment::{Adjust, DerefAdjustKind};
use rustc_middle::ty::{
    self, GenericParamDefKind, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults,
};
use rustc_span::edition::Edition;
use rustc_span::{Span, sym};

use korsai::wire::{WireLockData, WireScalar};

use crate::keys::KeyBuilder;
use crate::paths;

/// Methods that take a guard out of a lock.
pub const ACQUIRING: [&str; 6] = [
    "std::sync::Mutex::lock",
    "std::sync::Mutex::try_lock",
    "std::sync::RwLock::read",
    "std::sync::RwLock::write",
    "std::sync::RwLock::try_read",
    "std::sync::RwLock::try_write",
];

/// Methods of a lock that take a guard, or that need exclusive access: other code cannot
/// notice them.
const IN_PLACE_USES: [&str; 10] = [
    "lock",
    "read",
    "write",
    "try_lock",
    "try_read",
    "try_write",
    "is_poisoned",
    "clear_poison",
    "get_mut",
    "into_inner",
];

/// Methods of primitive integers that return in every case.
const INTEGER_METHODS: [&str; 18] = [
    "saturating_add",
    "saturating_sub",
    "saturating_mul",
    "checked_add",
    "checked_sub",
    "checked_mul",
    "checked_div",
    "checked_rem",
    "wrapping_add",
    "wrapping_sub",
    "wrapping_mul",
    "overflowing_add",
    "overflowing_sub",
    "overflowing_mul",
    "abs_diff",
    "count_ones",
    "leading_zeros",
    "trailing_zeros",
];

/// Methods of the comparison traits of primitive types.
const COMPARISON_METHODS: [&str; 10] = [
    "min",
    "max",
    "cmp",
    "partial_cmp",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
];

/// Methods of collections that read a length and nothing else.
const LENGTH_METHODS: [&str; 2] = ["len", "is_empty"];

const STD_LOCKS: &[&str] = &["std::sync::Mutex", "std::sync::RwLock"];
const STD_LOCK_METHODS: &[&str] = &["std::sync::Mutex::*", "std::sync::RwLock::*"];
const CONDVAR_METHODS: &[&str] = &["std::sync::Condvar::*"];
const POISON_INTO_INNER: &[&str] = &["std::sync::PoisonError::into_inner"];
const MIN_MAX: &[&str] = &["core::cmp::min", "core::cmp::max"];

const CONDITION_VARIABLE: &str = "a condition variable waits or notifies while this lock is held";

const OPTION_METHODS: [&str; 4] = ["is_some", "is_none", "is_ok", "is_err"];

/// Code that stops the proof, and where it is.
#[derive(Clone)]
pub struct Blocker {
    pub reason: String,
    pub span: Span,
}

/// What the analysis knows about a workspace function that code under a guard calls.
pub enum Known {
    Running,
    Done {
        blocker: Option<Blocker>,
        callees: Vec<DefId>,
    },
}

pub type Callees = HashMap<LocalDefId, Known>;

pub enum Lock {
    Field {
        field: DefId,
        name: String,
        data: WireLockData,
    },
    Opaque(String),
}

/// The first and last statement or expression that runs under a lock guard.
#[derive(Clone, Copy)]
pub struct LockScope {
    pub start: Span,
    pub end: Span,
}

pub struct Outcome {
    pub lock: Lock,
    /// The `unwrap` or `expect` that takes the guard out of the result, spanning from the
    /// method name through the closing parenthesis of the call.
    pub unwrapped: Option<Span>,
    /// The first and the last statement or expression that runs under the guard.
    pub scope: Option<LockScope>,
    pub blocker: Option<Blocker>,
    pub callees: Vec<DefId>,
}

/// What runs while the guard is live.
#[derive(Clone, Copy)]
enum Root<'tcx> {
    Stmt(&'tcx Stmt<'tcx>),
    Expr(&'tcx Expr<'tcx>),
}

impl Root<'_> {
    fn span(self) -> Span {
        match self {
            Root::Stmt(stmt) => stmt.span,
            Root::Expr(expr) => expr.span,
        }
    }
}

/// Where the live guard comes from: a bound local variable, or a temporary expression.
#[derive(Clone, Copy)]
enum GuardOrigin {
    Local(HirId),
    Temporary(HirId),
}

struct Live<'tcx> {
    roots: Vec<Root<'tcx>>,
    guard: GuardOrigin,
    /// Blocks whose locals drop while a temporary guard of their tail expression is live.
    drops_under: Vec<&'tcx Block<'tcx>>,
}

/// The analysis of one acquisition `receiver.lock()` and the code under its guard.
pub fn acquisition<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    known: &'a mut Callees,
    call: &'tcx Expr<'tcx>,
) -> Outcome {
    let ExprKind::MethodCall(_, receiver, _, _) = call.kind else {
        return Outcome {
            lock: Lock::Opaque("the acquisition is not a method call".to_owned()),
            unwrapped: None,
            scope: None,
            blocker: Some(Blocker {
                reason: "the acquisition is not a method call".to_owned(),
                span: call.span,
            }),
            callees: Vec::new(),
        };
    };
    let mut outcome = Outcome {
        lock: identity(tcx, keys, typeck, receiver),
        unwrapped: None,
        scope: None,
        blocker: None,
        callees: Vec::new(),
    };
    let taken = match guard_expr(tcx, typeck, call) {
        Ok(taken) => taken,
        Err(reason) => {
            outcome.blocker = Some(Blocker {
                reason,
                span: call.span,
            });
            return outcome;
        }
    };
    outcome.unwrapped = taken.unwrapped;
    let live = match live_range(tcx, taken.expr) {
        Ok(live) => live,
        Err(reason) => {
            outcome.blocker = Some(Blocker {
                reason,
                span: taken.expr.span,
            });
            return outcome;
        }
    };
    if let (Some(first), Some(last)) = (live.roots.first(), live.roots.last()) {
        outcome.scope = Some(LockScope {
            start: first.span(),
            end: last.span(),
        });
    }
    let mut scan = Scan {
        tcx,
        typeck,
        keys,
        known,
        guard: Some(live.guard),
        blocker: None,
        callees: Vec::new(),
    };
    for block in &live.drops_under {
        for stmt in block.stmts {
            if let StmtKind::Let(local) = stmt.kind {
                scan.visit_pat(local.pat);
            }
        }
    }
    for root in &live.roots {
        match *root {
            Root::Stmt(stmt) => scan.visit_stmt(stmt),
            Root::Expr(expr) => scan.visit_expr(expr),
        }
    }
    outcome.blocker = scan.blocker;
    outcome.callees = scan.callees;
    outcome
}

fn is_std_lock(tcx: TyCtxt<'_>, def_id: DefId) -> bool {
    paths::matches(tcx, def_id, STD_LOCKS)
}

fn is_collection(tcx: TyCtxt<'_>, def_id: DefId) -> bool {
    tcx.is_lang_item(def_id, LangItem::String)
        || tcx.get_diagnostic_name(def_id).is_some_and(|name| {
            matches!(
                name.as_str(),
                "Vec" | "VecDeque" | "HashMap" | "HashSet" | "BTreeMap" | "BTreeSet" | "BinaryHeap"
            )
        })
}

/// Whether `expr` is a field of a lock type, by value, that is used other than to take a
/// guard or with exclusive access: other code can then reach the lock.
pub fn escapes<'tcx>(tcx: TyCtxt<'tcx>, typeck: &TypeckResults<'tcx>, expr: &Expr<'tcx>) -> bool {
    matches!(expr.kind, ExprKind::Field(..))
        && matches!(typeck.expr_ty(expr).kind(), ty::Adt(adt, _) if is_std_lock(tcx, adt.did()))
        && !matches!(
            tcx.parent_hir_node(expr.hir_id),
            Node::Expr(parent) if matches!(
                parent.kind,
                ExprKind::MethodCall(segment, receiver, _, _)
                    if receiver.hir_id == expr.hir_id
                        && IN_PLACE_USES.contains(&segment.ident.as_str())
            )
        )
}

/// The lock a receiver names, or why it names none.
pub fn identity<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
) -> Lock {
    let ty = typeck.expr_ty(receiver);
    let ty::Adt(lock, lock_args) = ty.kind() else {
        let reason = if matches!(ty.kind(), ty::Ref(..)) {
            "the lock is behind a reference"
        } else {
            "the lock is not a plain field of a struct"
        };
        return Lock::Opaque(reason.to_owned());
    };
    if !is_std_lock(tcx, lock.did()) {
        return Lock::Opaque(
            "the lock is held through a pointer such as an `Arc`, not as a field of a struct"
                .to_owned(),
        );
    }
    let ExprKind::Field(base, _) = receiver.kind else {
        return Lock::Opaque(
            "the lock is a local, a parameter or a `static`, not a field of a struct".to_owned(),
        );
    };
    let ty::Adt(owner, _) = typeck.expr_ty_adjusted(base).peel_refs().kind() else {
        return Lock::Opaque(
            "the lock is a field of a tuple or another type that is not a struct".to_owned(),
        );
    };
    let Some(field) = owner
        .is_struct()
        .then(|| {
            owner
                .non_enum_variant()
                .fields
                .get(typeck.field_index(receiver.hir_id))
        })
        .flatten()
    else {
        return Lock::Opaque("the lock is a field of a type that is not a struct".to_owned());
    };
    field_lock(tcx, keys, owner, field, lock_args.type_at(0))
}

/// The lock that the field `field` of the struct `owner` holds, with `guarded` as its data.
fn field_lock<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    owner: ty::AdtDef<'tcx>,
    field: &ty::FieldDef,
    guarded: Ty<'tcx>,
) -> Lock {
    if !keys.is_workspace_def(owner.did()) {
        return Lock::Opaque("the lock is a field of a type outside the workspace".to_owned());
    }
    if tcx
        .generics_of(owner.did())
        .own_params
        .iter()
        .any(|param| !matches!(param.kind, GenericParamDefKind::Lifetime))
    {
        return Lock::Opaque("the lock is a field of a generic type".to_owned());
    }
    if guarded.has_param() {
        return Lock::Opaque("the guarded data has a generic type".to_owned());
    }
    if field.vis.is_public() {
        return Lock::Opaque(
            "the field is `pub`, so code outside the crate can take the lock".to_owned(),
        );
    }
    if keys.key_for_def(field.did).is_none() {
        return Lock::Opaque("the field of the lock has no key".to_owned());
    }
    Lock::Field {
        field: field.did,
        name: format!("{}::{}", tcx.def_path_str(owner.did()), field.name),
        data: WireLockData {
            ty: guarded.to_string(),
            scalars: scalars(tcx, guarded),
        },
    }
}

/// The locks that a struct pattern binds out of the struct, other than through a field
/// access. A `_` or a `..` in its place takes nothing out of the struct.
pub fn bound_locks<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    typeck: &TypeckResults<'tcx>,
    pat: &Pat<'tcx>,
) -> Vec<Lock> {
    let binds = |sub: &Pat<'_>| !matches!(sub.kind, PatKind::Wild);
    if !matches!(pat.kind, PatKind::Struct(..) | PatKind::TupleStruct(..)) {
        return Vec::new();
    }
    let ty::Adt(owner, args) = typeck.pat_ty(pat).peel_refs().kind() else {
        return Vec::new();
    };
    if !owner.is_struct() {
        return Vec::new();
    }
    let fields = &owner.non_enum_variant().fields;
    let bound: Vec<usize> = match pat.kind {
        PatKind::Struct(_, pat_fields, _) => pat_fields
            .iter()
            .filter(|field| binds(field.pat))
            .map(|field| typeck.field_index(field.hir_id).index())
            .collect(),
        PatKind::TupleStruct(_, pats, dot_dot) => {
            // The fields that `..` stands for come between the patterns around it.
            let skipped = fields.len().saturating_sub(pats.len());
            pats.iter()
                .enumerate()
                .filter(|(_, sub)| binds(sub))
                .map(|(at, _)| match dot_dot.as_opt_usize() {
                    Some(rest) if at >= rest => at + skipped,
                    _ => at,
                })
                .collect()
        }
        _ => return Vec::new(),
    };
    fields
        .iter()
        .enumerate()
        .filter(|(index, _)| bound.contains(index))
        .filter_map(|(_, field)| {
            let ty = field.ty(tcx, args).skip_normalization();
            match ty.kind() {
                ty::Adt(lock, lock_args) if is_std_lock(tcx, lock.did()) => {
                    Some(field_lock(tcx, keys, owner, field, lock_args.type_at(0)))
                }
                _ => None,
            }
        })
        .collect()
}

/// The scalar fields of `ty` with their widths, when it has nothing else.
fn scalars<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Vec<WireScalar>> {
    let mut found = Vec::new();
    scalars_in(tcx, ty, "the value", 0, &mut found).then_some(found)
}

fn scalars_in<'tcx>(
    tcx: TyCtxt<'tcx>,
    ty: Ty<'tcx>,
    name: &str,
    depth: u32,
    found: &mut Vec<WireScalar>,
) -> bool {
    let pointer = u32::try_from(tcx.data_layout.pointer_size().bits()).ok();
    let scalar = |bits: Option<u32>, found: &mut Vec<WireScalar>| {
        bits.is_some_and(|bits| {
            found.push(WireScalar {
                name: name.to_owned(),
                bits,
            });
            true
        })
    };
    match ty.kind() {
        ty::Bool => scalar(Some(1), found),
        ty::Int(int) => scalar(
            int.bit_width()
                .map_or(pointer, |bits| u32::try_from(bits).ok()),
            found,
        ),
        ty::Uint(uint) => scalar(
            uint.bit_width()
                .map_or(pointer, |bits| u32::try_from(bits).ok()),
            found,
        ),
        ty::Tuple(items) if depth < 3 && !items.is_empty() => {
            items.iter().enumerate().all(|(index, item)| {
                let inner = if depth == 0 {
                    index.to_string()
                } else {
                    format!("{name}.{index}")
                };
                scalars_in(tcx, item, &inner, depth + 1, found)
            })
        }
        ty::Adt(adt, args) if adt.is_struct() && depth < 3 && !adt.has_dtor(tcx) => {
            let fields = &adt.non_enum_variant().fields;
            !fields.is_empty()
                && tcx.generics_of(adt.did()).own_params.is_empty()
                && fields.iter().all(|field| {
                    let inner = if depth == 0 {
                        field.name.to_string()
                    } else {
                        format!("{name}.{}", field.name)
                    };
                    scalars_in(
                        tcx,
                        field.ty(tcx, args).skip_normalization(),
                        &inner,
                        depth + 1,
                        found,
                    )
                })
        }
        ty::Adt(adt, _)
            if adt.is_enum()
                && !adt.variants().is_empty()
                && adt.is_payloadfree()
                && tcx.generics_of(adt.did()).own_params.is_empty() =>
        {
            let bits = adt
                .discriminants(tcx)
                .map(|(_, discr)| {
                    if matches!(discr.ty.kind(), ty::Int(_)) {
                        u32::try_from(discr.ty.primitive_size(tcx).bits()).ok()
                    } else {
                        Some((128 - discr.val.leading_zeros()).max(1))
                    }
                })
                .try_fold(1_u32, |widest, bits| bits.map(|bits| widest.max(bits)));
            scalar(bits, found)
        }
        ty::Char
        | ty::Float(_)
        | ty::Str
        | ty::Adt(..)
        | ty::Foreign(_)
        | ty::Array(..)
        | ty::Pat(..)
        | ty::Slice(_)
        | ty::RawPtr(..)
        | ty::Ref(..)
        | ty::FnDef(..)
        | ty::FnPtr(..)
        | ty::UnsafeBinder(_)
        | ty::Dynamic(..)
        | ty::Closure(..)
        | ty::CoroutineClosure(..)
        | ty::Coroutine(..)
        | ty::CoroutineWitness(..)
        | ty::Never
        | ty::Tuple(_)
        | ty::Alias(..)
        | ty::Param(_)
        | ty::Bound(..)
        | ty::Placeholder(_)
        | ty::Infer(_)
        | ty::View(..)
        | ty::Error(_) => false,
    }
}

struct Taken<'tcx> {
    /// The expression that yields the guard.
    expr: &'tcx Expr<'tcx>,
    unwrapped: Option<Span>,
}

/// How the result of the lock call becomes a guard, or why it does not.
fn guard_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    call: &'tcx Expr<'tcx>,
) -> Result<Taken<'tcx>, String> {
    let Node::Expr(parent) = tcx.parent_hir_node(call.hir_id) else {
        return Err("the result of the lock call is not used as an expression".to_owned());
    };
    match parent.kind {
        ExprKind::MethodCall(segment, receiver, args, fn_span)
            if receiver.hir_id == call.hir_id =>
        {
            match segment.ident.as_str() {
                "unwrap" | "expect" => Ok(Taken {
                    expr: parent,
                    unwrapped: Some(fn_span.to(parent.span)),
                }),
                "unwrap_or_else"
                    if args
                        .first()
                        .is_some_and(|arg| takes_inner(tcx, typeck, arg)) =>
                {
                    Ok(Taken {
                        expr: parent,
                        unwrapped: None,
                    })
                }
                other => Err(format!(
                    "the result of the lock call goes to `.{other}()`, which korsai does not follow"
                )),
            }
        }
        ExprKind::Match(_, _, MatchSource::TryDesugar(_)) => {
            Err("the result of the lock call goes to the `?` operator".to_owned())
        }
        _ => Err("the result of the lock call is not unwrapped where it is taken".to_owned()),
    }
}

/// `PoisonError::into_inner`, or a closure that only calls `PoisonError::into_inner` on its
/// parameter (`|e| e.into_inner()` or `|e| PoisonError::into_inner(e)`).
fn takes_inner(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, arg: &Expr<'_>) -> bool {
    let is_into_inner_path = |expr: &Expr<'_>| {
        let ExprKind::Path(ref qpath) = expr.kind else {
            return false;
        };
        matches!(
            typeck.qpath_res(qpath, expr.hir_id),
            Res::Def(DefKind::Fn | DefKind::AssocFn, def_id)
                if paths::matches(tcx, def_id, POISON_INTO_INNER)
        )
    };
    match arg.kind {
        ExprKind::Path(_) => is_into_inner_path(arg),
        ExprKind::Closure(closure) => {
            let body = tcx.hir_body(closure.body);
            let [param] = body.params else {
                return false;
            };
            let PatKind::Binding(_, err_local, _, None) = param.pat.kind else {
                return false;
            };
            let mut expr = body.value;
            loop {
                match expr.kind {
                    ExprKind::DropTemps(inner) => expr = inner,
                    ExprKind::Block(block, None) if block.stmts.is_empty() => {
                        let Some(tail) = block.expr else {
                            return false;
                        };
                        expr = tail;
                    }
                    _ => break,
                }
            }
            let is_err_local = |e: &Expr<'_>| {
                matches!(
                    e.kind,
                    ExprKind::Path(QPath::Resolved(None, path))
                        if path.res == Res::Local(err_local)
                )
            };
            match expr.kind {
                ExprKind::MethodCall(_, receiver, [], _) if is_err_local(receiver) => typeck
                    .type_dependent_def_id(expr.hir_id)
                    .is_some_and(|def_id| paths::matches(tcx, def_id, POISON_INTO_INNER)),
                ExprKind::Call(callee, [call_arg]) if is_err_local(call_arg) => {
                    is_into_inner_path(callee)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// What runs while the guard that `guard` yields is live.
fn live_range<'tcx>(tcx: TyCtxt<'tcx>, guard: &'tcx Expr<'tcx>) -> Result<Live<'tcx>, String> {
    if let Node::LetStmt(local) = tcx.parent_hir_node(guard.hir_id)
        && local.init.is_some_and(|init| init.hir_id == guard.hir_id)
        && let PatKind::Binding(mode, binding, _, None) = local.pat.kind
        && mode.0 == ByRef::No
    {
        let Node::Stmt(stmt) = tcx.parent_hir_node(local.hir_id) else {
            return Err("the guard is bound outside a statement".to_owned());
        };
        let Node::Block(block) = tcx.parent_hir_node(stmt.hir_id) else {
            return Err("the guard is bound outside a block".to_owned());
        };
        let at = block
            .stmts
            .iter()
            .position(|candidate| candidate.hir_id == stmt.hir_id)
            .ok_or_else(|| "the statement of the guard is not in its block".to_owned())?;
        let mut roots = Vec::new();
        let mut dropped = false;
        for later in &block.stmts[at + 1..] {
            if drops_local(tcx, later, binding) {
                dropped = true;
                break;
            }
            roots.push(Root::Stmt(later));
        }
        if !dropped && let Some(tail) = block.expr {
            roots.push(Root::Expr(tail));
        }
        return Ok(Live {
            roots,
            guard: GuardOrigin::Local(binding),
            drops_under: Vec::new(),
        });
    }
    temporary(tcx, guard)
}

/// A statement `drop(guard);`.
fn drops_local(tcx: TyCtxt<'_>, stmt: &Stmt<'_>, binding: HirId) -> bool {
    let (StmtKind::Expr(expr) | StmtKind::Semi(expr)) = stmt.kind else {
        return false;
    };
    let ExprKind::Call(callee, [arg]) = expr.kind else {
        return false;
    };
    let ExprKind::Path(QPath::Resolved(None, callee_path)) = callee.kind else {
        return false;
    };
    let ExprKind::Path(QPath::Resolved(None, arg_path)) = arg.kind else {
        return false;
    };
    matches!(callee_path.res, Res::Def(DefKind::Fn, def_id) if tcx.is_diagnostic_item(sym::mem_drop, def_id))
        && matches!(arg_path.res, Res::Local(id) if id == binding)
}

/// A temporary guard lives to the end of the enclosing statement, or of a smaller scope that
/// Rust ends earlier.
fn temporary<'tcx>(tcx: TyCtxt<'tcx>, guard: &'tcx Expr<'tcx>) -> Result<Live<'tcx>, String> {
    temporary_use(tcx, guard)?;
    let edition_2024 = guard.span.edition() >= Edition::Edition2024;
    let mut child = guard;
    let mut through_tails: Vec<&'tcx Block<'tcx>> = Vec::new();
    for (_, node) in tcx.hir_parent_iter(guard.hir_id) {
        let boundary: Option<Root<'tcx>> = match node {
            Node::Stmt(stmt) => Some(Root::Stmt(stmt)),
            Node::LetStmt(local) => {
                if local.init.is_some_and(extends_temporaries) {
                    return Err(
                        "the guard is a temporary in a `let` initializer that can keep it alive to the end of the block"
                            .to_owned(),
                    );
                }
                None
            }
            Node::Arm(arm) if arm.body.hir_id == child.hir_id => Some(Root::Expr(child)),
            Node::Arm(_) => {
                return Err("the guard is a temporary in a `match` guard".to_owned());
            }
            Node::Expr(parent) => match parent.kind {
                ExprKind::If(cond, ..)
                    if cond.hir_id == child.hir_id
                        && matches!(cond.kind, ExprKind::DropTemps(_)) =>
                {
                    Some(Root::Expr(child))
                }
                ExprKind::Binary(op, _, rhs)
                    if matches!(op.node, BinOpKind::And | BinOpKind::Or)
                        && rhs.hir_id == child.hir_id =>
                {
                    Some(Root::Expr(child))
                }
                ExprKind::Closure(_) => Some(Root::Expr(child)),
                _ => None,
            },
            Node::Block(block) => {
                if block.expr.is_some_and(|tail| tail.hir_id == child.hir_id) {
                    if edition_2024 {
                        Some(Root::Expr(child))
                    } else {
                        through_tails.push(block);
                        None
                    }
                } else {
                    return Err(
                        "the guard is in a block in a position that korsai does not know"
                            .to_owned(),
                    );
                }
            }
            Node::Item(_)
            | Node::ImplItem(_)
            | Node::TraitItem(_)
            | Node::AnonConst(_)
            | Node::ConstBlock(_) => Some(Root::Expr(child)),
            _ => None,
        };
        if let Some(mut root) = boundary {
            while let Root::Expr(expr) = root
                && let ExprKind::Block(block, _) = expr.kind
                && let Some(tail) = block.expr
                && through_tails
                    .iter()
                    .any(|passed| passed.hir_id == block.hir_id)
            {
                root = Root::Expr(tail);
            }
            return Ok(Live {
                roots: vec![root],
                guard: GuardOrigin::Temporary(guard.hir_id),
                drops_under: through_tails,
            });
        }
        if let Node::Expr(parent) = node {
            child = parent;
        }
    }
    Err("the end of the statement of the guard was not found".to_owned())
}

/// A temporary guard is only read through, or dropped: it is not returned, moved or stored.
fn temporary_use<'tcx>(tcx: TyCtxt<'tcx>, guard: &'tcx Expr<'tcx>) -> Result<(), String> {
    match tcx.parent_hir_node(guard.hir_id) {
        Node::Expr(parent) => match parent.kind {
            ExprKind::Field(base, _) if base.hir_id == guard.hir_id => Ok(()),
            ExprKind::Unary(UnOp::Deref, inner) if inner.hir_id == guard.hir_id => Ok(()),
            ExprKind::MethodCall(_, receiver, _, _) if receiver.hir_id == guard.hir_id => Ok(()),
            ExprKind::Index(base, _, _) if base.hir_id == guard.hir_id => Ok(()),
            ExprKind::Call(..) | ExprKind::MethodCall(..) => {
                Err("the guard is passed to a function".to_owned())
            }
            _ => Err("the guard is moved, returned or stored".to_owned()),
        },
        Node::Stmt(_) => Ok(()),
        Node::LetStmt(local) if matches!(local.pat.kind, PatKind::Wild) => Ok(()),
        _ => Err("the guard is moved, returned or stored".to_owned()),
    }
}

/// A `let` initializer whose temporaries can live past the statement.
fn extends_temporaries(init: &Expr<'_>) -> bool {
    let mut expr = init;
    while let ExprKind::DropTemps(inner) = expr.kind {
        expr = inner;
    }
    matches!(
        expr.kind,
        ExprKind::AddrOf(..)
            | ExprKind::Tup(_)
            | ExprKind::Struct(..)
            | ExprKind::Array(_)
            | ExprKind::Repeat(..)
            | ExprKind::Cast(..)
            | ExprKind::Block(..)
            | ExprKind::If(..)
            | ExprKind::Match(..)
    )
}

struct Scan<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    keys: &'a KeyBuilder<'a, 'tcx>,
    known: &'a mut Callees,
    guard: Option<GuardOrigin>,
    blocker: Option<Blocker>,
    callees: Vec<DefId>,
}

impl<'tcx> Scan<'_, 'tcx> {
    fn block(&mut self, reason: &'static str, span: Span) {
        if self.blocker.is_none() {
            self.blocker = Some(Blocker {
                reason: reason.to_owned(),
                span,
            });
        }
    }

    fn block_with(&mut self, reason: impl FnOnce() -> String, span: Span) {
        if self.blocker.is_none() {
            self.blocker = Some(Blocker {
                reason: reason(),
                span,
            });
        }
    }

    fn needs_drop(&self, ty: Ty<'tcx>) -> bool {
        if ty.has_param() || ty.has_infer() || ty.has_aliases() || ty.references_error() {
            return true;
        }
        let owner = self.typeck.hir_owner.to_def_id();
        ty.needs_drop(self.tcx, ty::TypingEnv::non_body_analysis(self.tcx, owner))
    }

    fn is_guard(&self, expr: &Expr<'_>) -> bool {
        match self.guard {
            Some(GuardOrigin::Temporary(source)) => expr.hir_id == source,
            Some(GuardOrigin::Local(local)) => matches!(
                expr.kind,
                ExprKind::Path(QPath::Resolved(None, path)) if path.res == Res::Local(local)
            ),
            None => false,
        }
    }

    fn primitive(ty: Ty<'_>) -> bool {
        matches!(
            ty.kind(),
            ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_) | ty::Float(_)
        )
    }

    fn adjustments(&mut self, expr: &'tcx Expr<'tcx>) {
        for adjustment in self.typeck.expr_adjustments(expr) {
            match adjustment.kind {
                Adjust::NeverToAny
                | Adjust::Borrow(_)
                | Adjust::Pointer(_)
                | Adjust::GenericReborrow(_)
                | Adjust::Deref(DerefAdjustKind::Builtin) => {}
                Adjust::Deref(DerefAdjustKind::Overloaded(_)) => {
                    if !self.is_guard(expr) {
                        self.block(
                            "an automatic dereference through an overloaded `Deref`",
                            expr.span,
                        );
                    }
                }
                Adjust::Deref(DerefAdjustKind::Pin) => {
                    self.block("an automatic dereference of a `Pin`", expr.span);
                }
            }
        }
    }

    fn value_drops(&mut self, expr: &'tcx Expr<'tcx>) {
        let is_place = matches!(
            expr.kind,
            ExprKind::Path(_)
                | ExprKind::Field(..)
                | ExprKind::Index(..)
                | ExprKind::Unary(UnOp::Deref, _)
                | ExprKind::DropTemps(_)
                | ExprKind::Assign(..)
                | ExprKind::AssignOp(..)
                | ExprKind::Ret(_)
                | ExprKind::Break(..)
                | ExprKind::Continue(_)
                | ExprKind::Let(_)
        );
        if !is_place && self.needs_drop(self.typeck.expr_ty(expr)) {
            self.block("a value with drop glue", expr.span);
        }
    }

    fn guard_use(&mut self, expr: &'tcx Expr<'tcx>) {
        let Node::Expr(parent) = self.tcx.parent_hir_node(expr.hir_id) else {
            self.block("the guard is moved or stored", expr.span);
            return;
        };
        match parent.kind {
            ExprKind::Field(base, _) if base.hir_id == expr.hir_id => {}
            ExprKind::Unary(UnOp::Deref, inner) if inner.hir_id == expr.hir_id => {}
            ExprKind::MethodCall(_, receiver, _, _) if receiver.hir_id == expr.hir_id => {}
            ExprKind::Index(base, _, _) if base.hir_id == expr.hir_id => {}
            ExprKind::Call(callee, _) => {
                let waits = matches!(
                    callee.kind,
                    ExprKind::Path(ref qpath)
                        if matches!(
                            self.typeck.qpath_res(qpath, callee.hir_id),
                            Res::Def(_, def_id) if paths::matches(self.tcx, def_id, CONDVAR_METHODS)
                        )
                );
                self.block(guard_passed(waits), expr.span);
            }
            ExprKind::MethodCall(..) => {
                let waits = self
                    .typeck
                    .type_dependent_def_id(parent.hir_id)
                    .is_some_and(|def_id| paths::matches(self.tcx, def_id, CONDVAR_METHODS));
                self.block(guard_passed(waits), expr.span);
            }
            _ => self.block("the guard is moved, returned or stored", expr.span),
        }
    }

    fn path(&mut self, expr: &'tcx Expr<'tcx>, qpath: &QPath<'tcx>) {
        match self.typeck.qpath_res(qpath, expr.hir_id) {
            Res::Local(id) => {
                if matches!(self.guard, Some(GuardOrigin::Local(guard)) if guard == id) {
                    self.guard_use(expr);
                }
            }
            Res::SelfCtor(_)
            | Res::Def(
                DefKind::Const
                | DefKind::ConstParam
                | DefKind::AssocConst
                | DefKind::Ctor(..)
                | DefKind::Fn
                | DefKind::AssocFn,
                _,
            ) => {}
            Res::Def(DefKind::Static { .. }, _) => self.block("a `static`", expr.span),
            Res::Def(..)
            | Res::PrimTy(_)
            | Res::SelfTyParam { .. }
            | Res::SelfTyAlias { .. }
            | Res::ToolMod
            | Res::OpenMod(_)
            | Res::NonMacroAttr(_)
            | Res::Err => self.block("a path that korsai cannot classify", expr.span),
        }
    }

    fn call(&mut self, expr: &'tcx Expr<'tcx>, callee: &'tcx Expr<'tcx>, args: &'tcx [Expr<'tcx>]) {
        for arg in args {
            self.visit_expr(arg);
        }
        if let ExprKind::Path(ref qpath) = callee.kind {
            match self.typeck.qpath_res(qpath, callee.hir_id) {
                Res::Def(DefKind::Ctor(..), _) | Res::SelfCtor(_) => {}
                Res::Def(DefKind::Fn | DefKind::AssocFn, def_id) => {
                    self.callee(expr.span, def_id, None, args);
                }
                Res::Local(_) => self.block(
                    "a call through a closure, a function pointer or `dyn`",
                    expr.span,
                ),
                Res::Def(..)
                | Res::PrimTy(_)
                | Res::SelfTyParam { .. }
                | Res::SelfTyAlias { .. }
                | Res::ToolMod
                | Res::OpenMod(_)
                | Res::NonMacroAttr(_)
                | Res::Err => self.block("a call that korsai cannot resolve", expr.span),
            }
        } else {
            self.block(
                "a call through a closure, a function pointer or `dyn`",
                expr.span,
            );
        }
    }

    fn callee(
        &mut self,
        span: Span,
        def_id: DefId,
        receiver: Option<&'tcx Expr<'tcx>>,
        args: &'tcx [Expr<'tcx>],
    ) {
        if self.pure_std(def_id, receiver, args) {
            return;
        }
        let tcx = self.tcx;
        if paths::matches(tcx, def_id, CONDVAR_METHODS) {
            self.block(CONDITION_VARIABLE, span);
        } else if paths::matches(tcx, def_id, STD_LOCK_METHODS) {
            self.block("another lock is taken while this lock is held", span);
        } else if tcx.trait_of_assoc(def_id).is_some() {
            self.block_with(
                || format!("a call of the trait method `{}`", tcx.def_path_str(def_id)),
                span,
            );
        } else if self.keys.is_workspace_def(def_id) {
            match def_id.as_local() {
                Some(local) => self.workspace_callee(span, local),
                None => self.block_with(
                    || {
                        format!(
                            "a call of `{}` in another workspace crate",
                            tcx.def_path_str(def_id)
                        )
                    },
                    span,
                ),
            }
        } else {
            self.block_with(
                || {
                    format!(
                        "a call of `{}` from outside the workspace",
                        tcx.def_path_str(def_id)
                    )
                },
                span,
            );
        }
    }

    /// A function of the standard library that returns in every case on primitive types.
    fn pure_std(
        &self,
        def_id: DefId,
        receiver: Option<&'tcx Expr<'tcx>>,
        args: &'tcx [Expr<'tcx>],
    ) -> bool {
        let tcx = self.tcx;
        if !paths::is_std_crate(tcx, def_id.krate) {
            return false;
        }
        let name = tcx.item_name(def_id);
        let name = name.as_str();
        if let Some(imp) = tcx.inherent_impl_of_assoc(def_id) {
            let self_ty = tcx.type_of(imp).instantiate_identity().skip_normalization();
            return match self_ty.kind() {
                ty::Int(_) | ty::Uint(_) => INTEGER_METHODS.contains(&name),
                ty::Adt(adt, _) => {
                    (tcx.is_diagnostic_item(sym::Option, adt.did())
                        || tcx.is_diagnostic_item(sym::Result, adt.did()))
                        && OPTION_METHODS.contains(&name)
                        || LENGTH_METHODS.contains(&name) && is_collection(tcx, adt.did())
                }
                ty::Slice(_) | ty::Str => LENGTH_METHODS.contains(&name),
                _ => false,
            };
        }
        let all_primitive = || {
            (receiver.is_some() || !args.is_empty())
                && receiver.into_iter().chain(args.iter()).all(|operand| {
                    Self::primitive(self.typeck.expr_ty_adjusted(operand).peel_refs())
                })
        };
        if let Some(trait_def_id) = tcx.trait_of_assoc(def_id) {
            let allowed = if tcx.is_diagnostic_item(sym::Clone, trait_def_id) {
                name == "clone"
            } else {
                tcx.get_diagnostic_name(trait_def_id)
                    .is_some_and(|diag| matches!(diag, sym::Ord | sym::PartialOrd | sym::PartialEq))
                    && COMPARISON_METHODS.contains(&name)
            };
            return allowed && all_primitive();
        }
        paths::matches(tcx, def_id, MIN_MAX) && all_primitive()
    }

    fn workspace_callee(&mut self, span: Span, local: LocalDefId) {
        self.callees.push(local.to_def_id());
        let found = match self.known.get(&local) {
            Some(Known::Done { blocker, callees }) => {
                self.callees.extend_from_slice(callees);
                blocker.clone()
            }
            Some(Known::Running) => Some(Blocker {
                reason: "a recursive call".to_owned(),
                span,
            }),
            None => {
                self.known.insert(local, Known::Running);
                let (blocker, mut callees) = self.analyze_body(local);
                callees
                    .sort_unstable_by_key(|def_id| (def_id.krate.as_u32(), def_id.index.as_u32()));
                callees.dedup();
                self.callees.extend_from_slice(&callees);
                self.known.insert(
                    local,
                    Known::Done {
                        blocker: blocker.clone(),
                        callees,
                    },
                );
                blocker
            }
        };
        if let Some(found) = found {
            let tcx = self.tcx;
            self.block_with(
                || {
                    format!(
                        "`{}` runs {}",
                        tcx.def_path_str(local.to_def_id()),
                        found.reason
                    )
                },
                found.span,
            );
        }
    }

    fn analyze_body(&mut self, local: LocalDefId) -> (Option<Blocker>, Vec<DefId>) {
        let tcx = self.tcx;
        let span = tcx.def_span(local);
        let refuse = |reason: &str| {
            (
                Some(Blocker {
                    reason: reason.to_owned(),
                    span,
                }),
                Vec::new(),
            )
        };
        if !matches!(tcx.def_kind(local), DefKind::Fn | DefKind::AssocFn) {
            return refuse("something that is not a function");
        }
        if tcx.asyncness(local).is_async() {
            return refuse("an `async fn`");
        }
        if !tcx.has_typeck_results(local) {
            return refuse("a function without type information");
        }
        let Some(body) = tcx.hir_maybe_body_owned_by(local) else {
            return refuse("a function without a body");
        };
        let mut child = Scan {
            tcx,
            typeck: tcx.typeck(local),
            keys: self.keys,
            known: self.known,
            guard: None,
            blocker: None,
            callees: Vec::new(),
        };
        for param in body.params {
            child.visit_pat(param.pat);
        }
        child.visit_expr(body.value);
        (child.blocker, child.callees)
    }

    fn operator(&mut self, expr: &'tcx Expr<'tcx>, operands: &[&'tcx Expr<'tcx>]) {
        if self.typeck.type_dependent_def(expr.hir_id).is_some() {
            self.block("an overloaded operator", expr.span);
        } else if !operands
            .iter()
            .all(|operand| Self::primitive(self.typeck.expr_ty_adjusted(operand)))
        {
            self.block("an operator on a type that is not primitive", expr.span);
        }
    }

    /// An operator, an assignment or a cast: it stays clean on primitive types only.
    fn operation(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::Binary(op, left, right) => {
                self.operator(expr, &[left, right]);
                if matches!(op.node, BinOpKind::Div | BinOpKind::Rem)
                    && self.divides_by_unknown(left, right)
                {
                    self.block("a division or remainder that can divide by zero", expr.span);
                }
                intravisit::walk_expr(self, expr);
            }
            ExprKind::AssignOp(op, left, right) => {
                self.operator(expr, &[left, right]);
                if matches!(
                    op.node,
                    hir::AssignOpKind::DivAssign | hir::AssignOpKind::RemAssign
                ) && self.divides_by_unknown(left, right)
                {
                    self.block("a division or remainder that can divide by zero", expr.span);
                }
                intravisit::walk_expr(self, expr);
            }
            ExprKind::Unary(op, operand) => {
                match op {
                    UnOp::Deref => {
                        if self.typeck.type_dependent_def(expr.hir_id).is_some()
                            && !self.is_guard(operand)
                        {
                            self.block("a dereference through an overloaded `Deref`", expr.span);
                        }
                    }
                    UnOp::Not | UnOp::Neg => self.operator(expr, &[operand]),
                }
                intravisit::walk_expr(self, expr);
            }
            ExprKind::Assign(target, _, _) => {
                intravisit::walk_expr(self, expr);
                if self.needs_drop(self.typeck.expr_ty(target)) {
                    self.block("an assignment that drops the old value", expr.span);
                }
            }
            ExprKind::Cast(operand, _) => {
                let from = self.typeck.expr_ty(operand);
                let fieldless =
                    matches!(from.kind(), ty::Adt(adt, _) if adt.is_enum() && adt.is_payloadfree());
                if !((Self::primitive(from) || fieldless)
                    && Self::primitive(self.typeck.expr_ty(expr)))
                {
                    self.block("a cast that is not between primitive types", expr.span);
                }
                intravisit::walk_expr(self, expr);
            }
            _ => self.block("an expression that korsai does not analyse", expr.span),
        }
    }

    fn divides_by_unknown(&self, left: &Expr<'_>, right: &Expr<'_>) -> bool {
        matches!(self.typeck.expr_ty(left).kind(), ty::Int(_) | ty::Uint(_))
            && !matches!(right.kind, ExprKind::Lit(lit) if is_nonzero(lit.node))
    }
}

fn guard_passed(waits: bool) -> &'static str {
    if waits {
        CONDITION_VARIABLE
    } else {
        "the guard is passed to a function"
    }
}

impl<'tcx> Visitor<'tcx> for Scan<'_, 'tcx> {
    fn visit_pat(&mut self, pat: &'tcx Pat<'tcx>) {
        if let PatKind::Binding(..) = pat.kind
            && self.needs_drop(self.typeck.node_type(pat.hir_id))
        {
            self.block("a local with drop glue", pat.span);
        }
        intravisit::walk_pat(self, pat);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if matches!(self.guard, Some(GuardOrigin::Temporary(source)) if source == expr.hir_id) {
            return;
        }
        self.adjustments(expr);
        self.walk_kind(expr);
        self.value_drops(expr);
    }
}

impl<'tcx> Scan<'_, 'tcx> {
    fn walk_kind(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::Call(callee, args) => self.call(expr, callee, args),
            ExprKind::MethodCall(_, receiver, args, _) => {
                self.visit_expr(receiver);
                for arg in args {
                    self.visit_expr(arg);
                }
                match self.typeck.type_dependent_def_id(expr.hir_id) {
                    Some(def_id) => self.callee(expr.span, def_id, Some(receiver), args),
                    None => self.block("a method call that korsai cannot resolve", expr.span),
                }
            }
            ExprKind::Binary(..)
            | ExprKind::AssignOp(..)
            | ExprKind::Unary(..)
            | ExprKind::Assign(..)
            | ExprKind::Cast(..) => self.operation(expr),
            ExprKind::Path(ref qpath) => self.path(expr, qpath),
            ExprKind::Index(..) => self.block("indexing", expr.span),
            ExprKind::Closure(_) => self.block("a closure", expr.span),
            ExprKind::Match(_, _, source) => match source {
                MatchSource::Normal | MatchSource::Postfix => intravisit::walk_expr(self, expr),
                MatchSource::ForLoopDesugar => self.block("a `for` loop", expr.span),
                MatchSource::TryDesugar(_) => self.block("the `?` operator", expr.span),
                MatchSource::AwaitDesugar => self.block("an `.await`", expr.span),
                MatchSource::FormatArgs => self.block("a formatting macro", expr.span),
            },
            ExprKind::Use(..)
            | ExprKind::Become(_)
            | ExprKind::InlineAsm(_)
            | ExprKind::OffsetOf(..)
            | ExprKind::RawHandle(_)
            | ExprKind::UnsafeBinderCast(..)
            | ExprKind::ViewProjection(..)
            | ExprKind::Yield(..)
            | ExprKind::Err(_) => {
                self.block("an expression that korsai does not analyse", expr.span);
            }
            ExprKind::ConstBlock(_)
            | ExprKind::Array(_)
            | ExprKind::Tup(_)
            | ExprKind::Lit(_)
            | ExprKind::Type(..)
            | ExprKind::DropTemps(_)
            | ExprKind::Let(_)
            | ExprKind::If(..)
            | ExprKind::Loop(..)
            | ExprKind::Block(..)
            | ExprKind::Field(..)
            | ExprKind::AddrOf(..)
            | ExprKind::Break(..)
            | ExprKind::Continue(_)
            | ExprKind::Ret(_)
            | ExprKind::Struct(..)
            | ExprKind::Repeat(..) => intravisit::walk_expr(self, expr),
        }
    }
}

fn is_nonzero(lit: rustc_ast::LitKind) -> bool {
    matches!(lit, rustc_ast::LitKind::Int(value, _) if value.get() != 0)
}
