use std::collections::BTreeSet;
use std::ops::Bound;

use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{CrateNum, DefId};
use rustc_hir::{Expr, ExprKind};
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::{Symbol, sym};

/// Where a library function or type lives, for matching it against paths written the way
/// users import them (`std::fs::read`, `tokio::runtime::Runtime::block_on`,
/// `std::net::ToSocketAddrs::to_socket_addrs`, `tokio::fs::*`, `tokio::net::TcpStream::*`).
struct DefPath {
    krate: Symbol,
    name: Symbol,
    /// The type of an inherent or trait impl the function is a member of, or its trait.
    owner: Option<Symbol>,
    /// Named modules from the crate root down to the item, private ones included.
    modules: Vec<Symbol>,
}

/// Resolves the called `Fn` or `AssocFn` `DefId` of a path callee expression, if any.
pub fn fn_def(typeck: &TypeckResults<'_>, callee: &Expr<'_>) -> Option<DefId> {
    let ExprKind::Path(ref qpath) = callee.kind else {
        return None;
    };
    if typeck.hir_owner != callee.hir_id.owner {
        return None;
    }
    match typeck.qpath_res(qpath, callee.hir_id) {
        Res::Def(DefKind::Fn | DefKind::AssocFn, did) => Some(did),
        _ => None,
    }
}

/// The type of an inherent or trait impl `def_id` belongs to, or its trait.
pub fn owner_name(tcx: TyCtxt<'_>, def_id: DefId) -> Option<Symbol> {
    match tcx.opt_parent(def_id) {
        Some(parent) if matches!(tcx.def_kind(parent), DefKind::Impl { .. }) => {
            let self_ty = tcx
                .type_of(parent)
                .instantiate_identity()
                .skip_normalization();
            match self_ty.kind() {
                ty::Adt(adt, _) => Some(tcx.item_name(adt.did())),
                _ => None,
            }
        }
        Some(parent) if matches!(tcx.def_kind(parent), DefKind::Trait) => {
            Some(tcx.item_name(parent))
        }
        _ => None,
    }
}

/// `Owner::name` of a path that ends in them.
pub fn method_label(path: &str) -> String {
    let mut segments = path.rsplit("::");
    let name = segments.next().unwrap_or(path);
    segments
        .next()
        .map_or_else(|| name.to_owned(), |owner| format!("{owner}::{name}"))
}

/// Canonical `krate::mod1::mod2::Name` path of a type definition, always starting with its
/// defining crate name (never `crate::`).
pub fn canonical_type_path(tcx: TyCtxt<'_>, def_id: DefId) -> String {
    let mut path = tcx.crate_name(def_id.krate).as_str().to_owned();
    for module in item_modules(tcx, def_id) {
        path.push_str("::");
        path.push_str(module.as_str());
    }
    path.push_str("::");
    path.push_str(tcx.item_name(def_id).as_str());
    path
}

fn item_modules(tcx: TyCtxt<'_>, def_id: DefId) -> Vec<Symbol> {
    let mut modules = Vec::new();
    let mut cursor = tcx.opt_parent(def_id);
    while let Some(parent) = cursor {
        if matches!(tcx.def_kind(parent), DefKind::Mod) && !parent.is_crate_root() {
            modules.push(tcx.item_name(parent));
        }
        cursor = tcx.opt_parent(parent);
    }
    modules.reverse();
    modules
}

impl DefPath {
    fn of(tcx: TyCtxt<'_>, def_id: DefId, krate: Symbol, name: Symbol) -> Self {
        Self {
            krate,
            name,
            owner: owner_name(tcx, def_id),
            modules: item_modules(tcx, def_id),
        }
    }

    /// Synthetic path for a method `method_name` invoked on a concrete `Self` ADT `adt_did`
    /// (e.g. `<hmac::Hmac<Sha256> as crypto_common::KeyInit>::new_from_slice` viewed as
    /// `hmac::Hmac::new_from_slice`).
    fn on_self_adt(tcx: TyCtxt<'_>, adt_did: DefId, method_name: Symbol) -> Self {
        Self {
            krate: tcx.crate_name(adt_did.krate),
            name: method_name,
            owner: Some(tcx.item_name(adt_did)),
            modules: item_modules(tcx, adt_did),
        }
    }

    /// `krate::module::Type::name` (or wildcard `krate::module::*` / `krate::Type::*` / `krate::*`):
    /// the crate and the name match, a capitalized segment before the name is the owner, and the
    /// other segments are modules on the way, in order; the definition may sit in further modules,
    /// so an item re-exported from a private submodule still matches the path users import it by.
    fn matches(&self, path: &str) -> bool {
        if path.contains('<') {
            return false;
        }
        if let Some(prefix) = path.strip_suffix("::*") {
            return self.matches_wildcard(prefix);
        }
        let Some((first, middle, last)) = split_ends(path) else {
            return false;
        };
        if first != self.krate.as_str() || last != self.name.as_str() {
            return false;
        }
        let (modules, owner) = split_middle(middle);
        self.owner.as_ref().map(Symbol::as_str) == owner
            && modules.is_none_or(|mods| is_subsequence(mods.split("::"), &self.modules))
    }

    fn matches_wildcard(&self, prefix: &str) -> bool {
        let (first, middle) = match prefix.split_once("::") {
            Some((first, rest)) => (first, Some(rest)),
            None => (prefix, None),
        };
        if first != self.krate.as_str() {
            return false;
        }
        let (modules, owner) = split_middle(middle);
        owner.is_none_or(|o| self.owner.as_ref().map(Symbol::as_str) == Some(o))
            && modules.is_none_or(|mods| is_subsequence(mods.split("::"), &self.modules))
    }
}

fn split_middle(middle: Option<&str>) -> (Option<&str>, Option<&str>) {
    match middle {
        None => (None, None),
        Some(mid) => match mid.rsplit_once("::") {
            Some((mods, tail)) if tail.starts_with(char::is_uppercase) => (Some(mods), Some(tail)),
            None if mid.starts_with(char::is_uppercase) => (None, Some(mid)),
            _ => (Some(mid), None),
        },
    }
}

/// Splits `krate::...::name` into `(krate, optional middle, name)` without allocating.
fn split_ends(path: &str) -> Option<(&str, Option<&str>, &str)> {
    let (first, rest) = path.split_once("::")?;
    let (middle, last) = match rest.rsplit_once("::") {
        Some((mid, last)) => (Some(mid), last),
        None => (None, rest),
    };
    Some((first, middle, last))
}

/// Calls `f` with the ascending slice of patterns in `patterns` that start with `"{krate}::"`,
/// found in O(log n) via `BTreeSet::range` without heap allocation for typical crate names.
fn with_krate_patterns<'a>(
    patterns: &'a BTreeSet<String>,
    krate: &str,
    f: impl FnOnce(std::collections::btree_set::Range<'a, String>) -> Option<&'a str>,
) -> Option<&'a str> {
    // In ASCII, `':'` is 58 and `';'` is 59, so `["{krate}::", "{krate}:;")` is the exact
    // set of strings with prefix `"{krate}::"`.
    const STACK_CAP: usize = 64;
    let len = krate.len();
    if len + 2 <= STACK_CAP {
        let mut lo = [0u8; STACK_CAP];
        let mut hi = [0u8; STACK_CAP];
        lo[..len].copy_from_slice(krate.as_bytes());
        lo[len] = b':';
        lo[len + 1] = b':';
        hi[..len].copy_from_slice(krate.as_bytes());
        hi[len] = b':';
        hi[len + 1] = b';';
        if let (Ok(lo_str), Ok(hi_str)) = (
            std::str::from_utf8(&lo[..len + 2]),
            std::str::from_utf8(&hi[..len + 2]),
        ) {
            return f(patterns.range::<str, _>((Bound::Included(lo_str), Bound::Excluded(hi_str))));
        }
    }
    let lo = format!("{krate}::");
    let hi = format!("{krate}:;");
    f(patterns.range::<str, _>((Bound::Included(lo.as_str()), Bound::Excluded(hi.as_str()))))
}

/// The first entry of `table` whose path names `def_id`.
pub fn lookup<'t, T>(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    table: &'t [T],
    path: impl Fn(&T) -> &str,
) -> Option<&'t T> {
    let krate = tcx.crate_name(def_id.krate);
    let name = tcx.item_name(def_id);
    let (krate_str, name_str) = (krate.as_str(), name.as_str());
    let mut def_path = None;
    for entry in table {
        let candidate = path(entry);
        if quick_may_match(candidate, krate_str, name_str) {
            let dp = def_path.get_or_insert_with(|| DefPath::of(tcx, def_id, krate, name));
            if dp.matches(candidate) {
                return Some(entry);
            }
        }
    }
    None
}

/// Whether `def_id` matches any path in `table`.
pub(crate) fn matches(tcx: TyCtxt<'_>, def_id: DefId, table: &[&str]) -> bool {
    lookup(tcx, def_id, table, |path| path).is_some()
}

/// Whether `krate` is one of the standard library crates (`core`, `std`, or `alloc`).
pub(crate) fn is_std_crate(tcx: TyCtxt<'_>, krate: CrateNum) -> bool {
    matches!(tcx.crate_name(krate), sym::core | sym::std | sym::alloc)
}

/// Matches a `DefId` (function, method, ADT, or trait) against a model pattern set,
/// supporting exact paths and `::*` module/type wildcards.
pub fn lookup_set<'a>(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    patterns: &'a BTreeSet<String>,
) -> Option<&'a str> {
    if patterns.is_empty() {
        return None;
    }
    let krate = tcx.crate_name(def_id.krate);
    let name = tcx.item_name(def_id);
    let (krate_str, name_str) = (krate.as_str(), name.as_str());
    with_krate_patterns(patterns, krate_str, |range| {
        let mut def_path = None;
        for pat in range {
            if quick_may_match(pat, krate_str, name_str) {
                let dp = def_path.get_or_insert_with(|| DefPath::of(tcx, def_id, krate, name));
                if dp.matches(pat) {
                    return Some(pat.as_str());
                }
            }
        }
        None
    })
}

/// Matches a resolved call expression against a model pattern set, handling:
/// 1. Exact free functions, inherent methods, and trait methods named by their trait (`anyhow::Context::context`),
/// 2. Module/type wildcards (`tokio::fs::*`, `tokio::net::TcpStream::*`),
/// 3. Trait methods invoked on a concrete `Self` ADT (`hmac::Hmac::new_from_slice` matching
///    `<hmac::Hmac<Sha256> as crypto_common::KeyInit>::new_from_slice`, while rejecting generic `Self`
///    and other concrete `Self` types like `aes_gcm::Aes256Gcm`),
/// 4. Parameterized concrete `Self` ADTs (`digest::CoreWrapper<hmac::HmacCore>::new_from_slice`).
pub fn lookup_call<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    def_id: DefId,
    call: &Expr<'_>,
    patterns: &'a BTreeSet<String>,
) -> Option<&'a str> {
    if patterns.is_empty() {
        return None;
    }
    if let Some(hit) = lookup_set(tcx, def_id, patterns) {
        return Some(hit);
    }
    let self_ty = concrete_self_ty(tcx, typeck, def_id, call)?;
    lookup_self_ty_method(tcx, def_id, self_ty, patterns)
}

/// Matches a method `def_id` called with concrete `self_ty` against `patterns`.
fn lookup_self_ty_method<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: DefId,
    self_ty: Ty<'tcx>,
    patterns: &'a BTreeSet<String>,
) -> Option<&'a str> {
    let ty::Adt(self_adt, self_args) = self_ty.peel_refs().kind() else {
        return None;
    };
    let method_name = tcx.item_name(def_id);
    let self_krate = tcx.crate_name(self_adt.did().krate);
    let (krate_str, method_str) = (self_krate.as_str(), method_name.as_str());

    with_krate_patterns(patterns, krate_str, |range| {
        let mut synthetic = None;
        for pat in range {
            if !pat.contains('<') {
                if quick_may_match(pat, krate_str, method_str) {
                    let dp = synthetic.get_or_insert_with(|| {
                        DefPath::on_self_adt(tcx, self_adt.did(), method_name)
                    });
                    if dp.matches(pat) {
                        return Some(pat.as_str());
                    }
                }
                continue;
            }
            if matches_parameterized_self(tcx, self_adt.did(), self_args, method_str, pat) {
                return Some(pat.as_str());
            }
        }
        None
    })
}

/// Formats a matched call for diagnostics: exact patterns keep their clean user-facing path;
/// wildcard patterns (`prefix::*`) expand with the resolved owner and item name.
pub fn display_matched_call(tcx: TyCtxt<'_>, def_id: DefId, matched_pattern: &str) -> String {
    let Some(prefix) = matched_pattern.strip_suffix("::*") else {
        return matched_pattern.to_owned();
    };
    let name = tcx.item_name(def_id);
    let last_seg = prefix.rsplit("::").next().unwrap_or(prefix);
    if last_seg.starts_with(char::is_uppercase) {
        format!("{prefix}::{name}")
    } else {
        match owner_name(tcx, def_id) {
            Some(ty) => format!("{prefix}::{ty}::{name}"),
            None => format!("{prefix}::{name}"),
        }
    }
}

/// Extracts the concrete `Self` type for a trait method call (or inherent method call) at `call`.
fn concrete_self_ty<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    def_id: DefId,
    call: &Expr<'_>,
) -> Option<Ty<'tcx>> {
    let typeck = typeck?;
    if tcx.trait_of_assoc(def_id).is_some() {
        let args_hir = match call.kind {
            ExprKind::Call(callee, _) => callee.hir_id,
            ExprKind::MethodCall(..) => call.hir_id,
            _ => return None,
        };
        if let Some(args) = typeck.node_args_opt(args_hir)
            && let Some(self_ty) = args.first().and_then(ty::GenericArg::as_type)
        {
            return Some(self_ty);
        }
        if let ExprKind::Call(callee, _) = call.kind
            && typeck.hir_owner == callee.hir_id.owner
            && let ty::FnDef(_, args) = typeck.expr_ty(callee).kind()
            && let Some(self_ty) = args.skip_binder().first().and_then(ty::GenericArg::as_type)
        {
            return Some(self_ty);
        }
    }
    match call.kind {
        ExprKind::MethodCall(_, receiver, _, _) if typeck.hir_owner == receiver.hir_id.owner => {
            Some(typeck.expr_ty_adjusted(receiver))
        }
        _ => None,
    }
}

/// Matches `OuterType<InnerType>::method` (e.g. `digest::CoreWrapper<hmac::HmacCore>::new_from_slice`).
fn matches_parameterized_self<'tcx>(
    tcx: TyCtxt<'tcx>,
    self_adt: DefId,
    self_args: ty::GenericArgs<'tcx>,
    method_name: &str,
    pattern: &str,
) -> bool {
    let Some((lhs, pat_method)) = pattern.rsplit_once("::") else {
        return false;
    };
    if pat_method != "*" && pat_method != method_name {
        return false;
    }
    let Some((outer_pat, rest)) = lhs.split_once('<') else {
        return false;
    };
    let Some(inner_pat) = rest.strip_suffix('>') else {
        return false;
    };
    if !matches(tcx, self_adt, &[outer_pat.trim()]) {
        return false;
    }
    let Some(first_ty) = self_args.types().next() else {
        return false;
    };
    let ty::Adt(inner_adt, _) = first_ty.peel_refs().kind() else {
        return false;
    };
    matches(tcx, inner_adt.did(), &[inner_pat.trim()])
}

fn quick_may_match(pattern: &str, krate: &str, name: &str) -> bool {
    let Some(rest) = pattern
        .strip_prefix(krate)
        .and_then(|rest| rest.strip_prefix("::"))
    else {
        return false;
    };
    rest == "*"
        || rest.ends_with("::*")
        || rest == name
        || rest
            .strip_suffix(name)
            .is_some_and(|before| before.ends_with("::"))
}

fn is_subsequence<'a>(mut wanted: impl Iterator<Item = &'a str>, path: &[Symbol]) -> bool {
    let mut iter = path.iter();
    wanted.all(|segment| iter.any(|part| part.as_str() == segment))
}
