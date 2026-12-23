use std::collections::HashMap;

use rustc_hir::def::DefKind;
use rustc_hir::def_id::DefId;
use rustc_hir::{
    self as hir, BindingMode, ByRef, Expr, ExprKind, HirId, MatchSource, Mutability, Node, Pat,
    PatKind, QPath, UnOp,
};
use rustc_infer::infer::TyCtxtInferExt as _;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults};
use rustc_trait_selection::infer::InferCtxtExt as _;

use korsai::wire::WireAccess;

const COPIES: [&str; 15] = [
    "capacity",
    "clone",
    "cloned",
    "contains",
    "contains_key",
    "copied",
    "count",
    "is_empty",
    "is_err",
    "is_none",
    "is_ok",
    "is_some",
    "len",
    "load",
    "to_owned",
];

const BORROWS: [&str; 8] = [
    "as_bytes", "as_deref", "as_path", "as_ref", "as_slice", "as_str", "borrow", "deref",
];

const MUTATES: [&str; 24] = [
    "append",
    "clear",
    "dedup",
    "drain",
    "extend",
    "extend_from_slice",
    "fill",
    "insert",
    "pop",
    "push",
    "remove",
    "resize",
    "retain",
    "reverse",
    "rotate_left",
    "rotate_right",
    "set",
    "sort",
    "sort_by",
    "sort_by_key",
    "splice",
    "split_off",
    "swap",
    "swap_remove",
];

fn method_self_mutability(tcx: TyCtxt<'_>, def_id: DefId) -> Option<Mutability> {
    if !matches!(tcx.def_kind(def_id), DefKind::AssocFn) {
        return None;
    }
    let sig = tcx
        .fn_sig(def_id)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    match sig.inputs().first().map(|ty| ty.kind()) {
        Some(ty::Ref(_, _, mutbl)) => Some(mutbl),
        _ => None,
    }
}

/// Whether the method call directly wrapping the place `start` takes `&self` (not `&mut self`
/// or by-value `self`).
fn place_method_takes_shared_self<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    start: HirId,
) -> bool {
    let mut at = start;
    loop {
        if let Node::Expr(expr) = tcx.hir_node(at)
            && matches!(expr.kind, ExprKind::Index(..))
        {
            return false;
        }
        let Some(parent) = enclosing_expr(tcx, at) else {
            return false;
        };
        if let ExprKind::MethodCall(_, receiver, _, _) = parent.kind
            && receiver.hir_id == at
        {
            return typeck
                .type_dependent_def_id(parent.hir_id)
                .is_some_and(|did| method_self_mutability(tcx, did) == Some(Mutability::Not));
        }
        let Some(next) = step_projection(tcx, parent, at, Borrows::Stop) else {
            return false;
        };
        at = next;
    }
}

pub fn method_call(
    tcx: TyCtxt<'_>,
    def_id: Option<DefId>,
    name: &str,
    arguments: usize,
) -> WireAccess {
    if def_id.is_some_and(|did| method_self_mutability(tcx, did) == Some(Mutability::Mut)) {
        return WireAccess::Work;
    }
    if COPIES.contains(&name) || (arguments == 0 && name == "get") {
        WireAccess::CopyOrRead
    } else if BORROWS.contains(&name) {
        WireAccess::SharedBorrow
    } else if MUTATES.contains(&name) {
        WireAccess::Work
    } else {
        WireAccess::MethodCall
    }
}

pub fn pattern_field(pat: &Pat<'_>) -> WireAccess {
    match pat.kind {
        PatKind::Binding(BindingMode(ByRef::Yes(_, Mutability::Mut), _), ..) => WireAccess::Work,
        _ => WireAccess::SharedBorrow,
    }
}

pub(crate) fn peel_try_or_await<'tcx>(expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_) | MatchSource::AwaitDesugar) =
        expr.kind
    else {
        return None;
    };
    match scrutinee.kind {
        ExprKind::Call(_, [arg]) => Some(arg),
        _ => Some(scrutinee),
    }
}

fn is_try_or_await_match(expr: &Expr<'_>) -> bool {
    matches!(
        expr.kind,
        ExprKind::Match(_, _, MatchSource::TryDesugar(_) | MatchSource::AwaitDesugar)
    )
}

/// Whether a chain of places goes on through a borrow of the place (`&place`, `&mut place`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Borrows {
    Stop,
    Follow,
}

fn enclosing_expr(tcx: TyCtxt<'_>, id: HirId) -> Option<&Expr<'_>> {
    match tcx.parent_hir_node(id) {
        Node::Expr(expr) => Some(expr),
        _ => None,
    }
}

/// Checks if `parent` is a place projection (or try/await desugar wrapper) around `child`.
/// For `x?` and `x.await`, the desugar wraps `x` inside `Call(branch/into_future, [x])`
/// which is the scrutinee of `Match(..., TryDesugar/AwaitDesugar)`.
fn step_projection<'tcx>(
    tcx: TyCtxt<'tcx>,
    parent: &'tcx Expr<'tcx>,
    child: HirId,
    borrows: Borrows,
) -> Option<HirId> {
    match parent.kind {
        ExprKind::Field(base, _) if base.hir_id == child => Some(parent.hir_id),
        ExprKind::Index(base, _, _) if base.hir_id == child => Some(parent.hir_id),
        ExprKind::Unary(UnOp::Deref, inner) if inner.hir_id == child => Some(parent.hir_id),
        ExprKind::DropTemps(inner) if inner.hir_id == child => Some(parent.hir_id),
        ExprKind::AddrOf(_, _, inner) if borrows == Borrows::Follow && inner.hir_id == child => {
            Some(parent.hir_id)
        }
        ExprKind::Call(_, [arg]) if arg.hir_id == child => {
            // Check if this Call is the synthetic branch/into_future inside `?` or `.await`.
            enclosing_expr(tcx, parent.hir_id)
                .filter(|grandparent| is_try_or_await_match(grandparent))
                .map(|grandparent| grandparent.hir_id)
        }
        ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_) | MatchSource::AwaitDesugar)
            if scrutinee.hir_id == child =>
        {
            Some(parent.hir_id)
        }
        _ => None,
    }
}

pub enum Assignment<'tcx> {
    Plain(&'tcx Expr<'tcx>),
    Compound,
}

pub fn assignment(tcx: TyCtxt<'_>, start: HirId) -> Option<Assignment<'_>> {
    let mut top = start;
    while let Some(parent) = enclosing_expr(tcx, top)
        && let Some(next) = step_projection(tcx, parent, top, Borrows::Stop)
    {
        top = next;
    }
    assignment_at(tcx, top)
}

fn assignment_at(tcx: TyCtxt<'_>, top: HirId) -> Option<Assignment<'_>> {
    let parent = enclosing_expr(tcx, top)?;
    match parent.kind {
        ExprKind::Assign(lhs, rhs, _) if lhs.hir_id == top => Some(Assignment::Plain(rhs)),
        ExprKind::AssignOp(_, lhs, _) if lhs.hir_id == top => Some(Assignment::Compound),
        _ => None,
    }
}

pub fn reaches_inside(tcx: TyCtxt<'_>, start: HirId) -> bool {
    let mut at = start;
    while let Some(parent) = enclosing_expr(tcx, at)
        && let Some(next) = step_projection(tcx, parent, at, Borrows::Follow)
    {
        at = next;
        if let Node::Expr(expr) = tcx.hir_node(at) {
            match expr.kind {
                ExprKind::Index(..) => return true,
                ExprKind::Field(..) if !is_called(tcx, at) => return true,
                _ => {}
            }
        }
    }
    false
}

pub(crate) fn is_called(tcx: TyCtxt<'_>, id: HirId) -> bool {
    enclosing_expr(tcx, id).is_some_and(
        |parent| matches!(parent.kind, ExprKind::Call(callee, _) if callee.hir_id == id),
    )
}

pub fn place<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    start: HirId,
) -> Option<WireAccess> {
    let mut at = start;
    let mut indexed = false;
    loop {
        if let Node::Expr(expr) = tcx.hir_node(at) {
            indexed |= matches!(expr.kind, ExprKind::Index(..));
        }
        let Some(parent) = enclosing_expr(tcx, at) else {
            break;
        };
        match parent.kind {
            ExprKind::Assign(lhs, _, _) | ExprKind::AssignOp(_, lhs, _) if lhs.hir_id == at => {
                return Some(WireAccess::Work);
            }
            ExprKind::AddrOf(kind, mutbl, inner) if inner.hir_id == at => {
                let writes = mutbl.is_mut() || matches!(kind, hir::BorrowKind::Raw);
                return Some(if writes {
                    WireAccess::Work
                } else {
                    WireAccess::SharedBorrow
                });
            }
            ExprKind::MethodCall(segment, receiver, args, _)
                if !indexed && receiver.hir_id == at =>
            {
                let did = typeck.and_then(|t| t.type_dependent_def_id(parent.hir_id));
                return Some(method_call(tcx, did, segment.ident.as_str(), args.len()));
            }
            _ => {}
        }
        let Some(next) = step_projection(tcx, parent, at, Borrows::Stop) else {
            break;
        };
        at = next;
    }
    indexed.then_some(WireAccess::Work)
}

pub fn result<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    call_id: HirId,
) -> WireAccess {
    place(tcx, typeck, call_id).unwrap_or_else(|| {
        let reads = enclosing_expr(tcx, call_id).is_some_and(|parent| match parent.kind {
            ExprKind::Field(base, _) => base.hir_id == call_id,
            ExprKind::Unary(UnOp::Deref, inner) => inner.hir_id == call_id,
            _ => false,
        });
        if reads {
            WireAccess::CopyOrRead
        } else {
            WireAccess::SharedBorrow
        }
    })
}

/// Per-walker cache for type trait queries (`Deref`/`DerefMut`, `Copy`, `Freeze`) keyed by
/// `(owner, erased_ty)`.
#[derive(Default)]
pub struct TypeQueries<'tcx> {
    /// `None`: does not implement `Deref`; `Some(true)`: `Deref` without `DerefMut` (shared);
    /// `Some(false)`: implements both `Deref` and `DerefMut`.
    deref_shared: HashMap<(DefId, Ty<'tcx>), Option<bool>>,
    copy: HashMap<(DefId, Ty<'tcx>), bool>,
    interior_mut: HashMap<(DefId, Ty<'tcx>), bool>,
}

impl<'tcx> TypeQueries<'tcx> {
    /// Refines the result access of a method call: a borrow or method call on a value returned
    /// through a shared receiver without interior mutability is a read-only access.
    pub fn refine_method_result(
        &mut self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
        receiver: &'tcx Expr<'tcx>,
    ) -> WireAccess {
        let mut access = result(tcx, Some(typeck), expr.hir_id);
        let returned = typeck.expr_ty(expr).peel_refs();
        if matches!(access, WireAccess::SharedBorrow | WireAccess::MethodCall)
            && self.reached_shared(tcx, typeck, receiver)
            && !self.has_interior_mutability(tcx, typeck.hir_owner.def_id.to_def_id(), returned)
        {
            access = WireAccess::CopyOrRead;
        }
        access
    }

    /// Computes the access mode of a struct/union field read `expr` (`base.field`), downgrading
    /// read-only borrows/method calls to `CopyOrRead` when neither the path nor the field type
    /// allows mutation.
    pub fn field_access(
        &mut self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
        base: &'tcx Expr<'tcx>,
    ) -> WireAccess {
        let mut access = place(tcx, Some(typeck), expr.hir_id).unwrap_or(WireAccess::CopyOrRead);
        let owner = typeck.hir_owner.def_id.to_def_id();
        let field_ty = typeck.expr_ty(expr);
        let reached_shared = self.reached_shared(tcx, typeck, base);
        let read_only = match access {
            WireAccess::SharedBorrow => true,
            WireAccess::MethodCall => {
                reached_shared || place_method_takes_shared_self(tcx, typeck, expr.hir_id)
            }
            WireAccess::CopyOrRead | WireAccess::Work => false,
        };
        let via_shared_or_copy = reached_shared
            || matches!(base.kind, ExprKind::Field(..))
            || self.is_copy_or_shared_ref(tcx, owner, field_ty);
        if read_only && via_shared_or_copy && !self.has_interior_mutability(tcx, owner, field_ty) {
            access = WireAccess::CopyOrRead;
        }
        access
    }

    /// Whether the place that `base` names is reached only through shared access: a `&T`, or a
    /// smart pointer with `Deref` and no `DerefMut`. Anything unproven is not shared.
    fn reached_shared(
        &mut self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        base: &'tcx Expr<'tcx>,
    ) -> bool {
        let owner = typeck.hir_owner.def_id.to_def_id();
        let mut at = base;
        loop {
            let ty = typeck.expr_ty(at);
            match ty.kind() {
                ty::Ref(_, _, mutbl) => return !mutbl.is_mut(),
                ty::Adt(..) => {
                    if let Some(shared) = self.deref_shared_only(tcx, owner, ty) {
                        return shared;
                    }
                }
                _ => {}
            }
            match at.kind {
                ExprKind::Field(inner, _)
                | ExprKind::Index(inner, _, _)
                | ExprKind::Unary(UnOp::Deref, inner)
                | ExprKind::DropTemps(inner) => at = inner,
                _ => return false,
            }
        }
    }

    fn deref_shared_only(&mut self, tcx: TyCtxt<'tcx>, owner: DefId, ty: Ty<'tcx>) -> Option<bool> {
        if ty.has_infer() || ty.references_error() || ty.has_escaping_bound_vars() {
            return None;
        }
        let erased = tcx.erase_and_anonymize_regions(ty);
        if let Some(&cached) = self.deref_shared.get(&(owner, erased)) {
            return cached;
        }
        let result = compute_deref_shared(tcx, owner, erased);
        self.deref_shared.insert((owner, erased), result);
        result
    }

    fn is_copy_or_shared_ref(&mut self, tcx: TyCtxt<'tcx>, owner: DefId, ty: Ty<'tcx>) -> bool {
        if ty.has_infer() || ty.references_error() || ty.has_escaping_bound_vars() {
            return false;
        }
        if matches!(ty.kind(), ty::Ref(_, _, Mutability::Not)) {
            return true;
        }
        let erased = tcx.erase_and_anonymize_regions(ty);
        *self.copy.entry((owner, erased)).or_insert_with(|| {
            tcx.type_is_copy_modulo_regions(ty::TypingEnv::non_body_analysis(tcx, owner), erased)
        })
    }

    fn has_interior_mutability(&mut self, tcx: TyCtxt<'tcx>, owner: DefId, ty: Ty<'tcx>) -> bool {
        if ty.has_infer() || ty.references_error() || ty.has_escaping_bound_vars() {
            return true;
        }
        let erased = tcx.erase_and_anonymize_regions(ty);
        if let Some(&cached) = self.interior_mut.get(&(owner, erased)) {
            return cached;
        }
        let result = compute_interior_mutability(tcx, owner, erased);
        self.interior_mut.insert((owner, erased), result);
        result
    }
}

fn compute_deref_shared<'tcx>(tcx: TyCtxt<'tcx>, owner: DefId, ty: Ty<'tcx>) -> Option<bool> {
    let deref = tcx.lang_items().deref_trait()?;
    let param_env = tcx.param_env(owner);
    let infcx = tcx.infer_ctxt().build(ty::TypingMode::non_body_analysis());
    if !infcx
        .type_implements_trait(deref, [ty], param_env)
        .must_apply_modulo_regions()
    {
        return None;
    }
    let derefs_mut = tcx.lang_items().deref_mut_trait().is_some_and(|deref_mut| {
        infcx
            .type_implements_trait(deref_mut, [ty], param_env)
            .must_apply_modulo_regions()
    });
    Some(!derefs_mut)
}

fn compute_interior_mutability<'tcx>(tcx: TyCtxt<'tcx>, owner: DefId, ty: Ty<'tcx>) -> bool {
    let env = ty::TypingEnv::non_body_analysis(tcx, owner);
    let mut walk = ty.walk();
    while let Some(arg) = walk.next() {
        let Some(t) = arg.as_type() else {
            continue;
        };
        // Function pointers and function items are always `Copy + Freeze` and do not hold
        // values of their parameter or return types; descending into their signature also
        // visits higher-ranked bound regions that panic `is_freeze`.
        if matches!(t.kind(), ty::FnPtr(..) | ty::FnDef(..)) {
            walk.skip_current_subtree();
            continue;
        }
        if t.has_escaping_bound_vars() {
            continue;
        }
        if !t.is_freeze(tcx, env) {
            return true;
        }
    }
    false
}

pub fn single_name<'a>(expr: &'a Expr<'a>) -> Option<&'a str> {
    let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind else {
        return None;
    };
    if path.segments.len() != 1 {
        return None;
    }
    Some(path.segments[0].ident.as_str())
}
