//! What the code around a panic site proves about it: that an index is below the length of
//! the sequence it reads, or that an `Option` or a `Result` holds a value before `unwrap`.
//!
//! A proof is a check that holds where the site runs and that no code between the check and
//! the site can undo:
//!
//! - a condition the site is under: the `then` or `else` branch of an `if`, the right side of
//!   `&&` or `||`, the body of a `while`, or a `match` arm on `len()`;
//! - an earlier `if` in an enclosing block whose `then` branch leaves (`return`, `break`,
//!   `continue`, a panic), which `assert!` is too;
//! - the header of a `for` loop over `0..v.len()` or `v.iter().enumerate()`.
//!
//! A check compares an index with `len()` (`i < v.len()`, `v.len() >= 3`, `v.len() == 2`,
//! `i + 1 < v.len()`), asks `is_empty()`, or asks whether `first()`, `last()` or `get(i)` is
//! `Some`; for `unwrap`, `is_some`, `is_ok`, `is_none` or `is_err` of the same place.
//!
//! A check outside a closure counts inside it only when nothing can change the place (see
//! [`frozen`]). An index that a search over the same sequence returned (`binary_search`,
//! `partition_point`, `position`) is in bounds too: see [`super::searched_index`]. So is a literal
//! index into the areas ratatui's `Layout::split` returns: see [`known_len`].

use rustc_ast::LitKind;
use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    BinOpKind, Expr, ExprKind, HirId, MatchSource, Mutability, Node, Pat, PatExprKind, PatKind,
    QPath, StmtKind, UnOp,
};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeVisitableExt, TypeckResults};
use rustc_span::{BytePos, Span, sym};

use korsai::models::schema::ActiveModels;

use super::places::{
    CHECK_VIEWS, ForLoop, ITERS, Place, Range, UNWRAP_VIEWS, callee, calls, enumerated_receiver,
    for_loop, immutable_let_init, int_literal, is_immutable_binding, is_indexable_sequence,
    is_ok_or, is_variant_pattern, length_of, let_init, pattern_init, peel_try_desugar,
    plain_immutable_binding, range, same_loop, seen, shared_use, stable_between, unchanged_between,
    unchanged_in, viewed,
};
use super::search::{Bound, Found, SearchPattern, ascii_text_len, same_search_pass, search_of};
use crate::paths;

/// What a value is made of: a constant, a place read as an integer, or the length of a place,
/// plus a constant.
#[derive(Clone, PartialEq, Eq)]
enum Base {
    Zero,
    Var(Place),
    Len(Place),
}

#[derive(Clone)]
struct Term {
    base: Base,
    offset: i128,
}

impl Term {
    fn constant(value: i128) -> Term {
        Term {
            base: Base::Zero,
            offset: value,
        }
    }

    fn plus(mut self, value: i128) -> Option<Term> {
        self.offset = self.offset.checked_add(value)?;
        Some(self)
    }

    fn minus(mut self, value: i128) -> Option<Term> {
        self.offset = self.offset.checked_sub(value)?;
        Some(self)
    }

    /// Whenever `self <= len`, `need <= len` too.
    fn covers(&self, need: &Term) -> bool {
        self.base == need.base && need.offset <= self.offset
    }
}

/// What a check shows when it holds.
enum Fact {
    /// The term is at most the length of the place.
    AtMostLen(Term, Place),
    /// The first term is at most the second term (`a <= b`).
    AtMost(Term, Term),
    /// The byte of the place at the term is ASCII, so a `str` cut before or after it falls
    /// between characters.
    AsciiAt(Term, Place),
    /// The `Option` or `Result` holds a value.
    Holds(Place),
}

/// A proven fact together with the expression that established it and whether the target site
/// sits inside a closure relative to that check.
struct ProvenFact<'tcx> {
    check: &'tcx Expr<'tcx>,
    fact: Fact,
    in_closure: bool,
}

/// A condition known to hold or fail where the target site runs.
struct GuardCondition<'tcx> {
    expr: &'tcx Expr<'tcx>,
    sense: ConditionSense,
    in_closure: bool,
}

/// Sink for facts proven under a shared `in_closure` flag.
struct FactSink<'a, 'tcx> {
    out: &'a mut Vec<ProvenFact<'tcx>>,
    in_closure: bool,
}

impl<'tcx> FactSink<'_, 'tcx> {
    fn push(&mut self, check: &'tcx Expr<'tcx>, fact: Fact) {
        self.out.push(ProvenFact {
            check,
            fact,
            in_closure: self.in_closure,
        });
    }
}

/// Lazy per-site cache of `facts_around(site)` so multi-part proofs (e.g. `s[i..j]`) walk the
/// enclosing blocks at most once.
struct SiteFacts<'tcx> {
    site: &'tcx Expr<'tcx>,
    facts: Option<Vec<ProvenFact<'tcx>>>,
}

impl<'tcx> SiteFacts<'tcx> {
    fn new(site: &'tcx Expr<'tcx>) -> Self {
        Self { site, facts: None }
    }

    fn get(
        &mut self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        models: &ActiveModels,
    ) -> &[ProvenFact<'tcx>] {
        self.facts
            .get_or_insert_with(|| facts_around(tcx, typeck, self.site, models))
    }
}

/// `receiver[index]` stays within the bounds of a slice, an array, a `Vec`, a `VecDeque` or a
/// `str`, and a cut of a `str` falls between characters.
pub fn index_proven<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    index: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let Some(place) = seen(tcx, typeck, receiver) else {
        return false;
    };
    let text = matches!(
        typeck.expr_ty_adjusted(receiver).peel_refs().kind(),
        ty::Str
    );
    if !text && !is_indexable_sequence(tcx, typeck.expr_ty_adjusted(receiver), models) {
        return false;
    }
    let mut site_facts = SiteFacts::new(receiver);
    if !no_underflow(tcx, typeck, &place, index, &mut site_facts, models) {
        return false;
    }
    if !text {
        let Some(need) = index_needs(tcx, typeck, index, &mut site_facts, models) else {
            return false;
        };
        return at_most_len(tcx, typeck, &place, need, &mut site_facts, models);
    }
    // A range of a `str`: each cut is at most the length and falls between characters. An
    // inclusive range cuts after its end, which `range` endpoints alone do not guarantee.
    match range(tcx, typeck, index) {
        Some(Range::From(cut) | Range::To(cut)) => {
            str_cut_at(tcx, typeck, &place, cut, &mut site_facts, models)
        }
        Some(Range::Between(start, end)) => {
            range_ordered(tcx, typeck, &place, start, end, &mut site_facts, models)
                && str_cut_at(tcx, typeck, &place, start, &mut site_facts, models)
                && str_cut_at(tcx, typeck, &place, end, &mut site_facts, models)
        }
        _ => false,
    }
}

/// `cut` is at most the length of `receiver` (`str`) and falls on a character boundary.
pub fn str_cut_proven<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    cut: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let Some(place) = seen(tcx, typeck, receiver) else {
        return false;
    };
    let mut site_facts = SiteFacts::new(receiver);
    str_cut_at(tcx, typeck, &place, cut, &mut site_facts, models)
}

fn str_cut_at<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    cut: &'tcx Expr<'tcx>,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> bool {
    searched_cut(tcx, typeck, site_facts.site, place, cut, models)
        || term_of(tcx, typeck, cut, 0, models)
            .is_some_and(|at| at_most_len(tcx, typeck, place, at, site_facts, models))
            && between_characters(tcx, typeck, place, cut, site_facts, models)
}

/// How far past a `str::find`/`str::rfind` match a cut advances (`pos + past`).
enum Past {
    Bytes(u128),
    PlaceLen(Place),
    ConstLen(DefId),
}

fn past_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
) -> Option<Past> {
    while let ExprKind::DropTemps(inner) = expr.kind {
        expr = inner;
    }
    if let Some(value) = int_literal(expr) {
        return Some(Past::Bytes(value));
    }
    if let ExprKind::MethodCall(_, receiver, [], _) = expr.kind
        && calls(tcx, typeck, expr, &["core::str::len"])
    {
        let mut inner = receiver;
        while let ExprKind::DropTemps(next) | ExprKind::AddrOf(_, _, next) = inner.kind {
            inner = next;
        }
        if let ExprKind::Lit(lit) = inner.kind
            && let LitKind::Str(text, _) = lit.node
        {
            return u128::try_from(text.as_str().len()).ok().map(Past::Bytes);
        }
        if let ExprKind::Path(QPath::Resolved(None, path)) = inner.kind
            && let Res::Def(DefKind::Const | DefKind::AssocConst, did) = path.res
        {
            return Some(Past::ConstLen(did));
        }
    }
    if let Some(place) = length_of(tcx, typeck, expr, models) {
        return Some(Past::PlaceLen(place));
    }
    if hops == 0
        && let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
        && let Res::Local(local) = path.res
        && let Some(init) = immutable_let_init(tcx, local)
    {
        let past = past_of(tcx, typeck, init, hops + 1, models)?;
        if let Past::PlaceLen(ref place) = past
            && !stable_between(tcx, typeck, place, init, expr)
        {
            return None;
        }
        return Some(past);
    }
    None
}

/// `cut` is where `find`, `rfind`, `floor_char_boundary`, or `ceil_char_boundary` over the same
/// `str` landed, or the length when `find` missed (`unwrap_or(text.len())`), or past the match by
/// the matched pattern's full byte length (or an ASCII prefix of it).
fn searched_cut<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    site: &'tcx Expr<'tcx>,
    place: &Place,
    cut: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let check_pair = |found: &'tcx Expr<'tcx>, past: Past| -> bool {
        let Some(search) = search_of(
            tcx,
            typeck,
            found,
            0,
            models,
            &|inner_typeck, expr, place| length_at_least(tcx, inner_typeck, expr, place, 1, models),
        ) else {
            return false;
        };
        let Found::Index(bound) = search.found else {
            return false;
        };
        if search.place != *place {
            return false;
        }
        let past_ok = match past {
            Past::Bytes(0) => true,
            Past::Bytes(n) => {
                bound == Bound::Below
                    && matches!(
                        search.pattern,
                        Some(SearchPattern::Literal { len, ascii })
                            if n == len || (ascii && n < len)
                    )
            }
            Past::PlaceLen(ref pat_place) => {
                bound == Bound::Below
                    && matches!(&search.pattern, Some(SearchPattern::Place(p)) if p == pat_place)
                    && (frozen(tcx, typeck, pat_place)
                        || same_search_pass(tcx, &search, site.hir_id)
                            && unchanged_between(tcx, typeck, pat_place, search.expr.span, site))
            }
            Past::ConstLen(did) => {
                bound == Bound::Below
                    && matches!(search.pattern, Some(SearchPattern::Const(d)) if d == did)
            }
        };
        past_ok
            && (frozen(tcx, typeck, place)
                || same_search_pass(tcx, &search, site.hir_id)
                    && unchanged_between(tcx, typeck, place, search.expr.span, site))
    };
    match cut.kind {
        ExprKind::Binary(op, left, right) if op.node == BinOpKind::Add => {
            if let Some(past) = past_of(tcx, typeck, right, 0, models)
                && check_pair(left, past)
            {
                return true;
            }
            past_of(tcx, typeck, left, 0, models).is_some_and(|past| check_pair(right, past))
        }
        _ => check_pair(cut, Past::Bytes(0)),
    }
}

/// The boundary expressions of a range or single index expression, without allocating.
fn index_endpoints<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    index: &'tcx Expr<'tcx>,
) -> [Option<&'tcx Expr<'tcx>>; 2] {
    match range(tcx, typeck, index) {
        Some(Range::Full) => [None, None],
        Some(Range::From(a) | Range::To(a) | Range::ToInclusive(a)) => [Some(a), None],
        Some(Range::Between(a, b) | Range::BetweenInclusive(a, b)) => [Some(a), Some(b)],
        None => [Some(index), None],
    }
}

/// A cut of a `str` at `cut` falls between characters: at the start or the end, or next to a
/// byte that a check shows to be ASCII.
fn between_characters<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    cut: &'tcx Expr<'tcx>,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> bool {
    let Some(at) = term_of(tcx, typeck, cut, 0, models) else {
        return false;
    };
    let edge = match &at.base {
        Base::Zero => at.offset == 0,
        Base::Len(of) => of == place && at.offset == 0,
        Base::Var(_) => false,
    };
    if edge {
        return true;
    }
    let site = site_facts.site;
    site_facts.get(tcx, typeck, models).iter().any(|proven| {
        matches!(&proven.fact, Fact::AsciiAt(byte, of) if of == place
            && byte.base == at.base
            && (byte.offset == at.offset || byte.offset.checked_add(1) == Some(at.offset)))
            && still(tcx, typeck, place, proven.check, proven.in_closure, site)
            && match &at.base {
                Base::Var(index) => {
                    still(tcx, typeck, index, proven.check, proven.in_closure, site)
                }
                _ => true,
            }
    })
}

/// `index` is below the length of `receiver` (`below`), or at most its length: what
/// `remove`, `insert`, `split_at` and the like need.
pub fn argument_proven<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    index: &'tcx Expr<'tcx>,
    needed: Bound,
    models: &ActiveModels,
) -> bool {
    let Some(place) = seen(tcx, typeck, receiver) else {
        return false;
    };
    if !is_indexable_sequence(tcx, typeck.expr_ty_adjusted(receiver), models) {
        return false;
    }
    let Some(term) = term_of(tcx, typeck, index, 0, models) else {
        return false;
    };
    let Some(need) = term.plus(i128::from(needed == Bound::Below)) else {
        return false;
    };
    let mut site_facts = SiteFacts::new(receiver);
    at_most_len(tcx, typeck, &place, need, &mut site_facts, models)
        && no_underflow(tcx, typeck, &place, index, &mut site_facts, models)
}

/// Each `place.len() - k` in `index` stays at or above zero: the length is at least `k`.
fn no_underflow<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    index: &'tcx Expr<'tcx>,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> bool {
    index_endpoints(tcx, typeck, index)
        .into_iter()
        .flatten()
        .all(|part| match term_of(tcx, typeck, part, 0, models) {
            Some(Term {
                base: Base::Len(of),
                offset,
            }) if of == *place && offset < 0 => offset.checked_neg().is_some_and(|least| {
                at_most_len(
                    tcx,
                    typeck,
                    place,
                    Term::constant(least),
                    site_facts,
                    models,
                )
            }),
            _ => true,
        })
}

/// `receiver.unwrap()` (or `expect`) runs only after a check that the same place holds a
/// value.
pub fn unwrap_proven<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let mut site_facts = SiteFacts::new(receiver);
    if let Some((place, need)) = element_need(tcx, typeck, receiver, models)
        && at_most_len(tcx, typeck, &place, need, &mut site_facts, models)
    {
        return true;
    }
    let Some(place) = Place::of(viewed(tcx, typeck, receiver, UNWRAP_VIEWS)) else {
        return false;
    };
    site_facts.get(tcx, typeck, models).iter().any(|proven| {
        matches!(&proven.fact, Fact::Holds(at) if *at == place)
            && still(
                tcx,
                typeck,
                &place,
                proven.check,
                proven.in_closure,
                receiver,
            )
    })
}

/// Non-removing end lookups: `Some` iff the collection is non-empty, both before and after.
const ENDS: &[&str] = &[
    "core::slice::first",
    "core::slice::last",
    "core::slice::first_mut",
    "core::slice::last_mut",
    "alloc::collections::VecDeque::front",
    "alloc::collections::VecDeque::back",
    "alloc::collections::VecDeque::front_mut",
    "alloc::collections::VecDeque::back_mut",
    "alloc::collections::BTreeMap::first_key_value",
    "alloc::collections::BTreeMap::last_key_value",
    "alloc::collections::BTreeSet::first",
    "alloc::collections::BTreeSet::last",
];

/// Removing end lookups: `Some` iff the collection was non-empty *before* the call (so they prove
/// `.unwrap()` when emptiness was checked beforehand, but do not prove non-emptiness afterwards).
const POP_ENDS: &[&str] = &[
    "alloc::vec::Vec::pop",
    "alloc::collections::VecDeque::pop_front",
    "alloc::collections::VecDeque::pop_back",
    "alloc::collections::BTreeMap::pop_first",
    "alloc::collections::BTreeMap::pop_last",
    "alloc::collections::BTreeSet::pop_first",
    "alloc::collections::BTreeSet::pop_last",
];

/// Iterators that yield one item per element of the receiver collection (matching its `len()`).
const COUNTED_ITERS: &[&str] = &[
    "core::slice::iter",
    "core::slice::iter_mut",
    "alloc::collections::VecDeque::iter",
    "alloc::collections::VecDeque::iter_mut",
    "std::collections::HashSet::iter",
    "alloc::collections::BTreeSet::iter",
    "std::collections::HashMap::iter",
    "std::collections::HashMap::iter_mut",
    "std::collections::HashMap::keys",
    "std::collections::HashMap::values",
    "std::collections::HashMap::values_mut",
    "alloc::collections::BTreeMap::iter",
    "alloc::collections::BTreeMap::iter_mut",
    "alloc::collections::BTreeMap::keys",
    "alloc::collections::BTreeMap::values",
    "alloc::collections::BTreeMap::values_mut",
];

/// `Option` methods that return `None` when the option is `None`.
const SOME_ONLY_IF_SOME: &[&str] = &[
    "core::option::Option::and_then",
    "core::option::Option::map",
    "core::option::Option::filter",
    "core::option::Option::copied",
    "core::option::Option::cloned",
    "core::option::Option::as_ref",
    "core::option::Option::as_deref",
];

/// `Some(..)`.
fn is_some_call(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, expr: &Expr<'_>) -> bool {
    let ExprKind::Call(callee, [_]) = expr.kind else {
        return false;
    };
    let ExprKind::Path(qpath) = &callee.kind else {
        return false;
    };
    matches!(
        typeck.qpath_res(qpath, callee.hir_id),
        Res::Def(DefKind::Ctor(..), ctor) if tcx.is_lang_item(tcx.parent(ctor), LangItem::OptionSome)
    )
}

/// Iterator methods that return `Some` for an iterator that yields anything.
const SOME_IF_ANY: &[&str] = &[
    "core::iter::Iterator::next",
    "core::iter::Iterator::last",
    "core::iter::Iterator::max",
    "core::iter::Iterator::min",
    "core::iter::Iterator::max_by",
    "core::iter::Iterator::min_by",
    "core::iter::Iterator::max_by_key",
    "core::iter::Iterator::min_by_key",
    "core::iter::Iterator::reduce",
    "core::iter::DoubleEndedIterator::next_back",
];

/// Iterator adapters that yield one item for each item they take.
const ONE_FOR_ONE: &[&str] = &[
    "core::iter::Iterator::map",
    "core::iter::Iterator::copied",
    "core::iter::Iterator::cloned",
    "core::iter::Iterator::enumerate",
    "core::iter::Iterator::rev",
];

/// The sequence and the length at which `option` is `Some`: `v.first()`, `v.last()`, `v.pop()`,
/// `v.get(i)`, or `v.iter().max()` and the like, also after `map` or `copied`.
fn element_need<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    option: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<(Place, Term)> {
    if let Some(Fact::AtMostLen(need, place)) = element_of(tcx, typeck, option, models) {
        return Some((place, need));
    }
    if let Some(place) = pop_end_of(tcx, typeck, option) {
        return Some((place, Term::constant(1)));
    }
    let ExprKind::MethodCall(_, iter, _, _) = option.kind else {
        return None;
    };
    if !calls(tcx, typeck, option, SOME_IF_ANY) {
        return None;
    }
    Some((counted(tcx, typeck, iter)?, Term::constant(1)))
}

fn pop_end_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
) -> Option<Place> {
    while let ExprKind::MethodCall(_, receiver, _, _) = expr.kind
        && calls(tcx, typeck, expr, SOME_ONLY_IF_SOME)
    {
        expr = receiver;
    }
    let ExprKind::MethodCall(_, receiver, [], _) = expr.kind else {
        return None;
    };
    calls(tcx, typeck, expr, POP_ENDS).then(|| seen(tcx, typeck, receiver))?
}

fn is_known_len_collection<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    match ty.peel_refs().kind() {
        ty::Slice(_) | ty::Array(..) => true,
        ty::Adt(adt, _) => {
            tcx.get_diagnostic_name(adt.did()).is_some_and(|name| {
                matches!(
                    name.as_str(),
                    "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "HashMap" | "BTreeMap"
                )
            }) || (crate::paths::is_std_crate(tcx, adt.did().krate)
                && matches!(
                    tcx.item_name(adt.did()).as_str(),
                    "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "HashMap" | "BTreeMap"
                ))
        }
        _ => false,
    }
}

/// The sequence that `iter` yields one item for each element of: `v.iter()`, `v.into_iter()`,
/// also after [`ONE_FOR_ONE`] adapters.
fn counted<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut iter: &'tcx Expr<'tcx>,
) -> Option<Place> {
    while let ExprKind::MethodCall(_, receiver, _, _) = iter.kind
        && calls(tcx, typeck, iter, ONE_FOR_ONE)
    {
        iter = receiver;
    }
    let ExprKind::MethodCall(_, sequence, [], _) = iter.kind else {
        return None;
    };
    let ok = calls(tcx, typeck, iter, COUNTED_ITERS)
        || (calls(tcx, typeck, iter, &["core::iter::IntoIterator::into_iter"])
            && is_known_len_collection(tcx, typeck.expr_ty(sequence)));
    ok.then_some(())?;
    seen(tcx, typeck, sequence)
}

/// `place` has at `site` the value it had at `check`: no code between them can change it, or
/// nothing can change it at all, as when the site is in a closure that may run later.
fn still<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    check: &Expr<'_>,
    in_closure: bool,
    site: &Expr<'_>,
) -> bool {
    frozen(tcx, typeck, place)
        || !in_closure
            && same_loop(tcx, check.hir_id, site.hir_id)
            && unchanged_between(tcx, typeck, place, check.span, site)
}

/// Nothing can change `place`: its local is bound without `mut`, and walking `place.fields`
/// crosses no `&mut`, raw pointer, or interior mutability.
fn frozen<'tcx>(tcx: TyCtxt<'tcx>, typeck: &TypeckResults<'tcx>, place: &Place) -> bool {
    if !is_immutable_binding(tcx, place.local) {
        return false;
    }
    let Some(mut ty) = typeck.node_type_opt(place.local) else {
        return false;
    };
    for &field_name in &place.fields {
        let Some(inner) = peel_shared_pointer(tcx, ty) else {
            return false;
        };
        ty = match inner.kind() {
            ty::Adt(adt, args) if adt.is_struct() => {
                let Some(field) = adt
                    .non_enum_variant()
                    .fields
                    .iter()
                    .find(|field| field.name == field_name)
                else {
                    return false;
                };
                field.ty(tcx, args).skip_normalization()
            }
            ty::Tuple(elems) => {
                let Some(idx) = field_name.as_str().parse::<usize>().ok() else {
                    return false;
                };
                let Some(&elem) = elems.get(idx) else {
                    return false;
                };
                elem
            }
            _ => return false,
        };
    }
    let Some(final_ty) = peel_shared_pointer(tcx, ty) else {
        return false;
    };
    is_frozen_value(tcx, typeck.hir_owner.to_def_id(), final_ty)
}

/// Peels shared references (`&T`) and non-mutating smart pointers (`Box`, `Rc`, `Arc`),
/// rejecting `&mut` and raw pointers.
fn peel_shared_pointer<'tcx>(tcx: TyCtxt<'tcx>, mut ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
    loop {
        match ty.kind() {
            ty::Ref(_, inner, Mutability::Not) => ty = inner,
            ty::Ref(_, _, Mutability::Mut) | ty::RawPtr(..) => return None,
            ty::Adt(adt, args)
                if adt.is_box()
                    || tcx
                        .get_diagnostic_name(adt.did())
                        .is_some_and(|name| matches!(name, sym::Rc | sym::Arc)) =>
            {
                ty = args.type_at(0);
            }
            _ => return Some(ty),
        }
    }
}

/// Whether a value of `ty` (with shared references / `Box` / `Rc` / `Arc` already peeled)
/// cannot have its length, discriminant, or scalar value mutated through shared access.
fn is_frozen_value<'tcx>(tcx: TyCtxt<'tcx>, owner: DefId, ty: Ty<'tcx>) -> bool {
    match ty.kind() {
        ty::Bool
        | ty::Char
        | ty::Int(_)
        | ty::Uint(_)
        | ty::Float(_)
        | ty::Str
        | ty::Slice(_)
        | ty::Array(..) => true,
        ty::Adt(adt, _) => {
            if tcx.is_lang_item(adt.did(), LangItem::String)
                || tcx.get_diagnostic_name(adt.did()).is_some_and(|name| {
                    matches!(name.as_str(), "Vec" | "VecDeque" | "Option" | "Result")
                })
            {
                return true;
            }
            if adt.is_unsafe_cell()
                || ty.has_param()
                || ty.has_infer()
                || ty.references_error()
                || ty.has_escaping_bound_vars()
            {
                return false;
            }
            let env = ty::TypingEnv::non_body_analysis(tcx, owner);
            ty.is_freeze(tcx, env)
        }
        _ => false,
    }
}

/// What must be at most the length for `index` to stay in bounds: `i + 1` for `[i]`, the end
/// for a range. `None` when the index is not understood or a range can run backwards.
fn index_needs<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    index: &'tcx Expr<'tcx>,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> Option<Term> {
    let term = |expr: &'tcx Expr<'tcx>| term_of(tcx, typeck, expr, 0, models);
    match range(tcx, typeck, index) {
        Some(Range::Full) => None,
        Some(Range::From(start)) => term(start),
        Some(Range::To(end)) => term(end),
        Some(Range::ToInclusive(end)) => term(end)?.plus(1),
        Some(Range::Between(start, end)) => {
            let (start, end) = (term(start)?, term(end)?);
            ordered_at(tcx, typeck, &start, &end, site_facts, models).then_some(end)
        }
        Some(Range::BetweenInclusive(start, end)) => {
            let (start, end) = (term(start)?, term(end)?.plus(1)?);
            ordered_at(tcx, typeck, &start, &end, site_facts, models).then_some(end)
        }
        None => term(index)?.plus(1),
    }
}

/// Whether `start <= end` holds for a `str` range `start..end`, using literal `0 <= usize`,
/// `end == place.len()`, or term/dominating ordering facts.
fn range_ordered<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    start: &'tcx Expr<'tcx>,
    end: &'tcx Expr<'tcx>,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> bool {
    if int_literal(start) == Some(0) && matches!(typeck.expr_ty(end).kind(), ty::Uint(_)) {
        return true;
    }
    if length_of(tcx, typeck, end, models).as_ref() == Some(place) {
        return true;
    }
    let (Some(start), Some(end)) = (
        term_of(tcx, typeck, start, 0, models),
        term_of(tcx, typeck, end, 0, models),
    ) else {
        return false;
    };
    ordered_at(tcx, typeck, &start, &end, site_facts, models)
}

/// `start <= end` either unconditionally or by a dominating comparison at `site_facts.site`.
fn ordered_at<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    start: &Term,
    end: &Term,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> bool {
    if ordered(tcx, typeck, start, end) {
        return true;
    }
    let Some(need_diff) = end.offset.checked_sub(start.offset) else {
        return false;
    };
    let site = site_facts.site;
    site_facts.get(tcx, typeck, models).iter().any(|proven| {
        matches!(
            &proven.fact,
            Fact::AtMost(a, b)
                if a.base == start.base
                    && b.base == end.base
                    && b.offset
                        .checked_sub(a.offset)
                        .is_some_and(|fact_diff| fact_diff <= need_diff)
        ) && match &start.base {
            Base::Var(place) => still(tcx, typeck, place, proven.check, proven.in_closure, site),
            _ => true,
        } && match &end.base {
            Base::Var(place) => still(tcx, typeck, place, proven.check, proven.in_closure, site),
            _ => true,
        }
    })
}

/// `start <= end` whatever the values: both are one place or both constant, `0 <= unsigned`,
/// or the end is a counter that never goes below the start.
fn ordered<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    start: &Term,
    end: &Term,
) -> bool {
    match (&start.base, &end.base) {
        (one, other) if one == other => start.offset <= end.offset,
        (Base::Zero, Base::Var(counter)) => {
            (start.offset == 0
                && end.offset >= 0
                && counter.fields.is_empty()
                && typeck
                    .node_type_opt(counter.local)
                    .is_some_and(|ty| matches!(ty.kind(), ty::Uint(_))))
                || least_value(tcx, typeck, counter)
                    .and_then(|least| least.checked_add(end.offset))
                    .is_some_and(|bound| start.offset <= bound)
        }
        (Base::Zero, Base::Len(_)) => start.offset <= end.offset && end.offset >= 0,
        _ => false,
    }
}

/// The least value a local can hold: the literal its `let` binds, when the only writes to it
/// add a literal (`i += 1`).
fn least_value<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    counter: &Place,
) -> Option<i128> {
    if !counter.fields.is_empty() {
        return None;
    }
    let start = i128::try_from(int_literal(let_init(tcx, counter.local)?)?).ok()?;
    let owner = tcx.hir_enclosing_body_owner(counter.local);
    let root = tcx.typeck_root_def_id(owner.to_def_id()).as_local()?;
    let mut grows = Grows {
        tcx,
        typeck,
        local: counter.local,
        only: true,
    };
    grows.visit_expr(tcx.hir_body_owned_by(root).value);
    grows.only.then_some(start)
}

/// Whether every use of a local reads it or adds a literal to it.
struct Grows<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: &'a TypeckResults<'tcx>,
    local: HirId,
    only: bool,
}

impl<'tcx> Visitor<'tcx> for Grows<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if !self.only {
            return;
        }
        if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
            && path.res == Res::Local(self.local)
        {
            let added = matches!(
                self.tcx.parent_hir_node(expr.hir_id),
                Node::Expr(Expr {
                    kind: ExprKind::AssignOp(op, target, amount),
                    ..
                }) if target.hir_id == expr.hir_id
                    && op.node == rustc_hir::AssignOpKind::AddAssign
                    && int_literal(amount).is_some()
            );
            self.only &= added || shared_use(self.tcx, self.typeck, expr);
            if !self.only {
                return;
            }
        }
        intravisit::walk_expr(self, expr);
    }
}

/// `expr` as a term: a literal, a place, `place.len()`, an immutable local bound to one of
/// them, or one of them plus or minus a literal.
fn term_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
) -> Option<Term> {
    if let Some(value) = int_literal(expr) {
        return Some(Term::constant(i128::try_from(value).ok()?));
    }
    match expr.kind {
        ExprKind::Binary(op, left, right) if op.node == BinOpKind::Add => {
            if let Some(value) = int_literal(right) {
                term_of(tcx, typeck, left, hops, models)?.plus(i128::try_from(value).ok()?)
            } else {
                let value = int_literal(left)?;
                term_of(tcx, typeck, right, hops, models)?.plus(i128::try_from(value).ok()?)
            }
        }
        ExprKind::Binary(op, left, right) if op.node == BinOpKind::Sub => {
            let value = int_literal(right)?;
            term_of(tcx, typeck, left, hops, models)?.minus(i128::try_from(value).ok()?)
        }
        ExprKind::DropTemps(inner) => term_of(tcx, typeck, inner, hops, models),
        ExprKind::Cast(inner, _) if matches!(typeck.expr_ty(inner).kind(), ty::Uint(_)) => {
            term_of(tcx, typeck, inner, hops, models)
        }
        ExprKind::MethodCall(..) => Some(Term {
            base: Base::Len(length_of(tcx, typeck, expr, models)?),
            offset: 0,
        }),
        ExprKind::Path(QPath::Resolved(None, path)) => {
            let Res::Local(local) = path.res else {
                return None;
            };
            // The local holds what its initializer read when the `let` ran: a length or a
            // variable that has changed since is not what the local holds.
            if hops < 2
                && let Some(init) = immutable_let_init(tcx, local)
                && let Some(term) = term_of(tcx, typeck, init, hops + 1, models)
                && match &term.base {
                    Base::Zero => true,
                    Base::Var(place) | Base::Len(place) => {
                        stable_between(tcx, typeck, place, init, expr)
                    }
                }
            {
                return Some(term);
            }
            Some(Term {
                base: Base::Var(Place::of(expr)?),
                offset: 0,
            })
        }
        ExprKind::Field(..) => Some(Term {
            base: Base::Var(Place::of(expr)?),
            offset: 0,
        }),
        _ => None,
    }
}

/// `expr` as a bound that a value stays strictly below: a term, or `x.saturating_sub(k)` as
/// `x - k`. Where that would go below zero, the bound is zero and nothing is below it; as any
/// other bound, `saturating_sub` can be zero where `x - k` is not.
fn strict_bound_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Term> {
    if let ExprKind::MethodCall(_, receiver, [amount], _) = expr.kind
        && calls(tcx, typeck, expr, &["core::num::saturating_sub"])
    {
        let amount = i128::try_from(int_literal(amount)?).ok()?;
        return term_of(tcx, typeck, receiver, 0, models)?.minus(amount);
    }
    term_of(tcx, typeck, expr, 0, models)
}

/// `place` has at least `least` elements at `site`, by the checks that [`index_proven`] reads.
pub fn length_at_least<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    site: &'tcx Expr<'tcx>,
    place: &Place,
    least: u128,
    models: &ActiveModels,
) -> bool {
    let Ok(least) = i128::try_from(least) else {
        return false;
    };
    let mut site_facts = SiteFacts::new(site);
    at_most_len(
        tcx,
        typeck,
        place,
        Term::constant(least),
        &mut site_facts,
        models,
    )
}

/// `need <= place.len()` holds at `site_facts.site`.
fn at_most_len<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    need: Term,
    site_facts: &mut SiteFacts<'tcx>,
    models: &ActiveModels,
) -> bool {
    // `v.len() - k` stays in bounds once the length is at least `k`.
    let need = match &need.base {
        Base::Len(of) if of == place => {
            if need.offset > 0 {
                return false;
            }
            let Some(neg) = need.offset.checked_neg() else {
                return false;
            };
            Term::constant(neg)
        }
        _ => need,
    };
    if need.base == Base::Zero && need.offset <= 0 {
        return true;
    }
    if let Base::Var(index) = &need.base
        && index.fields.is_empty()
        && loop_proves(tcx, typeck, index.local, place, &need, models)
    {
        return true;
    }
    if need.base == Base::Zero
        && (known_len(tcx, typeck, place).is_some_and(|len| need.offset <= len)
            || known_min_len(tcx, typeck, place, models).is_some_and(|len| need.offset <= len))
    {
        return true;
    }
    let site = site_facts.site;
    if let Some(source) = length_source(tcx, typeck, place, site, models)
        && let Base::Len(of) = &source.base
        && let Some(shifted) = need.clone().minus(source.offset)
        && at_most_len(tcx, typeck, of, shifted, site_facts, models)
    {
        return true;
    }
    site_facts.get(tcx, typeck, models).iter().any(|proven| {
        matches!(&proven.fact, Fact::AtMostLen(term, of) if of == place && term.covers(&need))
            && still(tcx, typeck, place, proven.check, proven.in_closure, site)
            && match &need.base {
                Base::Var(index) => {
                    still(tcx, typeck, index, proven.check, proven.in_closure, site)
                }
                _ => true,
            }
    })
}

/// The length a local sequence has at `site`, as the length of another plus a constant: one
/// that `vec![x; n]` made, or that `collect` made from `iter()` of another sequence through
/// adapters that keep the count. Between the `let` and the site, in a loop that runs both,
/// no code changes the local other than through its elements.
fn length_source<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    site: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Term> {
    if !place.fields.is_empty() {
        return None;
    }
    let init = let_init(tcx, place.local)?;
    let Node::LetStmt(statement) = tcx.parent_hir_node(place.local) else {
        return None;
    };
    let length = match init.kind {
        ExprKind::Call(maker, [_, count]) => {
            if !paths::matches(
                tcx,
                callee(typeck, maker)?,
                &["alloc::vec::from_elem", "alloc::vec::from_elem_global"],
            ) {
                return None;
            }
            term_of(tcx, typeck, count, 0, models)?
        }
        ExprKind::MethodCall(_, iter, [], _)
            if calls(tcx, typeck, init, &["core::iter::Iterator::collect"])
                && is_indexable_sequence(tcx, typeck.expr_ty(init), models) =>
        {
            Term {
                base: Base::Len(counted(tcx, typeck, iter)?),
                offset: 0,
            }
        }
        _ => return None,
    };
    let end = runs_until(tcx, statement.span, site);
    unchanged_in(tcx, typeck, place, (statement.span.hi(), end)).then_some(length)
}

/// Where the code that runs between `from` and `site` ends: the site, or the end of the
/// outermost loop around the site that `from` is not in.
fn runs_until(tcx: TyCtxt<'_>, from: Span, site: &Expr<'_>) -> BytePos {
    tcx.hir_parent_iter(site.hir_id)
        .filter_map(|(_, node)| match node {
            Node::Expr(
                looped @ Expr {
                    kind: ExprKind::Loop(..),
                    ..
                },
            ) if !looped.span.contains(from) => Some(looped.span.hi()),
            _ => None,
        })
        .last()
        .unwrap_or(site.span.lo())
}

/// What ratatui's `Layout::split` returns: one area for each constraint.
const LAYOUT_SPLITS: &[&str] = &[
    "ratatui::layout::Layout::split",
    "ratatui_core::layout::Layout::split",
];

/// Layout constructors, and which of their arguments holds the constraints.
const LAYOUT_CONSTRUCTORS: &[(&str, usize)] = &[
    ("ratatui::layout::Layout::vertical", 0),
    ("ratatui::layout::Layout::horizontal", 0),
    ("ratatui::layout::Layout::new", 1),
    ("ratatui_core::layout::Layout::vertical", 0),
    ("ratatui_core::layout::Layout::horizontal", 0),
    ("ratatui_core::layout::Layout::new", 1),
];

/// The length of the sequence an immutable local holds, when the code that made it shows it:
/// the areas `Layout::split` returns for an array of constraints.
fn known_len<'tcx>(tcx: TyCtxt<'tcx>, typeck: &TypeckResults<'tcx>, place: &Place) -> Option<i128> {
    if !place.fields.is_empty() {
        return None;
    }
    let split = immutable_let_init(tcx, place.local)?;
    let ExprKind::MethodCall(_, mut layout, _, _) = split.kind else {
        return None;
    };
    if !calls(tcx, typeck, split, LAYOUT_SPLITS) {
        return None;
    }
    // The last `constraints` the builder chain sets, or those it starts from.
    let constraints = loop {
        match layout.kind {
            ExprKind::MethodCall(segment, _, [constraints], _)
                if segment.ident.as_str() == "constraints" =>
            {
                break constraints;
            }
            ExprKind::MethodCall(_, receiver, _, _) => layout = receiver,
            ExprKind::Call(constructor, args) => {
                let &(_, at) = paths::lookup(
                    tcx,
                    callee(typeck, constructor)?,
                    LAYOUT_CONSTRUCTORS,
                    |(path, _)| path,
                )?;
                break args.get(at)?;
            }
            ExprKind::Path(QPath::Resolved(None, path)) => {
                let Res::Local(local) = path.res else {
                    return None;
                };
                layout = immutable_let_init(tcx, local)?;
            }
            _ => return None,
        }
    };
    match typeck.expr_ty(constraints).peel_refs().kind() {
        ty::Array(_, len) => Some(i128::from(len.try_to_target_usize(tcx)?)),
        _ => None,
    }
}

/// Minimum length of an immutable slice binding produced by an inclusive subslice (`get(..=i)`,
/// `get_mut(..=i)`, `get(a..=b)`, `get_mut(a..=b)`), directly or through `and_then` / `ok_or*` / `?`.
fn known_min_len<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    place: &Place,
    models: &ActiveModels,
) -> Option<i128> {
    if !place.fields.is_empty() {
        return None;
    }
    let binding = plain_immutable_binding(tcx, place.local)?;
    if !matches!(typeck.pat_ty(binding).peel_refs().kind(), ty::Slice(_)) {
        return None;
    }
    let init = if let Some(init) = immutable_let_init(tcx, place.local) {
        init
    } else {
        let Node::Pat(outer) = tcx.parent_hir_node(binding.hir_id) else {
            return None;
        };
        if !is_variant_pattern(tcx, typeck, outer, LangItem::OptionSome) {
            return None;
        }
        pattern_init(tcx, outer.hir_id)?
    };
    non_empty_subslice(tcx, typeck, init, models).then_some(1)
}

fn non_empty_subslice<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    if let Some(inner) = peel_try_desugar(expr) {
        return non_empty_subslice(tcx, typeck, inner, models);
    }
    match expr.kind {
        ExprKind::DropTemps(inner) => non_empty_subslice(tcx, typeck, inner, models),
        ExprKind::Block(block, _) => block
            .expr
            .is_some_and(|tail| non_empty_subslice(tcx, typeck, tail, models)),
        ExprKind::MethodCall(_, receiver, args, _) => {
            if let [index] = args
                && calls(
                    tcx,
                    typeck,
                    expr,
                    &["core::slice::get", "core::slice::get_mut"],
                )
            {
                return matches!(
                    range(tcx, typeck, index),
                    Some(Range::ToInclusive(_) | Range::BetweenInclusive(..))
                );
            }
            if let [
                Expr {
                    kind: ExprKind::Closure(closure),
                    ..
                },
            ] = args
                && calls(tcx, typeck, expr, &["core::option::Option::and_then"])
            {
                return non_empty_subslice(tcx, typeck, tcx.hir_body(closure.body).value, models);
            }
            if typeck
                .type_dependent_def_id(expr.hir_id)
                .is_some_and(|def_id| is_ok_or(tcx, def_id, models))
                || calls(
                    tcx,
                    typeck,
                    expr,
                    &[
                        "core::option::Option::filter",
                        "core::option::Option::inspect",
                    ],
                )
            {
                return non_empty_subslice(tcx, typeck, receiver, models);
            }
            false
        }
        _ => false,
    }
}

/// The checks that hold where `site` runs, with what each shows and whether the site is in a
/// closure the check is outside of.
fn facts_around<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    site: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Vec<ProvenFact<'tcx>> {
    let mut facts = Vec::new();
    let mut conditions = Vec::new();
    let mut in_closure = false;
    let mut child = site.hir_id;
    for (id, node) in tcx.hir_parent_iter(site.hir_id) {
        let below = std::mem::replace(&mut child, id);
        match node {
            Node::Expr(Expr {
                kind: ExprKind::Closure(..),
                ..
            }) => in_closure = true,
            Node::Item(_) | Node::ImplItem(_) | Node::TraitItem(_) => break,
            Node::Expr(Expr {
                kind: ExprKind::Binary(op, left, right),
                ..
            }) if right.hir_id == below && matches!(op.node, BinOpKind::And | BinOpKind::Or) => {
                conditions.push(GuardCondition {
                    expr: left,
                    sense: ConditionSense::from_holds(op.node == BinOpKind::And),
                    in_closure,
                });
            }
            Node::Expr(Expr {
                kind: ExprKind::If(condition, then, otherwise),
                ..
            }) => {
                let in_then = then.hir_id == below;
                if in_then || otherwise.is_some_and(|otherwise| otherwise.hir_id == below) {
                    conditions.push(GuardCondition {
                        expr: condition,
                        sense: ConditionSense::from_holds(in_then),
                        in_closure,
                    });
                }
            }
            Node::Arm(arm) => {
                if let Some(guard) = arm.guard
                    && arm.body.hir_id == below
                {
                    conditions.push(GuardCondition {
                        expr: guard,
                        sense: ConditionSense::Holds,
                        in_closure,
                    });
                }
                if let Node::Expr(Expr {
                    kind: ExprKind::Match(scrutinee, _, MatchSource::Normal),
                    ..
                }) = tcx.parent_hir_node(id)
                {
                    let mut sink = FactSink {
                        out: &mut facts,
                        in_closure,
                    };
                    arm_facts(tcx, typeck, scrutinee, arm.pat, &mut sink, models);
                }
            }
            Node::Block(block) => {
                // Code after an `if` whose `then` branch leaves runs only when its condition
                // failed, and code after `let ... else { diverge }` or `v.push(..)` carries
                // what that statement established.
                let earlier = block
                    .stmts
                    .iter()
                    .take_while(|statement| statement.hir_id != below);
                for statement in earlier {
                    collect_stmt_facts(
                        tcx,
                        typeck,
                        statement,
                        in_closure,
                        &mut facts,
                        &mut conditions,
                        models,
                    );
                }
            }
            _ => {}
        }
    }
    for cond in conditions {
        let mut sink = FactSink {
            out: &mut facts,
            in_closure: cond.in_closure,
        };
        checks(tcx, typeck, cond.expr, cond.sense, 0, &mut sink, models);
    }
    facts
}

fn collect_stmt_facts<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    statement: &'tcx rustc_hir::Stmt<'tcx>,
    in_closure: bool,
    facts: &mut Vec<ProvenFact<'tcx>>,
    conditions: &mut Vec<GuardCondition<'tcx>>,
    models: &ActiveModels,
) {
    let mut sink = FactSink {
        out: facts,
        in_closure,
    };
    if let StmtKind::Let(local) = statement.kind
        && let Some(init) = local.init
        && local.els.is_some()
    {
        arm_facts(tcx, typeck, init, local.pat, &mut sink, models);
    }
    let expr = match statement.kind {
        StmtKind::Let(local) => local.init,
        StmtKind::Expr(expr) | StmtKind::Semi(expr) => Some(expr),
        StmtKind::Item(_) => None,
    };
    let Some(stmt_expr) = expr else {
        return;
    };
    if let Some(place) = push_place(tcx, typeck, stmt_expr) {
        sink.push(stmt_expr, Fact::AtMostLen(Term::constant(1), place));
    }
    match stmt_expr.kind {
        ExprKind::If(condition, then, None) if leaves(typeck, then) => {
            conditions.push(GuardCondition {
                expr: condition,
                sense: ConditionSense::Fails,
                in_closure,
            });
        }
        ExprKind::If(condition, then, None) => {
            let candidates = push_candidates(tcx, typeck, then);
            if !candidates.is_empty() {
                let mut negated_facts = Vec::new();
                let mut negated_sink = FactSink {
                    out: &mut negated_facts,
                    in_closure: false,
                };
                checks(
                    tcx,
                    typeck,
                    condition,
                    ConditionSense::Fails,
                    0,
                    &mut negated_sink,
                    models,
                );
                for candidate in candidates {
                    let guarded = negated_facts.iter().any(|proven| {
                        matches!(
                            &proven.fact,
                            Fact::AtMostLen(term, of)
                                if *of == candidate.place
                                    && term.base == Base::Zero
                                    && term.offset >= 1
                        )
                    });
                    if guarded
                        && candidate
                            .after
                            .is_none_or(|span| unchanged_in(tcx, typeck, &candidate.place, span))
                    {
                        sink.push(
                            stmt_expr,
                            Fact::AtMostLen(Term::constant(1), candidate.place),
                        );
                    }
                }
            }
        }
        // Code after a `match` on a byte goes on only from its ASCII arms.
        ExprKind::Match(scrutinee, arms, MatchSource::Normal)
            if arms.iter().any(|arm| ascii_pattern(arm.pat))
                && arms
                    .iter()
                    .all(|arm| ascii_pattern(arm.pat) || leaves(typeck, arm.body)) =>
        {
            byte_read(tcx, typeck, scrutinee, scrutinee, &mut sink, models);
        }
        _ => {}
    }
}

/// What an arm of a `match` on `scrutinee` shows: the least length for an arm on `len()`,
/// that an element exists for `Some` of `first()` or `get(i)`, that a byte is ASCII for an
/// arm of ASCII byte literals on `bytes[i]`.
fn arm_facts<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    scrutinee: &'tcx Expr<'tcx>,
    pat: &Pat<'_>,
    sink: &mut FactSink<'_, 'tcx>,
    models: &ActiveModels,
) {
    if let Some(place) = length_of(tcx, typeck, scrutinee, models) {
        if let Some(least) = least_matched(pat) {
            sink.push(scrutinee, Fact::AtMostLen(Term::constant(least), place));
        }
        return;
    }
    if is_variant_pattern(tcx, typeck, pat, LangItem::OptionSome) {
        if let Some(fact) = some_of(tcx, typeck, scrutinee, models) {
            sink.push(scrutinee, fact);
        }
        return;
    }
    if is_variant_pattern(tcx, typeck, pat, LangItem::ResultOk) {
        if let Some(place) = Place::of(viewed(tcx, typeck, scrutinee, CHECK_VIEWS)) {
            sink.push(scrutinee, Fact::Holds(place));
        }
        return;
    }
    if ascii_pattern(pat) {
        byte_read(tcx, typeck, scrutinee, scrutinee, sink, models);
    }
}

/// A pattern of ASCII byte literals, or of alternatives of them.
fn ascii_pattern(pat: &Pat<'_>) -> bool {
    match pat.kind {
        PatKind::Expr(expr) => matches!(
            expr.kind,
            PatExprKind::Lit { lit, negated: false } if ascii_literal(&lit.node)
        ),
        PatKind::Or(alternatives) => alternatives
            .iter()
            .all(|alternative| ascii_pattern(alternative)),
        _ => false,
    }
}

fn ascii_literal(lit: &LitKind) -> bool {
    match *lit {
        LitKind::Byte(byte) => byte.is_ascii(),
        LitKind::Int(value, _) => value.get() < 128,
        _ => false,
    }
}

/// What reading `bytes[i]` and finding an ASCII byte shows: `i` is below the length, and the
/// byte there is ASCII. Returns `true` if any fact was emitted.
fn byte_read<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    check: &'tcx Expr<'tcx>,
    read: &'tcx Expr<'tcx>,
    sink: &mut FactSink<'_, 'tcx>,
    models: &ActiveModels,
) -> bool {
    let read = match read.kind {
        ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
            Res::Local(local) => immutable_let_init(tcx, local).unwrap_or(read),
            _ => read,
        },
        _ => read,
    };
    let ExprKind::Index(base, index, _) = read.kind else {
        return false;
    };
    if !matches!(typeck.expr_ty(read).kind(), ty::Uint(ty::UintTy::U8)) {
        return false;
    }
    let (Some(place), Some(at)) = (
        seen(tcx, typeck, base),
        term_of(tcx, typeck, index, 0, models),
    ) else {
        return false;
    };
    if let Some(next) = at.clone().plus(1) {
        sink.push(check, Fact::AtMostLen(next, place.clone()));
    }
    sink.push(check, Fact::AsciiAt(at, place));
    true
}

/// The least length a `match` arm on `len()` accepts: a literal, a range from a literal, or
/// the least of the alternatives.
fn least_matched(pat: &Pat<'_>) -> Option<i128> {
    let literal = |expr: &rustc_hir::PatExpr<'_>| match expr.kind {
        PatExprKind::Lit {
            lit,
            negated: false,
        } => match lit.node {
            LitKind::Int(value, _) => i128::try_from(value.get()).ok(),
            _ => None,
        },
        _ => None,
    };
    match pat.kind {
        PatKind::Expr(expr) => literal(expr),
        PatKind::Range(Some(start), _, _) => literal(start),
        PatKind::Or(alternatives) => alternatives
            .iter()
            .map(|alternative| least_matched(alternative))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min(),
        PatKind::Binding(_, _, _, Some(inner)) => least_matched(inner),
        _ => None,
    }
}

const PUSHES: &[&str] = &[
    "alloc::vec::Vec::push",
    "alloc::collections::VecDeque::push_back",
    "alloc::collections::VecDeque::push_front",
];

fn push_place<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<Place> {
    let ExprKind::MethodCall(_, receiver, [_], _) = expr.kind else {
        return None;
    };
    calls(tcx, typeck, expr, PUSHES).then(|| Place::of(receiver))?
}

struct PushCandidate {
    place: Place,
    /// `(push_end, block_end)` when statements follow the push in the `then` block; `None` for
    /// the tail expression.
    after: Option<(BytePos, BytePos)>,
}

/// Places pushed to at top level in a `then` block, deferring the `unchanged_in` check until
/// the enclosing condition actually guards emptiness of that place.
fn push_candidates<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    then: &'tcx Expr<'tcx>,
) -> Vec<PushCandidate> {
    let ExprKind::Block(block, _) = then.kind else {
        return Vec::new();
    };
    let mut places = Vec::new();
    for statement in block.stmts {
        let (StmtKind::Expr(expr) | StmtKind::Semi(expr)) = statement.kind else {
            continue;
        };
        if let Some(place) = push_place(tcx, typeck, expr) {
            places.push(PushCandidate {
                place,
                after: Some((expr.span.hi(), block.span.hi())),
            });
        }
    }
    if let Some(tail) = block.expr
        && let Some(place) = push_place(tcx, typeck, tail)
    {
        places.push(PushCandidate { place, after: None });
    }
    places
}

/// The `then` branch never falls through: it returns, breaks, continues or panics.
fn leaves(typeck: &TypeckResults<'_>, then: &Expr<'_>) -> bool {
    typeck.expr_ty(then).is_never()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConditionSense {
    Holds,
    Fails,
}

impl ConditionSense {
    fn from_holds(holds: bool) -> Self {
        if holds { Self::Holds } else { Self::Fails }
    }

    fn flipped(self) -> Self {
        match self {
            Self::Holds => Self::Fails,
            Self::Fails => Self::Holds,
        }
    }
}

/// What `condition` shows when it holds or fails, added to `sink` with the expression that shows
/// it.
fn checks<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    condition: &'tcx Expr<'tcx>,
    sense: ConditionSense,
    hops: usize,
    sink: &mut FactSink<'_, 'tcx>,
    models: &ActiveModels,
) {
    let holds = sense == ConditionSense::Holds;
    match condition.kind {
        ExprKind::DropTemps(inner) => checks(tcx, typeck, inner, sense, hops, sink, models),
        ExprKind::Unary(UnOp::Not, inner) => {
            checks(tcx, typeck, inner, sense.flipped(), hops, sink, models);
        }
        ExprKind::Binary(op, left, right)
            if op.node == (if holds { BinOpKind::And } else { BinOpKind::Or }) =>
        {
            checks(tcx, typeck, left, sense, hops, sink, models);
            checks(tcx, typeck, right, sense, hops, sink, models);
        }
        ExprKind::Binary(op, left, right) => {
            let op = if holds {
                Some(op.node)
            } else {
                negated(op.node)
            };
            if let Some(op) = op {
                compared(tcx, typeck, condition, op, (left, right), sink, models);
            }
        }
        ExprKind::MethodCall(_, receiver, args, _) => {
            if let Some(fact) = asked(tcx, typeck, condition, receiver, holds, models) {
                sink.push(condition, fact);
            }
            if holds {
                affixed(tcx, typeck, condition, receiver, args, sink);
            }
        }
        // `matches!(bytes[i], b'-' | b'+')`.
        ExprKind::Match(scrutinee, arms, MatchSource::Normal)
            if holds
                && arms.iter().any(|arm| ascii_pattern(arm.pat))
                && arms.iter().all(|arm| {
                    ascii_pattern(arm.pat)
                        || matches!(arm.body.kind, ExprKind::Lit(lit) if lit.node == LitKind::Bool(false))
                }) =>
        {
            byte_read(tcx, typeck, scrutinee, scrutinee, sink, models);
        }
        ExprKind::Let(let_expr)
            if holds && is_variant_pattern(tcx, typeck, let_expr.pat, LangItem::OptionSome) =>
        {
            if let Some(fact) = some_of(tcx, typeck, let_expr.init, models) {
                sink.push(condition, fact);
            }
        }
        ExprKind::Path(QPath::Resolved(None, path)) if hops == 0 => {
            if let Res::Local(local) = path.res
                && let Some(init) = immutable_let_init(tcx, local)
            {
                checks(tcx, typeck, init, sense, hops + 1, sink, models);
            }
        }
        _ => {}
    }
}

/// What `left op right` shows: a bound on a length, or that an element exists.
fn compared<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    check: &'tcx Expr<'tcx>,
    op: BinOpKind,
    (left, right): (&'tcx Expr<'tcx>, &'tcx Expr<'tcx>),
    sink: &mut FactSink<'_, 'tcx>,
    models: &ActiveModels,
) {
    if op == BinOpKind::Eq
        && let Some(fact) = element_check(tcx, typeck, left, right, models)
            .or_else(|| element_check(tcx, typeck, right, left, models))
    {
        sink.push(check, fact);
        return;
    }
    if op == BinOpKind::Eq {
        let is_ascii_lit =
            |expr: &Expr<'_>| matches!(expr.kind, ExprKind::Lit(lit) if ascii_literal(&lit.node));
        let emitted = (is_ascii_lit(right) && byte_read(tcx, typeck, check, left, sink, models))
            || (is_ascii_lit(left) && byte_read(tcx, typeck, check, right, sink, models));
        if emitted {
            return;
        }
    }
    let mut emit_pair = |small: Term, big: Term| {
        if let Base::Len(place) = big.base {
            if !matches!(small.base, Base::Len(_))
                && (op != BinOpKind::Ne || small.base == Base::Zero)
                && let Some(bound) = small.minus(big.offset)
            {
                sink.push(check, Fact::AtMostLen(bound, place));
            }
        } else if op != BinOpKind::Ne
            && !matches!(small.base, Base::Len(_))
            && small.base != big.base
        {
            sink.push(check, Fact::AtMost(small, big));
        }
    };
    // As `small + 1 <= big` or `small <= big`.
    if matches!(op, BinOpKind::Lt | BinOpKind::Gt) {
        let (small, big) = if op == BinOpKind::Lt {
            (left, right)
        } else {
            (right, left)
        };
        if let Some(small) = term_of(tcx, typeck, small, 0, models).and_then(|small| small.plus(1))
            && let Some(big) = strict_bound_of(tcx, typeck, big, models)
        {
            emit_pair(small, big);
        }
        return;
    }
    let (Some(left), Some(right)) = (
        term_of(tcx, typeck, left, 0, models),
        term_of(tcx, typeck, right, 0, models),
    ) else {
        return;
    };
    match op {
        BinOpKind::Le => emit_pair(left, right),
        BinOpKind::Ge => emit_pair(right, left),
        BinOpKind::Eq => {
            emit_pair(left.clone(), right.clone());
            emit_pair(right, left);
        }
        // `len() != 0`.
        BinOpKind::Ne if left.offset == right.offset => {
            if let Some(small) = right.clone().plus(1) {
                emit_pair(small, left.clone());
            }
            if let Some(small) = left.plus(1) {
                emit_pair(small, right);
            }
        }
        _ => {}
    }
}

/// What `receiver.is_some()`, `is_none()`, `is_ok()`, `is_err()` or `is_empty()` shows when
/// it is `holds`.
fn asked<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    call: &Expr<'_>,
    receiver: &'tcx Expr<'tcx>,
    holds: bool,
    models: &ActiveModels,
) -> Option<Fact> {
    let is = |table: &[&str]| calls(tcx, typeck, call, table);
    if holds
        && is(&[
            "core::option::Option::is_some",
            "core::option::Option::is_some_and",
        ])
        || !holds
            && is(&[
                "core::option::Option::is_none",
                "core::option::Option::is_none_or",
            ])
    {
        some_of(tcx, typeck, receiver, models)
    } else if holds
        && is(&[
            "core::result::Result::is_ok",
            "core::result::Result::is_ok_and",
        ])
        || !holds && is(&["core::result::Result::is_err"])
    {
        Some(Fact::Holds(Place::of(viewed(
            tcx,
            typeck,
            receiver,
            CHECK_VIEWS,
        ))?))
    } else if !holds && is(IS_EMPTY) {
        Some(Fact::AtMostLen(
            Term::constant(1),
            seen(tcx, typeck, receiver)?,
        ))
    } else {
        None
    }
}

/// What `text.starts_with(p)` or `text.ends_with(p)` shows when it holds, for an ASCII
/// literal `p` of `n` bytes: the text has at least `n` bytes, and the byte next to the cut
/// after the prefix or before the suffix is ASCII.
fn affixed<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    call: &'tcx Expr<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    args: &[Expr<'_>],
    sink: &mut FactSink<'_, 'tcx>,
) {
    let starts = calls(tcx, typeck, call, &["core::str::starts_with"]);
    if !starts && !calls(tcx, typeck, call, &["core::str::ends_with"]) {
        return;
    }
    let Some(affix) = (match args {
        [affix] => ascii_text_len(affix).and_then(|len| i128::try_from(len).ok()),
        _ => None,
    }) else {
        return;
    };
    let Some(place) = seen(tcx, typeck, receiver) else {
        return;
    };
    let byte = if starts {
        let Some(offset) = affix.checked_sub(1) else {
            return;
        };
        Term::constant(offset)
    } else {
        let Some(offset) = affix.checked_neg() else {
            return;
        };
        Term {
            base: Base::Len(place.clone()),
            offset,
        }
    };
    sink.push(call, Fact::AtMostLen(Term::constant(affix), place.clone()));
    sink.push(call, Fact::AsciiAt(byte, place));
}

/// What `option` being `Some` shows: that an element exists, or that the place holds a value.
fn some_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    option: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Fact> {
    element_of(tcx, typeck, option, models).or_else(|| {
        Some(Fact::Holds(Place::of(viewed(
            tcx,
            typeck,
            option,
            CHECK_VIEWS,
        ))?))
    })
}

/// The comparison that holds when `op` does not.
fn negated(op: BinOpKind) -> Option<BinOpKind> {
    Some(match op {
        BinOpKind::Lt => BinOpKind::Ge,
        BinOpKind::Le => BinOpKind::Gt,
        BinOpKind::Gt => BinOpKind::Le,
        BinOpKind::Ge => BinOpKind::Lt,
        BinOpKind::Eq => BinOpKind::Ne,
        BinOpKind::Ne => BinOpKind::Eq,
        _ => return None,
    })
}

/// `v.first() == Some(..)`: the element exists.
fn element_check<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    element: &'tcx Expr<'tcx>,
    some: &Expr<'_>,
    models: &ActiveModels,
) -> Option<Fact> {
    is_some_call(tcx, typeck, some).then_some(())?;
    element_of(tcx, typeck, element, models)
}

/// `v.first()`, `v.last()` or `v.get(i)`, also through `map`, `filter` and the like: when it
/// is `Some`, `v` has at least `i + 1` elements.
fn element_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<Fact> {
    while let ExprKind::MethodCall(_, receiver, _, _) = expr.kind
        && calls(tcx, typeck, expr, SOME_ONLY_IF_SOME)
    {
        expr = receiver;
    }
    let ExprKind::MethodCall(_, receiver, args, _) = expr.kind else {
        return None;
    };
    let place = seen(tcx, typeck, receiver)?;
    if calls(tcx, typeck, expr, ENDS) {
        return Some(Fact::AtMostLen(Term::constant(1), place));
    }
    if let [at] = args
        && calls(
            tcx,
            typeck,
            expr,
            &["core::slice::get", "alloc::collections::VecDeque::get"],
        )
    {
        return Some(Fact::AtMostLen(
            term_of(tcx, typeck, at, 0, models)?.plus(1)?,
            place,
        ));
    }
    None
}

/// `local` is the index of a `for` loop over `0..place.len()`, `0..=place.len() - 1` or
/// `place.iter().enumerate()`, `need` follows from that, and the loop leaves `place` alone.
fn loop_proves<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    local: HirId,
    place: &Place,
    need: &Term,
    models: &ActiveModels,
) -> bool {
    let Some(ForLoop {
        iterable,
        looped,
        position,
    }) = for_loop(tcx, local)
    else {
        return false;
    };
    let index = Term {
        base: need.base.clone(),
        offset: 0,
    };
    let bound = match position {
        Some(0) => enumerated_receiver(tcx, typeck, iterable, ITERS)
            .and_then(|seq| seen(tcx, typeck, seq))
            .filter(|of| of == place)
            .and_then(|_| index.plus(1)),
        None => range_end(tcx, typeck, iterable, place, models).and_then(|end| index.plus(end)),
        _ => None,
    };
    bound.is_some_and(|bound| bound.covers(need))
        && unchanged_in(tcx, typeck, place, (iterable.span.hi(), looped.span.hi()))
}

/// For `a..place.len() + k`, `1 - k`: the index plus it is at most the length. Also for
/// `..=`, and through `rev()` and `step_by(..)`.
fn range_end<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut iterable: &'tcx Expr<'tcx>,
    place: &Place,
    models: &ActiveModels,
) -> Option<i128> {
    while let ExprKind::MethodCall(_, receiver, _, _) = iterable.kind
        && calls(
            tcx,
            typeck,
            iterable,
            &["core::iter::Iterator::rev", "core::iter::Iterator::step_by"],
        )
    {
        iterable = receiver;
    }
    let (end, inclusive) = match range(tcx, typeck, iterable)? {
        Range::Between(_, end) => (strict_bound_of(tcx, typeck, end, models)?, false),
        Range::BetweenInclusive(_, end) => (term_of(tcx, typeck, end, 0, models)?, true),
        _ => return None,
    };
    let Base::Len(of) = &end.base else {
        return None;
    };
    (of == place)
        .then(|| i128::from(!inclusive).checked_sub(end.offset))
        .flatten()
}

const IS_EMPTY: &[&str] = &[
    "core::slice::is_empty",
    "alloc::vec::Vec::is_empty",
    "alloc::collections::VecDeque::is_empty",
    "core::str::is_empty",
    "alloc::string::String::is_empty",
    "std::collections::HashSet::is_empty",
    "alloc::collections::BTreeSet::is_empty",
    "std::collections::HashMap::is_empty",
    "alloc::collections::BTreeMap::is_empty",
];
