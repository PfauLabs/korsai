use rustc_ast::LitKind;
use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::{
    BinOpKind, BindingMode, ByRef, Expr, ExprKind, HirId, Mutability, Node, PatKind, UnOp,
};
use rustc_middle::ty::{self, ScalarInt, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults};
use rustc_span::DUMMY_SP;

use korsai::models::schema::ActiveModels;

use super::places::{
    ELEMENTS, Place, Range, callee, calls, dominating, enumerated_receiver, for_loop_of_pattern,
    immutable_let_init, int_literal, is_immutable_binding, is_indexable_sequence, is_ok_or,
    is_variant_pattern, length_of, peel_binding_pattern, peel_try_desugar, plain_immutable_binding,
    range, seen, stable_between,
};
use crate::paths;

/// What the code around a value shows about how large it can be at `at`, the expression that
/// uses the value.
pub struct Bounds<'a, 'tcx> {
    pub tcx: TyCtxt<'tcx>,
    pub typeck: &'a TypeckResults<'tcx>,
    pub at: &'tcx Expr<'tcx>,
    pub models: &'a ActiveModels,
}

/// The largest value an expression may have.
#[derive(Clone, Copy)]
enum Limit<'p> {
    Value(u128),
    /// The length of the place at `at`, less the second value.
    Len(&'p Place, u128),
}

impl Limit<'_> {
    /// The limit on `x` when `x + by` keeps within this one.
    fn less(self, by: u128) -> Option<Self> {
        match self {
            Limit::Value(value) => value.checked_sub(by).map(Limit::Value),
            Limit::Len(place, less) => less.checked_add(by).map(|less| Limit::Len(place, less)),
        }
    }

    /// The limit on `x` when `x - by` keeps within this one. For a length, one that can be
    /// tighter.
    fn more(self, by: u128) -> Option<Self> {
        match self {
            Limit::Value(value) => value.checked_add(by).map(Limit::Value),
            Limit::Len(place, less) => Some(Limit::Len(place, less.saturating_sub(by))),
        }
    }
}

/// How long a slice is at `at`.
enum Extent<'tcx> {
    /// The length of the place.
    Of(Place),
    /// The value of the expression.
    Value(&'tcx Expr<'tcx>),
}

/// The methods that take a sub-slice when it is in bounds.
const SUBSLICES: &[&str] = &["core::slice::get", "core::slice::get_mut"];

/// The methods that cut a slice in two at a position.
const SPLITS: &[&str] = &["core::slice::split_at"];

/// The sums that return `None` on overflow instead of a wrong value.
const CHECKED_ADD: &[&str] = &["core::num::checked_add"];

/// The lengths of a string in bytes.
const STRING_LENS: &[&str] = &["core::str::len", "alloc::string::String::len"];

/// `Option::filter`, which keeps a value only when the predicate holds for it.
const FILTER: &[&str] = &["core::option::Option::filter"];

/// A bound below the largest number of seconds that a `Duration` holds.
const MAX_SECONDS: f64 = 1.8e19;

/// The methods that return a prefix of a string, which ends on a character boundary.
const END_TRIMS: &[&str] = &[
    "core::str::trim_end",
    "core::str::trim_end_matches",
    "core::str::trim_ascii_end",
];

/// `small < large` when `strict`, else `small <= large`, between unsigned integers.
struct Order<'tcx> {
    small: &'tcx Expr<'tcx>,
    large: &'tcx Expr<'tcx>,
    strict: bool,
}

/// Calls that convert an integer to a wider one without changing it.
const WIDENING: &[&str] = &["core::convert::From::from"];

/// Calls that return the smaller of two values.
const MIN: &[&str] = &["core::cmp::min"];

/// The methods of an integer that cap it by an argument.
const CAPS: &[(&str, Cap)] = &[
    ("core::cmp::Ord::min", Cap::Min),
    ("core::cmp::Ord::clamp", Cap::Clamp),
    ("core::num::saturating_sub", Cap::SaturatingSub),
];

#[derive(Clone, Copy)]
enum Cap {
    /// `a.min(b)`
    Min,
    /// `a.clamp(low, high)`
    Clamp,
    /// `a.saturating_sub(b)` on unsigned integers
    SaturatingSub,
}

/// Calls that return the larger of two values.
const MAX: &[&str] = &["core::cmp::max", "core::cmp::Ord::max"];

/// `NonZero::get`, which is never zero.
const NON_ZERO: &[&str] = &["core::num::NonZero::get"];

/// Iterator methods that call their closure with each item, or a reference to it, as the
/// first argument.
const ITEM_CLOSURES: &[&str] = &[
    "core::iter::Iterator::all",
    "core::iter::Iterator::any",
    "core::iter::Iterator::filter",
    "core::iter::Iterator::filter_map",
    "core::iter::Iterator::find",
    "core::iter::Iterator::find_map",
    "core::iter::Iterator::flat_map",
    "core::iter::Iterator::for_each",
    "core::iter::Iterator::inspect",
    "core::iter::Iterator::map",
    "core::iter::Iterator::position",
    "core::iter::Iterator::skip_while",
    "core::iter::Iterator::take_while",
];

/// Iterator adapters that keep the exact items (and therefore slice lengths) of the receiver.
const PRESERVES_WINDOW_ITEMS: &[&str] = &[
    "core::iter::Iterator::filter",
    "core::iter::Iterator::inspect",
    "core::iter::Iterator::rev",
    "core::iter::Iterator::skip",
    "core::iter::Iterator::skip_while",
    "core::iter::Iterator::take",
    "core::iter::Iterator::take_while",
    "core::iter::Iterator::step_by",
    "core::iter::Iterator::copied",
    "core::iter::Iterator::cloned",
];

impl<'tcx> Bounds<'_, 'tcx> {
    /// `index` reads inside `receiver`: an integer index below its length, or a range that
    /// ends within it and does not start after its end. The length is the one a fixed-size
    /// array has by its type, or the one a slice, an array or a `Vec` has at `at`.
    pub fn index_fits(&self, receiver: &'tcx Expr<'tcx>, index: &'tcx Expr<'tcx>) -> bool {
        self.fits(receiver, index, 1)
    }

    /// `position` is at most the length of `receiver`, as [`Bounds::index_fits`] finds it.
    pub fn position_fits(&self, receiver: &'tcx Expr<'tcx>, position: &'tcx Expr<'tcx>) -> bool {
        self.fits(receiver, position, 0)
    }

    fn fits(&self, receiver: &'tcx Expr<'tcx>, index: &'tcx Expr<'tcx>, past: u128) -> bool {
        if past == 0 && self.constant(index) == Some(0) {
            return true;
        }
        let place = seen(self.tcx, self.typeck, receiver);
        let len = match (self.fixed_len(receiver), &place) {
            (Some(len), _) => Limit::Value(len),
            (None, Some(place))
                if is_indexable_sequence(
                    self.tcx,
                    self.typeck.expr_ty_adjusted(receiver),
                    self.models,
                ) =>
            {
                Limit::Len(place, 0)
            }
            _ => return false,
        };
        self.within(len, index, past)
    }

    /// `index` is in bounds of `base`, a newtype whose `Index` passes the index on to the
    /// array it wraps, as `derive_more::Index` writes it (`FixedBytes<32>`, an `Address`
    /// around `FixedBytes<20>`).
    pub fn newtype_index_fits(&self, base: &Expr<'_>, index: &'tcx Expr<'tcx>) -> bool {
        forwarded_len(self.tcx, self.typeck.expr_ty(base))
            .is_some_and(|len| self.within(Limit::Value(len), index, 1))
    }

    fn within(&self, len: Limit<'_>, index: &'tcx Expr<'tcx>, past: u128) -> bool {
        match range(self.tcx, self.typeck, index) {
            Some(range) => self.range_fits(range, len),
            None => len
                .less(past)
                .is_some_and(|limit| self.at_most(index, limit, 0)),
        }
    }

    fn range_fits(&self, range: Range<'tcx>, len: Limit<'_>) -> bool {
        let last = |end| len.less(1).is_some_and(|last| self.at_most(end, last, 0));
        match range {
            Range::Full => true,
            Range::From(start) => self.at_most(start, len, 0),
            Range::To(end) => self.at_most(end, len, 0),
            Range::ToInclusive(end) => last(end),
            Range::Between(start, end) => self.at_most(end, len, 0) && self.not_after(start, end),
            Range::BetweenInclusive(start, end) => last(end) && self.not_after(start, end),
        }
    }

    /// `start <= end`, from their values, from `end` being `start` plus a value, or from a
    /// condition that holds at `at`.
    fn not_after(&self, start: &'tcx Expr<'tcx>, end: &'tcx Expr<'tcx>) -> bool {
        match (self.constant(start), self.constant(end)) {
            (Some(0), _) => return true,
            (Some(start), Some(end)) => return start <= end,
            _ => {}
        }
        let (Some(first), Some(last)) = (Place::of(start), Place::of(end)) else {
            return Place::of(start).is_some_and(|first| {
                matches!(end.kind, ExprKind::Binary(op, left, _)
                    if op.node == BinOpKind::Add && Place::of(left).as_ref() == Some(&first))
            });
        };
        self.orders(self.at).any(|order| {
            Place::of(order.small).as_ref() == Some(&first)
                && Place::of(order.large).as_ref() == Some(&last)
                && stable_between(self.tcx, self.typeck, &first, order.small, start)
                && stable_between(self.tcx, self.typeck, &last, order.large, end)
        })
    }

    /// The comparisons that hold whenever `expr` runs, from the conditions that guard it.
    fn orders(&self, expr: &Expr<'_>) -> impl Iterator<Item = Order<'tcx>> {
        let mut orders = Vec::new();
        for (condition, holds) in dominating(self.tcx, expr.hir_id) {
            self.collect_orders(condition, holds, &mut orders);
        }
        orders.into_iter()
    }

    fn collect_orders(&self, condition: &'tcx Expr<'tcx>, holds: bool, out: &mut Vec<Order<'tcx>>) {
        match condition.kind {
            ExprKind::DropTemps(inner) => self.collect_orders(inner, holds, out),
            ExprKind::Unary(UnOp::Not, inner) => self.collect_orders(inner, !holds, out),
            ExprKind::Binary(op, left, right) => {
                let order = |small, large, strict| Order {
                    small,
                    large,
                    strict,
                };
                match (op.node, holds) {
                    (BinOpKind::And, true) | (BinOpKind::Or, false) => {
                        self.collect_orders(left, holds, out);
                        self.collect_orders(right, holds, out);
                    }
                    _ if !self.is_unsigned(left) || !self.is_unsigned(right) => {}
                    (BinOpKind::Lt, true) | (BinOpKind::Ge, false) => {
                        out.push(order(left, right, true));
                    }
                    (BinOpKind::Le, true) | (BinOpKind::Gt, false) => {
                        out.push(order(left, right, false));
                    }
                    (BinOpKind::Gt, true) | (BinOpKind::Le, false) => {
                        out.push(order(right, left, true));
                    }
                    (BinOpKind::Ge, true) | (BinOpKind::Lt, false) => {
                        out.push(order(right, left, false));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn is_unsigned(&self, expr: &Expr<'_>) -> bool {
        matches!(self.typeck.expr_ty(expr).kind(), ty::Uint(_))
    }

    /// The length of each item of a `for` loop or iterator closure over `windows(n)` or
    /// `chunks_exact(n)` with a constant `n`, when `local` is that item.
    fn window_len(&self, local: HirId) -> Option<u128> {
        let (mut iterable, None) = self.items_of(local)? else {
            return None;
        };
        while let ExprKind::MethodCall(_, inner, _, _) = iterable.kind
            && calls(self.tcx, self.typeck, iterable, PRESERVES_WINDOW_ITEMS)
        {
            iterable = inner;
        }
        let ExprKind::MethodCall(_, _, [size], _) = iterable.kind else {
            return None;
        };
        if !calls(
            self.tcx,
            self.typeck,
            iterable,
            &["core::slice::windows", "core::slice::chunks_exact"],
        ) {
            return None;
        }
        self.constant(size)
    }

    /// The length of a fixed-size array, behind any references, or of a constant range of
    /// one (`array[2..6]`).
    pub fn fixed_len(&self, expr: &'tcx Expr<'tcx>) -> Option<u128> {
        if let ty::Array(_, len) = self.typeck.expr_ty(expr).peel_refs().kind() {
            return len.try_to_target_usize(self.tcx).map(u128::from);
        }
        if let Some(inner) = peel_try_desugar(expr) {
            return self.fixed_len(inner);
        }
        match expr.kind {
            ExprKind::AddrOf(_, _, inner) | ExprKind::DropTemps(inner) => self.fixed_len(inner),
            ExprKind::Index(base, index, _) => {
                let len = self
                    .fixed_len(base)
                    .or_else(|| forwarded_len(self.tcx, self.typeck.expr_ty(base)))?;
                let (start, end) = match range(self.tcx, self.typeck, index)? {
                    Range::Full => (0, len),
                    Range::From(start) => (self.constant(start)?, len),
                    Range::To(end) => (0, self.constant(end)?),
                    Range::ToInclusive(end) => (0, self.constant(end)?.checked_add(1)?),
                    Range::Between(start, end) => (self.constant(start)?, self.constant(end)?),
                    Range::BetweenInclusive(start, end) => {
                        (self.constant(start)?, self.constant(end)?.checked_add(1)?)
                    }
                };
                end.checked_sub(start)
            }
            ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) => {
                let Res::Local(local) = path.res else {
                    return None;
                };
                match immutable_let_init(self.tcx, local) {
                    Some(init) => self.fixed_len(init),
                    None => self.split_len(local).or_else(|| self.window_len(local)),
                }
            }
            ExprKind::MethodCall(segment, receiver, args, _) => {
                let def_id = self.typeck.type_dependent_def_id(expr.hir_id)?;
                if is_ok_or(self.tcx, def_id, self.models) {
                    return self.fixed_len(receiver);
                }
                if args.is_empty()
                    && matches!(segment.ident.as_str(), "as_slice" | "as_mut_slice")
                    && matches!(self.typeck.expr_ty(expr).peel_refs().kind(), ty::Slice(_))
                {
                    return self
                        .fixed_len(receiver)
                        .or_else(|| forwarded_len(self.tcx, self.typeck.expr_ty(receiver)));
                }
                if !paths::matches(self.tcx, def_id, SUBSLICES) {
                    return None;
                }
                let [index] = args else {
                    return None;
                };
                self.constant_range_len(range(self.tcx, self.typeck, index)?)
            }
            _ => None,
        }
    }

    /// How many elements `get` returns for a range whose length is a constant (either both
    /// ends are constants, or `end` is `start + k`).
    fn constant_range_len(&self, range: Range<'tcx>) -> Option<u128> {
        match range {
            Range::To(end) => self.constant(end),
            Range::ToInclusive(end) => self.constant(end)?.checked_add(1),
            Range::Between(start, end) => self.range_span(start, end),
            Range::BetweenInclusive(start, end) => self.range_span(start, end)?.checked_add(1),
            Range::Full | Range::From(_) => None,
        }
    }

    fn range_span(&self, start: &Expr<'_>, end: &Expr<'_>) -> Option<u128> {
        if let (Some(start), Some(end)) = (self.constant(start), self.constant(end)) {
            return end.checked_sub(start);
        }
        let place = Place::of(start)?;
        let ExprKind::Binary(op, left, right) = end.kind else {
            return None;
        };
        if op.node != BinOpKind::Add {
            return None;
        }
        if Place::of(left).as_ref() == Some(&place) {
            self.constant(right)
        } else if Place::of(right).as_ref() == Some(&place) {
            self.constant(left)
        } else {
            None
        }
    }

    /// The length of a half that `let (head, tail) = x.split_at(mid)` binds, when `mid` is a
    /// constant and `x` has a fixed length.
    fn split_len(&self, local: HirId) -> Option<u128> {
        let binding = plain_immutable_binding(self.tcx, local)?;
        let Node::Pat(tuple) = self.tcx.parent_hir_node(binding.hir_id) else {
            return None;
        };
        let PatKind::Tuple([head, tail], dots) = tuple.kind else {
            return None;
        };
        if dots.as_opt_usize().is_some() {
            return None;
        }
        let Node::LetStmt(statement) = self.tcx.parent_hir_node(tuple.hir_id) else {
            return None;
        };
        let init = statement.init?;
        let ExprKind::MethodCall(_, receiver, [mid], _) = init.kind else {
            return None;
        };
        if !calls(self.tcx, self.typeck, init, SPLITS) {
            return None;
        }
        let (mid, whole) = (self.constant(mid)?, self.fixed_len(receiver)?);
        let tail_len = whole.checked_sub(mid)?;
        if head.hir_id == binding.hir_id {
            Some(mid)
        } else if tail.hir_id == binding.hir_id {
            Some(tail_len)
        } else {
            None
        }
    }

    /// The value of an unsigned integer expression that the compiler knows: a literal, a
    /// named constant, and arithmetic and widening casts of them.
    pub fn constant(&self, expr: &Expr<'_>) -> Option<u128> {
        if !self.is_unsigned(expr) {
            return None;
        }
        match expr.kind {
            ExprKind::Lit(lit) => match lit.node {
                LitKind::Int(value, _) => Some(value.get()),
                _ => None,
            },
            ExprKind::Path(_) => Some(self.named_constant(expr)?.to_bits_unchecked()),
            ExprKind::Binary(op, left, right) => {
                let (left, right) = (self.constant(left)?, self.constant(right)?);
                match op.node {
                    BinOpKind::Add => left.checked_add(right),
                    BinOpKind::Sub => left.checked_sub(right),
                    BinOpKind::Mul => left.checked_mul(right),
                    BinOpKind::Div => left.checked_div(right),
                    _ => None,
                }
            }
            ExprKind::Cast(inner, _) | ExprKind::DropTemps(inner) => {
                let value = self.constant(inner)?;
                (value <= self.type_max(self.typeck.expr_ty(expr))?).then_some(value)
            }
            _ => None,
        }
    }

    /// The value of the named constant that the path `expr` reads. A constant of a trait
    /// counts only where the type that implements it is known: an implementation can override
    /// the default, and without a default there is nothing to evaluate.
    fn named_constant(&self, expr: &Expr<'_>) -> Option<ScalarInt> {
        let ExprKind::Path(ref qpath) = expr.kind else {
            return None;
        };
        let Res::Def(DefKind::Const | DefKind::AssocConst, def_id) =
            self.typeck.qpath_res(qpath, expr.hir_id)
        else {
            return None;
        };
        let value = if self.tcx.trait_of_assoc(def_id).is_some() {
            let args = self.typeck.node_args(expr.hir_id);
            if args.has_param() || args.has_infer() || args.references_error() {
                return None;
            }
            let typing_env = ty::TypingEnv::fully_monomorphized();
            let instance = ty::Instance::try_resolve(self.tcx, typing_env, def_id, args).ok()??;
            self.tcx
                .const_eval_instance(typing_env, instance, DUMMY_SP)
                .ok()?
        } else {
            self.tcx.const_eval_poly(def_id).ok()?
        };
        value.try_to_scalar_int()
    }

    /// `expr <= limit`, following at most two locals or conditions.
    fn at_most(&self, expr: &'tcx Expr<'tcx>, limit: Limit<'_>, hops: usize) -> bool {
        if let Some(value) = self.constant(expr) {
            return match limit {
                Limit::Value(limit) => value <= limit,
                Limit::Len(_, less) => value == 0 && less == 0,
            };
        }
        if let Limit::Len(place, 0) = limit
            && length_of(self.tcx, self.typeck, expr, self.models).as_ref() == Some(place)
        {
            return stable_between(self.tcx, self.typeck, place, expr, self.at);
        }
        match expr.kind {
            ExprKind::DropTemps(inner) => self.at_most(inner, limit, hops),
            // `x >> k` is at most the largest value of the type of `x` shifted, provided `k` is
            // strictly below the bit width of `x` (otherwise shifting panics in debug or masks
            // the shift count in release). The shift is often an `i32` literal, which `constant`
            // leaves out.
            ExprKind::Binary(op, left, right) if op.node == BinOpKind::Shr => {
                let Limit::Value(most) = limit else {
                    return false;
                };
                let left_ty = self.typeck.expr_ty(left);
                let (Some(bits), Some(by), Some(top)) = (
                    self.uint_bits(left_ty),
                    int_literal(right),
                    self.type_max(left_ty),
                ) else {
                    return false;
                };
                by < u128::from(bits) && (top >> by) <= most
            }
            ExprKind::Binary(op, left, right) => {
                self.arithmetic_at_most(op.node, left, right, limit, hops)
            }
            ExprKind::Cast(inner, _) => self.widened_at_most(expr, inner, limit, hops),
            ExprKind::Call(callee_expr, args) => {
                let Some(def_id) = callee(self.typeck, callee_expr) else {
                    return false;
                };
                match args {
                    [arg] if paths::matches(self.tcx, def_id, WIDENING) => {
                        self.widened_at_most(expr, arg, limit, hops)
                    }
                    [left, right] if paths::matches(self.tcx, def_id, MIN) => {
                        self.at_most(left, limit, hops) || self.at_most(right, limit, hops)
                    }
                    _ => false,
                }
            }
            ExprKind::MethodCall(_, receiver, args, _) => {
                let Some(def_id) = self.typeck.type_dependent_def_id(expr.hir_id) else {
                    return false;
                };
                let Some(&(_, kind)) = paths::lookup(self.tcx, def_id, CAPS, |(path, _)| path)
                else {
                    return false;
                };
                match (kind, args) {
                    (Cap::Min, [other]) => {
                        self.at_most(receiver, limit, hops) || self.at_most(other, limit, hops)
                    }
                    (Cap::Clamp, [_, high]) => self.at_most(high, limit, hops),
                    (Cap::SaturatingSub, [_]) if self.is_unsigned(receiver) => {
                        self.at_most(receiver, limit, hops)
                    }
                    _ => false,
                }
            }
            ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) if hops < 2 => {
                if let Res::Local(local) = path.res
                    && let Some(init) = immutable_let_init(self.tcx, local)
                {
                    return self.at_most(init, limit, hops + 1);
                }
                let Res::Local(local) = path.res else {
                    return false;
                };
                self.item_at_most(local, limit, hops + 1) || self.guarded(expr, limit, hops + 1)
            }
            ExprKind::Field(..) if hops < 2 => self.guarded(expr, limit, hops + 1),
            _ => false,
        }
    }

    /// `left op right <= limit`, where one side is a constant.
    fn arithmetic_at_most(
        &self,
        op: BinOpKind,
        left: &'tcx Expr<'tcx>,
        right: &'tcx Expr<'tcx>,
        limit: Limit<'_>,
        hops: usize,
    ) -> bool {
        let (operand, by) = match (self.constant(left), self.constant(right)) {
            (_, Some(by)) => (left, by),
            (Some(by), None) if matches!(op, BinOpKind::Add | BinOpKind::BitAnd) => (right, by),
            _ => return false,
        };
        let most = match limit {
            Limit::Value(most) => Some(most),
            Limit::Len(..) => None,
        };
        let limit = match op {
            // `x & MASK` is at most the mask, and `x % n` below `n`.
            BinOpKind::BitAnd if most.is_some_and(|most| by <= most) => return true,
            BinOpKind::Rem if most.is_some_and(|most| by >= 1 && by - 1 <= most) => {
                return true;
            }
            BinOpKind::BitAnd if most.is_some() => Some(limit),
            // `x / n` and `x % n` with `n >= 1` are at most `x` (`&s[..s.len() / 2]`,
            // `&s[s.len() % 2..]`). A divisor of zero is a panic of its own.
            BinOpKind::Div | BinOpKind::Rem if by >= 1 && self.is_unsigned(left) => Some(limit),
            BinOpKind::Add => limit.less(by),
            // `x - by` wraps below zero to a huge value unless `x >= by`.
            BinOpKind::Sub if self.at_least(operand, by, hops) => limit.more(by),
            _ => None,
        };
        limit.is_some_and(|limit| self.at_most(operand, limit, hops))
    }

    /// No `x - k` with a constant `k` in `expr` wraps below zero: `x` is at least `k`. The
    /// walk goes through ranges, casts and other arithmetic.
    pub fn no_wrap(&self, expr: &'tcx Expr<'tcx>) -> bool {
        match expr.kind {
            ExprKind::Binary(op, left, right) => {
                let wraps = op.node == BinOpKind::Sub
                    && self
                        .constant(right)
                        .is_some_and(|by| !self.at_least(left, by, 0));
                !wraps && self.no_wrap(left) && self.no_wrap(right)
            }
            ExprKind::DropTemps(inner) | ExprKind::Cast(inner, _) => self.no_wrap(inner),
            ExprKind::Struct(_, fields, _) => fields.iter().all(|field| self.no_wrap(field.expr)),
            ExprKind::Call(_, args) => args.iter().all(|arg| self.no_wrap(arg)),
            _ => true,
        }
    }

    /// `expr` is at least `least`, so `expr - least` does not wrap: a constant, the length
    /// of a place that a check shows is long enough, a sum with a constant, an item of a
    /// range that starts high enough, or a value that a guard keeps above a constant.
    fn at_least(&self, expr: &'tcx Expr<'tcx>, least: u128, hops: usize) -> bool {
        if least == 0 {
            return true;
        }
        if let Some(value) = self.constant(expr) {
            return value >= least;
        }
        if let Some(place) = length_of(self.tcx, self.typeck, expr, self.models) {
            return super::proofs::length_at_least(
                self.tcx,
                self.typeck,
                self.at,
                &place,
                least,
                self.models,
            );
        }
        match expr.kind {
            ExprKind::DropTemps(inner) => self.at_least(inner, least, hops),
            ExprKind::Binary(op, left, right) if op.node == BinOpKind::Add => {
                let rest = |by: u128| least.saturating_sub(by);
                self.constant(right)
                    .is_some_and(|by| self.at_least(left, rest(by), hops))
                    || self
                        .constant(left)
                        .is_some_and(|by| self.at_least(right, rest(by), hops))
            }
            ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) if hops < 2 => {
                let Res::Local(local) = path.res else {
                    return false;
                };
                if let Some(init) = immutable_let_init(self.tcx, local) {
                    return self.at_least(init, least, hops + 1);
                }
                self.item_at_least(local, least) || self.guarded_above(expr, least)
            }
            _ => false,
        }
    }

    /// The immutable binding `local` takes the items of a range whose start is at least
    /// `least`.
    fn item_at_least(&self, local: HirId, least: u128) -> bool {
        let Some((items, None)) = self.items_of(local) else {
            return false;
        };
        let Some(Range::From(start) | Range::Between(start, _) | Range::BetweenInclusive(start, _)) =
            range(self.tcx, self.typeck, items)
        else {
            return false;
        };
        self.constant(start).is_some_and(|start| start >= least)
    }

    /// A condition that guards `expr` keeps it above a constant (`i > 0`, `i >= 2`), and the
    /// place that `expr` reads has not changed since.
    fn guarded_above(&self, expr: &'tcx Expr<'tcx>, least: u128) -> bool {
        let Some(place) = Place::of(expr) else {
            return false;
        };
        let above = self.orders(expr).any(|order| {
            Place::of(order.large).as_ref() == Some(&place)
                && stable_between(self.tcx, self.typeck, &place, order.large, expr)
                && self.constant(order.small).is_some_and(|small| {
                    small
                        .checked_add(u128::from(order.strict))
                        .is_some_and(|low| low >= least)
                })
        });
        above
            || least == 1
                && dominating(self.tcx, expr.hir_id)
                    .any(|(condition, holds)| self.not_zero(condition, holds, &place, expr))
    }

    /// `condition`, when it is `holds`, shows that the unsigned `place` is not zero
    /// (`i != 0`, or `i == 0` that fails, as on the left of `i == 0 || v[i - 1]`), and the place
    /// has not changed by `at`.
    fn not_zero(
        &self,
        condition: &'tcx Expr<'tcx>,
        holds: bool,
        place: &Place,
        at: &'tcx Expr<'tcx>,
    ) -> bool {
        match condition.kind {
            ExprKind::DropTemps(inner) => self.not_zero(inner, holds, place, at),
            ExprKind::Unary(UnOp::Not, inner) => self.not_zero(inner, !holds, place, at),
            ExprKind::Binary(op, left, right) => match (op.node, holds) {
                (BinOpKind::And, true) | (BinOpKind::Or, false) => {
                    self.not_zero(left, holds, place, at) || self.not_zero(right, holds, place, at)
                }
                (BinOpKind::Ne, true) | (BinOpKind::Eq, false) => [(left, right), (right, left)]
                    .into_iter()
                    .any(|(value, zero)| {
                        self.constant(zero) == Some(0)
                            && Place::of(value).as_ref() == Some(place)
                            && stable_between(self.tcx, self.typeck, place, value, at)
                    }),
                _ => false,
            },
            _ => false,
        }
    }

    /// A condition that guards `expr` compares it with a value within `limit`, and the place
    /// that `expr` reads has not changed since.
    fn guarded(&self, expr: &'tcx Expr<'tcx>, limit: Limit<'_>, hops: usize) -> bool {
        let Some(place) = Place::of(expr) else {
            return false;
        };
        self.orders(expr).any(|order| {
            let limit = if order.strict {
                limit.more(1)
            } else {
                Some(limit)
            };
            Place::of(order.small).as_ref() == Some(&place)
                && stable_between(self.tcx, self.typeck, &place, order.small, expr)
                && limit.is_some_and(|limit| self.at_most(order.large, limit, hops))
        })
    }

    /// `a` and `b` are slices of one length at `at`: the length of one place, a sub-slice
    /// whose range has the length of the other, or two sub-slices whose ranges have one
    /// constant or one immutable local as their length.
    pub fn same_length(&self, a: &'tcx Expr<'tcx>, b: &'tcx Expr<'tcx>) -> bool {
        if let (Some(first), Some(second)) = (self.known_len(a), self.known_len(b)) {
            return first == second;
        }
        let (Some(a), Some(b)) = (self.extent(a, 0), self.extent(b, 0)) else {
            return false;
        };
        match (&a, &b) {
            (Extent::Of(first), Extent::Of(second)) => first == second,
            (Extent::Of(place), Extent::Value(value))
            | (Extent::Value(value), Extent::Of(place)) => {
                length_of(self.tcx, self.typeck, value, self.models).as_ref() == Some(place)
                    && stable_between(self.tcx, self.typeck, place, value, self.at)
            }
            (Extent::Value(first), Extent::Value(second)) => {
                self.fixed(first) && self.fixed(second) && self.same_value(first, second)
            }
        }
    }

    /// The length of a slice that the types or the constant ends of its range fix.
    fn known_len(&self, expr: &'tcx Expr<'tcx>) -> Option<u128> {
        self.fixed_len(expr)
            .or_else(|| match self.extent(expr, 0)? {
                Extent::Value(value) => self.constant(value),
                Extent::Of(_) => None,
            })
    }

    /// `len` ends on a character boundary of the string `receiver` at `at`: it is the length
    /// of the receiver, or of a prefix that trimming the end of the receiver returned, and the
    /// receiver has not changed since that read.
    pub fn char_boundary(&self, receiver: &Expr<'_>, len: &'tcx Expr<'tcx>) -> bool {
        if self.constant(len) == Some(0) {
            return true;
        }
        if let ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) = len.kind
            && let Res::Local(local) = path.res
            && let Some(init) = immutable_let_init(self.tcx, local)
        {
            return self.char_boundary(receiver, init);
        }
        let ExprKind::MethodCall(_, mut text, [], _) = len.kind else {
            return false;
        };
        if !calls(self.tcx, self.typeck, len, STRING_LENS) {
            return false;
        }
        while let ExprKind::MethodCall(_, inner, ..) = text.kind
            && calls(self.tcx, self.typeck, text, END_TRIMS)
        {
            text = inner;
        }
        let Some(place) = Place::of(text) else {
            return false;
        };
        Place::of(receiver).as_ref() == Some(&place)
            && stable_between(self.tcx, self.typeck, &place, text, self.at)
    }

    /// `seconds` is finite, not negative and below [`MAX_SECONDS`]: a constant, or a quotient
    /// of such a value by an unsigned integer that is not zero.
    pub fn valid_seconds(&self, seconds: &'tcx Expr<'tcx>) -> bool {
        match seconds.kind {
            ExprKind::DropTemps(inner) => self.valid_seconds(inner),
            ExprKind::Binary(op, left, right) if op.node == BinOpKind::Div => {
                self.valid_seconds(left) && self.at_least_one(right)
            }
            _ => self
                .float(seconds)
                .is_some_and(|value| (0.0..MAX_SECONDS).contains(&value)),
        }
    }

    /// `expr` converts an unsigned integer that is not zero to a float.
    fn at_least_one(&self, expr: &'tcx Expr<'tcx>) -> bool {
        let integer = match expr.kind {
            ExprKind::Cast(inner, _) => inner,
            ExprKind::Call(callee_expr, [arg])
                if callee(self.typeck, callee_expr)
                    .is_some_and(|def_id| paths::matches(self.tcx, def_id, WIDENING)) =>
            {
                arg
            }
            _ => return false,
        };
        self.is_unsigned(integer) && self.non_zero(integer, 0)
    }

    /// The value of a float literal or a named float constant.
    fn float(&self, expr: &Expr<'_>) -> Option<f64> {
        let ty::Float(width) = self.typeck.expr_ty(expr).kind() else {
            return None;
        };
        match expr.kind {
            ExprKind::Lit(lit) => {
                let LitKind::Float(symbol, _) = lit.node else {
                    return None;
                };
                match width {
                    ty::FloatTy::F32 => symbol.as_str().parse::<f32>().ok().map(f64::from),
                    ty::FloatTy::F64 => symbol.as_str().parse().ok(),
                    _ => None,
                }
            }
            ExprKind::Path(_) => {
                let bits = self.named_constant(expr)?.to_bits_unchecked();
                match width {
                    ty::FloatTy::F32 => u32::try_from(bits)
                        .ok()
                        .map(|bits| f64::from(f32::from_bits(bits))),
                    ty::FloatTy::F64 => u64::try_from(bits).ok().map(f64::from_bits),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// How long the slice that `expr` evaluates to is.
    fn extent(&self, expr: &'tcx Expr<'tcx>, hops: usize) -> Option<Extent<'tcx>> {
        if let Some(inner) = peel_try_desugar(expr) {
            return self.subslice(inner);
        }
        match expr.kind {
            ExprKind::AddrOf(_, _, inner) | ExprKind::DropTemps(inner) => self.extent(inner, hops),
            ExprKind::Index(base, index, _) => {
                self.range_extent(base, range(self.tcx, self.typeck, index)?)
            }
            ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) if hops < 2 => {
                if let Res::Local(local) = path.res
                    && let Some(found) = self.bound_extent(local, hops)
                {
                    return Some(found);
                }
                Place::of(expr).map(Extent::Of)
            }
            _ => Place::of(expr).map(Extent::Of),
        }
    }

    /// The extent that an immutable local holds: the value of a `let`, or the `Some` of a
    /// sub-slice that `let`, `if let` or `let else` takes apart.
    fn bound_extent(&self, local: HirId, hops: usize) -> Option<Extent<'tcx>> {
        if let Some(init) = immutable_let_init(self.tcx, local) {
            return self.extent(init, hops + 1);
        }
        let binding = plain_immutable_binding(self.tcx, local)?;
        let Node::Pat(some) = self.tcx.parent_hir_node(binding.hir_id) else {
            return None;
        };
        if !is_variant_pattern(self.tcx, self.typeck, some, LangItem::OptionSome) {
            return None;
        }
        let init = match self.tcx.parent_hir_node(some.hir_id) {
            Node::LetStmt(statement) => statement.init?,
            Node::Expr(Expr {
                kind: ExprKind::Let(let_expr),
                ..
            }) => let_expr.init,
            Node::Pat(tuple) => self.tuple_init(tuple, some.hir_id)?,
            _ => return None,
        };
        self.subslice(init)
    }

    /// The element of a tuple expression that `item`, a field of the tuple pattern `tuple`,
    /// takes apart, when `let` or `if let` matches the whole pattern against the expression.
    fn tuple_init(&self, tuple: &rustc_hir::Pat<'_>, item: HirId) -> Option<&'tcx Expr<'tcx>> {
        let PatKind::Tuple(items, dots) = tuple.kind else {
            return None;
        };
        if dots.as_opt_usize().is_some() {
            return None;
        }
        let at = items.iter().position(|field| field.hir_id == item)?;
        let mut init = match self.tcx.parent_hir_node(tuple.hir_id) {
            Node::LetStmt(statement) => statement.init?,
            Node::Expr(Expr {
                kind: ExprKind::Let(let_expr),
                ..
            }) => let_expr.init,
            _ => return None,
        };
        while let ExprKind::DropTemps(inner) = init.kind {
            init = inner;
        }
        let ExprKind::Tup(elements) = init.kind else {
            return None;
        };
        if elements.len() != items.len() {
            return None;
        }
        elements.get(at)
    }

    /// The extent of the sub-slice that `x.get(range)` or `x.get_mut(range)` holds, also
    /// through `ok_or` and `ok_or_else`.
    fn subslice(&self, call: &'tcx Expr<'tcx>) -> Option<Extent<'tcx>> {
        let ExprKind::MethodCall(_, receiver, args, _) = call.kind else {
            return None;
        };
        let def_id = self.typeck.type_dependent_def_id(call.hir_id)?;
        if is_ok_or(self.tcx, def_id, self.models) {
            return self.subslice(receiver);
        }
        if !paths::matches(self.tcx, def_id, SUBSLICES) {
            return None;
        }
        let [index] = args else {
            return None;
        };
        self.range_extent(receiver, range(self.tcx, self.typeck, index)?)
    }

    fn range_extent(&self, base: &'tcx Expr<'tcx>, range: Range<'tcx>) -> Option<Extent<'tcx>> {
        match range {
            Range::Full => Place::of(base).map(Extent::Of),
            Range::To(end) => Some(Extent::Value(end)),
            Range::Between(start, end) => self.added_to(start, end, 0).map(Extent::Value),
            _ => None,
        }
    }

    /// `n` when `end` is `start + n`, `start.checked_add(n)` behind `?`, `ok_or` or
    /// `ok_or_else`, or an immutable local bound to one of these.
    fn added_to(
        &self,
        start: &'tcx Expr<'tcx>,
        end: &'tcx Expr<'tcx>,
        hops: usize,
    ) -> Option<&'tcx Expr<'tcx>> {
        if let Some(inner) = peel_try_desugar(end) {
            return self.added_to(start, inner, hops);
        }
        let same = |other: &'tcx Expr<'tcx>| {
            self.same_value(start, other) && (hops == 0 || self.fixed(start))
        };
        match end.kind {
            ExprKind::Binary(op, left, right) if op.node == BinOpKind::Add => {
                same(left).then_some(right)
            }
            ExprKind::MethodCall(_, receiver, args, _) => {
                let def_id = self.typeck.type_dependent_def_id(end.hir_id)?;
                if is_ok_or(self.tcx, def_id, self.models) {
                    return self.added_to(start, receiver, hops);
                }
                if !paths::matches(self.tcx, def_id, CHECKED_ADD) {
                    return None;
                }
                match args {
                    [added] if same(receiver) => Some(added),
                    _ => None,
                }
            }
            ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) if hops == 0 => {
                let Res::Local(local) = path.res else {
                    return None;
                };
                self.added_to(start, immutable_let_init(self.tcx, local)?, hops + 1)
            }
            _ => None,
        }
    }

    /// `expr` has one value wherever it is read: a constant or an immutable local.
    fn fixed(&self, expr: &Expr<'_>) -> bool {
        if self.constant(expr).is_some() {
            return true;
        }
        if let ExprKind::Cast(inner, _) = expr.kind {
            return self.fixed(inner);
        }
        let ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) = expr.kind else {
            return false;
        };
        let Res::Local(local) = path.res else {
            return false;
        };
        is_immutable_binding(self.tcx, local)
    }

    /// `a` and `b`, read one right after the other, have one value: the same constant, or the
    /// same immutable locals, fields and lengths joined by the same operators.
    fn same_value(&self, a: &'tcx Expr<'tcx>, b: &'tcx Expr<'tcx>) -> bool {
        if let (Some(first), Some(second)) = (self.constant(a), self.constant(b)) {
            return first == second;
        }
        match (a.kind, b.kind) {
            (ExprKind::Path(..), ExprKind::Path(..)) => {
                self.fixed(a) && Place::of(a).is_some_and(|place| Place::of(b) == Some(place))
            }
            (
                ExprKind::Binary(first_op, first_left, first_right),
                ExprKind::Binary(op, left, right),
            ) => {
                first_op.node == op.node
                    && self.same_value(first_left, left)
                    && self.same_value(first_right, right)
            }
            (ExprKind::Cast(first, _), ExprKind::Cast(second, _)) => {
                self.typeck.expr_ty(a) == self.typeck.expr_ty(b)
                    && self.typeck.expr_ty(first) == self.typeck.expr_ty(second)
                    && self.same_value(first, second)
            }
            (ExprKind::Field(first, first_name), ExprKind::Field(second, name)) => {
                first_name.name == name.name
                    && Place::of(first).is_some_and(|place| Place::of(second) == Some(place))
            }
            (ExprKind::MethodCall(..), ExprKind::MethodCall(..)) => {
                length_of(self.tcx, self.typeck, a, self.models).is_some_and(|place| {
                    length_of(self.tcx, self.typeck, b, self.models) == Some(place)
                })
            }
            _ => false,
        }
    }

    /// `expr` is an unsigned value above zero: a constant, `NonZero::get`, the larger of two
    /// values one of which is, a widening of one, or an immutable local bound to one.
    pub fn non_zero(&self, expr: &'tcx Expr<'tcx>, hops: usize) -> bool {
        if let Some(value) = self.constant(expr) {
            return value != 0;
        }
        if let Some(inner) = peel_try_desugar(expr) {
            return self.positive_filtered(inner);
        }
        match expr.kind {
            ExprKind::DropTemps(inner) => self.non_zero(inner, hops),
            ExprKind::Cast(inner, _) => {
                let (outer, inner_ty) = (self.typeck.expr_ty(expr), self.typeck.expr_ty(inner));
                match inner_ty.kind() {
                    ty::Uint(_) => {
                        self.type_max(inner_ty) <= self.type_max(outer)
                            && self.non_zero(inner, hops)
                    }
                    ty::Int(_) => {
                        self.signed_max(inner_ty) <= self.type_max(outer)
                            && self.positive(inner, hops)
                    }
                    _ => false,
                }
            }
            ExprKind::Call(callee_expr, args) => {
                let Some(def_id) = callee(self.typeck, callee_expr) else {
                    return false;
                };
                match args {
                    [arg] => paths::matches(self.tcx, def_id, WIDENING) && self.non_zero(arg, hops),
                    [left, right] => {
                        paths::matches(self.tcx, def_id, MAX)
                            && (self.non_zero(left, hops) || self.non_zero(right, hops))
                    }
                    _ => false,
                }
            }
            ExprKind::MethodCall(_, receiver, args, _) => {
                let Some(def_id) = self.typeck.type_dependent_def_id(expr.hir_id) else {
                    return false;
                };
                match args {
                    [] => paths::matches(self.tcx, def_id, NON_ZERO),
                    [other] => {
                        paths::matches(self.tcx, def_id, MAX)
                            && (self.non_zero(receiver, hops) || self.non_zero(other, hops))
                    }
                    _ => false,
                }
            }
            ExprKind::Path(rustc_hir::QPath::Resolved(None, path)) if hops < 2 => {
                let Res::Local(local) = path.res else {
                    return false;
                };
                immutable_let_init(self.tcx, local)
                    .is_some_and(|init| self.non_zero(init, hops + 1))
            }
            _ => false,
        }
    }

    /// `expr` is a signed value above zero: a literal or a named constant above zero, the
    /// larger of two values one of which is, or an immutable local bound to one.
    fn positive(&self, expr: &'tcx Expr<'tcx>, hops: usize) -> bool {
        match expr.kind {
            ExprKind::Lit(lit) => matches!(lit.node, LitKind::Int(value, _) if value.get() != 0),
            ExprKind::DropTemps(inner) => self.positive(inner, hops),
            ExprKind::Path(ref qpath) => match self.typeck.qpath_res(qpath, expr.hir_id) {
                Res::Def(DefKind::Const | DefKind::AssocConst, _) => self
                    .named_constant(expr)
                    .is_some_and(|scalar| scalar.to_int(scalar.size()) > 0),
                Res::Local(local) if hops < 2 => immutable_let_init(self.tcx, local)
                    .is_some_and(|init| self.positive(init, hops + 1)),
                _ => false,
            },
            ExprKind::Call(callee_expr, [left, right]) => {
                callee(self.typeck, callee_expr)
                    .is_some_and(|def_id| paths::matches(self.tcx, def_id, MAX))
                    && (self.positive(left, hops) || self.positive(right, hops))
            }
            ExprKind::MethodCall(_, receiver, [other], _) => {
                calls(self.tcx, self.typeck, expr, MAX)
                    && (self.positive(receiver, hops) || self.positive(other, hops))
            }
            _ => false,
        }
    }

    /// The largest value of a signed integer type.
    fn signed_max(&self, ty: Ty<'_>) -> Option<u128> {
        let ty::Int(int) = ty.kind() else {
            return None;
        };
        let bits = int
            .bit_width()
            .unwrap_or_else(|| self.tcx.data_layout.pointer_size().bits());
        Some(u128::MAX >> (129 - bits))
    }

    /// `expr` is an `Option` that `filter` kept only when its value is above zero, also
    /// through `ok_or` and `ok_or_else`: `Some` holds a value that is not zero.
    fn positive_filtered(&self, expr: &'tcx Expr<'tcx>) -> bool {
        let ExprKind::MethodCall(_, receiver, args, _) = expr.kind else {
            return false;
        };
        let Some(def_id) = self.typeck.type_dependent_def_id(expr.hir_id) else {
            return false;
        };
        if is_ok_or(self.tcx, def_id, self.models) {
            return self.positive_filtered(receiver);
        }
        let [predicate] = args else {
            return false;
        };
        paths::matches(self.tcx, def_id, FILTER) && self.positive_closure(predicate)
    }

    /// `predicate` is a closure that returns `true` only for an unsigned item above zero:
    /// the item compared with a constant that it exceeds, or differs from when that is zero.
    fn positive_closure(&self, predicate: &'tcx Expr<'tcx>) -> bool {
        let ExprKind::Closure(closure) = predicate.kind else {
            return false;
        };
        let body = self.tcx.hir_body(closure.body);
        let [param] = body.params else {
            return false;
        };
        let mut pattern = param.pat;
        if let PatKind::Ref(inner, ..) = pattern.kind {
            pattern = inner;
        }
        let PatKind::Binding(BindingMode(ByRef::No, Mutability::Not), item, _, None) = pattern.kind
        else {
            return false;
        };
        let is_item = |mut expr: &Expr<'_>| {
            while let ExprKind::Unary(UnOp::Deref, inner) | ExprKind::DropTemps(inner) = expr.kind {
                expr = inner;
            }
            matches!(expr.kind, ExprKind::Path(rustc_hir::QPath::Resolved(None, path))
                if path.res == Res::Local(item))
                && matches!(self.typeck.expr_ty(expr).peel_refs().kind(), ty::Uint(_))
        };
        let mut value = body.value;
        while let ExprKind::DropTemps(inner) = value.kind {
            value = inner;
        }
        let ExprKind::Binary(op, left, right) = value.kind else {
            return false;
        };
        let constant = |expr| self.constant(expr);
        match op.node {
            BinOpKind::Gt => is_item(left) && constant(right).is_some(),
            BinOpKind::Ge => is_item(left) && constant(right).is_some_and(|value| value >= 1),
            BinOpKind::Ne => is_item(left) && constant(right) == Some(0),
            BinOpKind::Lt => constant(left).is_some() && is_item(right),
            BinOpKind::Le => constant(left).is_some_and(|value| value >= 1) && is_item(right),
            _ => false,
        }
    }

    /// `outer`, which converts `inner` to a wider unsigned type, is at most `limit`: by the
    /// value of `inner`, by the largest value of its type, or by the largest discriminant of
    /// the fieldless enum it is.
    fn widened_at_most(
        &self,
        outer: &Expr<'_>,
        inner: &'tcx Expr<'tcx>,
        limit: Limit<'_>,
        hops: usize,
    ) -> bool {
        let (Some(outer_max), from) = (
            self.type_max(self.typeck.expr_ty(outer)),
            self.typeck.expr_ty(inner),
        ) else {
            return false;
        };
        if let Some(largest) = self.enum_max(from) {
            return matches!(limit, Limit::Value(limit) if largest <= limit);
        }
        let Some(inner_max) = self.type_max(from) else {
            return false;
        };
        inner_max <= outer_max
            && (matches!(limit, Limit::Value(limit) if inner_max <= limit)
                || self.at_most(inner, limit, hops))
    }

    /// The bit width of an unsigned integer type.
    fn uint_bits(&self, ty: Ty<'_>) -> Option<u64> {
        let ty::Uint(uint) = ty.kind() else {
            return None;
        };
        Some(
            uint.bit_width()
                .unwrap_or_else(|| self.tcx.data_layout.pointer_size().bits()),
        )
    }

    /// The largest value of an unsigned integer type or of `bool`.
    fn type_max(&self, ty: Ty<'_>) -> Option<u128> {
        match ty.kind() {
            ty::Bool => Some(1),
            ty::Uint(_) => self.uint_bits(ty).map(|bits| u128::MAX >> (128 - bits)),
            _ => None,
        }
    }

    /// The largest discriminant of an enum without fields, when none is negative.
    fn enum_max(&self, ty: Ty<'tcx>) -> Option<u128> {
        let ty::Adt(adt, _) = ty.kind() else {
            return None;
        };
        if !adt.is_enum() || !adt.is_payloadfree() {
            return None;
        }
        let mut largest = 0;
        for (_, discr) in adt.discriminants(self.tcx) {
            let size = discr.ty.primitive_size(self.tcx);
            if matches!(discr.ty.kind(), ty::Int(_)) && size.sign_extend(discr.val) < 0 {
                return None;
            }
            largest = largest.max(discr.val);
        }
        Some(largest)
    }

    /// `local` takes the items of an iterator that are at most `limit`: a range whose end is,
    /// or the index that `enumerate` gives over each element of a collection whose length is.
    fn item_at_most(&self, local: HirId, limit: Limit<'_>, hops: usize) -> bool {
        let Some((items, position)) = self.items_of(local) else {
            return false;
        };
        match (position, range(self.tcx, self.typeck, items)) {
            (None, Some(Range::Between(_, end) | Range::To(end))) => limit
                .more(1)
                .is_some_and(|limit| self.at_most(end, limit, hops)),
            (None, Some(Range::BetweenInclusive(_, end) | Range::ToInclusive(end))) => {
                self.at_most(end, limit, hops)
            }
            (Some(0), None) => enumerated_receiver(self.tcx, self.typeck, items, ELEMENTS)
                .is_some_and(|elements| match (limit.more(1), self.fixed_len(elements)) {
                    (Some(Limit::Value(limit)), Some(count)) => count <= limit,
                    (Some(Limit::Len(place, 0)), None) => {
                        Place::of(elements).as_ref() == Some(place)
                            && stable_between(self.tcx, self.typeck, place, elements, self.at)
                    }
                    _ => false,
                }),
            _ => false,
        }
    }

    /// The iterator whose items the immutable binding `local` takes, and where `local` sits in
    /// a tuple pattern (`None` when it is the whole item): the iterated expression of a `for`
    /// loop, or the receiver of an iterator method that calls a closure with each item.
    fn items_of(&self, local: HirId) -> Option<(&'tcx Expr<'tcx>, Option<usize>)> {
        let (pattern, position) = peel_binding_pattern(self.tcx, local)?;
        if let Node::Param(param) = self.tcx.parent_hir_node(pattern.hir_id) {
            return self.closure_items(param).map(|items| (items, position));
        }
        let (iterable, _) = for_loop_of_pattern(self.tcx, pattern.hir_id)?;
        Some((iterable, position))
    }

    /// The receiver of the iterator method that calls the closure whose first parameter is
    /// `param` with each item.
    fn closure_items(&self, param: &rustc_hir::Param<'_>) -> Option<&'tcx Expr<'tcx>> {
        let Node::Expr(
            closure @ Expr {
                kind: ExprKind::Closure(inner),
                ..
            },
        ) = self.tcx.parent_hir_node(param.hir_id)
        else {
            return None;
        };
        if self.tcx.hir_body(inner.body).params.first()?.hir_id != param.hir_id {
            return None;
        }
        let Node::Expr(
            call @ Expr {
                kind: ExprKind::MethodCall(_, receiver, [argument], _),
                ..
            },
        ) = self.tcx.parent_hir_node(closure.hir_id)
        else {
            return None;
        };
        if argument.hir_id != closure.hir_id {
            return None;
        }
        calls(self.tcx, self.typeck, call, ITEM_CLOSURES).then_some(receiver)
    }
}

/// The length of the array that `ty`'s `Index` reaches through newtypes: a struct with one
/// field whose every `Index` implementation requires `field: Index<I>` for its own `I`, as
/// `derive_more::Index` writes it, passes the index on to that field.
fn forwarded_len<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<u128> {
    let index_trait = tcx.lang_items().index_trait()?;
    let mut ty = ty.peel_refs();
    // A newtype around a newtype around an array is as deep as it goes in practice.
    for _ in 0..4 {
        let ty::Adt(adt, args) = ty.kind() else {
            break;
        };
        if !adt.is_struct() {
            return None;
        }
        let [field] = &*adt.non_enum_variant().fields.raw else {
            return None;
        };
        let mut impls = tcx
            .non_blanket_impls_for_ty(index_trait, ty)
            .filter(|&imp| {
                matches!(
                    tcx.impl_trait_ref(imp)
                        .instantiate_identity()
                        .skip_normalization()
                        .self_ty()
                        .kind(),
                    ty::Adt(of, _) if of.did() == adt.did()
                )
            });
        let first = impls.next()?;
        if !std::iter::once(first)
            .chain(impls)
            .all(|imp| forwards_to_field(tcx, imp, field))
        {
            return None;
        }
        ty = field.ty(tcx, args).skip_normalization();
    }
    match ty.kind() {
        ty::Array(_, len) => len.try_to_target_usize(tcx).map(u128::from),
        _ => None,
    }
}

/// The `Index<I>` implementation `imp` requires `field: Index<I>`.
fn forwards_to_field(tcx: TyCtxt<'_>, imp: rustc_hir::def_id::DefId, field: &ty::FieldDef) -> bool {
    let trait_ref = tcx
        .impl_trait_ref(imp)
        .instantiate_identity()
        .skip_normalization();
    let ty::Adt(_, own) = trait_ref.self_ty().kind() else {
        return false;
    };
    let field_ty = field.ty(tcx, own).skip_normalization();
    let index_ty = trait_ref.args.type_at(1);
    tcx.clauses_of(imp).clauses.iter().any(|&(clause, _)| {
        clause.as_trait_clause().is_some_and(|bound| {
            let bound = bound.skip_binder();
            bound.def_id() == trait_ref.def_id
                && bound.self_ty() == field_ty
                && bound.trait_ref.args.type_at(1) == index_ty
        })
    })
}
