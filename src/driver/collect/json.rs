//! Reads of `serde_json::Value` by literal string keys or JSON pointers (`untyped-json`).

use std::collections::{HashMap, HashSet};

use rustc_ast::LitKind;
use rustc_attr_ir::LangItem;
use rustc_hir::def::Res;
use rustc_hir::{
    self as hir, BindingMode, Expr, ExprKind, HirId, MatchSource, Mutability, Pat, PatKind, QPath,
    StmtKind, UnOp,
};
use rustc_middle::ty::{TyCtxt, TypeckResults};
use rustc_span::Span;

use korsai::wire::{CrateFacts, RawJsonAccess};

use crate::access;
use crate::files::one_line;
use crate::hir_util;
use crate::paths;
use crate::types;
use crate::walk::{Collector, Cx};

/// How much of an access expression the finding quotes.
const QUOTED: usize = 60;

/// Maximum recursion depth when peeling chained expressions.
const MAX_CHAIN_DEPTH: usize = 64;

/// Wrapper methods that preserve a `serde_json::Value` lookup chain from their receiver.
const PASSTHROUGH_METHODS: [&str; 21] = [
    "unwrap",
    "expect",
    "as_ref",
    "as_mut",
    "as_deref",
    "as_deref_mut",
    "cloned",
    "copied",
    "deref",
    "deref_mut",
    "borrow",
    "borrow_mut",
    "clone",
    "ok_or",
    "ok_or_else",
    "inspect",
    "filter",
    "as_array",
    "as_array_mut",
    "first",
    "last",
];

enum JsonStep<'tcx> {
    /// A literal string-key lookup (`v["k"]`, `v.get("k")`, `v.get_mut("k")`, `v.pointer("/a/b")`).
    Keys {
        base: &'tcx Expr<'tcx>,
        keys: Vec<String>,
    },
    /// A non-literal `serde_json::Value` step (`v[0]`, `v.get(0)`, `v[key]`) that preserves an
    /// ancestor literal-key chain without adding a literal key of its own.
    Passthrough { base: &'tcx Expr<'tcx> },
}

struct ChainResult {
    keys: Vec<String>,
    /// Intermediate key-access or combinator `HirId`s subsumed by this outer expression.
    subsumed: Vec<HirId>,
}

#[derive(Default)]
pub struct UntypedJson {
    /// Immutable locals and closure parameters bound to a `serde_json::Value` reached via
    /// literal string keys.
    locals: HashMap<HirId, Vec<String>>,
    /// Subexpressions already covered by an enclosing chained access.
    intermediate: HashSet<HirId>,
    found: Vec<RawJsonAccess>,
}

impl UntypedJson {
    fn skipped(cx: &Cx<'_, '_>, span: Span) -> bool {
        cx.scope.is_test() || cx.scope.debug_only() || cx.sites.written_by_another_package(span)
    }

    fn record(&mut self, cx: &mut Cx<'_, '_>, at: Span, keys: Vec<String>) {
        let Some(site) = cx.position(at) else {
            return;
        };
        self.found.push(RawJsonAccess {
            file: site.file,
            line: site.line,
            column: site.column,
            end: site.end,
            module: cx.scope.module(),
            holder: cx.scope.holder(),
            keys,
            code: one_line(cx.tcx, at, QUOTED).unwrap_or_default(),
            cfg_features: cx.scope.cfg_features(),
        });
    }

    fn resolve_chain<'tcx>(
        &self,
        tcx: TyCtxt<'tcx>,
        typeck: &TypeckResults<'tcx>,
        expr: &'tcx Expr<'tcx>,
        extra: Option<(HirId, &[String])>,
        depth: usize,
    ) -> Option<ChainResult> {
        if depth >= MAX_CHAIN_DEPTH || typeck.hir_owner != expr.hir_id.owner {
            return None;
        }
        if let Some(inner) = access::peel_try_or_await(expr) {
            return self.resolve_chain(tcx, typeck, inner, extra, depth + 1);
        }
        match expr.kind {
            ExprKind::AddrOf(_, _, inner)
            | ExprKind::Unary(UnOp::Deref, inner)
            | ExprKind::DropTemps(inner) => {
                return self.resolve_chain(tcx, typeck, inner, extra, depth + 1);
            }
            ExprKind::Block(block, _) if block.stmts.is_empty() => {
                if let Some(tail) = block.expr {
                    return self.resolve_chain(tcx, typeck, tail, extra, depth + 1);
                }
                return None;
            }
            ExprKind::Path(QPath::Resolved(None, path)) => {
                if let Res::Local(binding) = path.res {
                    if let Some((extra_id, extra_keys)) = extra
                        && extra_id == binding
                    {
                        return Some(ChainResult {
                            keys: extra_keys.to_vec(),
                            subsumed: Vec::new(),
                        });
                    }
                    if let Some(keys) = self.locals.get(&binding) {
                        return Some(ChainResult {
                            keys: keys.clone(),
                            subsumed: Vec::new(),
                        });
                    }
                }
                return None;
            }
            _ => {}
        }

        if let Some(step) = json_step(tcx, typeck, expr) {
            return match step {
                JsonStep::Keys { base, keys } => {
                    let mut all_keys = Vec::new();
                    let mut subsumed = Vec::new();
                    if let Some(parent) = self.resolve_chain(tcx, typeck, base, extra, depth + 1) {
                        all_keys.extend(parent.keys);
                        subsumed.extend(parent.subsumed);
                    }
                    all_keys.extend(keys);
                    subsumed.push(expr.hir_id);
                    Some(ChainResult {
                        keys: all_keys,
                        subsumed,
                    })
                }
                JsonStep::Passthrough { base } => {
                    self.resolve_chain(tcx, typeck, base, extra, depth + 1)
                }
            };
        }

        if let ExprKind::MethodCall(segment, receiver, args, _) = expr.kind {
            let name = segment.ident.as_str();
            if PASSTHROUGH_METHODS.contains(&name) {
                return self.resolve_chain(tcx, typeck, receiver, extra, depth + 1);
            }
            if matches!(name, "and_then" | "map")
                && let [arg] = args
                && let Some((param_id, body)) = single_param_closure(tcx, arg)
                && let Some(recv) = self.resolve_chain(tcx, typeck, receiver, extra, depth + 1)
                && let Some(body_res) =
                    self.resolve_chain(tcx, typeck, body, Some((param_id, &recv.keys)), depth + 1)
                && body_res.keys.len() > recv.keys.len()
            {
                let mut subsumed = recv.subsumed;
                subsumed.extend(body_res.subsumed);
                subsumed.push(expr.hir_id);
                return Some(ChainResult {
                    keys: body_res.keys,
                    subsumed,
                });
            }
        }

        None
    }
}

impl<'tcx> Collector<'tcx> for UntypedJson {
    fn stmt(&mut self, cx: &mut Cx<'_, 'tcx>, stmt: &'tcx hir::Stmt<'tcx>) {
        let StmtKind::Let(local) = stmt.kind else {
            return;
        };
        if Self::skipped(cx, stmt.span) {
            return;
        }
        let (Some(init), Some(typeck)) = (local.init, cx.scope.typeck_of(stmt.hir_id)) else {
            return;
        };
        let binding = if local.els.is_some() {
            unwrapped_binding(cx.tcx, typeck, local.pat)
        } else {
            immutable_binding(local.pat)
        };
        let Some(binding) = binding else {
            return;
        };
        if let Some(chain) = self.resolve_chain(cx.tcx, typeck, init, None, 0) {
            self.locals.insert(binding, chain.keys);
        }
    }

    fn expr(&mut self, cx: &mut Cx<'_, 'tcx>, expr: &'tcx Expr<'tcx>) {
        if Self::skipped(cx, expr.span) || self.intermediate.contains(&expr.hir_id) {
            return;
        }
        let Some(typeck) = cx.scope.typeck_of(expr.hir_id) else {
            return;
        };
        match expr.kind {
            ExprKind::Match(scrutinee, arms, MatchSource::Normal) => {
                if let Some(chain) = self.resolve_chain(cx.tcx, typeck, scrutinee, None, 0) {
                    for arm in arms {
                        if let Some(binding) = unwrapped_binding(cx.tcx, typeck, arm.pat) {
                            self.locals.insert(binding, chain.keys.clone());
                        }
                    }
                }
                return;
            }
            ExprKind::Let(let_expr) => {
                if let Some(binding) = unwrapped_binding(cx.tcx, typeck, let_expr.pat)
                    && let Some(chain) = self.resolve_chain(cx.tcx, typeck, let_expr.init, None, 0)
                {
                    self.locals.insert(binding, chain.keys);
                }
                return;
            }
            ExprKind::MethodCall(segment, receiver, [arg], _)
                if matches!(segment.ident.as_str(), "and_then" | "map") =>
            {
                if let Some((param_id, _)) = single_param_closure(cx.tcx, arg)
                    && let Some(recv) = self.resolve_chain(cx.tcx, typeck, receiver, None, 0)
                {
                    self.locals.insert(param_id, recv.keys);
                }
                if let Some(chain) = self.resolve_chain(cx.tcx, typeck, expr, None, 0) {
                    self.intermediate.extend(chain.subsumed);
                    self.record(cx, expr.span, chain.keys);
                }
                return;
            }
            _ => {}
        }

        if let Some(JsonStep::Keys { base, keys }) = json_step(cx.tcx, typeck, expr) {
            let mut all_keys = Vec::new();
            if let Some(parent) = self.resolve_chain(cx.tcx, typeck, base, None, 1) {
                all_keys.extend(parent.keys);
                self.intermediate.extend(parent.subsumed);
            }
            all_keys.extend(keys);
            self.intermediate.insert(expr.hir_id);
            self.record(cx, expr.span, all_keys);
        }
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.json_accesses = self.found;
    }
}

fn json_step<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: &TypeckResults<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<JsonStep<'tcx>> {
    if typeck.hir_owner != expr.hir_id.owner {
        return None;
    }
    match expr.kind {
        ExprKind::Index(base, index, _) => {
            if !types::is_json(tcx, typeck.expr_ty_adjusted(base)) {
                return None;
            }
            // Exclude mutable indexing (`v["k"] = ...` / `&mut v["k"]`) used for JSON construction.
            let is_index_mut = typeck
                .type_dependent_def_id(expr.hir_id)
                .is_some_and(|method| {
                    tcx.trait_of_assoc(method) == tcx.lang_items().index_mut_trait()
                });
            if is_index_mut {
                return None;
            }
            match str_literal(index) {
                Some(key) => Some(JsonStep::Keys {
                    base,
                    keys: vec![key],
                }),
                None => Some(JsonStep::Passthrough { base }),
            }
        }
        ExprKind::MethodCall(segment, receiver, [arg], _) => {
            let method = segment.ident.as_str();
            if !matches!(method, "get" | "get_mut" | "pointer" | "pointer_mut") {
                return None;
            }
            if !types::is_json(tcx, typeck.expr_ty_adjusted(receiver)) {
                return None;
            }
            let def_id = typeck.type_dependent_def_id(expr.hir_id)?;
            if tcx.crate_name(def_id.krate).as_str() != "serde_json" {
                return None;
            }
            value_method_step(method, receiver, arg)
        }
        ExprKind::Call(callee, [receiver, arg]) => {
            let def_id = paths::fn_def(typeck, callee)?;
            if tcx.crate_name(def_id.krate).as_str() != "serde_json"
                || !types::is_json(tcx, typeck.expr_ty_adjusted(receiver))
            {
                return None;
            }
            value_method_step(tcx.item_name(def_id).as_str(), receiver, arg)
        }
        _ => None,
    }
}

fn value_method_step<'tcx>(
    method: &str,
    receiver: &'tcx Expr<'tcx>,
    arg: &'tcx Expr<'tcx>,
) -> Option<JsonStep<'tcx>> {
    match method {
        "get" | "get_mut" => match str_literal(arg) {
            Some(key) => Some(JsonStep::Keys {
                base: receiver,
                keys: vec![key],
            }),
            None => Some(JsonStep::Passthrough { base: receiver }),
        },
        "pointer" | "pointer_mut" => match str_literal(arg) {
            Some(raw) => {
                let keys = pointer_keys(&raw);
                if keys.is_empty() {
                    Some(JsonStep::Passthrough { base: receiver })
                } else {
                    Some(JsonStep::Keys {
                        base: receiver,
                        keys,
                    })
                }
            }
            None => Some(JsonStep::Passthrough { base: receiver }),
        },
        _ => None,
    }
}

fn str_literal(expr: &Expr<'_>) -> Option<String> {
    match expr.kind {
        ExprKind::Lit(lit) => match lit.node {
            LitKind::Str(sym, _) => Some(sym.as_str().to_owned()),
            _ => None,
        },
        ExprKind::AddrOf(_, _, inner) | ExprKind::DropTemps(inner) => str_literal(inner),
        _ => None,
    }
}

/// Extracts non-index string key segments from an RFC 6901 JSON Pointer literal.
/// Ignores pure ASCII-digit array index segments (e.g. `"/items/0/name"` -> `["items", "name"]`).
fn pointer_keys(raw: &str) -> Vec<String> {
    let Some(rest) = raw.strip_prefix('/') else {
        return Vec::new();
    };
    rest.split('/')
        .filter(|seg| !seg.is_empty() && !seg.bytes().all(|b| b.is_ascii_digit()))
        .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn single_param_closure<'tcx>(
    tcx: TyCtxt<'tcx>,
    expr: &'tcx Expr<'tcx>,
) -> Option<(HirId, &'tcx Expr<'tcx>)> {
    let ExprKind::Closure(closure) = expr.kind else {
        return None;
    };
    let body = tcx.hir_body(closure.body);
    let [param] = body.params else {
        return None;
    };
    let binding = immutable_binding(param.pat)?;
    Some((binding, body.value))
}

fn immutable_binding(pat: &Pat<'_>) -> Option<HirId> {
    match pat.kind {
        PatKind::Binding(BindingMode(_, Mutability::Not), binding, _, None) => Some(binding),
        _ => None,
    }
}

/// The local bound by `Some(x)` or `Ok(x)`.
fn unwrapped_binding(tcx: TyCtxt<'_>, typeck: &TypeckResults<'_>, pat: &Pat<'_>) -> Option<HirId> {
    let PatKind::TupleStruct(_, [inner], _) = pat.kind else {
        return None;
    };
    let unwraps = [LangItem::OptionSome, LangItem::ResultOk]
        .into_iter()
        .any(|variant| hir_util::is_variant_pat(tcx, typeck, pat, variant));
    unwraps.then(|| immutable_binding(inner)).flatten()
}
