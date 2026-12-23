pub mod bounds;
mod constant;
pub mod json;
mod lookup;
pub mod places;
pub mod proofs;
mod search;

pub use search::Bound;

/// Whether `index` came from searching `receiver` and is therefore in bounds.
pub fn searched_index<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    receiver: &'tcx Expr<'tcx>,
    index: &'tcx Expr<'tcx>,
    needed: Bound,
    models: &ActiveModels,
) -> bool {
    search::searched_index(
        tcx,
        typeck,
        receiver,
        index,
        needed,
        models,
        &|inner_typeck, expr, place| {
            proofs::length_at_least(tcx, inner_typeck, expr, place, 1, models)
        },
    )
}

use rustc_ast::LitKind;
use rustc_ast::attr::data_structures::CfgEntry;
use rustc_attr_ir::{Attribute, AttributeKind, LangItem};
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::{ConstContext, Expr, ExprKind, HirId, Pat, PatKind, QPath};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::hygiene::{ExpnId, SyntaxContext, Transparency};
use rustc_span::{ExpnKind, MacroKind, Span, Symbol, sym};

use korsai::models::schema::ActiveModels;
use korsai::wire::{WireLookup, WirePanicKind};

use crate::{hir_util, paths};
use bounds::Bounds;
use places::{calls, immutable_let_init};

/// Library functions that panic on some input, by the path users import them by, and the
/// arguments with which they cannot panic.
const PANIC_CALLS: &[(&str, WirePanicKind, Spared)] = &[
    (
        "core::option::Option::unwrap",
        WirePanicKind::Unwrap,
        Spared::Checked,
    ),
    (
        "core::option::Option::expect",
        WirePanicKind::Unwrap,
        Spared::Checked,
    ),
    (
        "core::result::Result::unwrap",
        WirePanicKind::Unwrap,
        Spared::Checked,
    ),
    (
        "core::result::Result::expect",
        WirePanicKind::Unwrap,
        Spared::Checked,
    ),
    (
        "core::result::Result::unwrap_err",
        WirePanicKind::Unwrap,
        Spared::Never,
    ),
    (
        "core::result::Result::expect_err",
        WirePanicKind::Unwrap,
        Spared::Never,
    ),
    (
        "core::slice::split_at",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "core::slice::split_at_mut",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "core::slice::copy_from_slice",
        WirePanicKind::Call,
        Spared::SameLengthArray,
    ),
    (
        "core::slice::clone_from_slice",
        WirePanicKind::Call,
        Spared::SameLengthArray,
    ),
    ("core::slice::swap", WirePanicKind::Call, Spared::Never),
    (
        "core::slice::copy_within",
        WirePanicKind::Call,
        Spared::Never,
    ),
    (
        "core::slice::chunks",
        WirePanicKind::Call,
        Spared::NonZeroConstant,
    ),
    (
        "core::slice::chunks_exact",
        WirePanicKind::Call,
        Spared::NonZeroConstant,
    ),
    (
        "core::slice::windows",
        WirePanicKind::Call,
        Spared::NonZeroConstant,
    ),
    (
        "core::slice::rotate_left",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "core::slice::rotate_right",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "core::str::split_at",
        WirePanicKind::Call,
        Spared::CharBoundary,
    ),
    (
        "core::str::split_at_mut",
        WirePanicKind::Call,
        Spared::CharBoundary,
    ),
    (
        "core::iter::Iterator::step_by",
        WirePanicKind::Call,
        Spared::NonZeroConstant,
    ),
    (
        "core::cell::RefCell::borrow",
        WirePanicKind::Call,
        Spared::Never,
    ),
    (
        "core::cell::RefCell::borrow_mut",
        WirePanicKind::Call,
        Spared::Never,
    ),
    (
        "core::time::Duration::from_secs_f32",
        WirePanicKind::Call,
        Spared::ValidSeconds,
    ),
    (
        "core::time::Duration::from_secs_f64",
        WirePanicKind::Call,
        Spared::ValidSeconds,
    ),
    (
        "alloc::vec::Vec::remove",
        WirePanicKind::Call,
        Spared::SearchedBelow,
    ),
    (
        "alloc::vec::Vec::insert",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "alloc::vec::Vec::swap_remove",
        WirePanicKind::Call,
        Spared::SearchedBelow,
    ),
    (
        "alloc::vec::Vec::split_off",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "alloc::vec::Vec::drain",
        WirePanicKind::Call,
        Spared::FullRange,
    ),
    (
        "alloc::string::String::remove",
        WirePanicKind::Call,
        Spared::Never,
    ),
    (
        "alloc::string::String::insert",
        WirePanicKind::Call,
        Spared::CharBoundary,
    ),
    (
        "alloc::string::String::insert_str",
        WirePanicKind::Call,
        Spared::CharBoundary,
    ),
    (
        "alloc::string::String::split_off",
        WirePanicKind::Call,
        Spared::CharBoundary,
    ),
    (
        "alloc::string::String::truncate",
        WirePanicKind::Call,
        Spared::CharBoundary,
    ),
    (
        "alloc::string::String::drain",
        WirePanicKind::Call,
        Spared::FullRange,
    ),
    (
        "alloc::collections::VecDeque::insert",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
    (
        "alloc::collections::VecDeque::swap",
        WirePanicKind::Call,
        Spared::Never,
    ),
    (
        "alloc::collections::VecDeque::split_off",
        WirePanicKind::Call,
        Spared::SearchedUpTo,
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Spared {
    Never,
    /// Called with `..`.
    FullRange,
    /// Called with a value that is not zero.
    NonZeroConstant,
    /// Called on a slice with a slice of the same length.
    SameLengthArray,
    /// Called on a string with a length that ends on one of its character boundaries.
    CharBoundary,
    /// Called on an `Option` or a `Result` that a condition before the call found to hold a
    /// value, or on a `write!` into a `String`.
    Checked,
    /// Called with a number of seconds that is finite, not negative and not too large.
    ValidSeconds,
    /// Called with an index below the length that a search over the same receiver returned.
    SearchedBelow,
    /// Called with an index up to the length that a search over the same receiver returned.
    SearchedUpTo,
}

/// Details of a call that can panic on some input.
pub struct PanickingCall {
    pub kind: WirePanicKind,
    pub call: String,
    pub error_type: Option<String>,
    pub expect_with_reason: bool,
    /// The input is built from constants by `const fn`s only, so a `const` item can hold it.
    pub const_input: bool,
    /// The lookup in a collection that an `unwrap` or an `expect` takes the value out of.
    pub lookup: Option<WireLookup>,
}

struct CallCtx<'a, 'tcx> {
    bounds: Bounds<'a, 'tcx>,
    receiver: &'tcx Expr<'tcx>,
    first: Option<&'tcx Expr<'tcx>>,
}

impl CallCtx<'_, '_> {
    fn fits(&self, past_last: Bound) -> bool {
        self.first.is_some_and(|arg| {
            let b = &self.bounds;
            searched_index(b.tcx, b.typeck, self.receiver, arg, past_last, b.models)
                || proofs::argument_proven(b.tcx, b.typeck, self.receiver, arg, past_last, b.models)
                    && b.no_wrap(arg)
                || match past_last {
                    Bound::Below => b.index_fits(self.receiver, arg),
                    Bound::UpTo => b.position_fits(self.receiver, arg),
                }
        })
    }

    fn is_harmless(&self, spared: Spared) -> bool {
        let b = &self.bounds;
        match spared {
            Spared::Never => false,
            Spared::FullRange => self.first.is_some_and(|range| {
                is_full_range(b.tcx, b.typeck.expr_ty(range)) || b.index_fits(self.receiver, range)
            }),
            Spared::NonZeroConstant => self.first.is_some_and(|size| b.non_zero(size, 0)),
            Spared::SameLengthArray => self.first.is_some_and(|source| {
                b.fixed_len(self.receiver)
                    .is_some_and(|len| b.fixed_len(source) == Some(len))
                    || b.same_length(self.receiver, source)
            }),
            Spared::CharBoundary => self.first.is_some_and(|len| {
                b.char_boundary(self.receiver, len)
                    || proofs::str_cut_proven(b.tcx, b.typeck, self.receiver, len, b.models)
            }),
            Spared::Checked => holds_value(b, self.receiver),
            Spared::ValidSeconds => b.valid_seconds(self.receiver),
            Spared::SearchedBelow => self.fits(Bound::Below),
            Spared::SearchedUpTo => self.fits(Bound::UpTo),
        }
    }
}

/// A call that panics on some input: a known panicking API, or the panic a macro such as
/// `panic!`, `unreachable!` or `assert_eq!` expands to. The label is the API's path, with the
/// outermost macro the user wrote when a macro expands to the call, or that macro alone.
pub fn panicking_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    def_id: DefId,
    call: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<PanickingCall> {
    let span = call.span;
    if is_panic_entry(tcx, def_id) {
        return Some(panic_macro_call(span));
    }
    let &(path, kind, spared) = paths::lookup(tcx, def_id, PANIC_CALLS, |(path, ..)| path)?;
    let (receiver, first) = match call.kind {
        ExprKind::MethodCall(_, receiver, args, _) => (Some(receiver), args.first()),
        ExprKind::Call(_, args) => (args.first(), args.get(1)),
        _ => (None, None),
    };
    let harmless = if let (Some(typeck), Some(receiver)) = (typeck, receiver) {
        let ctx = CallCtx {
            bounds: Bounds {
                tcx,
                typeck,
                at: call,
                models,
            },
            receiver,
            first,
        };
        ctx.is_harmless(spared)
    } else {
        spared == Spared::NonZeroConstant && first.is_some_and(is_non_zero_literal)
    };
    if harmless {
        return None;
    }
    // The same input on every run: a failure shows on the first run, and none can come later.
    let constant = typeck
        .filter(|_| !path.starts_with("core::cell::RefCell::"))
        .and_then(|typeck| {
            constant::input(
                tcx,
                typeck,
                call,
                def_id,
                kind == WirePanicKind::Unwrap,
                models,
            )
        });
    if constant == Some(constant::Constant::Pure) {
        return None;
    }
    let receiver_ty = typeck.zip(receiver).map(|(t, r)| t.expr_ty(r));
    let error_type = if kind == WirePanicKind::Unwrap && spared == Spared::Checked {
        receiver_ty.and_then(|ty| result_error_type(tcx, ty))
    } else {
        None
    };
    let poisoned = kind == WirePanicKind::Unwrap
        && spared == Spared::Checked
        && receiver_ty.is_some_and(|ty| is_poisoned_lock(tcx, ty));
    let kind = if poisoned {
        WirePanicKind::Poisoned
    } else {
        kind
    };
    Some(PanickingCall {
        kind,
        call: label(path, span),
        error_type,
        expect_with_reason: is_expect_with_reason(path, first),
        const_input: constant.is_some(),
        lookup: (kind == WirePanicKind::Unwrap && path.starts_with("core::option::"))
            .then(|| typeck.zip(receiver))
            .flatten()
            .and_then(|(typeck, receiver)| lookup::lookup(tcx, typeck, receiver)),
    })
}

/// Standard panic macros that expand through `core::panic!`. Picking them over the internal
/// `panic!` keeps diagnostics and `allow = ["unreachable" | "panic" | "assert"]` accurate for
/// `unreachable!("...")`, `todo!("...")`, `unimplemented!("...")`, and `assert*!`.
const STD_SPECIFIC_PANIC_MACROS: [&str; 9] = [
    "unreachable!",
    "todo!",
    "unimplemented!",
    "assert!",
    "assert_eq!",
    "assert_ne!",
    "debug_assert!",
    "debug_assert_eq!",
    "debug_assert_ne!",
];

/// Panic macro entry (`panic!`, `unreachable!`, `assert_eq!`, ...).
fn panic_macro_call(span: Span) -> PanickingCall {
    let macros = macros(span);
    let inner = macros
        .iter()
        .find(|name| STD_SPECIFIC_PANIC_MACROS.contains(&name.as_str()))
        .or_else(|| macros.first())
        .map_or("panic!", String::as_str);
    let kind = if macros
        .iter()
        .any(|name| name.starts_with("assert") || name.starts_with("debug_assert"))
    {
        WirePanicKind::Assert
    } else {
        WirePanicKind::Macro
    };
    let label = match macros.last() {
        Some(outer) if outer != inner => format!("{inner} in {outer}"),
        _ => inner.to_owned(),
    };
    PanickingCall {
        kind,
        call: label,
        error_type: None,
        expect_with_reason: false,
        const_input: false,
        lookup: None,
    }
}

/// Whether `path` is `Option::expect`, `Result::expect`, or `Result::expect_err` called with a
/// non-empty reason (rejects empty/whitespace-only string literals such as `.expect("")`).
fn is_expect_with_reason(path: &str, mut msg: Option<&Expr<'_>>) -> bool {
    if !matches!(
        path,
        "core::option::Option::expect"
            | "core::result::Result::expect"
            | "core::result::Result::expect_err"
    ) {
        return false;
    }
    let Some(mut expr) = msg.take() else {
        return false;
    };
    loop {
        match expr.kind {
            ExprKind::DropTemps(inner) | ExprKind::AddrOf(_, _, inner) => expr = inner,
            ExprKind::Lit(lit) => {
                return !matches!(lit.node, LitKind::Str(sym, _) if sym.as_str().trim().is_empty());
            }
            _ => return true,
        }
    }
}

/// Canonical `krate::...::ErrType` when `ty` is `Result<_, ErrType>` with an ADT error type.
fn result_error_type(tcx: TyCtxt<'_>, ty: Ty<'_>) -> Option<String> {
    let ty::Adt(result, args) = ty.peel_refs().kind() else {
        return None;
    };
    if !tcx.is_diagnostic_item(sym::Result, result.did()) {
        return None;
    }
    let ty::Adt(error, _) = args.type_at(1).peel_refs().kind() else {
        return None;
    };
    Some(paths::canonical_type_path(tcx, error.did()))
}

/// `Owner::name` of the called `path`, and the macro the call is written in.
fn label(path: &str, span: Span) -> String {
    let mut segments = path.rsplit("::");
    let name = segments.next().unwrap_or(path);
    let label = segments
        .next()
        .map_or_else(|| name.to_owned(), |owner| format!("{owner}::{name}"));
    match outermost_macro(span) {
        Some(written) => format!("{label} in {written}"),
        None => label,
    }
}

/// `Result<_, PoisonError<_>>`, what `Mutex::lock`, `RwLock::read` and `RwLock::write` return.
fn is_poisoned_lock(tcx: TyCtxt<'_>, ty: Ty<'_>) -> bool {
    let ty::Adt(result, args) = ty.peel_refs().kind() else {
        return false;
    };
    tcx.is_diagnostic_item(sym::Result, result.did())
        && matches!(
            args.type_at(1).kind(),
            ty::Adt(error, _) if tcx.crate_name(error.did().krate) == sym::std
                && tcx.item_name(error.did()).as_str() == "PoisonError"
        )
}

/// The `Option` or `Result` `value` holds what `unwrap` takes out: see [`Spared::Checked`].
fn holds_value<'tcx>(bounds: &Bounds<'_, 'tcx>, value: &'tcx Expr<'tcx>) -> bool {
    cannot_fail(bounds.tcx, bounds.typeck, value)
        || proofs::unwrap_proven(bounds.tcx, bounds.typeck, value, bounds.models)
        || writes_to_string(bounds.tcx, bounds.typeck, value)
        || is_infallible_call(bounds.tcx, bounds.typeck, value, bounds.models, 0)
        || lookup::first_split(bounds.tcx, bounds.typeck, value)
}

/// A `Result` whose error type has no values (`Infallible`, `!`, an empty enum, or a
/// reference to one), so it is always `Ok`.
fn cannot_fail<'tcx>(tcx: TyCtxt<'tcx>, typeck: &TypeckResults<'tcx>, value: &Expr<'tcx>) -> bool {
    let ty::Adt(result, args) = typeck.expr_ty(value).peel_refs().kind() else {
        return false;
    };
    let module = tcx.parent_module(value.hir_id);
    let env = ty::TypingEnv::non_body_analysis(tcx, typeck.hir_owner.def_id);
    tcx.is_diagnostic_item(sym::Result, result.did())
        && !args
            .type_at(1)
            .peel_refs()
            .is_inhabited_from(tcx, module, env)
}

/// A call (or an immutable local bound to one) whose return is guaranteed `Ok`/`Some` by an
/// active crate model (`[panics] infallible = [...]`), including trait methods invoked on a
/// concrete `Self` type (`hmac::Hmac::new_from_slice`).
fn is_infallible_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
    hops: usize,
) -> bool {
    if models.panics.infallible.is_empty() {
        return false;
    }
    while let ExprKind::DropTemps(inner) = expr.kind {
        expr = inner;
    }
    match expr.kind {
        ExprKind::Call(callee, _) => paths::fn_def(typeck, callee).is_some_and(|def_id| {
            paths::lookup_call(tcx, Some(typeck), def_id, expr, &models.panics.infallible).is_some()
        }),
        ExprKind::MethodCall(..) => {
            typeck.hir_owner == expr.hir_id.owner
                && typeck
                    .type_dependent_def_id(expr.hir_id)
                    .is_some_and(|def_id| {
                        paths::lookup_call(
                            tcx,
                            Some(typeck),
                            def_id,
                            expr,
                            &models.panics.infallible,
                        )
                        .is_some()
                    })
        }
        ExprKind::Path(QPath::Resolved(None, path)) if hops < 1 => {
            let Res::Local(local) = path.res else {
                return false;
            };
            immutable_let_init(tcx, local)
                .is_some_and(|init| is_infallible_call(tcx, typeck, init, models, hops + 1))
        }
        _ => false,
    }
}

/// `write!` or `writeln!` into a `String`, which never fails.
fn writes_to_string(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, call: &Expr<'_>) -> bool {
    let ExprKind::MethodCall(_, target, _, _) = call.kind else {
        return false;
    };
    calls(tcx, typeck, call, FMT_WRITES)
        && matches!(
            typeck.expr_ty(target).peel_refs().kind(),
            ty::Adt(adt, _) if tcx.is_lang_item(adt.did(), LangItem::String)
        )
}

const FMT_WRITES: &[&str] = &[
    "core::fmt::Write::write_fmt",
    "core::fmt::Write::write_str",
    "core::fmt::Write::write_char",
];

pub fn is_full_range(tcx: TyCtxt<'_>, ty: Ty<'_>) -> bool {
    matches!(ty.kind(), ty::Adt(adt, _) if tcx.is_lang_item(adt.did(), LangItem::RangeFull))
}

/// An integer literal other than zero (fallback when type information is unavailable).
fn is_non_zero_literal(arg: &Expr<'_>) -> bool {
    matches!(arg.kind, ExprKind::Lit(lit) if matches!(lit.node, LitKind::Int(value, _) if value.get() != 0))
}

/// Code evaluated while compiling (a `const` or `static` initializer, an inline `const { }`):
/// a panic there stops the build instead of the program.
pub fn in_const_context(tcx: TyCtxt<'_>, hir_id: HirId) -> bool {
    let owner = tcx.hir_enclosing_body_owner(hir_id);
    matches!(
        tcx.hir_body_const_context(owner),
        Some(ConstContext::Const { .. } | ConstContext::Static(_))
    )
}

/// The functions the panicking macros of `core` and `std` call. All of them return `!`, unlike
/// `set_hook` and `take_hook`, which `std` defines in the same module.
fn is_panic_entry(tcx: TyCtxt<'_>, def_id: DefId) -> bool {
    let krate = tcx.crate_name(def_id.krate);
    if krate != sym::core && krate != sym::std {
        return false;
    }
    let name = tcx.item_name(def_id);
    if matches!(name.as_str(), "begin_panic" | "panic_any") {
        return true;
    }
    tcx.opt_parent(def_id).is_some_and(|parent| {
        matches!(tcx.def_kind(parent), DefKind::Mod)
            && tcx.item_name(parent).as_str() == "panicking"
            && matches!(tcx.def_kind(def_id), DefKind::Fn)
            && hir_util::never_returns(tcx, def_id)
    })
}

fn format_macro_expn(kind: MacroKind, name: Symbol) -> String {
    let name = name.as_str();
    let name = name.rsplit("::").next().unwrap_or(name);
    let plain = name
        .strip_suffix("_2015")
        .or_else(|| name.strip_suffix("_2021"))
        .or_else(|| name.strip_suffix("_2024"))
        .unwrap_or(name);
    match kind {
        MacroKind::Bang => format!("{plain}!"),
        MacroKind::Attr => format!("#[{plain}]"),
        MacroKind::Derive => format!("#[derive({plain})]"),
    }
}

/// The outermost macro that `span` comes from, without allocating intermediate macro names.
fn outermost_macro(span: Span) -> Option<String> {
    span.macro_backtrace()
        .filter_map(|expn| match expn.kind {
            ExpnKind::Macro(kind, name) => Some((kind, name)),
            _ => None,
        })
        .last()
        .map(|(kind, name)| format_macro_expn(kind, name))
}

/// The function-like macros `span` comes from, innermost first; the last one is what the user
/// wrote. An edition variant (`panic_2021!`) goes by the name users write (`panic!`).
fn macros(span: Span) -> Vec<String> {
    let mut names: Vec<String> = span
        .macro_backtrace()
        .filter_map(|expn| match expn.kind {
            ExpnKind::Macro(kind, name) => Some(format_macro_expn(kind, name)),
            _ => None,
        })
        .collect();
    names.dedup();
    names
}

/// Indexing that can panic: into a slice, a `Vec`, a map or another type of outside code,
/// except a constant index into an array that is shorter than the array.
pub fn panicking_index<'tcx>(tcx: TyCtxt<'tcx>, base: Ty<'tcx>, index: &Expr<'_>) -> bool {
    let ty::Array(_, len) = base.peel_refs().kind() else {
        return true;
    };
    let ExprKind::Lit(lit) = index.kind else {
        return true;
    };
    let LitKind::Int(value, _) = lit.node else {
        return true;
    };
    len.try_to_target_usize(tcx)
        .is_none_or(|len| value.get() >= u128::from(len))
}

/// A node under `#[cfg(debug_assertions)]`.
pub fn gated_on_debug(tcx: TyCtxt<'_>, hir_id: HirId) -> bool {
    tcx.hir_attrs(hir_id).iter().any(|attr| match attr {
        Attribute::Parsed(AttributeKind::CfgTrace(entries)) => {
            entries.iter().any(|(entry, _)| needs_debug(entry))
        }
        _ => false,
    })
}

/// An item, or a module around it, under `#[cfg(debug_assertions)]`.
pub fn item_gated_on_debug(tcx: TyCtxt<'_>, def_id: LocalDefId) -> bool {
    std::iter::successors(Some(def_id), |&local| tcx.opt_local_parent(local))
        .any(|local| gated_on_debug(tcx, tcx.local_def_id_to_hir_id(local)))
}

/// A `cfg` predicate that holds only with debug assertions on.
pub(crate) fn needs_debug(entry: &CfgEntry) -> bool {
    match entry {
        CfgEntry::All(entries, _) => entries.iter().any(needs_debug),
        CfgEntry::Any(entries, _) => !entries.is_empty() && entries.iter().all(needs_debug),
        CfgEntry::NameValue { name, value, .. } => {
            *name == sym::debug_assertions && value.is_none()
        }
        CfgEntry::Not(..) | CfgEntry::Bool(..) | CfgEntry::Version(..) => false,
    }
}

/// The condition `false`, so the branch it guards never runs. `if` conditions are wrapped in
/// `DropTemps` and a block `{ false }` is the same literal; nothing else counts.
pub fn is_literal_false(cond: &Expr<'_>) -> bool {
    match cond.kind {
        ExprKind::DropTemps(inner) => is_literal_false(inner),
        ExprKind::Block(block, None) if block.stmts.is_empty() => {
            block.expr.is_some_and(is_literal_false)
        }
        // `cfg!(windows)` expands to `false` on other targets, yet that branch runs on Windows.
        ExprKind::Lit(lit) => {
            matches!(lit.node, LitKind::Bool(false))
                && !cond.span.macro_backtrace().any(|expn| {
                    matches!(expn.kind, ExpnKind::Macro(MacroKind::Bang, name) if name == sym::cfg)
                })
        }
        _ => false,
    }
}

/// A pattern that no value matches, because it needs a value of an uninhabited type: the arm
/// `Call::__Ignore(_, never) => unreachable!()` of a variant that holds a `Never` or a `!`.
/// An or-pattern matches nothing only when none of its alternatives does.
pub fn matches_nothing<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    pat: &Pat<'tcx>,
) -> bool {
    let module = tcx.parent_module(pat.hir_id);
    let env = ty::TypingEnv::non_body_analysis(tcx, typeck.hir_owner.def_id);
    let uninhabited = typeck
        .node_type_opt(pat.hir_id)
        .is_some_and(|ty| !ty.peel_refs().is_inhabited_from(tcx, module, env));
    uninhabited
        || match pat.kind {
            PatKind::Struct(_, fields, _) => fields
                .iter()
                .any(|field| matches_nothing(tcx, typeck, field.pat)),
            PatKind::TupleStruct(_, pats, _) | PatKind::Tuple(pats, _) => {
                pats.iter().any(|pat| matches_nothing(tcx, typeck, pat))
            }
            PatKind::Or(pats) => pats.iter().all(|pat| matches_nothing(tcx, typeck, pat)),
            PatKind::Binding(.., Some(inner))
            | PatKind::Deref(inner)
            | PatKind::Ref(inner, ..)
            | PatKind::Guard(inner, _) => matches_nothing(tcx, typeck, inner),
            PatKind::Never => true,
            _ => false,
        }
}

/// The condition of `if cfg!(debug_assertions)`, written by the user or by `debug_assert!`.
pub fn is_debug_condition(tcx: TyCtxt<'_>, cond: &Expr<'_>) -> bool {
    cond.span.macro_backtrace().any(|expn| match expn.kind {
        ExpnKind::Macro(MacroKind::Bang, name) if name.as_str().starts_with("debug_assert") => true,
        ExpnKind::Macro(MacroKind::Bang, name) if name == sym::cfg => tcx
            .sess
            .source_map()
            .span_to_snippet(expn.call_site)
            .is_ok_and(|text| {
                let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                text == "cfg!(debug_assertions)"
            }),
        _ => false,
    })
}

/// The workspace macro that writes the code at `span`, and where to report it: the span of that
/// code in the body of a `macro_rules!`, or the definition of a macro of another workspace crate
/// whose code is not in its body, such as a proc macro, which writes the same code into every
/// item it expands on. The macros of `core`, `std` and `alloc` that the body calls are looked
/// through. `None` for code that the caller of the macro passes to it.
pub fn written_by_workspace_macro(
    tcx: TyCtxt<'_>,
    span: Span,
    is_workspace: impl Fn(DefId) -> bool,
) -> Option<(Span, String)> {
    let source_map = tcx.sess.source_map();
    let mut at = span;
    loop {
        let expn = at.ctxt().outer_expn_data();
        let def_id = expn.macro_def_id?;
        if is_workspace(def_id) {
            let ExpnKind::Macro(kind, name) = expn.kind else {
                return None;
            };
            let krate = tcx.crate_name(def_id.krate);
            // A derive goes by its own name, not by the name of the function that implements it.
            let written = name.as_str().rsplit("::").next().unwrap_or(name.as_str());
            let bang = || format!("{krate}::{}!", tcx.item_name(def_id));
            let defined = tcx.def_span(def_id);
            let in_body = source_map.lookup_source_file(at.lo()).start_pos
                == source_map.lookup_source_file(defined.lo()).start_pos;
            return match kind {
                MacroKind::Bang if in_body => Some((at, bang())),
                _ if def_id.is_local() => None,
                MacroKind::Bang => Some((defined, bang())),
                MacroKind::Attr => Some((defined, format!("#[{krate}::{written}]"))),
                MacroKind::Derive => Some((defined, format!("#[derive({krate}::{written})]"))),
            };
        }
        if !paths::is_std_crate(tcx, def_id.krate) {
            return None;
        }
        at = expn.call_site;
    }
}

/// The span of a call that a proc macro wrote with the span of a token of its input
/// (`quote_spanned!`), so that it looks written by hand: the callee's name is not written at its
/// span. It gets the expansion of the macro that defined the item around it, and is judged like
/// other code of that macro. `span` itself for a call written by hand.
pub fn as_expanded(tcx: TyCtxt<'_>, call: &Expr<'_>, span: Span) -> Span {
    let name = match call.kind {
        ExprKind::MethodCall(segment, ..) => Some(segment.ident),
        ExprKind::Call(callee, _) => match callee.kind {
            ExprKind::Path(QPath::Resolved(_, path)) => path.segments.last().map(|s| s.ident),
            ExprKind::Path(QPath::TypeRelative(_, segment)) => Some(segment.ident),
            _ => None,
        },
        _ => None,
    };
    macro_span(
        tcx,
        call,
        span,
        name.is_some_and(|name| hir_util::respanned(tcx, name)),
    )
}

/// The span of indexing that a proc macro wrote with the span of a token of its input: the
/// source at its span does not end with the `]` of an index. See [`as_expanded`].
pub fn index_as_expanded(tcx: TyCtxt<'_>, index: &Expr<'_>) -> Span {
    let span = index.span;
    let respanned = !span.from_expansion()
        && !span.is_dummy()
        && tcx
            .sess
            .source_map()
            .span_to_snippet(span)
            .is_ok_and(|text| !text.trim_end().ends_with(']'));
    macro_span(tcx, index, span, respanned)
}

/// `span` in the expansion of the macro that defined the item around `written`, when that
/// macro wrote it with the span of a token of its input (`respanned`).
fn macro_span(tcx: TyCtxt<'_>, written: &Expr<'_>, span: Span, respanned: bool) -> Span {
    let expn = tcx.expn_that_defined(written.hir_id.owner.to_def_id());
    if expn == ExpnId::root() || !respanned {
        return span;
    }
    span.with_ctxt(SyntaxContext::root().apply_mark(expn, Transparency::Opaque))
}

/// Code that a macro of a dependency wrote, such as the `unwrap` inside `serde_json::json!` or
/// the bounds check an attribute macro generates. Code that the user passes to such a macro
/// keeps the user's span and is not skipped.
pub fn from_dependency_macro(
    tcx: TyCtxt<'_>,
    span: Span,
    is_workspace: impl Fn(DefId) -> bool,
) -> bool {
    let mut at = span;
    loop {
        let expn = at.ctxt().outer_expn_data();
        if expn.is_root() {
            return false;
        }
        if let Some(def_id) = expn.macro_def_id
            && !is_workspace(def_id)
            && !paths::is_std_crate(tcx, def_id.krate)
        {
            return true;
        }
        at = expn.call_site;
    }
}
