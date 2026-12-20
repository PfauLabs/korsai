//! `fake-implementation` facts: functions whose whole body is a constant "success" value
//! while they ignore parameters, the shape an agent leaves when it "implements" a function
//! with a placeholder.

use rustc_ast::LitKind;
use rustc_ast::attr::data_structures::CfgEntry;
use rustc_attr_ir::{Attribute, AttributeKind, LangItem};
use rustc_hir::def::{CtorKind, CtorOf, DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    self as hir, ClosureKind, CoroutineDesugaring, CoroutineKind, CoroutineSource, Expr, ExprKind,
    LocalSource, PatKind, QPath, StmtKind, StructTailExpr, UnOp,
};
use rustc_middle::ty::{self, TyCtxt, TypeckResults};
use rustc_span::{Span, sym};

use korsai::models::schema::ActiveModels;
use korsai::wire::RawStubFn;

use crate::errors;
use crate::files::FilePathCache;
use crate::keys::KeyBuilder;

/// Comment phrases that say the body is a placeholder, as lowercase whole words.
const MARKERS: [&[&str]; 19] = [
    &["in", "a", "real"],
    &["would", "normally"],
    &["not", "implemented"],
    &["not", "yet", "implemented"],
    &["placeholder"],
    &["placeholders"],
    &["simulated"],
    &["simulate", "the"],
    &["simulate", "a"],
    &["simulate", "an"],
    &["for", "now"],
    &["stub"],
    &["stubs"],
    &["stubbed"],
    &["mock"],
    &["mocked"],
    &["dummy"],
    &["fake"],
    &["faked"],
];

/// Unambiguous placeholder phrases inside returned constant strings (whole words,
/// case-insensitive). Intentionally narrow — excludes loose phrases like `"for now"`.
const STRING_MARKERS: [&[&str]; 4] = [
    &["not", "implemented"],
    &["not", "yet", "implemented"],
    &["not", "wired"],
    &["unimplemented"],
];

/// "In production" marks a placeholder only next to one of these ("in production this
/// would call the API"); without one it states a fact ("in production the proxy answers").
const PRODUCTION_MODALS: [&str; 4] = ["would", "should", "will", "needs"];

/// Name words of a type or function that is a deliberate no-op or test double.
const NOOP_WORDS: [&str; 9] = [
    "noop", "nop", "null", "dummy", "mock", "fake", "stub", "disabled", "void",
];

/// `cfg` names that select a platform: a function under one is a platform variant.
const TARGET_CFGS: [&str; 6] = [
    "unix",
    "windows",
    "target_os",
    "target_arch",
    "target_family",
    "target_env",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum FnKind {
    FreeOrInherent,
    TraitImpl,
    Skip,
}

pub fn collect(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    models: &ActiveModels,
    paths: &FilePathCache,
) -> Vec<RawStubFn> {
    let mut found = Vec::new();
    for owner in tcx.hir_body_owners() {
        if let Some(stub) = stub(tcx, keys, models, paths, owner) {
            found.push(stub);
        }
    }
    found
}

fn stub(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    models: &ActiveModels,
    paths: &FilePathCache,
    owner: LocalDefId,
) -> Option<RawStubFn> {
    let did = owner.to_def_id();
    let kind = tcx.def_kind(did);
    if !matches!(kind, DefKind::Fn | DefKind::AssocFn)
        || !tcx.has_typeck_results(owner)
        || tcx.def_span(did).from_expansion()
    {
        return None;
    }
    let body = tcx.hir_body_owned_by(owner);
    let has_self = kind == DefKind::AssocFn && tcx.associated_item(did).is_method();
    let params = body
        .params
        .get(usize::from(has_self)..)
        .filter(|params| !params.is_empty())?;
    let trait_impl = match fn_kind(tcx, did) {
        FnKind::FreeOrInherent => false,
        FnKind::TraitImpl => true,
        FnKind::Skip => return None,
    };
    let value = constant_body(tcx, tcx.typeck(owner), body.value, models)?;
    if is_noop_by_name(tcx, did) || is_platform_variant(tcx, owner) {
        return None;
    }
    let item = keys.key_for_def(did)?;
    let (Some(file), line, column) = paths.span_location(tcx, tcx.def_ident_span(did)?) else {
        return None;
    };

    // Only a placeholder comment (or an unambiguous placeholder string inside a constant return)
    // tells an unfinished body from a constant that is the right answer (vtable slots, protocol
    // methods, platform fallbacks): without one, no finding.
    let hir_id = tcx.local_def_id_to_hir_id(owner);
    let (marker, from_string) = if let Some(comment) =
        comments_around(tcx, tcx.hir_span_with_body(hir_id))
            .into_iter()
            .find(|line| is_placeholder_comment(line))
    {
        (comment.chars().take(100).collect(), false)
    } else {
        let text = placeholder_string_in_expr(value)?;
        (text.chars().take(100).collect(), true)
    };
    let source_map = tcx.sess.source_map();
    let returns = source_map
        .span_to_snippet(value.span.source_callsite())
        .map_or_else(|_| "constant".to_owned(), |text| collapse(&text));
    let unused = params
        .iter()
        .map(|param| match param.pat.kind {
            PatKind::Binding(_, _, ident, None) => ident.to_string(),
            // A destructured parameter, as written (`(a, b)`, `Point { x, y }`).
            _ => source_map
                .span_to_snippet(param.pat.span)
                .map_or_else(|_| "_".to_owned(), |text| collapse(&text)),
        })
        .collect();
    Some(RawStubFn {
        file,
        line,
        column,
        module: keys.module_path(did),
        item,
        returns,
        unused,
        marker,
        trait_impl,
        from_string,
    })
}

/// Classifies a function: free/inherent, trait impl, or skipped (trait default method, impl of
/// a trait method with a default body, or trait impl on a non-ADT like `()`, `!`, `u8`).
fn fn_kind(tcx: TyCtxt<'_>, did: DefId) -> FnKind {
    let Some(parent) = tcx.opt_parent(did) else {
        return FnKind::FreeOrInherent;
    };
    match tcx.def_kind(parent) {
        DefKind::Trait => FnKind::Skip,
        DefKind::Impl { of_trait: true } => {
            let Some(trait_item) = tcx.trait_item_of(did) else {
                return FnKind::Skip;
            };
            // `impl FromArgMatches for ()`, `impl Subcommand for !`: nothing to do there.
            let self_ty = tcx
                .type_of(parent)
                .instantiate_identity()
                .skip_normalization();
            if tcx.defaultness(trait_item).has_value()
                || !matches!(self_ty.peel_refs().kind(), ty::Adt(..))
            {
                return FnKind::Skip;
            }
            FnKind::TraitImpl
        }
        _ => FnKind::FreeOrInherent,
    }
}

/// The constant a function body evaluates to, ignoring `let _ = param;`, `_ = param;` and
/// logging statements; `None` when the body does anything else.
fn constant_body<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    mut expr: &'tcx Expr<'tcx>,
    models: &ActiveModels,
) -> Option<&'tcx Expr<'tcx>> {
    loop {
        expr = match expr.kind {
            ExprKind::Block(block, None) => {
                let (last, rest) = if let Some(tail) = block.expr {
                    (tail, block.stmts)
                } else if let Some((last, rest)) = block.stmts.split_last()
                    && let StmtKind::Semi(Expr {
                        kind: ExprKind::Ret(Some(value)),
                        ..
                    }) = last.kind
                {
                    (*value, rest)
                } else {
                    return None;
                };
                if !rest.iter().all(|stmt| is_ignorable(tcx, stmt, models)) {
                    return None;
                }
                last
            }
            ExprKind::DropTemps(inner) | ExprKind::Ret(Some(inner)) => inner,
            ExprKind::Closure(closure)
                if matches!(
                    closure.kind,
                    ClosureKind::Coroutine(CoroutineKind::Desugared(
                        CoroutineDesugaring::Async,
                        CoroutineSource::Fn,
                    ))
                ) =>
            {
                tcx.hir_body(closure.body).value
            }
            _ => return is_constant(tcx, typeck, expr, Within::Bare).then_some(expr),
        };
    }
}

fn is_ignorable(tcx: TyCtxt<'_>, stmt: &hir::Stmt<'_>, models: &ActiveModels) -> bool {
    // Everything a printing or logging macro expands to, its own `let`s and items included.
    if errors::logging_macro(tcx, stmt.span, errors::LogFilter::Any, models).is_some() {
        return true;
    }
    match stmt.kind {
        StmtKind::Let(local) => {
            matches!(local.source, LocalSource::AsyncFn)
                || (matches!(local.pat.kind, PatKind::Wild)
                    && local.init.is_some_and(is_local_path))
        }
        StmtKind::Item(_) => true,
        StmtKind::Semi(expr) | StmtKind::Expr(expr) => {
            errors::logging_macro(tcx, expr.span, errors::LogFilter::Any, models).is_some()
                || matches!(expr.kind, ExprKind::Block(block, None)
                    if block.expr.is_none()
                        && block.stmts.iter().all(|stmt| is_ignorable(tcx, stmt, models)))
        }
    }
}

/// `x`, `&x`, `(x, y)`: naming parameters only to mark them used.
fn is_local_path(expr: &Expr<'_>) -> bool {
    match expr.kind {
        ExprKind::Path(QPath::Resolved(None, path)) => matches!(path.res, Res::Local(_)),
        ExprKind::AddrOf(_, _, inner) => is_local_path(inner),
        ExprKind::Tup(parts) => parts.iter().all(is_local_path),
        _ => false,
    }
}

/// Where a constant stands: on its own, inside `Ok(..)`, or inside a struct field / JSON value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Within {
    Bare,
    Ok,
    Field,
}

/// `Ok(())`, `Ok(x)` and bare `x` for `x` one of `Default::default()` (or `T::default()`),
/// `Vec::new()`, `vec![]`, `String::new()`, an empty `HashMap`, `BTreeMap`, `HashSet` or
/// `BTreeSet`, `Some(T::default())`, `None`, `true`, `false`, `0`, `0.0`, `json!({...})`,
/// `json!([...])`, `serde_json::Value::Null`, or a pure constant struct literal; and bare `""`.
fn is_constant<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    within: Within,
) -> bool {
    let in_ok = within == Within::Ok;
    let in_field = within == Within::Field;
    match expr.kind {
        ExprKind::Lit(lit) => match lit.node {
            LitKind::Bool(_) => true,
            LitKind::Int(value, _) => in_field || value.get() == 0,
            LitKind::Float(value, _) => {
                in_field || value.as_str().replace('_', "").parse::<f64>() == Ok(0.0)
            }
            LitKind::Str(text, _) => in_field || (!in_ok && text.is_empty()),
            LitKind::Char(_) | LitKind::Byte(_) | LitKind::ByteStr(..) => in_field,
            _ => false,
        },
        ExprKind::Unary(UnOp::Neg, inner) if in_field => {
            matches!(
                inner.kind,
                ExprKind::Lit(lit) if matches!(lit.node, LitKind::Int(..) | LitKind::Float(..))
            )
        }
        ExprKind::AddrOf(_, _, inner) if in_field => is_constant(tcx, typeck, inner, Within::Field),
        ExprKind::Tup([]) => in_ok || in_field,
        ExprKind::Tup(parts) | ExprKind::Array(parts) if in_field => parts
            .iter()
            .all(|part| is_constant(tcx, typeck, part, Within::Field)),
        ExprKind::Repeat(elem, _) if in_field => is_constant(tcx, typeck, elem, Within::Field),
        ExprKind::Path(ref qpath) => match typeck.qpath_res(qpath, expr.hir_id) {
            Res::Def(DefKind::Ctor(CtorOf::Variant, _), ctor) => {
                tcx.is_lang_item(tcx.parent(ctor), LangItem::OptionNone)
                    || is_json_value(tcx, ctor, "Null")
                    || in_field
            }
            Res::Def(DefKind::Ctor(CtorOf::Struct, CtorKind::Const), _) => in_field,
            _ => false,
        },
        ExprKind::Struct(_, fields, tail) => {
            let tail_ok = match tail {
                StructTailExpr::None | StructTailExpr::DefaultFields(_) => true,
                StructTailExpr::Base(base) => is_constant(tcx, typeck, base, Within::Field),
                StructTailExpr::NoneWithError(_) => false,
            };
            tail_ok
                && fields
                    .iter()
                    .all(|field| is_constant(tcx, typeck, field.expr, Within::Field))
        }
        ExprKind::MethodCall(seg, recv, [], _)
            if in_field && matches!(seg.ident.as_str(), "into" | "to_string" | "to_owned") =>
        {
            is_constant(tcx, typeck, recv, Within::Field)
        }
        ExprKind::Call(callee, args) => is_constant_call(tcx, typeck, expr, callee, args, within),
        ExprKind::Block(block, None) if block.stmts.is_empty() => block
            .expr
            .is_some_and(|inner| is_constant(tcx, typeck, inner, within)),
        ExprKind::DropTemps(inner) => is_constant(tcx, typeck, inner, within),
        _ => false,
    }
}

fn is_constant_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
    callee: &'tcx Expr<'tcx>,
    args: &'tcx [Expr<'tcx>],
    within: Within,
) -> bool {
    let in_ok = within == Within::Ok;
    let in_field = within == Within::Field;
    let ExprKind::Path(ref qpath) = callee.kind else {
        return false;
    };
    if in_field && let Some(elems) = unwrap_vec_elements(tcx, typeck, expr) {
        return elems
            .iter()
            .all(|elem| is_constant(tcx, typeck, elem, Within::Field));
    }
    match args {
        [] => typeck
            .qpath_res(qpath, callee.hir_id)
            .opt_def_id()
            .is_some_and(|did| is_empty_constructor(tcx, did)),
        [inner] => {
            if let Some(ctor) = ctor_of(typeck, qpath, callee.hir_id) {
                let variant = tcx.parent(ctor);
                if tcx.is_lang_item(variant, LangItem::ResultOk) {
                    !in_ok && is_constant(tcx, typeck, inner, Within::Ok)
                } else if tcx.is_lang_item(variant, LangItem::OptionSome) {
                    if in_field {
                        is_constant(tcx, typeck, inner, Within::Field)
                    } else {
                        // `Some(T::default())` or `Some(Struct { .. })` / `Some(json!({..}))`
                        (matches!(inner.kind, ExprKind::Call(_, []) | ExprKind::Struct(..))
                            || is_json_value_call(tcx, typeck, inner))
                            && is_constant(tcx, typeck, inner, within)
                    }
                } else if is_json_value(tcx, ctor, "Object") {
                    is_constant_json_object(tcx, typeck, inner)
                } else if is_json_value(tcx, ctor, "Array") {
                    is_constant_json_array(tcx, typeck, inner)
                } else {
                    in_field
                        && is_json_value(tcx, ctor, "Bool")
                        && matches!(inner.kind, ExprKind::Lit(lit) if matches!(lit.node, LitKind::Bool(_)))
                }
            } else if in_field {
                let res = typeck.qpath_res(qpath, callee.hir_id);
                let is_struct_ctor = matches!(res, Res::Def(DefKind::Ctor(CtorOf::Struct, _), _));
                let is_from = res
                    .opt_def_id()
                    .is_some_and(|did| is_from_constructor(tcx, did));
                (is_struct_ctor || is_from) && is_constant(tcx, typeck, inner, Within::Field)
            } else {
                false
            }
        }
        [elem, count] if in_field => {
            typeck
                .qpath_res(qpath, callee.hir_id)
                .opt_def_id()
                .is_some_and(|did| {
                    tcx.item_name(did).as_str() == "from_elem"
                        && crate::paths::is_std_crate(tcx, did.krate)
                })
                && is_constant(tcx, typeck, elem, Within::Field)
                && is_constant(tcx, typeck, count, Within::Field)
        }
        _ if in_field => {
            matches!(
                typeck.qpath_res(qpath, callee.hir_id),
                Res::Def(DefKind::Ctor(CtorOf::Struct, _), _)
            ) && args
                .iter()
                .all(|arg| is_constant(tcx, typeck, arg, Within::Field))
        }
        _ => false,
    }
}

fn peel_block<'tcx>(mut expr: &'tcx Expr<'tcx>) -> &'tcx Expr<'tcx> {
    loop {
        match expr.kind {
            ExprKind::DropTemps(inner) => expr = inner,
            ExprKind::Block(block, None) if block.stmts.is_empty() => {
                let Some(tail) = block.expr else {
                    return expr;
                };
                expr = tail;
            }
            _ => return expr,
        }
    }
}

fn is_json_value_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let expr = peel_block(expr);
    let ExprKind::Call(callee, [_]) = expr.kind else {
        return false;
    };
    let ExprKind::Path(ref qpath) = callee.kind else {
        return false;
    };
    ctor_of(typeck, qpath, callee.hir_id)
        .is_some_and(|ctor| is_json_value(tcx, ctor, "Object") || is_json_value(tcx, ctor, "Array"))
}

fn is_map_new<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let expr = peel_block(expr);
    let ExprKind::Call(callee, []) = expr.kind else {
        return false;
    };
    let ExprKind::Path(ref qpath) = callee.kind else {
        return false;
    };
    typeck
        .qpath_res(qpath, callee.hir_id)
        .opt_def_id()
        .is_some_and(|did| is_empty_constructor(tcx, did))
}

/// Recognizes both `serde_json::Map::new()` (`json!({})`) and the block expansion of
/// `serde_json::json!({ "k": v, ... })` when every key and value is constant.
fn is_constant_json_object<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    if is_map_new(tcx, typeck, expr) {
        return true;
    }
    let ExprKind::Block(block, None) = expr.kind else {
        return false;
    };
    let Some((first, rest)) = block.stmts.split_first() else {
        return false;
    };
    let StmtKind::Let(init_local) = first.kind else {
        return false;
    };
    let PatKind::Binding(_, object_id, _, None) = init_local.pat.kind else {
        return false;
    };
    if !init_local
        .init
        .is_some_and(|init| is_map_new(tcx, typeck, init))
    {
        return false;
    }
    let Some(tail) = block.expr else {
        return false;
    };
    if !matches!(
        tail.kind,
        ExprKind::Path(QPath::Resolved(None, path)) if path.res == Res::Local(object_id)
    ) {
        return false;
    }
    rest.iter().all(|stmt| {
        let insert = match stmt.kind {
            StmtKind::Let(local) if matches!(local.pat.kind, PatKind::Wild) => local.init,
            StmtKind::Semi(expr) | StmtKind::Expr(expr) => Some(expr),
            _ => None,
        };
        let Some(insert) = insert.map(peel_block) else {
            return false;
        };
        let ExprKind::MethodCall(seg, recv, [key_expr, val_expr], _) = insert.kind else {
            return false;
        };
        seg.ident.as_str() == "insert"
            && matches!(
                recv.kind,
                ExprKind::Path(QPath::Resolved(None, path)) if path.res == Res::Local(object_id)
            )
            && is_constant(tcx, typeck, key_expr, Within::Field)
            && is_constant_json_value(tcx, typeck, val_expr)
    })
}

fn is_constant_json_array<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let expr = peel_block(expr);
    if let ExprKind::Call(callee, []) = expr.kind
        && let ExprKind::Path(ref qpath) = callee.kind
        && typeck
            .qpath_res(qpath, callee.hir_id)
            .opt_def_id()
            .is_some_and(|did| is_empty_constructor(tcx, did))
    {
        return true;
    }
    unwrap_vec_elements(tcx, typeck, expr).is_some_and(|elems| {
        elems
            .iter()
            .all(|elem| is_constant_json_value(tcx, typeck, elem))
    })
}

/// Recognizes a constant `serde_json::Value` produced inside a `json!(...)` macro expansion.
fn is_constant_json_value<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> bool {
    let expr = peel_block(expr);
    // `serde_json::to_value(&<const>).unwrap()` emitted by `json_internal!($other:expr)`
    if let ExprKind::MethodCall(seg, recv, [], _) = expr.kind
        && seg.ident.as_str() == "unwrap"
        && let ExprKind::Call(callee, [arg]) = peel_block(recv).kind
        && let ExprKind::Path(ref qpath) = callee.kind
        && typeck
            .qpath_res(qpath, callee.hir_id)
            .opt_def_id()
            .is_some_and(|did| {
                tcx.crate_name(did.krate).as_str() == "serde_json"
                    && tcx.item_name(did).as_str() == "to_value"
            })
    {
        let inner = match arg.kind {
            ExprKind::AddrOf(_, _, inner) => inner,
            _ => arg,
        };
        return is_constant(tcx, typeck, inner, Within::Field);
    }
    is_constant(tcx, typeck, expr, Within::Field)
}

fn unwrap_vec_elements<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &'tcx TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<&'tcx [Expr<'tcx>]> {
    let expr = peel_block(expr);
    let ExprKind::Call(callee, [boxed]) = expr.kind else {
        return None;
    };
    let ExprKind::Path(ref qpath) = callee.kind else {
        return None;
    };
    let did = typeck.qpath_res(qpath, callee.hir_id).opt_def_id()?;
    let name = tcx.item_name(did);
    if !matches!(
        name.as_str(),
        "into_vec" | "box_assume_init_into_vec_unsafe"
    ) || !crate::paths::is_std_crate(tcx, did.krate)
    {
        return None;
    }
    let inner = match peel_block(boxed).kind {
        // `#[rustc_box] Box::new([..])`, `box_new([..])`, or `write_box_via_move(Box::new_uninit(), [..])`
        ExprKind::Call(_, [arg] | [_, arg]) => peel_block(arg),
        _ => peel_block(boxed),
    };
    match inner.kind {
        ExprKind::Array(elems) => Some(elems),
        _ => None,
    }
}

/// `From::from` (e.g. `String::from("...")`, `PathBuf::from("...")`) and `Cow::Borrowed`.
fn is_from_constructor(tcx: TyCtxt<'_>, did: DefId) -> bool {
    let trait_did = tcx.trait_of_assoc(did).or_else(|| {
        tcx.trait_item_of(did)
            .and_then(|item| tcx.trait_of_assoc(item))
    });
    if trait_did.is_some_and(|trait_did| tcx.is_diagnostic_item(sym::From, trait_did)) {
        return true;
    }
    crate::paths::is_std_crate(tcx, did.krate) && tcx.item_name(did).as_str() == "Borrowed"
}

fn placeholder_string_in_expr<'tcx>(expr: &'tcx Expr<'tcx>) -> Option<String> {
    struct Finder {
        found: Option<String>,
    }
    impl<'tcx> Visitor<'tcx> for Finder {
        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            if self.found.is_some() {
                return;
            }
            if let ExprKind::Lit(lit) = expr.kind
                && let LitKind::Str(sym, _) = lit.node
            {
                let text = sym.as_str();
                if is_placeholder_string(text) {
                    self.found = Some(text.to_owned());
                    return;
                }
            }
            intravisit::walk_expr(self, expr);
        }
    }
    let mut finder = Finder { found: None };
    finder.visit_expr(expr);
    finder.found
}

fn is_placeholder_string(text: &str) -> bool {
    let words = extract_words(text);
    STRING_MARKERS
        .iter()
        .any(|phrase| words.windows(phrase.len()).any(|window| window == *phrase))
}

fn extract_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(is_word_char) {
        let word_len = rest[start..]
            .find(|ch: char| !is_word_char(ch))
            .unwrap_or(rest.len() - start);
        words.push(rest[start..start + word_len].to_lowercase());
        rest = &rest[start + word_len..];
    }
    words
}

fn ctor_of(typeck: &TypeckResults<'_>, qpath: &QPath<'_>, hir_id: hir::HirId) -> Option<DefId> {
    match typeck.qpath_res(qpath, hir_id) {
        Res::Def(DefKind::Ctor(CtorOf::Variant, _), ctor) => Some(ctor),
        _ => None,
    }
}

/// The constructor `ctor` of the `serde_json::Value` variant `variant`.
fn is_json_value(tcx: TyCtxt<'_>, ctor: DefId, variant: &str) -> bool {
    let variant_did = tcx.parent(ctor);
    let enum_did = tcx.parent(variant_did);
    tcx.crate_name(enum_did.krate).as_str() == "serde_json"
        && tcx.item_name(enum_did).as_str() == "Value"
        && tcx.item_name(variant_did).as_str() == variant
}

/// `Default::default` (or an impl of it), and `new` of `Vec`, `String`, `HashMap`,
/// `BTreeMap`, `HashSet`, `BTreeSet` and `serde_json::Map`.
fn is_empty_constructor(tcx: TyCtxt<'_>, did: DefId) -> bool {
    let trait_did = tcx.trait_of_assoc(did).or_else(|| {
        tcx.trait_item_of(did)
            .and_then(|item| tcx.trait_of_assoc(item))
    });
    if trait_did.is_some_and(|trait_did| tcx.is_diagnostic_item(sym::Default, trait_did)) {
        return true;
    }
    if tcx.item_name(did) != sym::new {
        return false;
    }
    let Some(parent) = tcx
        .opt_parent(did)
        .filter(|&p| matches!(tcx.def_kind(p), DefKind::Impl { .. }))
    else {
        return false;
    };
    let self_ty = tcx
        .type_of(parent)
        .instantiate_identity()
        .skip_normalization();
    let ty::Adt(adt, _) = self_ty.kind() else {
        return false;
    };
    let adt = adt.did();
    tcx.get_diagnostic_name(adt).is_some_and(|name| {
        matches!(
            name.as_str(),
            "Vec" | "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet"
        )
    }) || tcx.is_lang_item(adt, LangItem::String)
        || (tcx.crate_name(adt.krate).as_str() == "serde_json"
            && tcx.item_name(adt).as_str() == "Map")
}

/// A no-op or test double by design: the function, its `impl` self type or the trait it
/// implements is named like one (`NoopSink`, `MockStore`, `null_writer`), so "mock" or
/// "stub" in its comments describes the type, not an unfinished body.
fn is_noop_by_name(tcx: TyCtxt<'_>, did: DefId) -> bool {
    if is_noop_name(tcx.item_name(did).as_str()) {
        return true;
    }
    if let Some(parent) = tcx.opt_parent(did)
        && matches!(tcx.def_kind(parent), DefKind::Impl { .. })
    {
        let self_ty = tcx
            .type_of(parent)
            .instantiate_identity()
            .skip_normalization();
        if let ty::Adt(adt, _) = self_ty.peel_refs().kind()
            && is_noop_name(tcx.item_name(adt.did()).as_str())
        {
            return true;
        }
        if let Some(trait_ref) = tcx.impl_opt_trait_ref(parent)
            && is_noop_name(tcx.item_name(trait_ref.skip_binder().def_id).as_str())
        {
            return true;
        }
    }
    false
}

/// `NoopSink`, `NoOpSink`, `null_writer`, `MockStore`: split into lowercase words without
/// allocating a `Vec<String>`.
fn is_noop_name(name: &str) -> bool {
    let mut current = String::new();
    let mut prev_was_no = false;
    let mut previous_lower = false;
    let check_word = |word: &mut String, prev_was_no: &mut bool| -> bool {
        if word.is_empty() {
            return false;
        }
        let hit = NOOP_WORDS.contains(&word.as_str()) || (*prev_was_no && word == "op");
        *prev_was_no = word == "no";
        word.clear();
        hit
    };
    for ch in name.chars() {
        if (ch == '_' || (ch.is_uppercase() && previous_lower))
            && check_word(&mut current, &mut prev_was_no)
        {
            return true;
        }
        previous_lower = ch.is_lowercase() || ch.is_ascii_digit();
        if ch != '_' {
            current.extend(ch.to_lowercase());
        }
    }
    check_word(&mut current, &mut prev_was_no)
}

/// A function that is one variant of several picked by `cfg` (on it, its `impl` or a module
/// above it): a platform variant (`#[cfg(windows)]`, `#[cfg(not(unix))]`,
/// `#[cfg(target_os = "linux")]`) or the fallback for a cfg that is off
/// (`#[cfg(not(feature = "tls"))]`), whose counterpart under the opposite cfg does the work.
/// A plain feature gate (`#[cfg(feature = "tls")]`) does not count: it compiles the one
/// implementation there is.
fn is_platform_variant(tcx: TyCtxt<'_>, owner: LocalDefId) -> bool {
    std::iter::successors(Some(owner), |&local| tcx.opt_local_parent(local)).any(|local| {
        tcx.hir_attrs(tcx.local_def_id_to_hir_id(local))
            .iter()
            .any(|attr| match attr {
                Attribute::Parsed(AttributeKind::CfgTrace(entries)) => entries
                    .iter()
                    .any(|(entry, _)| names_target(entry) || is_fallback(entry)),
                _ => false,
            })
    })
}

/// A `cfg` predicate that mentions a platform (`unix`, `target_os = ".."`, ...).
fn names_target(entry: &CfgEntry) -> bool {
    match entry {
        CfgEntry::All(entries, _) | CfgEntry::Any(entries, _) => entries.iter().any(names_target),
        CfgEntry::Not(inner, _) => names_target(inner),
        CfgEntry::NameValue { name, .. } => TARGET_CFGS.contains(&name.as_str()),
        CfgEntry::Bool(..) | CfgEntry::Version(..) => false,
    }
}

/// A `cfg` predicate with a `not(..)` other than `not(test)`: the code for when something
/// is switched off.
fn is_fallback(entry: &CfgEntry) -> bool {
    match entry {
        CfgEntry::All(entries, _) | CfgEntry::Any(entries, _) => entries.iter().any(is_fallback),
        CfgEntry::Not(inner, _) => {
            !matches!(**inner, CfgEntry::NameValue { name, value: None, .. } if name == sym::test)
        }
        CfgEntry::NameValue { .. } | CfgEntry::Bool(..) | CfgEntry::Version(..) => false,
    }
}

/// Whether a comment line calls the body a placeholder: a marker phrase as whole words
/// (case ignored), "in production" next to "would"/"should"/"will"/"needs", or `TODO` /
/// `FIXME` in capitals or followed by `:`.
fn is_placeholder_comment(line: &str) -> bool {
    let mut words: Vec<String> = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find(is_word_char) {
        let word_len = rest[start..]
            .find(|ch: char| !is_word_char(ch))
            .unwrap_or(rest.len() - start);
        let word = &rest[start..start + word_len];
        rest = &rest[start + word_len..];
        let lower = word.to_lowercase();
        if matches!(word, "TODO" | "FIXME")
            || (matches!(lower.as_str(), "todo" | "fixme") && rest.starts_with(':'))
        {
            return true;
        }
        words.push(lower);
    }
    let has = |phrase: &[&str]| words.windows(phrase.len()).any(|window| window == phrase);
    MARKERS.iter().any(|phrase| has(phrase))
        || (has(&["in", "production"]) && PRODUCTION_MODALS.iter().any(|modal| has(&[modal])))
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// The comments inside `span` and in the comment and attribute lines right above it, one
/// trimmed line each, lexed with `rustc_lexer` so URLs in string literals never count as comments.
fn comments_around(tcx: TyCtxt<'_>, span: Span) -> Vec<String> {
    let source_map = tcx.sess.source_map();
    let span = span.source_callsite();
    let lo = source_map.lookup_char_pos(span.lo());
    let hi = source_map.lookup_char_pos(span.hi());
    if lo.file.src.is_none() {
        return Vec::new();
    }
    let mut first = lo.line.saturating_sub(1);
    let mut in_block = false;
    while let Some(above) = first.checked_sub(1).and_then(|at| lo.file.get_line(at)) {
        let trimmed = above.trim();
        if in_block {
            first -= 1;
            if trimmed.contains("/*") {
                in_block = false;
            }
            continue;
        }
        // The last line of a block comment opened further up; `code; /* note */` opens and
        // closes on its own line and is code, not a comment line.
        if trimmed.ends_with("*/") && !trimmed.contains("/*") {
            in_block = true;
            first -= 1;
        } else if trimmed.starts_with("//")
            || trimmed.starts_with("#[")
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
        {
            first -= 1;
        } else {
            break;
        }
    }
    let mut chunk = String::new();
    for at in first..hi.line {
        if let Some(line) = lo.file.get_line(at) {
            chunk.push_str(&line);
            chunk.push('\n');
        }
    }
    crate::files::split_comments(&chunk)
        .comments
        .lines()
        .map(|line| line.trim().trim_start_matches(['*', '!', '/']).trim())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect()
}

fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}
