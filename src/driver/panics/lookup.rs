//! The lookup in a collection that an `unwrap` or an `expect` takes a value out of: its shape
//! says how the code can hold the value so that no `None` is left to unwrap.

use rustc_attr_ir::LangItem;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Expr, ExprKind, QPath};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::BytePos;

use korsai::wire::{WireLookup, WireLookupKind};

use super::places::{Place, immutable_let_init};
use crate::paths;

/// The first or the last item, or the largest or the smallest: `None` only when there is none.
const ENDS: &[&str] = &[
    "core::slice::first",
    "core::slice::last",
    "core::slice::first_mut",
    "core::slice::last_mut",
    "alloc::vec::Vec::pop",
    "alloc::collections::VecDeque::front",
    "alloc::collections::VecDeque::back",
    "alloc::collections::VecDeque::front_mut",
    "alloc::collections::VecDeque::back_mut",
    "alloc::collections::VecDeque::pop_front",
    "alloc::collections::VecDeque::pop_back",
    "alloc::collections::BTreeMap::first_key_value",
    "alloc::collections::BTreeMap::last_key_value",
    "alloc::collections::BTreeMap::pop_first",
    "alloc::collections::BTreeMap::pop_last",
    "alloc::collections::BTreeSet::first",
    "alloc::collections::BTreeSet::last",
    "alloc::collections::BTreeSet::pop_first",
    "alloc::collections::BTreeSet::pop_last",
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

/// Steps of an iterator.
const STEPS: &[&str] = &[
    "core::iter::Iterator::next",
    "core::iter::DoubleEndedIterator::next_back",
];

/// Searches for an item that a condition picks.
const SEARCHES: &[&str] = &[
    "core::iter::Iterator::find",
    "core::iter::Iterator::find_map",
    "core::iter::Iterator::position",
    "core::iter::Iterator::rposition",
    "core::str::find",
    "core::str::rfind",
];

/// Lookups by a key. An index into a list (`slice::get`) is not a key that code puts in: the
/// fix for indexing fits it.
const KEYS: &[&str] = &[
    "std::collections::HashMap::get",
    "std::collections::HashMap::get_mut",
    "std::collections::HashMap::get_key_value",
    "std::collections::HashMap::remove",
    "alloc::collections::BTreeMap::get",
    "alloc::collections::BTreeMap::get_mut",
    "alloc::collections::BTreeMap::get_key_value",
    "alloc::collections::BTreeMap::remove",
];

/// Adapters that can leave out items, so the end of what they yield is a search.
const FILTERS: &[&str] = &[
    "core::iter::Iterator::filter",
    "core::iter::Iterator::filter_map",
    "core::iter::Iterator::skip",
    "core::iter::Iterator::skip_while",
    "core::iter::Iterator::take_while",
    "core::iter::Iterator::map_while",
    "core::iter::Iterator::flat_map",
    "core::iter::Iterator::flatten",
];

/// `Option` methods that hold a value exactly when the receiver holds one.
const VIEWS: &[&str] = &[
    "core::option::Option::as_ref",
    "core::option::Option::as_mut",
    "core::option::Option::as_deref",
    "core::option::Option::as_deref_mut",
    "core::option::Option::copied",
    "core::option::Option::cloned",
    "core::option::Option::map",
];

/// Splitters whose first item always exists: a text without the separator is that item.
const SPLITS: &[&str] = &["core::str::split", "core::str::rsplit"];

/// Calls on a collection that put a key in or look at the keys it holds, by method name.
const SEEN: &[&str] = &[
    "insert",
    "try_insert",
    "entry",
    "contains_key",
    "contains",
    "get",
    "get_mut",
    "get_key_value",
    "keys",
    "values",
    "values_mut",
    "iter",
    "iter_mut",
    "push",
    "push_back",
    "push_front",
    "extend",
];

/// Nested adapters and arguments followed while looking for where the items come from.
const MAX_DEPTH: usize = 16;

/// The lookup in a collection whose `Option` `value` is, when it is one.
pub fn lookup<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    value: &'tcx Expr<'tcx>,
) -> Option<WireLookup> {
    let call = origin(tcx, typeck, value, 0)?;
    let ExprKind::MethodCall(_, receiver, args, _) = call.kind else {
        return None;
    };
    let def_id = typeck.type_dependent_def_id(call.hir_id)?;
    // `next` on an iterator the code keeps advances it past items taken before: not the end of
    // a collection, but a walk that `zip` or the value of a `peek` can replace.
    if paths::matches(tcx, def_id, STEPS) && !matches!(receiver.kind, ExprKind::MethodCall(..)) {
        return None;
    }
    let table = |table: &'static [&'static str]| paths::lookup(tcx, def_id, table, |path| path);
    let (path, kind) = if let Some(path) = table(KEYS) {
        let seen =
            Place::of(receiver).is_some_and(|place| touched_before(tcx, &place, call.span.lo()));
        let kind = if seen {
            WireLookupKind::KeySeen
        } else {
            WireLookupKind::Key
        };
        (path, kind)
    } else {
        let (path, end) = match table(ENDS) {
            Some(path) => (path, true),
            None => (table(SEARCHES)?, false),
        };
        let source = Source::of(tcx, typeck, receiver, 0);
        let kind = if source.endless {
            WireLookupKind::Endless
        } else if end && !source.filtered {
            WireLookupKind::End
        } else if source.table && args.first().is_some_and(|arg| captures_nothing(tcx, arg)) {
            WireLookupKind::ConstTable
        } else if source.table {
            WireLookupKind::Table
        } else {
            WireLookupKind::Search
        };
        (path, kind)
    };
    Some(WireLookup {
        kind,
        method: method_label(path),
    })
}

/// `text.split(..).next()`: a text without the separator is its own first item, so this
/// `Option` always holds one.
pub fn first_split<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    value: &'tcx Expr<'tcx>,
) -> bool {
    origin(tcx, typeck, value, 0).is_some_and(|call| {
        let ExprKind::MethodCall(_, splitter, _, _) = call.kind else {
            return false;
        };
        typeck
            .type_dependent_def_id(call.hir_id)
            .is_some_and(|def_id| paths::matches(tcx, def_id, &["core::iter::Iterator::next"]))
            && typeck.hir_owner == splitter.hir_id.owner
            && typeck
                .type_dependent_def_id(splitter.hir_id)
                .is_some_and(|def_id| paths::matches(tcx, def_id, SPLITS))
    })
}

/// The call that made the `Option` `value`: through the views of [`VIEWS`] and an immutable
/// local bound to it.
fn origin<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    value: &'tcx Expr<'tcx>,
    depth: usize,
) -> Option<&'tcx Expr<'tcx>> {
    if depth > MAX_DEPTH || typeck.hir_owner != value.hir_id.owner {
        return None;
    }
    match value.kind {
        ExprKind::DropTemps(inner) => origin(tcx, typeck, inner, depth + 1),
        ExprKind::Path(QPath::Resolved(None, path)) => match path.res {
            Res::Local(local) => origin(tcx, typeck, immutable_let_init(tcx, local)?, depth + 1),
            _ => None,
        },
        ExprKind::MethodCall(_, receiver, _, _) => {
            let def_id = typeck.type_dependent_def_id(value.hir_id)?;
            if paths::matches(tcx, def_id, VIEWS) {
                origin(tcx, typeck, receiver, depth + 1)
            } else {
                Some(value)
            }
        }
        _ => None,
    }
}

/// A closure that reads nothing of the function around it: a condition on constants alone.
fn captures_nothing(tcx: TyCtxt<'_>, arg: &Expr<'_>) -> bool {
    matches!(arg.kind, ExprKind::Closure(closure) if tcx.closure_captures(closure.def_id).is_empty())
}

/// `Owner::name` of a path of the tables above.
fn method_label(path: &str) -> String {
    let mut segments = path.rsplit("::");
    let name = segments.next().unwrap_or(path);
    segments
        .next()
        .map_or_else(|| name.to_owned(), |owner| format!("{owner}::{name}"))
}

/// Where the items of an iterator or a collection come from.
#[derive(Default)]
struct Source {
    /// A range without an end, such as `(1..)`, yields them.
    endless: bool,
    /// An adapter can leave some of them out.
    filtered: bool,
    /// They are those of a `const` or a `static`.
    table: bool,
}

impl Source {
    fn of<'tcx>(
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
        depth: usize,
    ) -> Self {
        let mut source = Self::default();
        source.walk(tcx, typeck, expr, depth);
        source
    }

    fn walk<'tcx>(
        &mut self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
        depth: usize,
    ) {
        if depth > MAX_DEPTH || typeck.hir_owner != expr.hir_id.owner {
            return;
        }
        if let ty::Adt(adt, _) = typeck.expr_ty(expr).peel_refs().kind()
            && tcx.is_lang_item(adt.did(), LangItem::RangeFrom)
        {
            self.endless = true;
            return;
        }
        match expr.kind {
            ExprKind::DropTemps(inner)
            | ExprKind::AddrOf(_, _, inner)
            | ExprKind::Unary(_, inner)
            | ExprKind::Index(inner, _, _) => self.walk(tcx, typeck, inner, depth + 1),
            ExprKind::MethodCall(_, receiver, args, _) => {
                self.filtered |= typeck
                    .type_dependent_def_id(expr.hir_id)
                    .is_some_and(|def_id| paths::matches(tcx, def_id, FILTERS));
                for arg in args {
                    self.walk_argument(tcx, typeck, arg, depth);
                }
                self.walk(tcx, typeck, receiver, depth + 1);
            }
            ExprKind::Call(_, args) => {
                for arg in args {
                    self.walk_argument(tcx, typeck, arg, depth);
                }
            }
            ExprKind::Path(ref qpath) => {
                self.table |= matches!(
                    typeck.qpath_res(qpath, expr.hir_id),
                    Res::Def(
                        DefKind::Const | DefKind::AssocConst | DefKind::Static { .. },
                        _
                    )
                );
            }
            _ => {}
        }
    }

    /// An argument that adds items, such as the iterator `chain` or `zip` takes; a closure
    /// adds none.
    fn walk_argument<'tcx>(
        &mut self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        arg: &'tcx Expr<'tcx>,
        depth: usize,
    ) {
        if !matches!(arg.kind, ExprKind::Closure(_) | ExprKind::Path(_)) {
            let inner = Self::of(tcx, typeck, arg, depth + 1);
            self.endless |= inner.endless;
        }
    }
}

/// The function that holds `place` calls one of [`SEEN`] on it before `before`.
fn touched_before(tcx: TyCtxt<'_>, place: &Place, before: BytePos) -> bool {
    let owner = tcx.hir_enclosing_body_owner(place.local);
    let Some(root) = tcx.typeck_root_def_id(owner.to_def_id()).as_local() else {
        return false;
    };
    let body = tcx.hir_body_owned_by(root);
    let mut finder = Touches {
        tcx,
        place,
        before,
        found: false,
    };
    finder.visit_expr(body.value);
    finder.found
}

struct Touches<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    place: &'a Place,
    before: BytePos,
    found: bool,
}

impl<'tcx> Visitor<'tcx> for Touches<'_, 'tcx> {
    type NestedFilter = nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.found || expr.span.lo() >= self.before {
            return;
        }
        if let ExprKind::MethodCall(segment, receiver, _, _) = expr.kind
            && expr.span.hi() <= self.before
            && SEEN.contains(&segment.ident.name.as_str())
            && Place::of(receiver).is_some_and(|used| used.overlaps(self.place))
        {
            self.found = true;
            return;
        }
        intravisit::walk_expr(self, expr);
    }
}
