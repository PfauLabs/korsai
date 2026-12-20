use rustc_ast::LitKind;
use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    BinOpKind, BindingMode, BorrowKind, ByRef, Expr, ExprKind, HirId, LoopSource, MatchSource,
    Mutability, Node, Pat, PatKind, QPath, UnOp,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::adjustment::{Adjust, DerefAdjustKind};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{BytePos, Span, Symbol, sym};

use korsai::models::schema::ActiveModels;

use crate::paths;

/// Whether `local` is bound by value without `mut` (allowing `@` subpatterns).
pub(crate) fn is_immutable_binding(tcx: TyCtxt<'_>, local: HirId) -> bool {
    matches!(
        tcx.hir_node(local),
        Node::Pat(Pat {
            kind: PatKind::Binding(BindingMode(ByRef::No, Mutability::Not), ..),
            ..
        })
    )
}

/// The `Pat` of a plain immutable by-value binding (no `ref`, no `mut`, no `@` subpattern).
pub(crate) fn plain_immutable_binding(tcx: TyCtxt<'_>, local: HirId) -> Option<&Pat<'_>> {
    let Node::Pat(binding) = tcx.hir_node(local) else {
        return None;
    };
    matches!(
        binding.kind,
        PatKind::Binding(BindingMode(ByRef::No, Mutability::Not), _, _, None)
    )
    .then_some(binding)
}

/// The initializer of an immutable local that a `let` statement binds by name.
pub(crate) fn immutable_let_init(tcx: TyCtxt<'_>, local: HirId) -> Option<&Expr<'_>> {
    let binding = plain_immutable_binding(tcx, local)?;
    match tcx.parent_hir_node(binding.hir_id) {
        Node::LetStmt(statement) => statement.init,
        _ => None,
    }
}

/// The initializer of a local that a `let` statement binds by name, `mut` or not.
pub(crate) fn let_init(tcx: TyCtxt<'_>, local: HirId) -> Option<&Expr<'_>> {
    let Node::Pat(binding) = tcx.hir_node(local) else {
        return None;
    };
    let PatKind::Binding(BindingMode(ByRef::No, _), _, _, None) = binding.kind else {
        return None;
    };
    match tcx.parent_hir_node(binding.hir_id) {
        Node::LetStmt(statement) => statement.init,
        _ => None,
    }
}

/// The integer value of an integer literal expression.
pub(crate) fn int_literal(expr: &Expr<'_>) -> Option<u128> {
    match expr.kind {
        ExprKind::Lit(lit) => match lit.node {
            LitKind::Int(value, _) => Some(value.get()),
            _ => None,
        },
        _ => None,
    }
}

/// The inner expression of a `?` operator (`TryDesugar`).
pub(crate) fn peel_try_desugar<'tcx>(expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let ExprKind::Match(scrutinee, _, MatchSource::TryDesugar(_)) = expr.kind else {
        return None;
    };
    match scrutinee.kind {
        ExprKind::Call(_, [inner]) => Some(inner),
        _ => None,
    }
}

/// A single-field tuple-struct variant pattern matching `item` (e.g. `Some(..)` or `Ok(..)`).
pub(crate) fn is_variant_pattern(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    pat: &Pat<'_>,
    item: LangItem,
) -> bool {
    let PatKind::TupleStruct(qpath, [_], _) = pat.kind else {
        return false;
    };
    matches!(
        typeck.qpath_res(&qpath, pat.hir_id),
        Res::Def(DefKind::Ctor(..), ctor) if tcx.is_lang_item(tcx.parent(ctor), item)
    )
}

/// The initializer or scrutinee matched by a top-level pattern in a `let` statement,
/// `if let` / `while let`, or `match` arm.
pub(crate) fn pattern_init(tcx: TyCtxt<'_>, pat_id: HirId) -> Option<&Expr<'_>> {
    match tcx.parent_hir_node(pat_id) {
        Node::LetStmt(statement) => statement.init,
        Node::Expr(Expr {
            kind: ExprKind::Let(let_expr),
            ..
        }) => Some(let_expr.init),
        Node::Arm(_) => match tcx.parent_hir_node(tcx.parent_hir_id(pat_id)) {
            Node::Expr(Expr {
                kind: ExprKind::Match(scrutinee, _, MatchSource::Normal),
                ..
            }) => Some(scrutinee),
            _ => None,
        },
        _ => None,
    }
}

/// `expr` is a method call of one of `paths`.
pub(crate) fn calls(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    expr: &Expr<'_>,
    table: &[&str],
) -> bool {
    typeck
        .type_dependent_def_id(expr.hir_id)
        .is_some_and(|def_id| paths::matches(tcx, def_id, table))
}

/// The function or constructor that the path `callee` of a call names.
pub(crate) fn callee(typeck: &TypeckResults<'_>, callee: &Expr<'_>) -> Option<DefId> {
    let ExprKind::Path(qpath) = &callee.kind else {
        return None;
    };
    match typeck.qpath_res(qpath, callee.hir_id) {
        Res::Def(_, def_id) => Some(def_id),
        _ => None,
    }
}

/// The methods that return an `Option` or a `Result` that holds a value exactly when the
/// receiver holds one.
pub(crate) const CHECK_VIEWS: &[&str] = &[
    "core::option::Option::as_ref",
    "core::option::Option::as_mut",
    "core::result::Result::as_ref",
    "core::result::Result::as_mut",
];

/// The methods that return what the receiver held, as [`CHECK_VIEWS`] do or by taking it.
pub(crate) const UNWRAP_VIEWS: &[&str] = &[
    "core::option::Option::as_ref",
    "core::option::Option::as_mut",
    "core::option::Option::take",
    "core::result::Result::as_ref",
    "core::result::Result::as_mut",
];

/// The iterators whose elements are those of the receiver in order.
pub(crate) const ITERS: &[&str] = &[
    "core::slice::iter",
    "core::slice::iter_mut",
    "alloc::collections::VecDeque::iter",
    "alloc::collections::VecDeque::iter_mut",
];

/// [`ITERS`] plus `IntoIterator::into_iter`.
pub(crate) const ELEMENTS: &[&str] = &[
    "core::slice::iter",
    "core::slice::iter_mut",
    "alloc::collections::VecDeque::iter",
    "alloc::collections::VecDeque::iter_mut",
    "core::iter::IntoIterator::into_iter",
];

/// The receiver of `receiver.<iter>().enumerate()`, when `<iter>` is in `iters`.
pub(crate) fn enumerated_receiver<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    iters: &[&str],
) -> Option<&'tcx Expr<'tcx>> {
    let ExprKind::MethodCall(_, iter, [], _) = expr.kind else {
        return None;
    };
    if !calls(tcx, typeck, expr, &["core::iter::Iterator::enumerate"]) {
        return None;
    }
    let ExprKind::MethodCall(_, receiver, [], _) = iter.kind else {
        return None;
    };
    calls(tcx, typeck, iter, iters).then_some(receiver)
}

/// The pattern that holds a pattern, also as a field of a struct pattern such as `Some(..)`.
fn outer_pattern(tcx: TyCtxt<'_>, pattern: HirId) -> Option<&Pat<'_>> {
    match tcx.parent_hir_node(pattern) {
        Node::Pat(outer) => Some(outer),
        Node::PatField(field) => match tcx.parent_hir_node(field.hir_id) {
            Node::Pat(outer) => Some(outer),
            _ => None,
        },
        _ => None,
    }
}

/// Peels an enclosing tuple pattern (recording the element index) and `&` pattern around a
/// plain immutable by-value binding `local`.
pub(crate) fn peel_binding_pattern(
    tcx: TyCtxt<'_>,
    local: HirId,
) -> Option<(&Pat<'_>, Option<usize>)> {
    let mut pattern = plain_immutable_binding(tcx, local)?;
    let mut position = None;
    if let Some(outer) = outer_pattern(tcx, pattern.hir_id)
        && let PatKind::Tuple(items, dots) = outer.kind
        && dots.as_opt_usize().is_none()
    {
        position = items.iter().position(|item| item.hir_id == pattern.hir_id);
        pattern = outer;
    }
    if let Node::Pat(outer) = tcx.parent_hir_node(pattern.hir_id)
        && let PatKind::Ref(..) = outer.kind
    {
        pattern = outer;
    }
    Some((pattern, position))
}

/// The `for` loop whose pattern binds an immutable local.
pub(crate) struct ForLoop<'tcx> {
    /// What the loop head iterates over.
    pub iterable: &'tcx Expr<'tcx>,
    /// The desugared loop.
    pub looped: &'tcx Expr<'tcx>,
    /// Position of the local in a destructured tuple pattern (e.g. `Some(0)` for `for (i, _)`).
    pub position: Option<usize>,
}

/// Given the peeled binding pattern inside a `for` loop's `Some(pat)` arm, returns the
/// iterable expression and the desugared `loop`.
pub(crate) fn for_loop_of_pattern(
    tcx: TyCtxt<'_>,
    pattern_id: HirId,
) -> Option<(&Expr<'_>, &Expr<'_>)> {
    let some = outer_pattern(tcx, pattern_id)?;
    let Node::Arm(arm) = tcx.parent_hir_node(some.hir_id) else {
        return None;
    };
    let Node::Expr(Expr {
        kind: ExprKind::Match(_, _, MatchSource::ForLoopDesugar),
        ..
    }) = tcx.parent_hir_node(arm.hir_id)
    else {
        return None;
    };
    let mut ancestors = tcx.hir_parent_iter(arm.hir_id);
    let looped = ancestors.find_map(|(_, node)| match node {
        Node::Expr(
            looped @ Expr {
                kind: ExprKind::Loop(_, _, LoopSource::ForLoop, _),
                ..
            },
        ) => Some(looped),
        _ => None,
    })?;
    let iterable = ancestors.find_map(|(_, node)| match node {
        Node::Expr(Expr {
            kind: ExprKind::Match(scrutinee, _, MatchSource::ForLoopDesugar),
            ..
        }) => match scrutinee.kind {
            ExprKind::Call(_, [iterable]) => Some(iterable),
            _ => None,
        },
        _ => None,
    })?;
    Some((iterable, looped))
}

/// The `for` loop whose pattern binds `local` by value and immutably.
pub(crate) fn for_loop(tcx: TyCtxt<'_>, local: HirId) -> Option<ForLoop<'_>> {
    let (pattern, position) = peel_binding_pattern(tcx, local)?;
    let (iterable, looped) = for_loop_of_pattern(tcx, pattern.hir_id)?;
    Some(ForLoop {
        iterable,
        looped,
        position,
    })
}

/// The receiver under a chain of the methods `views` on `expr`.
pub(crate) fn viewed<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    views: &[&str],
) -> &'tcx Expr<'tcx> {
    while let ExprKind::MethodCall(_, inner, [], _) = expr.kind
        && calls(tcx, typeck, expr, views)
    {
        expr = inner;
    }
    expr
}

/// Standard-library methods that turn an `Option` into a `Result` with the same value.
const STD_OK_OR: &[&str] = &[
    "core::option::Option::ok_or",
    "core::option::Option::ok_or_else",
];

/// Whether `def_id` is `Option::ok_or`, `Option::ok_or_else`, or a modeled context method
/// (`anyhow::Context::context`, `eyre::WrapErr::wrap_err`, ...).
pub(crate) fn is_ok_or(tcx: TyCtxt<'_>, def_id: DefId, models: &ActiveModels) -> bool {
    paths::matches(tcx, def_id, STD_OK_OR)
        || paths::lookup_set(tcx, def_id, &models.panics.context_methods).is_some()
}

const STD_LENS: &[&str] = &[
    "core::slice::len",
    "core::str::len",
    "alloc::string::String::len",
    "alloc::vec::Vec::len",
    "alloc::collections::VecDeque::len",
    "std::collections::HashSet::len",
    "alloc::collections::BTreeSet::len",
    "std::collections::HashMap::len",
    "alloc::collections::BTreeMap::len",
];

/// The methods of a `VecDeque` that borrow it mutably and keep the number of its elements.
const KEEPS_LENGTH: &[&str] = &[
    "alloc::collections::VecDeque::get_mut",
    "alloc::collections::VecDeque::iter_mut",
    "alloc::collections::VecDeque::front_mut",
    "alloc::collections::VecDeque::back_mut",
    "alloc::collections::VecDeque::swap",
];

/// A local variable and the fields read from it, such as `self.items`.
#[derive(Clone, PartialEq, Eq)]
pub struct Place {
    pub local: HirId,
    pub fields: Vec<Symbol>,
}

impl Place {
    pub fn of(expr: &Expr<'_>) -> Option<Place> {
        match expr.kind {
            ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
                Res::Local(local) => Some(Place {
                    local,
                    fields: Vec::new(),
                }),
                _ => None,
            },
            ExprKind::Field(base, field) => {
                let mut place = Place::of(base)?;
                place.fields.push(field.name);
                Some(place)
            }
            ExprKind::AddrOf(_, _, inner)
            | ExprKind::Unary(UnOp::Deref, inner)
            | ExprKind::DropTemps(inner) => Place::of(inner),
            _ => None,
        }
    }

    /// One place contains the other, so a change through one can change the other.
    pub fn overlaps(&self, other: &Place) -> bool {
        self.local == other.local && self.fields.iter().zip(&other.fields).all(|(a, b)| a == b)
    }
}

/// A slice, an array, a `Vec`, a `VecDeque`, or a modeled slice-like type, behind any references.
pub(crate) fn is_indexable_sequence(tcx: TyCtxt<'_>, ty: Ty<'_>, models: &ActiveModels) -> bool {
    match ty.peel_refs().kind() {
        ty::Slice(_) | ty::Array(..) => true,
        ty::Adt(adt, _) => {
            tcx.get_diagnostic_name(adt.did())
                .is_some_and(|name| matches!(name.as_str(), "Vec" | "VecDeque"))
                || paths::lookup_set(tcx, adt.did(), &models.panics.slice_types).is_some()
        }
        _ => false,
    }
}

/// The place of `place.len()`.
pub(crate) fn length_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Place> {
    let ExprKind::MethodCall(_, receiver, [], _) = expr.kind else {
        return None;
    };
    let def_id = typeck.type_dependent_def_id(expr.hir_id)?;
    if !paths::matches(tcx, def_id, STD_LENS)
        && paths::lookup_call(tcx, Some(typeck), def_id, expr, &models.panics.len_methods).is_none()
    {
        return None;
    }
    seen(tcx, typeck, receiver)
}

/// Views of a sequence with the same length: the bytes of a `str` or a `String`, the slice
/// of a `Vec`.
const VIEWS: &[&str] = &[
    "core::str::as_bytes",
    "alloc::string::String::as_bytes",
    "alloc::vec::Vec::as_slice",
];

/// The place whose elements `expr` reads: through `as_bytes()` or `as_slice()` or an
/// immutable local bound to one, and through `Deref` of a one-field wrapper to what its field
/// holds (`params.len()` reads `params.0`).
pub(crate) fn seen<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<Place> {
    let view = |expr: &'tcx Expr<'tcx>| match expr.kind {
        ExprKind::MethodCall(_, receiver, [], _) if calls(tcx, typeck, expr, VIEWS) => {
            Some(receiver)
        }
        _ => None,
    };
    if let Some(viewed) = view(expr) {
        return seen(tcx, typeck, viewed);
    }
    if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
        && let Res::Local(local) = path.res
        && let Some(viewed) = immutable_let_init(tcx, local).and_then(view)
    {
        return seen(tcx, typeck, viewed);
    }
    let mut place = Place::of(expr)?;
    place.fields.extend(wrapped_field(tcx, typeck, expr));
    Some(place)
}

/// The field that the first `Deref` that the type checker inserts on `expr` goes to, when the
/// type is a struct of one field that holds the target, directly or behind an `Rc`, an `Arc`
/// or a `Box`.
fn wrapped_field<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &Expr<'_>,
) -> Option<Symbol> {
    let mut source = typeck.expr_ty(expr);
    for adjustment in typeck.expr_adjustments(expr) {
        if let Adjust::Deref(DerefAdjustKind::Overloaded(_)) = adjustment.kind {
            let ty::Adt(wrapper, args) = source.kind() else {
                return None;
            };
            if !wrapper.is_struct() {
                return None;
            }
            let [field] = &wrapper.non_enum_variant().fields.raw[..] else {
                return None;
            };
            let held = field.ty(tcx, args).skip_normalization();
            let behind_pointer = match held.kind() {
                ty::Adt(pointer, inner) => {
                    (pointer.is_box()
                        || tcx
                            .get_diagnostic_name(pointer.did())
                            .is_some_and(|name| matches!(name.as_str(), "Rc" | "Arc")))
                        && inner.type_at(0) == adjustment.target
                }
                _ => false,
            };
            return (held == adjustment.target || behind_pointer).then_some(field.name);
        }
        source = adjustment.target;
    }
    None
}

/// The innermost loop or closure around a node, which may run it again after the place
/// changed.
pub(crate) fn repeating_scope(tcx: TyCtxt<'_>, hir_id: HirId) -> Option<HirId> {
    tcx.hir_parent_iter(hir_id).find_map(|(id, node)| {
        matches!(
            node,
            Node::Expr(Expr {
                kind: ExprKind::Loop(..) | ExprKind::Closure(..),
                ..
            })
        )
        .then_some(id)
    })
}

pub(crate) fn same_loop(tcx: TyCtxt<'_>, search: HirId, call: HirId) -> bool {
    repeating_scope(tcx, search) == repeating_scope(tcx, call)
}

/// No code written between the end of `search` and the start of `call` uses `place`, or a
/// place that contains it or that it contains, other than through a shared borrow or in a way
/// that keeps the length of a slice, an array or a `Vec`: indexing, or a method of a slice.
pub(crate) fn unchanged_between<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    search: Span,
    call: &Expr<'_>,
) -> bool {
    if search.from_expansion() || call.span.from_expansion() || search.hi() > call.span.lo() {
        return false;
    }
    unchanged_in_body(
        tcx,
        typeck,
        place,
        (search.hi(), call.span.lo()),
        branches(tcx, call.hir_id).collect(),
    )
}

/// No code written between `from` and `to` changes `place`, by the rules of
/// [`unchanged_between`].
pub(crate) fn unchanged_in<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    (from, to): (BytePos, BytePos),
) -> bool {
    unchanged_in_body(tcx, typeck, place, (from, to), Vec::new())
}

fn unchanged_in_body<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    (from, to): (BytePos, BytePos),
    call_branches: Vec<Branch>,
) -> bool {
    if from > to {
        return false;
    }
    let owner = tcx.hir_enclosing_body_owner(place.local);
    let Some(root) = tcx.typeck_root_def_id(owner.to_def_id()).as_local() else {
        return false;
    };
    let body = tcx.hir_body_owned_by(root);
    let mut uses = PlaceUses {
        tcx,
        typeck,
        place,
        from,
        to,
        call_branches,
        changed: false,
    };
    uses.visit_expr(body.value);
    !uses.changed
}

/// `place` holds at `at` what it held when `read` ran: by the rules of [`unchanged_between`],
/// no code between them changes it, and no code changes it in a loop or a closure that holds
/// `at` but not `read`, which can run `at` again after such a change.
pub(crate) fn stable_between<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    read: &Expr<'_>,
    at: &'tcx Expr<'tcx>,
) -> bool {
    if tcx
        .hir_parent_id_iter(read.hir_id)
        .any(|id| id == at.hir_id)
    {
        return unchanged_within(tcx, typeck, place, read.span.hi(), at);
    }
    if !unchanged_between(tcx, typeck, place, read.span, at) {
        return false;
    }
    let outermost = tcx
        .hir_parent_iter(at.hir_id)
        .filter_map(|(_, node)| match node {
            Node::Expr(scope)
                if matches!(scope.kind, ExprKind::Loop(..) | ExprKind::Closure(..)) =>
            {
                Some(scope)
            }
            _ => None,
        })
        .take_while(|scope| {
            !tcx.hir_parent_id_iter(read.hir_id)
                .any(|id| id == scope.hir_id)
        })
        .last();
    outermost.is_none_or(|scope| {
        unchanged_within(tcx, typeck, place, scope.span.source_callsite().lo(), scope)
    })
}

/// No code written inside `scope` from `from` on changes `place`, by the rules of
/// [`unchanged_between`].
fn unchanged_within<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    from: BytePos,
    scope: &'tcx Expr<'tcx>,
) -> bool {
    let to = scope.span.source_callsite().hi();
    if from > to {
        return false;
    }
    let mut uses = PlaceUses {
        tcx,
        typeck,
        place,
        from,
        to,
        call_branches: Vec::new(),
        changed: false,
    };
    uses.visit_expr(scope);
    !uses.changed
}

/// The conditions that hold or fail whenever `expr` runs: the left side of a `&&` or a `||`
/// that `expr` is on the right of (`true` for `&&`), and the condition of an `if` that `expr`
/// is a branch of (`true` for the `then` branch). The walk stops at the enclosing closure or
/// item.
pub(crate) fn dominating(tcx: TyCtxt<'_>, expr: HirId) -> impl Iterator<Item = (&Expr<'_>, bool)> {
    let mut child = expr;
    tcx.hir_parent_iter(expr)
        .take_while(|(_, node)| {
            !matches!(
                node,
                Node::Expr(Expr {
                    kind: ExprKind::Closure(..),
                    ..
                }) | Node::Item(_)
                    | Node::ImplItem(_)
                    | Node::TraitItem(_)
            )
        })
        .filter_map(move |(id, node)| {
            let below = std::mem::replace(&mut child, id);
            match node {
                Node::Expr(Expr {
                    kind: ExprKind::Binary(op, left, right),
                    ..
                }) if right.hir_id == below => match op.node {
                    BinOpKind::And => Some((*left, true)),
                    BinOpKind::Or => Some((*left, false)),
                    _ => None,
                },
                Node::Expr(Expr {
                    kind: ExprKind::If(condition, then, otherwise),
                    ..
                }) => {
                    if then.hir_id == below {
                        Some((*condition, true))
                    } else if otherwise.is_some_and(|otherwise| otherwise.hir_id == below) {
                        Some((*condition, false))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        })
}

/// One `match` arm or `if` branch, identified by its enclosing `match`/`if` and the branch node.
#[derive(Clone, Copy)]
struct Branch {
    owner: HirId,
    arm: HirId,
}

struct PlaceUses<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'a TypeckResults<'tcx>,
    place: &'a Place,
    from: BytePos,
    to: BytePos,
    /// The match arms and `if` branches the call sits in, by the expression they belong to.
    call_branches: Vec<Branch>,
    changed: bool,
}

impl<'tcx> Visitor<'tcx> for PlaceUses<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_stmt(&mut self, stmt: &'tcx rustc_hir::Stmt<'tcx>) {
        if self.changed || self.outside(stmt.span) {
            return;
        }
        intravisit::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.changed || self.outside(expr.span) {
            return;
        }
        if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
            && path.res == Res::Local(self.place.local)
            && (expr.span.from_expansion()
                || (expr.span.lo() >= self.from && expr.span.hi() <= self.to))
            && !self.other_branch(expr.hir_id)
        {
            let (outer, used) = widest_place(self.tcx, expr, self.place.local);
            self.changed = used.overlaps(self.place)
                && !shared_use(self.tcx, self.typeck, outer)
                && !self.assigned_after(outer);
        }
        intravisit::walk_expr(self, expr);
    }
}

impl PlaceUses<'_, '_> {
    /// Whether `span` is non-macro source strictly before `self.from` or strictly after `self.to`.
    fn outside(&self, span: Span) -> bool {
        self.from <= self.to
            && !span.from_expansion()
            && !span.is_dummy()
            && (span.hi() < self.from || span.lo() > self.to)
    }
    /// `target` is assigned a value that the call is part of (`v = &v[1..]`): the assignment
    /// happens after the call.
    fn assigned_after(&self, target: &Expr<'_>) -> bool {
        matches!(
            self.tcx.parent_hir_node(target.hir_id),
            Node::Expr(Expr {
                kind: ExprKind::Assign(assigned, value, _),
                ..
            }) if assigned.hir_id == target.hir_id
                && value.span.lo() <= self.to
                && self.to < value.span.hi()
        )
    }

    /// `hir_id` sits in another arm or branch of a `match` or an `if` than the call, so the
    /// two never run in one pass.
    fn other_branch(&self, hir_id: HirId) -> bool {
        branches(self.tcx, hir_id).any(|branch| {
            self.call_branches
                .iter()
                .any(|call| call.owner == branch.owner && call.arm != branch.arm)
        })
    }
}

/// For each `match` arm and `if` branch around a node, the `match` or `if` and the branch.
fn branches(tcx: TyCtxt<'_>, hir_id: HirId) -> impl Iterator<Item = Branch> + '_ {
    let mut child = hir_id;
    tcx.hir_parent_iter(hir_id).filter_map(move |(id, node)| {
        let below = std::mem::replace(&mut child, id);
        match node {
            Node::Arm(_) => Some(Branch {
                owner: tcx.parent_hir_id(id),
                arm: id,
            }),
            Node::Expr(Expr {
                kind: ExprKind::If(_, then, Some(otherwise)),
                ..
            }) if below == then.hir_id || below == otherwise.hir_id => Some(Branch {
                owner: id,
                arm: below,
            }),
            _ => None,
        }
    })
}

/// The field chain that a path to `local` starts, and the place it reads.
fn widest_place<'tcx>(
    tcx: TyCtxt<'tcx>,
    path: &'tcx Expr<'tcx>,
    local: HirId,
) -> (&'tcx Expr<'tcx>, Place) {
    let mut outer = path;
    let mut place = Place {
        local,
        fields: Vec::new(),
    };
    while let Node::Expr(parent) = tcx.parent_hir_node(outer.hir_id)
        && let ExprKind::Field(base, field) = parent.kind
        && base.hir_id == outer.hir_id
    {
        place.fields.push(field.name);
        outer = parent;
    }
    (outer, place)
}

/// A shared borrow of `expr`: `&expr`, or a method that takes `&self`. An integer or a shared
/// reference is also read by a copy of its value.
pub(crate) fn shared_use<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &Expr<'_>,
) -> bool {
    let parent = tcx.parent_hir_node(expr.hir_id);
    let ty = typeck.expr_ty(expr);
    if ty.is_integral() || matches!(ty.kind(), ty::Ref(_, _, Mutability::Not)) {
        return match parent {
            Node::Expr(Expr {
                kind: ExprKind::Assign(target, ..) | ExprKind::AssignOp(_, target, _),
                ..
            }) => target.hir_id != expr.hir_id,
            Node::Expr(Expr {
                kind: ExprKind::AddrOf(_, Mutability::Mut, _),
                ..
            }) => false,
            Node::Expr(
                call @ Expr {
                    kind: ExprKind::MethodCall(_, receiver, ..),
                    ..
                },
            ) if receiver.hir_id == expr.hir_id => typeck
                .type_dependent_def_id(call.hir_id)
                .is_some_and(|def_id| {
                    !matches!(
                        first_input(tcx, def_id).map(Ty::kind),
                        Some(ty::Ref(_, _, Mutability::Mut))
                    )
                }),
            _ => true,
        };
    }
    match parent {
        Node::Expr(Expr {
            kind: ExprKind::AddrOf(BorrowKind::Ref, Mutability::Not, _),
            ..
        }) => true,
        Node::Expr(
            parent @ Expr {
                kind: ExprKind::MethodCall(_, receiver, _, _),
                ..
            },
        ) if receiver.hir_id == expr.hir_id => typeck
            .type_dependent_def_id(parent.hir_id)
            .is_some_and(|def_id| {
                matches!(
                    first_input(tcx, def_id).map(Ty::kind),
                    Some(ty::Ref(_, _, Mutability::Not))
                ) || paths::matches(tcx, def_id, KEEPS_LENGTH)
                    || tcx.inherent_impl_of_assoc(def_id).is_some_and(|block| {
                        matches!(
                            tcx.type_of(block)
                                .instantiate_identity()
                                .skip_normalization()
                                .kind(),
                            ty::Slice(_) | ty::Array(..)
                        )
                    })
            }),
        Node::Expr(Expr {
            kind: ExprKind::Index(base, ..),
            ..
        }) if base.hir_id == expr.hir_id => match typeck.expr_ty(expr).peel_refs().kind() {
            ty::Slice(_) | ty::Array(..) => true,
            ty::Adt(adt, _) => tcx
                .get_diagnostic_name(adt.did())
                .is_some_and(|name| matches!(name.as_str(), "Vec" | "VecDeque")),
            _ => false,
        },
        _ => false,
    }
}

/// The type of the first parameter of a function, as declared.
fn first_input(tcx: TyCtxt<'_>, def_id: DefId) -> Option<Ty<'_>> {
    tcx.fn_sig(def_id)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .inputs()
        .first()
        .copied()
}

/// The ends of a range expression, as written.
#[derive(Clone, Copy)]
pub(crate) enum Range<'tcx> {
    Full,
    /// `start..`
    From(&'tcx Expr<'tcx>),
    /// `..end`
    To(&'tcx Expr<'tcx>),
    /// `..=end`
    ToInclusive(&'tcx Expr<'tcx>),
    /// `start..end`
    Between(&'tcx Expr<'tcx>, &'tcx Expr<'tcx>),
    /// `start..=end`
    BetweenInclusive(&'tcx Expr<'tcx>, &'tcx Expr<'tcx>),
}

/// The range that `expr` builds, when it is a range literal.
pub(crate) fn range<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<Range<'tcx>> {
    let ty::Adt(adt, _) = typeck.expr_ty(expr).kind() else {
        return None;
    };
    let is = |item: LangItem| tcx.is_lang_item(adt.did(), item);

    if is(LangItem::RangeFull) {
        return Some(Range::Full);
    }
    if is(LangItem::RangeInclusiveStruct) {
        // `a..=b` is `RangeInclusive::new(a, b)`; another call can return any range.
        let ExprKind::Call(maker, [start, end]) = expr.kind else {
            return None;
        };
        return callee(typeck, maker)
            .is_some_and(|def_id| tcx.is_lang_item(def_id, LangItem::RangeInclusiveNew))
            .then_some(Range::BetweenInclusive(start, end));
    }
    let ExprKind::Struct(_, fields, _) = expr.kind else {
        return None;
    };
    let field = |name| {
        fields
            .iter()
            .find(|field| field.ident.name == name)
            .map(|field| field.expr)
    };
    if is(LangItem::Range) {
        Some(Range::Between(field(sym::start)?, field(sym::end)?))
    } else if is(LangItem::RangeFrom) {
        Some(Range::From(field(sym::start)?))
    } else if is(LangItem::RangeTo) {
        Some(Range::To(field(sym::end)?))
    } else if is(LangItem::RangeToInclusive) {
        Some(Range::ToInclusive(field(sym::end)?))
    } else {
        None
    }
}
