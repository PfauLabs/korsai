//! Search-index provenance: proves that an index returned by `find`, `rfind`, `position`,
//! `rposition`, `binary_search`, `partition_point`, `count`, or `enumerate().find(...)` stays
//! within the bounds of the same receiver.

use rustc_ast::LitKind;
use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::{
    BinOpKind, BindingMode, ByRef, Expr, ExprKind, HirId, Mutability, Node, PatKind, QPath,
};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};

use korsai::models::schema::ActiveModels;

use super::places::{
    ITERS, Place, calls, enumerated_receiver, int_literal, is_ok_or, length_of, pattern_init,
    peel_try_desugar, plain_immutable_binding, repeating_scope, same_loop, seen, unchanged_between,
};
use crate::paths;

/// Callback proving that a place has length at least 1 at an expression site.
pub(crate) type NonEmptyCheck<'a, 'tcx> =
    &'a dyn Fn(&TypeckResults<'tcx>, &'tcx Expr<'tcx>, &Place) -> bool;

/// How far an index that a search returned reaches into the searched receiver.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bound {
    /// Below the length: a position the search found.
    Below,
    /// Up to the length: where a missing value would go.
    UpTo,
}

/// What a search over a receiver returns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    Index(Bound),
    /// `Some` holds an index.
    Option(Bound),
    /// `Some` holds a tuple whose first element is an index (`enumerate().find(...)`).
    OptionFirst(Bound),
    /// `Ok` and, where it holds one, `Err` hold an index.
    Result(Bound, Option<Bound>),
}

/// What pattern a `str::find` or `str::rfind` searched for, so cutting past the match
/// (`pos + pat.len()`) stays within bounds and on a character boundary.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum SearchPattern {
    /// A literal `char` or `&str`: `past == len` always falls on a character boundary (even for
    /// non-ASCII), while `0 < past < len` falls on one only when `ascii` is true.
    Literal { len: u128, ascii: bool },
    /// A local or field `str`/`String` passed to `find`/`rfind`.
    Place(Place),
    /// A `const` `&str` passed to `find`/`rfind`.
    Const(DefId),
}

/// A search, the place it searched and what it returns.
pub(crate) struct Search<'tcx> {
    pub(crate) expr: &'tcx Expr<'tcx>,
    pub(crate) place: Place,
    pub(crate) found: Found,
    /// The pattern that a `str` `find`/`rfind` looked for, which the match starts.
    pub(crate) pattern: Option<SearchPattern>,
    /// When the index was bound as the parameter of an immediately-invoked `Option`/`Result`
    /// combinator closure (`is_some_and`, `map`, ...), the `HirId` of that closure.
    pub(crate) via_closure: Option<HirId>,
}

/// Library searches over a slice or a `VecDeque`, and what each returns.
const SEARCHES: &[(&str, Found)] = &[
    ("core::str::find", Found::Option(Bound::Below)),
    ("core::str::rfind", Found::Option(Bound::Below)),
    ("core::str::floor_char_boundary", Found::Index(Bound::UpTo)),
    ("core::str::ceil_char_boundary", Found::Index(Bound::UpTo)),
    ("core::slice::partition_point", Found::Index(Bound::UpTo)),
    (
        "core::slice::binary_search",
        Found::Result(Bound::Below, Some(Bound::UpTo)),
    ),
    (
        "core::slice::binary_search_by",
        Found::Result(Bound::Below, Some(Bound::UpTo)),
    ),
    (
        "core::slice::binary_search_by_key",
        Found::Result(Bound::Below, Some(Bound::UpTo)),
    ),
    (
        "alloc::collections::VecDeque::partition_point",
        Found::Index(Bound::UpTo),
    ),
    (
        "alloc::collections::VecDeque::binary_search",
        Found::Result(Bound::Below, Some(Bound::UpTo)),
    ),
    (
        "alloc::collections::VecDeque::binary_search_by",
        Found::Result(Bound::Below, Some(Bound::UpTo)),
    ),
    (
        "alloc::collections::VecDeque::binary_search_by_key",
        Found::Result(Bound::Below, Some(Bound::UpTo)),
    ),
];

/// The iterator methods whose items are some of the items of the receiver and no others.
const SHRINKING_ADAPTERS: &[&str] = &[
    "core::iter::Iterator::take_while",
    "core::iter::Iterator::skip_while",
    "core::iter::Iterator::take",
    "core::iter::Iterator::skip",
    "core::iter::Iterator::filter",
    "core::iter::Iterator::step_by",
];

/// Iterator methods that pick one item (or `None`) from an iterator without changing its elements.
const ITEM_SELECTORS: &[&str] = &[
    "core::iter::Iterator::find",
    "core::iter::Iterator::last",
    "core::iter::Iterator::max_by",
    "core::iter::Iterator::min_by",
    "core::iter::Iterator::max_by_key",
    "core::iter::Iterator::min_by_key",
    "core::iter::Iterator::next",
    "core::iter::Iterator::nth",
    "core::iter::DoubleEndedIterator::rfind",
    "core::iter::DoubleEndedIterator::next_back",
];

/// `index` comes from a search over the same place as `receiver`, reaches no further than
/// `needed`, and no code between the search and the call can change the place.
///
/// The index is an immutable local bound by `let`, `if let`, `let else` or a `match` arm to
/// the search, to `Some`, `Ok` or `Err` of it, or to a local that holds the search; or the
/// expression `place.len() - place.len() % n`. A change through a function that reaches the
/// place by another path, such as a raw pointer or another reference to it, is not seen.
/// Whether `site` runs in the same loop/closure pass as `search`, allowing an immediately-invoked
/// `Option`/`Result` combinator closure that bound the search result.
pub(crate) fn same_search_pass(tcx: TyCtxt<'_>, search: &Search<'_>, site: HirId) -> bool {
    match search.via_closure {
        Some(closure) => {
            repeating_scope(tcx, site) == Some(closure)
                && same_loop(tcx, search.expr.hir_id, closure)
        }
        None => same_loop(tcx, search.expr.hir_id, site),
    }
}

pub(crate) fn searched_index<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    index: &'tcx Expr<'tcx>,
    needed: Bound,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> bool {
    let Some(place) = seen(tcx, typeck, receiver) else {
        return false;
    };
    let Some(search) = search_of(tcx, typeck, index, 0, models, non_empty) else {
        return false;
    };
    let Found::Index(bound) = search.found else {
        return false;
    };
    bound <= needed
        && search.place == place
        && same_search_pass(tcx, &search, receiver.hir_id)
        && unchanged_between(tcx, typeck, &place, search.expr.span, receiver)
}

/// The search that `map_or`, `count`, `or`/`or_else`, `and_then`, `map` or `enumerate().<sel>()`
/// makes of another search or of an iterator.
fn combinator_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    def_id: DefId,
    expr: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    mapped_search(tcx, typeck, def_id, expr, hops, models, non_empty)
        .or_else(|| counted_search(tcx, typeck, def_id, expr))
        .or_else(|| enumerated_search(tcx, typeck, def_id, expr))
        .or_else(|| option_combinator_search(tcx, typeck, def_id, expr, hops, models, non_empty))
}

/// `place.iter[_mut]().enumerate()...find/max_by/...`: `Some((i, _))` has `i < place.len()`.
fn enumerated_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    def_id: DefId,
    expr: &'tcx Expr<'tcx>,
) -> Option<Search<'tcx>> {
    if !paths::matches(tcx, def_id, ITEM_SELECTORS) {
        return None;
    }
    let ExprKind::MethodCall(_, mut items, _, _) = expr.kind else {
        return None;
    };
    while let ExprKind::MethodCall(_, inner, _, _) = items.kind
        && let Some(adapter) = typeck.type_dependent_def_id(items.hir_id)
        && (paths::matches(tcx, adapter, SHRINKING_ADAPTERS)
            || paths::matches(
                tcx,
                adapter,
                &["core::iter::Iterator::rev", "core::iter::Iterator::inspect"],
            ))
    {
        items = inner;
    }
    let searched = enumerated_receiver(tcx, typeck, items, ITERS)?;
    Some(Search {
        expr,
        place: Place::of(searched)?,
        found: Found::OptionFirst(Bound::Below),
        pattern: None,
        via_closure: None,
    })
}

/// `search.or(other)`, `search.or_else(|| other)`, `opt.and_then(|_| search)`, and
/// `enumerated.map(|(i, _)| i)`.
fn option_combinator_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    def_id: DefId,
    expr: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    let ExprKind::MethodCall(_, receiver, [arg], _) = expr.kind else {
        return None;
    };
    if paths::matches(
        tcx,
        def_id,
        &["core::option::Option::or", "core::option::Option::or_else"],
    ) {
        let left = search_of(tcx, typeck, receiver, hops, models, non_empty)?;
        let rhs = if paths::matches(tcx, def_id, &["core::option::Option::or_else"]) {
            closure_body_expr(tcx, arg)?
        } else {
            arg
        };
        let right = search_of(tcx, typeck, rhs, hops, models, non_empty)?;
        if left.place != right.place {
            return None;
        }
        let found = match (left.found, right.found) {
            (Found::Option(a), Found::Option(b)) => Found::Option(a.max(b)),
            (Found::OptionFirst(a), Found::OptionFirst(b)) => Found::OptionFirst(a.max(b)),
            _ => return None,
        };
        return Some(Search {
            expr,
            place: left.place,
            found,
            pattern: None,
            via_closure: None,
        });
    }
    if paths::matches(tcx, def_id, &["core::option::Option::and_then"]) {
        let body = closure_body_expr(tcx, arg)?;
        let inner = search_of(tcx, typeck, body, hops, models, non_empty)?;
        if matches!(inner.found, Found::Option(_) | Found::OptionFirst(_)) {
            return Some(Search {
                expr,
                place: inner.place,
                found: inner.found,
                pattern: None,
                via_closure: None,
            });
        }
        return None;
    }
    if paths::matches(tcx, def_id, &["core::option::Option::map"]) {
        let search = search_of(tcx, typeck, receiver, hops, models, non_empty)?;
        let Found::OptionFirst(bound) = search.found else {
            return None;
        };
        if returns_tuple_first(tcx, arg) {
            return Some(Search {
                expr,
                place: search.place,
                found: Found::Option(bound),
                pattern: None,
                via_closure: None,
            });
        }
    }
    None
}

/// The tail expression of a closure body, peeling a block with no statements.
fn closure_body_expr<'tcx>(tcx: TyCtxt<'tcx>, expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
    let ExprKind::Closure(closure) = expr.kind else {
        return None;
    };
    let mut value = tcx.hir_body(closure.body).value;
    while let ExprKind::Block(block, None) = value.kind {
        if !block.stmts.is_empty() {
            return None;
        }
        value = block.expr?;
    }
    Some(value)
}

/// `mapper` is a closure `|(i, _)| i` (or `|&(i, _)| i`) returning the first tuple element.
fn returns_tuple_first(tcx: TyCtxt<'_>, mapper: &Expr<'_>) -> bool {
    let ExprKind::Closure(closure) = mapper.kind else {
        return false;
    };
    let body = tcx.hir_body(closure.body);
    let [param] = body.params else {
        return false;
    };
    let pat = match param.pat.kind {
        PatKind::Ref(inner, _, _) => inner,
        _ => param.pat,
    };
    let PatKind::Tuple([first, ..], _) = pat.kind else {
        return false;
    };
    let PatKind::Binding(BindingMode(ByRef::No, Mutability::Not), item, _, None) = first.kind
    else {
        return false;
    };
    matches!(body.value.kind, ExprKind::Path(QPath::Resolved(None, path)) if path.res == Res::Local(item))
}

/// The search that `receiver.map_or(default, mapper)` makes of a position, when `default` is
/// the length of the searched place and `mapper` returns the position or the next one: the
/// index is up to the length.
fn mapped_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    def_id: DefId,
    expr: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    if !paths::matches(tcx, def_id, &["core::option::Option::map_or"]) {
        return None;
    }
    let ExprKind::MethodCall(_, receiver, [default, mapper], _) = expr.kind else {
        return None;
    };
    let search = search_of(tcx, typeck, receiver, hops, models, non_empty)?;
    let Found::Option(Bound::Below) = search.found else {
        return None;
    };
    if length_of(tcx, typeck, default, models)? != search.place
        || !returns_item_or_next(tcx, mapper)
    {
        return None;
    }
    Some(Search {
        found: Found::Index(Bound::UpTo),
        pattern: None,
        ..search
    })
}

/// The search that `iter().count()` makes of a place, also after adapters that only drop
/// items: the count is up to the length.
fn counted_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    def_id: DefId,
    expr: &'tcx Expr<'tcx>,
) -> Option<Search<'tcx>> {
    if !paths::matches(tcx, def_id, &["core::iter::Iterator::count"]) {
        return None;
    }
    let ExprKind::MethodCall(_, mut items, [], _) = expr.kind else {
        return None;
    };
    while let ExprKind::MethodCall(_, inner, _, _) = items.kind
        && let Some(adapter) = typeck.type_dependent_def_id(items.hir_id)
        && paths::matches(tcx, adapter, SHRINKING_ADAPTERS)
    {
        items = inner;
    }
    let ExprKind::MethodCall(_, searched, _, _) = items.kind else {
        return None;
    };
    if !calls(tcx, typeck, items, ITERS) {
        return None;
    }
    Some(Search {
        expr,
        place: Place::of(searched)?,
        found: Found::Index(Bound::UpTo),
        pattern: None,
        via_closure: None,
    })
}

/// `mapper` is a closure that returns its argument, or the argument plus the literal `1`.
fn returns_item_or_next(tcx: TyCtxt<'_>, mapper: &Expr<'_>) -> bool {
    let ExprKind::Closure(closure) = mapper.kind else {
        return false;
    };
    let body = tcx.hir_body(closure.body);
    let [param] = body.params else {
        return false;
    };
    let PatKind::Binding(BindingMode(ByRef::No, Mutability::Not), item, _, None) = param.pat.kind
    else {
        return false;
    };
    let is_item = |expr: &Expr<'_>| {
        matches!(expr.kind, ExprKind::Path(QPath::Resolved(None, path))
            if path.res == Res::Local(item))
    };
    match body.value.kind {
        ExprKind::Binary(op, left, right) => {
            op.node == BinOpKind::Add && is_item(left) && int_literal(right) == Some(1)
        }
        _ => is_item(body.value),
    }
}

/// The search that `expr` evaluates to, following at most one more local.
pub(crate) fn search_of<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    if let Some(inner) = peel_try_desugar(expr) {
        let mut search = search_of(tcx, typeck, inner, hops, models, non_empty)?;
        search.found = match search.found {
            Found::Option(bound) | Found::Result(bound, _) => Found::Index(bound),
            Found::Index(_) | Found::OptionFirst(_) => return None,
        };
        return Some(search);
    }
    match expr.kind {
        ExprKind::Path(QPath::Resolved(None, path)) if hops < 2 => {
            let Res::Local(local) = path.res else {
                return None;
            };
            binding_search(tcx, typeck, local, hops + 1, models, non_empty)
        }
        ExprKind::MethodCall(_, receiver, args, _) => {
            let def_id = typeck.type_dependent_def_id(expr.hir_id)?;
            if let Some(search) =
                combinator_search(tcx, typeck, def_id, expr, hops, models, non_empty)
            {
                return Some(search);
            }
            if is_ok_or(tcx, def_id, models) {
                let mut search = search_of(tcx, typeck, receiver, hops, models, non_empty)?;
                let Found::Option(bound) = search.found else {
                    return None;
                };
                search.found = Found::Result(bound, None);
                return Some(search);
            }
            if paths::matches(
                tcx,
                def_id,
                &[
                    "core::iter::Iterator::position",
                    "core::iter::Iterator::rposition",
                ],
            ) {
                let ExprKind::MethodCall(_, searched, _, _) = receiver.kind else {
                    return None;
                };
                if !calls(tcx, typeck, receiver, ITERS) {
                    return None;
                }
                return Some(Search {
                    expr,
                    place: Place::of(searched)?,
                    found: Found::Option(Bound::Below),
                    pattern: None,
                    via_closure: None,
                });
            }
            if let Some(search) = helper_search(tcx, def_id, expr, hops, models, non_empty) {
                return Some(search);
            }
            library_search(tcx, typeck, expr, (receiver, args), hops, models, non_empty)
        }
        ExprKind::Call(callee, _) => {
            let ExprKind::Path(qpath) = &callee.kind else {
                return None;
            };
            let Res::Def(DefKind::Fn | DefKind::AssocFn, def_id) =
                typeck.qpath_res(qpath, callee.hir_id)
            else {
                return None;
            };
            helper_search(tcx, def_id, expr, hops, models, non_empty)
        }
        ExprKind::Binary(op, whole, rest) if op.node == BinOpKind::Sub => {
            let ExprKind::Binary(rem, counted, _) = rest.kind else {
                return None;
            };
            let place = length_of(tcx, typeck, whole, models)?;
            (rem.node == BinOpKind::Rem && length_of(tcx, typeck, counted, models)? == place)
                .then_some(Search {
                    expr,
                    place,
                    found: Found::Index(Bound::UpTo),
                    pattern: None,
                    via_closure: None,
                })
        }
        _ => None,
    }
}

/// The `hops` of a search inside a helper function: past the locals that a search follows.
const INSIDE_HELPER: usize = 2;

/// The search that a free function or an inherent method of the crate returns as its whole
/// body, over a parameter or a field of one, seen from `call`: the place is the argument that
/// `call` passes for that parameter. Only one such function is followed.
fn helper_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: DefId,
    call: &'tcx Expr<'tcx>,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    if hops > INSIDE_HELPER {
        return None;
    }
    let local = def_id.as_local()?;
    let plain = match tcx.def_kind(def_id) {
        DefKind::Fn => true,
        DefKind::AssocFn => tcx.inherent_impl_of_assoc(def_id).is_some(),
        _ => false,
    };
    if !plain {
        return None;
    }
    let body = tcx.hir_maybe_body_owned_by(local)?;
    let ExprKind::Block(block, None) = body.value.kind else {
        return None;
    };
    if !block.stmts.is_empty() {
        return None;
    }
    let inner = search_of(
        tcx,
        tcx.typeck(local),
        block.expr?,
        INSIDE_HELPER + 1,
        models,
        non_empty,
    )?;
    let position = body
        .params
        .iter()
        .position(|param| param.pat.hir_id == inner.place.local)?;
    let argument = match call.kind {
        ExprKind::MethodCall(_, receiver, args, _) => match position {
            0 => receiver,
            _ => args.get(position - 1)?,
        },
        ExprKind::Call(_, args) => args.get(position)?,
        _ => return None,
    };
    let mut place = Place::of(argument)?;
    place.fields.extend(inner.place.fields);
    Some(Search {
        expr: call,
        place,
        found: inner.found,
        pattern: None,
        via_closure: None,
    })
}

/// A search of [`SEARCHES`] that the method call `expr` makes, or the match of one that it
/// replaces with the length when there is none (`text.find(..).unwrap_or(text.len())`).
fn library_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    (receiver, args): (&'tcx Expr<'tcx>, &'tcx [Expr<'tcx>]),
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    if let [fallback] = args
        && calls(tcx, typeck, expr, &["core::option::Option::unwrap_or"])
    {
        return or_length(
            tcx,
            typeck,
            expr,
            (receiver, fallback),
            hops,
            models,
            non_empty,
        );
    }
    let def_id = typeck.type_dependent_def_id(expr.hir_id)?;
    let &(_, found) = paths::lookup(tcx, def_id, SEARCHES, |(path, _)| path)?;
    let is_str_find = paths::matches(tcx, def_id, &["core::str::find", "core::str::rfind"]);
    Some(Search {
        expr,
        place: seen(tcx, typeck, receiver)?,
        found,
        pattern: match args {
            [pattern] if is_str_find => search_pattern(tcx, typeck, pattern),
            _ => None,
        },
        via_closure: None,
    })
}

/// `search.unwrap_or(text.len())` or `search.unwrap_or(0)` when the searched place is
/// non-empty: the match, or a fallback that stays within bounds.
fn or_length<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    (search, fallback): (&'tcx Expr<'tcx>, &'tcx Expr<'tcx>),
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    let mut search = search_of(tcx, typeck, search, hops, models, non_empty)?;
    let Found::Option(bound) = search.found else {
        return None;
    };
    if length_of(tcx, typeck, fallback, models).as_ref() == Some(&search.place) {
        search.found = Found::Index(Bound::UpTo);
        search.pattern = None;
        return Some(search);
    }
    if int_literal(fallback) == Some(0) && non_empty(typeck, expr, &search.place) {
        search.found = Found::Index(bound);
        search.pattern = None;
        return Some(search);
    }
    None
}

/// Whether `ty` is `str` or `String` behind any references.
fn is_str_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    match ty.peel_refs().kind() {
        ty::Str => true,
        ty::Adt(adt, _) => tcx.is_lang_item(adt.did(), LangItem::String),
        _ => false,
    }
}

/// The pattern passed to `str::find` or `str::rfind`, for proving `pos + pat.len()` cuts.
fn search_pattern<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
) -> Option<SearchPattern> {
    while let ExprKind::DropTemps(inner) | ExprKind::AddrOf(_, _, inner) = expr.kind {
        expr = inner;
    }
    if let ExprKind::Lit(lit) = expr.kind {
        return match lit.node {
            LitKind::Char(ch) => Some(SearchPattern::Literal {
                len: u128::try_from(ch.len_utf8()).ok()?,
                ascii: ch.is_ascii(),
            }),
            LitKind::Str(text, _) => Some(SearchPattern::Literal {
                len: u128::try_from(text.as_str().len()).ok()?,
                ascii: text.as_str().is_ascii(),
            }),
            _ => None,
        };
    }
    if typeck.hir_owner != expr.hir_id.owner || !is_str_ty(tcx, typeck.expr_ty_adjusted(expr)) {
        return None;
    }
    if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind
        && let Res::Def(DefKind::Const | DefKind::AssocConst, did) = path.res
    {
        return Some(SearchPattern::Const(did));
    }
    seen(tcx, typeck, expr).map(SearchPattern::Place)
}

/// The length in bytes of an ASCII character or string literal.
pub(crate) fn ascii_text_len(expr: &Expr<'_>) -> Option<u128> {
    let ExprKind::Lit(lit) = expr.kind else {
        return None;
    };
    match lit.node {
        LitKind::Char(ch) if ch.is_ascii() => Some(1),
        LitKind::Str(text, _) if !text.is_empty() && text.as_str().is_ascii() => {
            u128::try_from(text.as_str().len()).ok()
        }
        _ => None,
    }
}

/// How a local pattern unwraps a search result.
enum UnwrapShape {
    /// Bound directly to the search (`let i = ...`).
    Direct,
    /// Unwrapped from a single-field enum variant (`Some(i)`, `Ok(i)`, `Err(i)`).
    Variant(DefId),
    /// First element of a tuple inside a single-field variant (`Some((i, _))`).
    TupleFirstInVariant(DefId),
}

/// Option combinators whose single closure argument runs only when the receiver is `Some(v)`.
const OPTION_SOME_CLOSURES: &[&str] = &[
    "core::option::Option::is_some_and",
    "core::option::Option::is_none_or",
    "core::option::Option::map",
    "core::option::Option::and_then",
    "core::option::Option::filter",
    "core::option::Option::inspect",
];

/// Option combinators whose second argument is a closure running only on `Some(v)`.
const OPTION_SECOND_CLOSURES: &[&str] = &[
    "core::option::Option::map_or",
    "core::option::Option::map_or_else",
];

/// Result combinators whose single closure argument runs only when the receiver is `Ok(v)`.
const RESULT_OK_CLOSURES: &[&str] = &[
    "core::result::Result::is_ok_and",
    "core::result::Result::map",
    "core::result::Result::and_then",
    "core::result::Result::inspect",
];

/// Result combinators whose second argument is a closure running only on `Ok(v)`.
const RESULT_SECOND_CLOSURES: &[&str] = &[
    "core::result::Result::map_or",
    "core::result::Result::map_or_else",
];

/// The search an immediately-invoked `Option`/`Result` combinator closure parameter holds
/// (`after.find(...).is_some_and(|pos| ...)`, `after.find(...).map(|pos| ...)`).
fn closure_param_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    local: HirId,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    let mut pattern = plain_immutable_binding(tcx, local)?;
    let mut tuple_first = false;
    if let Node::Pat(outer) = tcx.parent_hir_node(pattern.hir_id)
        && let PatKind::Tuple(items, dots) = outer.kind
        && dots.as_opt_usize().is_none()
        && items
            .first()
            .is_some_and(|first| first.hir_id == pattern.hir_id)
    {
        tuple_first = true;
        pattern = outer;
    }
    if let Node::Pat(outer) = tcx.parent_hir_node(pattern.hir_id)
        && let PatKind::Ref(..) = outer.kind
    {
        pattern = outer;
    }
    let Node::Param(param) = tcx.parent_hir_node(pattern.hir_id) else {
        return None;
    };
    let Node::Expr(
        closure @ Expr {
            kind: ExprKind::Closure(inner),
            ..
        },
    ) = tcx.parent_hir_node(param.hir_id)
    else {
        return None;
    };
    if tcx.hir_body(inner.body).params.first()?.hir_id != param.hir_id {
        return None;
    }
    let Node::Expr(
        call @ Expr {
            kind: ExprKind::MethodCall(_, receiver, args, _),
            ..
        },
    ) = tcx.parent_hir_node(closure.hir_id)
    else {
        return None;
    };
    if typeck.hir_owner != call.hir_id.owner {
        return None;
    }
    let is_option = match args {
        [only] if only.hir_id == closure.hir_id => {
            if calls(tcx, typeck, call, OPTION_SOME_CLOSURES) {
                true
            } else if calls(tcx, typeck, call, RESULT_OK_CLOSURES) {
                false
            } else {
                return None;
            }
        }
        [_, second] if second.hir_id == closure.hir_id => {
            if calls(tcx, typeck, call, OPTION_SECOND_CLOSURES) {
                true
            } else if calls(tcx, typeck, call, RESULT_SECOND_CLOSURES) {
                false
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let mut search = search_of(tcx, typeck, receiver, hops, models, non_empty)?;
    let ((true, false, Found::Option(bound))
    | (true, true, Found::OptionFirst(bound))
    | (false, false, Found::Result(bound, _))) = (is_option, tuple_first, search.found)
    else {
        return None;
    };
    search.found = Found::Index(bound);
    search.via_closure = Some(closure.hir_id);
    Some(search)
}

/// The search an immutable local holds, after the `Some`, `Ok` or `Err` its pattern takes
/// apart. In a `match` on a tuple, the pattern at one position takes apart the element at
/// that position.
fn binding_search<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    local: HirId,
    hops: usize,
    models: &ActiveModels,
    non_empty: NonEmptyCheck<'_, 'tcx>,
) -> Option<Search<'tcx>> {
    if let Some(search) = closure_param_search(tcx, typeck, local, hops, models, non_empty) {
        return Some(search);
    }
    let mut pattern = plain_immutable_binding(tcx, local)?;
    let shape = if let Node::Pat(outer) = tcx.parent_hir_node(pattern.hir_id)
        && let PatKind::Tuple(items, dots) = outer.kind
        && dots.as_opt_usize().is_none()
        && items
            .first()
            .is_some_and(|first| first.hir_id == pattern.hir_id)
        && let Node::Pat(wrapper) = tcx.parent_hir_node(outer.hir_id)
        && let PatKind::TupleStruct(qpath, [_], wrapper_dots) = wrapper.kind
        && wrapper_dots.as_opt_usize().is_none()
        && let Res::Def(DefKind::Ctor(..), ctor) = typeck.qpath_res(&qpath, wrapper.hir_id)
    {
        pattern = wrapper;
        UnwrapShape::TupleFirstInVariant(tcx.parent(ctor))
    } else if let Node::Pat(outer) = tcx.parent_hir_node(pattern.hir_id)
        && let PatKind::TupleStruct(qpath, [_], dots) = outer.kind
        && dots.as_opt_usize().is_none()
        && let Res::Def(DefKind::Ctor(..), ctor) = typeck.qpath_res(&qpath, outer.hir_id)
    {
        pattern = outer;
        UnwrapShape::Variant(tcx.parent(ctor))
    } else {
        UnwrapShape::Direct
    };
    let mut element = None;
    if let Node::Pat(outer) = tcx.parent_hir_node(pattern.hir_id)
        && let PatKind::Tuple(items, dots) = outer.kind
        && dots.as_opt_usize().is_none()
    {
        element = items.iter().position(|item| item.hir_id == pattern.hir_id);
        pattern = outer;
    }
    let init = pattern_init(tcx, pattern.hir_id)?;
    let init = match (element, init.kind) {
        (None, _) => init,
        (Some(at), ExprKind::Tup(elements)) => elements.get(at)?,
        (Some(_), _) => return None,
    };
    let mut search = search_of(tcx, typeck, init, hops, models, non_empty)?;
    search.found = match (shape, search.found) {
        (UnwrapShape::Direct, found) => found,
        (UnwrapShape::Variant(variant), Found::Option(bound))
            if tcx.is_lang_item(variant, LangItem::OptionSome) =>
        {
            Found::Index(bound)
        }
        (UnwrapShape::TupleFirstInVariant(variant), Found::OptionFirst(bound))
            if tcx.is_lang_item(variant, LangItem::OptionSome) =>
        {
            Found::Index(bound)
        }
        (UnwrapShape::Variant(variant), Found::Result(bound, _))
            if tcx.is_lang_item(variant, LangItem::ResultOk) =>
        {
            Found::Index(bound)
        }
        (UnwrapShape::Variant(variant), Found::Result(_, Some(bound)))
            if tcx.is_lang_item(variant, LangItem::ResultErr) =>
        {
            Found::Index(bound)
        }
        _ => return None,
    };
    Some(search)
}
