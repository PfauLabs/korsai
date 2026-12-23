//! Shared error-type, logging-macro, and intent-comment predicates used by `silent-error`,
//! `log-and-swallow`, `error-source-erasure`, `detached-fallible-task`, and `stringly-typed-error`.

use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{Expr, ExprKind, MatchSource, QPath};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::print::with_no_trimmed_paths;
use rustc_middle::ty::{
    self, CallerBoundsIterator as _, Ty, TyCtxt, TypeVisitableExt as _, TypeckResults,
};
use rustc_span::{Span, Symbol, sym};
use rustc_structures::CrateType;

use korsai::models::schema::ActiveModels;

use crate::files::{short_snippet, split_comments};
use crate::{hir_util, paths, types};

/// A `proc-macro = true` crate: its code runs inside the compiler, so a panic there is a
/// compile error of the crate that uses the macro.
pub(crate) fn is_proc_macro_crate(tcx: TyCtxt<'_>) -> bool {
    tcx.crate_types().contains(&CrateType::ProcMacro)
}

pub fn is_stringly_error_fn(tcx: TyCtxt<'_>, local_did: LocalDefId, is_async: bool) -> bool {
    if is_proc_macro_crate(tcx) {
        return false;
    }
    let sig = tcx
        .fn_sig(local_did)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder();
    let mut output = sig.output();
    if is_async && let Some(future_out) = async_output_ty(tcx, output) {
        output = future_out;
    }
    let Some(err_ty) = result_err_ty(tcx, output) else {
        return false;
    };
    let typing_env = ty::TypingEnv::non_body_analysis(tcx, local_did);
    // Normalization can fail on generic projections; ignore and inspect the raw error type.
    let err_ty = tcx
        .try_normalize_erasing_regions(typing_env, ty::Unnormalized::new(err_ty))
        .unwrap_or(err_ty);
    is_string_type(tcx, err_ty)
}

pub(crate) fn async_output_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
    let ty::Alias(_, alias) = ty.kind() else {
        return None;
    };
    let ty::Opaque { def_id } = alias.kind else {
        return None;
    };
    let bounds = tcx.explicit_item_bounds(def_id).skip_binder();
    for &(clause, _) in bounds {
        if let ty::ClauseKind::Projection(pred) = clause.kind().skip_binder()
            && let ty::AliasTermKind::ProjectionTy { def_id: proj_did } = pred.projection_term.kind
            && tcx.item_name(proj_did).as_str() == "Output"
            && let Some(out_ty) = pred.term.as_type()
        {
            return Some(out_ty);
        }
    }
    None
}

pub fn is_string_type<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    match ty.kind() {
        ty::Ref(_, inner, _) => matches!(inner.kind(), ty::Str),
        ty::Adt(adt, args) => {
            if tcx.lang_items().string() == Some(adt.did())
                || (tcx.crate_name(adt.did().krate) == sym::alloc
                    && tcx.item_name(adt.did()).as_str() == "String")
            {
                return true;
            }
            if matches!(tcx.crate_name(adt.did().krate), sym::alloc | sym::std)
                && tcx.item_name(adt.did()).as_str() == "Cow"
            {
                return args.types().any(|inner| matches!(inner.kind(), ty::Str));
            }
            false
        }
        _ => false,
    }
}

pub fn result_err_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> Option<Ty<'tcx>> {
    let ty::Adt(adt, args) = ty.kind() else {
        return None;
    };
    if !tcx.is_diagnostic_item(sym::Result, adt.did()) {
        return None;
    }
    args.types().nth(1)
}

/// Standard-library printing macros, by diagnostic item.
const PRINT_MACROS: [&str; 5] = [
    "eprintln_macro",
    "eprint_macro",
    "println_macro",
    "print_macro",
    "dbg_macro",
];

/// Stderr and debug printing macros (excluding `println!`/`print!`, which produce stdout output).
const DIAGNOSTIC_PRINT_MACROS: [&str; 3] = ["eprintln_macro", "eprint_macro", "dbg_macro"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogFilter {
    Any,
    Problems,
    /// Modeled logging crates at any level plus stderr/debug print macros (`eprintln!`, `eprint!`,
    /// `dbg!`), excluding `println!`/`print!` which write program stdout.
    Diagnostic,
}

/// The outermost logging macro `span` was expanded from: a macro of a modeled logging crate
/// (`log`, `tracing`, ...), or std's printing macros depending on `filter`.
/// Under [`LogFilter::Problems`], only `warn!` / `error!` and the printing macros count:
/// `debug!` / `info!` / `trace!` say the outcome is expected, and `log!` / `event!` carry their
/// level as an argument.
pub(crate) fn logging_macro(
    tcx: TyCtxt<'_>,
    span: Span,
    filter: LogFilter,
    models: &ActiveModels,
) -> Option<String> {
    let print_macros: &[&str] = match filter {
        LogFilter::Any | LogFilter::Problems => &PRINT_MACROS,
        LogFilter::Diagnostic => &DIAGNOSTIC_PRINT_MACROS,
    };
    let mut found = None;
    for expn in hir_util::expn_chain(span, 16) {
        if let Some(did) = expn.macro_def_id {
            let krate = tcx.crate_name(did.krate);
            if models.silent_error.log_crates.contains(krate.as_str()) {
                let name = tcx.item_name(did);
                found = (filter != LogFilter::Problems
                    || matches!(name.as_str(), "warn" | "error"))
                .then(|| format!("{krate}::{name}!"));
            } else if tcx
                .get_diagnostic_name(did)
                .is_some_and(|name| print_macros.contains(&name.as_str()))
            {
                found = Some(format!("{}!", tcx.item_name(did)));
            }
        }
    }
    found
}

/// A closure whose body logs at any level (`|e| warn!("{e}")`): the error it is handed is
/// not dropped silently.
pub(crate) fn closure_logs<'tcx>(
    tcx: TyCtxt<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    struct Logs<'a, 'tcx> {
        tcx: TyCtxt<'tcx>,
        models: &'a ActiveModels,
        found: bool,
    }
    impl<'tcx> Visitor<'tcx> for Logs<'_, 'tcx> {
        type NestedFilter = nested_filter::OnlyBodies;

        fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
            self.tcx
        }

        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            self.found |= logging_macro(self.tcx, expr.span, LogFilter::Any, self.models).is_some();
            if !self.found {
                intravisit::walk_expr(self, expr);
            }
        }
    }
    let ExprKind::Closure(closure) = expr.kind else {
        return false;
    };
    let mut logs = Logs {
        tcx,
        models,
        found: false,
    };
    logs.visit_expr(tcx.hir_body(closure.body).value);
    logs.found
}

/// `r.map_err(|e| warn!(..))` / `r.inspect_err(|e| warn!(..))`: a `Result` whose error was
/// logged before it is dropped (`log-and-swallow`'s, not `silent-error`'s).
pub fn logged_result<'tcx>(
    tcx: TyCtxt<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    matches!(
        hir_util::peel_await_and_drop(expr).kind,
        ExprKind::MethodCall(seg, _, [closure], _)
            if matches!(seg.ident.as_str(), "map_err" | "inspect_err")
                && closure_logs(tcx, closure, models)
    )
}

fn is_channel_crate(
    tcx: TyCtxt<'_>,
    krate: rustc_hir::def_id::CrateNum,
    models: &ActiveModels,
) -> bool {
    paths::is_std_crate(tcx, krate)
        || models
            .silent_error
            .channel_crates
            .contains(tcx.crate_name(krate).as_str())
}

/// A type without values, such as an empty enum: a `Result` with such an error is always `Ok`.
/// Generic types count as inhabited.
pub fn is_uninhabited<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    !ty.has_param() && ty.is_privately_uninhabited(tcx, ty::TypingEnv::fully_monomorphized())
}

pub fn is_ignored_err_type<'tcx>(
    tcx: TyCtxt<'tcx>,
    err_ty: Ty<'tcx>,
    models: &ActiveModels,
) -> bool {
    match err_ty.kind() {
        ty::Never | ty::Int(_) | ty::Uint(_) | ty::Bool => true,
        _ if is_uninhabited(tcx, err_ty) => true,
        // The unparsed rest of the input (`Result<char, &OsStr>`): data, not an error.
        ty::Ref(_, inner, _) => match inner.kind() {
            ty::Slice(elem) => matches!(elem.kind(), ty::Uint(ty::UintTy::U8)),
            ty::Adt(adt, _) => {
                paths::is_std_crate(tcx, adt.did().krate)
                    && matches!(tcx.item_name(adt.did()).as_str(), "OsStr" | "Path")
            }
            _ => false,
        },
        ty::Adt(adt, _) => {
            let is_std = paths::is_std_crate(tcx, adt.did().krate);
            let name = tcx.item_name(adt.did());
            let name = name.as_str();
            // rustc's token for an error that is reported already, which its libraries share.
            if name == "ErrorGuaranteed" {
                return true;
            }
            // `try_*` control flow: the operation would block or the value does not fit,
            // and the caller falls back on purpose.
            (is_std
                && matches!(
                    name,
                    "Infallible"
                        | "StripPrefixError"
                        | "VarError"
                        | "TryFromIntError"
                        | "SystemTimeError"
                        | "AccessError"
                        | "TryLockError"
                        | "TryReserveError"
                ))
                || (is_channel_crate(tcx, adt.did().krate, models)
                    && matches!(
                        name,
                        "SendError" | "TrySendError" | "SendTimeoutError" | "TryRecvError"
                    ))
                || (is_std && name == "Error" && in_module(tcx, adt.did(), "fmt"))
                || paths::lookup_set(tcx, adt.did(), &models.silent_error.normal_err_types)
                    .is_some()
        }
        _ => false,
    }
}

/// `let _ = self.print(); // Swallow broken pipe errors`, or such a comment in the `//` lines
/// right above. Only a comment that states the intent counts: code that comments every line
/// (`// Try to read config`) says nothing about the discarded error.
pub fn explained_by_comment(tcx: TyCtxt<'_>, span: Span) -> bool {
    let source_map = tcx.sess.source_map();
    let (Ok(first), Ok(last)) = (
        source_map.lookup_line(span.lo()),
        source_map.lookup_line(span.hi()),
    ) else {
        return false;
    };
    let after_end = last.sf.get_line(last.line).is_some_and(|text| {
        let column = source_map.lookup_char_pos(span.hi()).col.0;
        let rest = text
            .char_indices()
            .nth(column)
            .map_or("", |(at, _)| &text[at..]);
        let comments = split_comments(rest).comments;
        !comments.is_empty() && states_intent(&comments)
    });
    // The block of plain `//` lines directly above, up to a blank line, code or a doc comment.
    let block_above: Vec<String> = (0..first.line)
        .rev()
        .map_while(|line| {
            let text = first.sf.get_line(line)?;
            let text = text.trim_start();
            if text.starts_with("///") || text.starts_with("//!") {
                return None;
            }
            text.strip_prefix("//").map(str::to_owned)
        })
        .filter(|comment| !is_suppression(comment))
        .collect();
    after_end || (!block_above.is_empty() && states_intent(&block_above.join(" ")))
}

/// Phrases that say the error is dropped on purpose.
const INTENT: [&str; 30] = [
    "discard",
    "ignore",
    "ignoring",
    "intentional",
    "deliberate",
    "on purpose",
    "best-effort",
    "best effort",
    "swallow",
    "don't care",
    "not care",
    "don't really care",
    "not really care",
    "ok if",
    "okay if",
    "fine if",
    "ok to fail",
    "can fail",
    "may fail",
    "might fail",
    "harmless",
    "nothing to do",
    "no-op",
    "broken pipe",
    "already logged",
    "already reported",
    "already handled",
    "is gone",
    "already gone",
    "already closed",
];

fn is_suppression_lower(lower: &str) -> bool {
    lower.contains("korsai-ignore") || lower.contains("korsai:")
}

/// Whether a comment is a suppression (`korsai-ignore[..]`, or the older `korsai: allow(..)`).
/// Those are left to the suppression pass, which requires a reason and counts what it hides,
/// so their reason never counts as a stated intent.
pub fn is_suppression(comment: &str) -> bool {
    is_suppression_lower(&comment.to_lowercase())
}

/// Whether a comment states that the discard is intended (case-insensitive, phrases start
/// at a word boundary: `ignored`, `intentionally` and `deliberately` match).
pub fn states_intent(comment: &str) -> bool {
    let lower = comment.to_lowercase();
    if is_suppression_lower(&lower) {
        return false;
    }
    INTENT.iter().any(|phrase| {
        lower.match_indices(phrase).any(|(at, _)| {
            !lower[..at]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
        })
    })
}

/// `#[cold]` error paths and functions that return an error value are building the error the
/// caller will see; a fallback inside them is part of that construction.
pub fn builds_errors(tcx: TyCtxt<'_>, owner: LocalDefId, models: &ActiveModels) -> bool {
    if !matches!(tcx.def_kind(owner), DefKind::Fn | DefKind::AssocFn) {
        return false;
    }
    let attrs = tcx.hir_attrs(tcx.local_def_id_to_hir_id(owner));
    if attrs
        .iter()
        .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::Cold)))
    {
        return true;
    }
    let output = tcx
        .fn_sig(owner)
        .instantiate_identity()
        .skip_normalization()
        .skip_binder()
        .output();
    is_error_type(tcx, output, models)
}

pub(crate) fn error_trait(tcx: TyCtxt<'_>) -> Option<DefId> {
    tcx.get_diagnostic_item(Symbol::intern("Error"))
}

/// A type implementing `std::error::Error` (or a modeled error container like `anyhow::Error` / `eyre::Report`).
pub fn is_error_type<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, models: &ActiveModels) -> bool {
    let ty::Adt(adt, _) = ty.kind() else {
        return false;
    };
    if paths::lookup_set(tcx, adt.did(), &models.silent_error.error_containers).is_some() {
        return true;
    }
    error_trait(tcx).is_some_and(|error| tcx.non_blanket_impls_for_ty(error, ty).next().is_some())
}

/// A concrete type implementing `std::error::Error`, or a modeled error container (`anyhow::Error`, `eyre::Report`).
pub(crate) fn is_chain_type<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, models: &ActiveModels) -> bool {
    matches!(ty.kind(), ty::Adt(..)) && !is_string_type(tcx, ty) && is_error_type(tcx, ty, models)
}

/// The error type has a chain to lose: it implements `std::error::Error`, or is
/// `anyhow::Error` / `eyre::Report` / `Box<dyn Error>`.
pub(crate) fn carries_chain<'tcx>(
    tcx: TyCtxt<'tcx>,
    owner: LocalDefId,
    ty: Ty<'tcx>,
    models: &ActiveModels,
) -> bool {
    match ty.kind() {
        ty::Ref(_, inner, _) => carries_chain(tcx, owner, inner, models),
        ty::Dynamic(preds, ..) => preds
            .principal_def_id()
            .and_then(|did| tcx.get_diagnostic_name(did))
            .is_some_and(|name| name.as_str() == "Error"),
        ty::Param(_) => {
            let error = error_trait(tcx);
            tcx.param_env(owner)
                .caller_bounds()
                .trait_clauses(tcx)
                .with_self_ty(ty)
                .iter()
                .any(|clause| Some(clause.skip_binder().def_id()) == error)
        }
        ty::Adt(adt, args) if adt.is_box() => carries_chain(tcx, owner, args.type_at(0), models),
        ty::Adt(..) => is_chain_type(tcx, ty, models),
        _ => false,
    }
}

pub(crate) fn is_result_method(
    tcx: TyCtxt<'_>,
    typeck: &TypeckResults<'_>,
    call: &Expr<'_>,
) -> bool {
    typeck.hir_owner == call.hir_id.owner
        && typeck
            .type_dependent_def_id(call.hir_id)
            .and_then(|did| hir_util::inherent_impl_adt(tcx, did))
            .is_some_and(|adt| tcx.is_diagnostic_item(sym::Result, adt))
}

/// The function or method the error came from, by its resolved path.
pub(crate) fn called<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
) -> Option<String> {
    for _ in 0..8 {
        expr = match expr.kind {
            ExprKind::DropTemps(inner) | ExprKind::AddrOf(_, _, inner) => inner,
            // `read(path).map(..)`: the error comes from `read`.
            ExprKind::MethodCall(seg, receiver, ..)
                if matches!(
                    seg.ident.as_str(),
                    "map" | "map_err" | "and_then" | "inspect" | "inspect_err"
                ) =>
            {
                receiver
            }
            ExprKind::Match(scrutinee, _, MatchSource::AwaitDesugar) => match scrutinee.kind {
                ExprKind::Call(_, [inner]) => inner,
                _ => scrutinee,
            },
            _ => break,
        };
    }
    if let ExprKind::Path(QPath::Resolved(None, path)) = expr.kind {
        return matches!(path.res, Res::Local(_))
            .then(|| format!("`{}`", short_snippet(tcx, expr.span)));
    }
    let did = hir_util::call_def_id(typeck, expr)?;
    // `str::parse`, `std::fs::File::open`: name an inherent method by its type.
    if let Some(self_ty) = hir_util::inherent_impl_self_ty(tcx, did) {
        return Some(format!(
            "{}::{}",
            types::path_text(tcx, self_ty),
            tcx.item_name(did)
        ));
    }
    Some(with_no_trimmed_paths!(tcx.def_path_str(did)))
}

pub fn in_module(tcx: TyCtxt<'_>, def_id: DefId, module: &str) -> bool {
    let mut cursor = tcx.opt_parent(def_id);
    while let Some(parent) = cursor {
        if matches!(tcx.def_kind(parent), DefKind::Mod)
            && !parent.is_crate_root()
            && tcx.item_name(parent).as_str() == module
        {
            return true;
        }
        cursor = tcx.opt_parent(parent);
    }
    false
}

pub fn is_benign_discarded_expr<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> bool {
    let expr = hir_util::peel_await_and_drop(expr);
    match expr.kind {
        ExprKind::MethodCall(seg, receiver, _, _) => {
            let method = seg.ident.as_str();
            if method == "flush" && is_std_flush(tcx, typeck, expr) {
                return true;
            }
            if matches!(method, "write_all" | "write" | "write_fmt")
                && is_infallible_writer_ty(tcx, typeck.expr_ty_adjusted(receiver))
            {
                return true;
            }
            if matches!(method, "send" | "try_send" | "send_timeout")
                && is_channel_sender_ty(tcx, typeck.expr_ty_adjusted(receiver), models)
            {
                return true;
            }
            if method == "set" && is_std_once_cell_ty(tcx, typeck.expr_ty_adjusted(receiver)) {
                return true;
            }
            typeck.hir_owner == expr.hir_id.owner
                && typeck
                    .type_dependent_def_id(expr.hir_id)
                    .is_some_and(|did| {
                        // `results.remove(at)` hands out a stored `Result`; nothing just failed.
                        (matches!(method, "remove" | "swap_remove")
                            && hir_util::inherent_impl_adt(tcx, did)
                                .is_some_and(|adt| tcx.is_diagnostic_item(sym::Vec, adt)))
                            || paths::lookup_call(
                                tcx,
                                Some(typeck),
                                did,
                                expr,
                                &models.silent_error.normal_err,
                            )
                            .is_some()
                    })
        }
        ExprKind::Call(callee, args) => paths::fn_def(typeck, callee).is_some_and(|did| {
            (tcx.crate_name(did.krate).as_str() == "js_sys" && tcx.item_name(did).as_str() == "set")
                || is_timeout_on_signal(tcx, typeck, did, args, models)
                || paths::lookup_call(
                    tcx,
                    Some(typeck),
                    did,
                    expr,
                    &models.silent_error.normal_err,
                )
                .is_some()
        }),
        _ => false,
    }
}

/// `flush()` of the standard library writer trait: a best-effort flush.
fn is_std_flush(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, call: &Expr<'_>) -> bool {
    typeck.hir_owner == call.hir_id.owner
        && typeck
            .type_dependent_def_id(call.hir_id)
            .is_some_and(|did| paths::is_std_crate(tcx, did.krate))
}

/// `std::io::{Stdout, Stderr, StdoutLock, StderrLock}`: standard output/error handles.
pub(crate) fn is_stdout_or_stderr_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    let ty::Adt(adt, _) = ty.peel_refs().kind() else {
        return false;
    };
    tcx.crate_name(adt.did().krate) == sym::std
        && matches!(
            tcx.item_name(adt.did()).as_str(),
            "Stdout" | "Stderr" | "StdoutLock" | "StderrLock"
        )
}

/// Writers whose `io::Write` methods are best-effort stdio or infallible in-memory sinks
/// (`Stdout`, `Stderr`, `std::io::Sink`, and `Vec<u8>`).
fn is_infallible_writer_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    if is_stdout_or_stderr_ty(tcx, ty) {
        return true;
    }
    let ty::Adt(adt, args) = ty.peel_refs().kind() else {
        return false;
    };
    if paths::is_std_crate(tcx, adt.did().krate)
        && tcx.item_name(adt.did()).as_str() == "Sink"
        && in_module(tcx, adt.did(), "io")
    {
        return true;
    }
    tcx.is_diagnostic_item(sym::Vec, adt.did())
        && args
            .types()
            .next()
            .is_some_and(|elem| matches!(elem.kind(), ty::Uint(ty::UintTy::U8)))
}

/// A unit-typed channel receive (`Result<(), RecvError>` / `Result<(), Canceled>`) used as a
/// drop/shutdown barrier: the sender dropping is the signal itself. Non-unit `Result<T, RecvError>`
/// carries a payload and remains reported when discarded.
pub(crate) fn is_unit_channel_recv<'tcx>(
    tcx: TyCtxt<'tcx>,
    result_ty: Ty<'tcx>,
    err_ty: Ty<'tcx>,
    models: &ActiveModels,
) -> bool {
    let ty::Adt(res_adt, args) = result_ty.kind() else {
        return false;
    };
    if !tcx.is_diagnostic_item(sym::Result, res_adt.did())
        || !args.types().next().is_some_and(Ty::is_unit)
    {
        return false;
    }
    let ty::Adt(err_adt, _) = err_ty.kind() else {
        return false;
    };
    is_channel_crate(tcx, err_adt.did().krate, models)
        && matches!(
            tcx.item_name(err_adt.did()).as_str(),
            "RecvError" | "Canceled"
        )
}

fn is_channel_sender_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, models: &ActiveModels) -> bool {
    let ty::Adt(adt, _) = ty.peel_refs().kind() else {
        return false;
    };
    is_channel_crate(tcx, adt.did().krate, models)
        && matches!(
            tcx.item_name(adt.did()).as_str(),
            "Sender" | "SyncSender" | "UnboundedSender"
        )
}

/// `std::sync::OnceLock::set` / `core::cell::OnceCell::set`: `Err` only means another caller
/// initialized the cell first.
fn is_std_once_cell_ty<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>) -> bool {
    let ty::Adt(adt, _) = ty.peel_refs().kind() else {
        return false;
    };
    paths::is_std_crate(tcx, adt.did().krate)
        && matches!(tcx.item_name(adt.did()).as_str(), "OnceLock" | "OnceCell")
}

/// `tokio::time::timeout(d, notify.notified()).await` / `timeout(d, token.cancelled()).await`:
/// the inner future returns `()` and cannot fail, so `timeout` is purely "wait at most `d`".
fn is_timeout_on_signal<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    did: DefId,
    args: &'tcx [Expr<'tcx>],
    models: &ActiveModels,
) -> bool {
    if paths::lookup_set(tcx, did, &models.time_in_test.timeouts).is_none() {
        return false;
    }
    let Some(mut fut) = args.get(1) else {
        return false;
    };
    loop {
        match fut.kind {
            ExprKind::DropTemps(inner) => fut = inner,
            ExprKind::Block(block, _) if block.stmts.is_empty() => {
                let Some(tail) = block.expr else {
                    return false;
                };
                fut = tail;
            }
            _ => break,
        }
    }
    matches!(fut.kind, ExprKind::MethodCall(..))
        && typeck.hir_owner == fut.hir_id.owner
        && typeck
            .type_dependent_def_id(fut.hir_id)
            .is_some_and(|sig_did| {
                paths::lookup_call(
                    tcx,
                    Some(typeck),
                    sig_did,
                    fut,
                    &models.silent_error.timeout_waits,
                )
                .is_some()
            })
}
