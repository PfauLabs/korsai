use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use rustc_ast::LitKind;
use rustc_ast::attr::data_structures::CfgEntry;
use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LOCAL_CRATE, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{self as hir, BodyId, ConstItemRhs, Expr, ExprKind, ItemKind};
use rustc_middle::ty::{self, TyCtxt};
use rustc_span::{ExpnKind, MacroKind, Symbol, sym};

use korsai::models::schema::ActiveModels;
use korsai::wire::{CanonicalKey, LineCount, RawModule, Role, TargetInfo, WirePoint};

use crate::files::{FilePathCache, span_line_count};
use crate::hir_util;
use crate::keys::KeyBuilder;
use crate::{panics, paths};

/// Combined `#[cfg(debug_assertions)]` check and required `#[cfg(feature = "...")]` extraction
/// from a single `tcx.hir_attrs(hir_id)` lookup.
pub fn hir_cfg_gate(tcx: TyCtxt<'_>, hir_id: hir::HirId) -> (bool, Vec<String>) {
    let attrs = tcx.hir_attrs(hir_id);
    if attrs.is_empty() {
        return (false, Vec::new());
    }
    let mut debug_only = false;
    let mut features: BTreeSet<String> = BTreeSet::new();
    for attr in attrs {
        if let Attribute::Parsed(AttributeKind::CfgTrace(entries)) = attr {
            for (entry, _) in entries {
                if !debug_only && panics::needs_debug(entry) {
                    debug_only = true;
                }
                features.extend(required_features(entry).unwrap_or_default());
            }
        }
    }
    (debug_only, features.into_iter().collect())
}

/// Whether `local_did` or any enclosing module carries a target or feature `#[cfg(...)]` gate.
pub fn has_cfg_gate(tcx: TyCtxt<'_>, local_did: LocalDefId) -> bool {
    is_under_cfg(tcx, local_did, names_target_or_feature)
}

/// Whether `local_did`, or an `impl` or module above it, has a `#[cfg(...)]` that `test` holds
/// for.
pub fn is_under_cfg(
    tcx: TyCtxt<'_>,
    local_did: LocalDefId,
    test: impl Fn(&CfgEntry) -> bool,
) -> bool {
    std::iter::successors(Some(local_did), |&local| tcx.opt_local_parent(local)).any(|local| {
        tcx.hir_attrs(tcx.local_def_id_to_hir_id(local))
            .iter()
            .any(|attr| match attr {
                Attribute::Parsed(AttributeKind::CfgTrace(entries)) => {
                    entries.iter().any(|(entry, _)| test(entry))
                }
                _ => false,
            })
    })
}

fn names_target_or_feature(entry: &CfgEntry) -> bool {
    const GATES: [&str; 12] = [
        "unix",
        "windows",
        "target_os",
        "target_arch",
        "target_family",
        "target_env",
        "target_abi",
        "target_endian",
        "target_pointer_width",
        "target_vendor",
        "target_feature",
        "feature",
    ];
    match entry {
        CfgEntry::All(entries, _) | CfgEntry::Any(entries, _) => {
            entries.iter().any(names_target_or_feature)
        }
        CfgEntry::Not(inner, _) => names_target_or_feature(inner),
        CfgEntry::NameValue { name, .. } => GATES.contains(&name.as_str()),
        CfgEntry::Bool(..) | CfgEntry::Version(..) => false,
    }
}

/// The features that make `entry` true in a build without `cfg(test)`; `None` when nothing does.
fn required_features(entry: &CfgEntry) -> Option<BTreeSet<String>> {
    match entry {
        CfgEntry::NameValue {
            name,
            value: Some(value),
            ..
        } if *name == sym::feature => Some(BTreeSet::from([value.as_str().to_owned()])),
        CfgEntry::NameValue {
            name, value: None, ..
        } if *name == sym::test => None,
        CfgEntry::Bool(false, _) => None,
        CfgEntry::All(entries, _) => entries.iter().try_fold(BTreeSet::new(), |mut all, entry| {
            all.extend(required_features(entry)?);
            Some(all)
        }),
        CfgEntry::Any(entries, _) => entries
            .iter()
            .filter_map(required_features)
            .reduce(|common, next| common.intersection(&next).cloned().collect()),
        CfgEntry::NameValue { .. }
        | CfgEntry::Not(..)
        | CfgEntry::Bool(true, _)
        | CfgEntry::Version(..) => Some(BTreeSet::new()),
    }
}

/// What the walk needs to know about the whole crate before it visits the first item: which
/// items the test harness generated, which functions are tests, which traits are supertraits,
/// which types are CLI argument structs, and the crate's modules and their files.
///
/// The sets of definitions are only looked up, never iterated, so their order cannot reach
/// the facts.
pub struct CrateScan {
    /// `#[rustc_test_marker]` constants and the harness `main`: not the user's code.
    pub synthetic: HashSet<LocalDefId>,
    /// The `#[test]` functions the markers point to.
    pub test_fns: HashSet<LocalDefId>,
    /// The `#[test]` functions marked `#[ignore]`.
    pub ignored_test_fns: HashSet<LocalDefId>,
    pub supertraits: BTreeSet<CanonicalKey>,
    /// Types with a derived `clap`/`structopt` parser: their fields are read by the macro.
    pub cli_dto_types: HashSet<DefId>,
    /// Export names `wasm-bindgen` generated, which name the exported Rust functions.
    pub wasm_exports: Vec<String>,
    /// What uniffi exports, by the rest of the name of its `UNIFFI_META_<CRATE>_` metadata
    /// symbol: `FUNC_<FN>`, `METHOD_<TYPE>_<FN>`, `RECORD_<TYPE>` and so on, in upper case.
    pub uniffi_exports: HashSet<String>,
    /// The crate root, then each top-level module in item order.
    pub modules: Vec<RawModule>,
    /// Workspace-relative files of those modules.
    pub module_files: BTreeSet<String>,
}

impl CrateScan {
    pub fn new<'tcx>(
        tcx: TyCtxt<'tcx>,
        keys: &KeyBuilder<'_, 'tcx>,
        models: &ActiveModels,
        paths: &FilePathCache,
        target: &TargetInfo,
        src_path: &Path,
    ) -> Self {
        let test_only = target.role != Role::Normal;
        let root_file = paths.relative(src_path);
        let root = tcx.hir_root_module().spans.inner_span;
        let root = tcx.sess.source_map().lookup_source_file(root.lo());
        let (root_lines, root_generated) = paths.stats_of(&root, src_path);
        let mut scan = Self {
            synthetic: HashSet::new(),
            test_fns: HashSet::new(),
            ignored_test_fns: HashSet::new(),
            supertraits: BTreeSet::new(),
            cli_dto_types: HashSet::new(),
            wasm_exports: wasm_bindgen_exports(tcx),
            uniffi_exports: uniffi_exports(tcx),
            modules: vec![RawModule {
                path: keys.root_path(),
                file: root_file.clone(),
                lines: root_lines,
                generated: root_generated,
                inline_in_file: None,
                test_only,
                declared: None,
            }],
            module_files: root_file.into_iter().collect(),
        };
        // Free functions by module and name, and the test markers naming them.
        let mut fns: HashMap<(DefId, Symbol), LocalDefId> = HashMap::new();
        let mut fn_spans: HashMap<LocalDefId, (rustc_span::Span, rustc_span::Span)> =
            HashMap::new();
        let mut markers: Vec<(DefId, Symbol, bool)> = Vec::new();
        for item_id in tcx.hir_crate_items(()).free_items() {
            let item = tcx.hir_item(item_id);
            let local_did = item.owner_id.def_id;
            if let ItemKind::Fn { ident, .. } = item.kind {
                fns.insert((tcx.parent(local_did.to_def_id()), ident.name), local_did);
                fn_spans.insert(local_did, (item.span, ident.span));
                if has_attr_macro(
                    tcx,
                    item.hir_id(),
                    &[item.span],
                    &models.time_in_test.test_macros,
                ) || has_attr_macro(
                    tcx,
                    item.hir_id(),
                    &[item.span],
                    &models.time_in_test.paused_test_macros,
                ) {
                    scan.test_fns.insert(local_did);
                }
            }
            let attrs = tcx.hir_attrs(item.hir_id());
            if attrs
                .iter()
                .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::RustcTestMarker(_))))
            {
                scan.synthetic.insert(local_did);
                match item.kind {
                    ItemKind::Const(ident, _, _, ConstItemRhs::Body(body_id))
                    | ItemKind::Static(_, ident, _, body_id) => {
                        let ignored = marker_is_ignored(tcx, body_id);
                        markers.push((tcx.parent(local_did.to_def_id()), ident.name, ignored));
                    }
                    ItemKind::Const(ident, ..) => {
                        markers.push((tcx.parent(local_did.to_def_id()), ident.name, false));
                    }
                    _ => {}
                }
                continue;
            }
            if item.span.from_expansion()
                && attrs
                    .iter()
                    .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::RustcMain)))
            {
                scan.synthetic.insert(local_did);
                continue;
            }
            scan.item(tcx, keys, models, paths, item, test_only);
        }
        for (parent, name, ignored) in markers {
            if let Some(&def_id) = fns.get(&(parent, name)) {
                scan.test_fns.insert(def_id);
                if ignored {
                    scan.ignored_test_fns.insert(def_id);
                }
            }
        }
        // Custom `#[test]` proc-macros may consume `#[ignore]` before emitting `#[rustc_test_marker]`.
        for &def_id in &scan.test_fns {
            if !scan.ignored_test_fns.contains(&def_id)
                && fn_spans
                    .get(&def_id)
                    .is_some_and(|&(item_span, ident_span)| {
                        source_has_ignore_attr(tcx, item_span)
                            || source_has_ignore_attr(tcx, ident_span)
                    })
            {
                scan.ignored_test_fns.insert(def_id);
            }
        }
        scan
    }

    fn item<'tcx>(
        &mut self,
        tcx: TyCtxt<'tcx>,
        keys: &KeyBuilder<'_, 'tcx>,
        models: &ActiveModels,
        paths: &FilePathCache,
        item: &hir::Item<'tcx>,
        test_only: bool,
    ) {
        let local_did = item.owner_id.def_id;
        match &item.kind {
            ItemKind::Trait { bounds, .. } => {
                for bound in *bounds {
                    if let hir::GenericBound::Trait(poly) = bound
                        && let Res::Def(DefKind::Trait, did) = poly.trait_ref.path.res
                        && let Some(key) = keys.key_for_def(did)
                    {
                        self.supertraits.insert(key);
                    }
                }
            }
            ItemKind::Impl(imp) if imp.of_trait.is_some() => {
                if let Some(adt) = cli_parser_type(tcx, local_did, models) {
                    self.cli_dto_types.insert(adt);
                }
            }
            ItemKind::Mod(_, module)
                if !is_external_bang_macro_item(tcx, keys, item)
                    && keys.is_top_level_def(local_did.to_def_id()) =>
            {
                self.module(tcx, keys, paths, item, module, test_only);
            }
            _ => {}
        }
    }

    fn module(
        &mut self,
        tcx: TyCtxt<'_>,
        keys: &KeyBuilder<'_, '_>,
        paths: &FilePathCache,
        item: &hir::Item<'_>,
        module: &hir::Mod<'_>,
        test_only: bool,
    ) {
        let source_map = tcx.sess.source_map();
        let (decl_file, decl_rel) = paths.span_file_paths(source_map, item.span);
        let (inner_file, inner_rel) = paths.span_file_paths(source_map, module.spans.inner_span);
        // A module in a file of its own (`mod util;`); an inline one shares its parent's file.
        let own_file = inner_file
            .as_ref()
            .filter(|inner| decl_file.as_ref() != Some(*inner));
        let (declared_in, line, column) = paths.span_location(tcx, item.span);
        let declared = declared_in.map(|file| (file, WirePoint { line, column }));
        let raw = if let Some(abs) = own_file {
            let file = source_map.lookup_source_file(module.spans.inner_span.lo());
            let (lines, generated) = paths.stats_of(&file, abs);
            self.module_files.extend(inner_rel.clone());
            RawModule {
                path: keys.module_path(item.owner_id.to_def_id()),
                file: inner_rel,
                lines,
                generated,
                inline_in_file: None,
                test_only,
                declared,
            }
        } else {
            let inline_in_file = decl_rel.map(|rel| (rel, span_line_count(source_map, item.span)));
            RawModule {
                path: keys.module_path(item.owner_id.to_def_id()),
                file: None,
                lines: LineCount::default(),
                generated: false,
                inline_in_file,
                test_only,
                declared,
            }
        };
        self.modules.push(raw);
    }
}

/// The type an `impl clap::Parser`/`Args`/`Subcommand` (or other modeled CLI trait) is for.
fn cli_parser_type(tcx: TyCtxt<'_>, impl_did: LocalDefId, models: &ActiveModels) -> Option<DefId> {
    let trait_did = tcx
        .impl_opt_trait_ref(impl_did.to_def_id())?
        .instantiate_identity()
        .skip_normalization()
        .def_id;
    paths::lookup_set(tcx, trait_did, &models.config.cli_traits)?;
    let self_ty = tcx
        .type_of(impl_did.to_def_id())
        .instantiate_identity()
        .skip_normalization()
        .peel_refs();
    match self_ty.kind() {
        ty::Adt(adt, _) => Some(adt.did()),
        _ => None,
    }
}

/// Whether `local_did` carries (or was expanded from) an attribute macro listed in
/// `models.time_in_test.paused_test_macros` (for example `#[madsim::test]`).
pub fn has_paused_test_macro(
    tcx: TyCtxt<'_>,
    local_did: LocalDefId,
    body_span: rustc_span::Span,
    models: &ActiveModels,
) -> bool {
    let hir_id = tcx.local_def_id_to_hir_id(local_did);
    has_attr_macro(
        tcx,
        hir_id,
        &[tcx.def_span(local_did), body_span],
        &models.time_in_test.paused_test_macros,
    )
}

/// Whether `hir_id` carries (or any span in `spans` was expanded from) an attribute macro listed
/// in `macros`.
fn has_attr_macro(
    tcx: TyCtxt<'_>,
    hir_id: hir::HirId,
    spans: &[rustc_span::Span],
    macros: &BTreeSet<String>,
) -> bool {
    if macros.is_empty() {
        return false;
    }
    let matches_macro = |krate: Option<&str>, name: &str| {
        let short_name = name.rsplit("::").next().unwrap_or(name);
        macros.iter().any(|pat| {
            if pat == name {
                return true;
            }
            if let Some((pat_krate, pat_name)) = pat.rsplit_once("::") {
                let first = pat_krate.split("::").next().unwrap_or(pat_krate);
                pat_name == short_name && krate.is_some_and(|k| k == first)
            } else {
                pat == short_name
            }
        })
    };
    if tcx.hir_attrs(hir_id).iter().any(|attr| match attr {
        Attribute::Tool { item, .. } => {
            let segs: Vec<&str> = item.path.segments.iter().map(Symbol::as_str).collect();
            let path = segs.join("::");
            macros.contains(&path) || segs.last().is_some_and(|last| macros.contains(*last))
        }
        _ => false,
    }) {
        return true;
    }
    for &start in spans {
        for expn in hir_util::expn_chain(start, 8) {
            if let ExpnKind::Macro(MacroKind::Attr, name) = expn.kind {
                let krate = expn.macro_def_id.map(|did| tcx.crate_name(did.krate));
                if matches_macro(krate.as_ref().map(Symbol::as_str), name.as_str()) {
                    return true;
                }
            }
        }
    }
    false
}

fn uniffi_exports(tcx: TyCtxt<'_>) -> HashSet<String> {
    if !tcx
        .crates(())
        .iter()
        .any(|&krate| tcx.crate_name(krate).as_str() == "uniffi")
    {
        return HashSet::new();
    }
    let prefix = format!(
        "UNIFFI_META_{}_",
        tcx.crate_name(LOCAL_CRATE).as_str().to_uppercase()
    );
    tcx.hir_crate_items(())
        .owners()
        .filter(|&owner| {
            tcx.hir_attrs(tcx.local_def_id_to_hir_id(owner))
                .iter()
                .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::NoMangle(_))))
        })
        .filter_map(|owner| {
            let name = tcx.item_name(owner.to_def_id());
            name.as_str().strip_prefix(&prefix).map(str::to_owned)
        })
        .collect()
}

impl CrateScan {
    /// Whether uniffi exports `name` as one of `kinds` of its metadata (`FUNC`, `METHOD`,
    /// `RECORD`, ..). A method's `name` is `<type>_<method>`.
    pub fn is_uniffi_export(&self, kinds: &[&str], name: &str) -> bool {
        if self.uniffi_exports.is_empty() {
            return false;
        }
        let name = name.to_uppercase();
        kinds
            .iter()
            .any(|kind| self.uniffi_exports.contains(&format!("{kind}_{name}")))
    }
}

fn wasm_bindgen_exports(tcx: TyCtxt<'_>) -> Vec<String> {
    if !tcx
        .crates(())
        .iter()
        .any(|&krate| tcx.crate_name(krate).as_str() == "wasm_bindgen")
    {
        return Vec::new();
    }
    let mut exports = Vec::new();
    for owner in tcx.hir_crate_items(()).owners() {
        for attr in tcx.hir_attrs(tcx.local_def_id_to_hir_id(owner)) {
            if let Attribute::Parsed(AttributeKind::ExportName { name, .. }) = attr {
                let name = name.as_str();
                if name.starts_with("__wbg_") || name.starts_with("__wasm_bindgen") {
                    exports.push(name.to_ascii_lowercase());
                }
            }
        }
    }
    exports
}

/// Code a derive wrote, or an item macro of another package: the walk records only which
/// workspace items it uses (they stay alive), no facts of its own. A function whose body such
/// a macro moved is still the workspace's.
pub fn is_generated(tcx: TyCtxt<'_>, keys: &KeyBuilder<'_, '_>, item: &hir::Item<'_>) -> bool {
    is_derived_impl(tcx, item)
        || is_external_bang_macro_item(tcx, keys, item)
            && keys.moved.body_of(item.owner_id.def_id).is_none()
}

/// Whether `span` expands from `std::thread_local!` (and only `std` / workspace macros).
fn is_std_thread_local(tcx: TyCtxt<'_>, keys: &KeyBuilder<'_, '_>, span: rustc_span::Span) -> bool {
    let mut saw_thread_local = false;
    for expn in hir_util::expn_chain(span, 8) {
        let Some(did) = expn.macro_def_id else {
            return false;
        };
        let is_std = paths::is_std_crate(tcx, did.krate);
        if !is_std && !keys.is_workspace_def(did) {
            return false;
        }
        if is_std
            && matches!(
                expn.kind,
                ExpnKind::Macro(MacroKind::Bang, name) if name.as_str() == "thread_local"
            )
        {
            saw_thread_local = true;
        }
    }
    saw_thread_local
}

fn is_external_bang_macro_item(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    item: &hir::Item<'_>,
) -> bool {
    if !item.span.from_expansion() || is_std_thread_local(tcx, keys, item.span) {
        return false;
    }
    let expn = item.span.ctxt().outer_expn_data();
    matches!(expn.kind, ExpnKind::Macro(MacroKind::Bang, name) if name.as_str() != "include")
        && expn
            .macro_def_id
            .is_some_and(|did| !keys.is_workspace_def(did))
}

fn is_derived_impl(tcx: TyCtxt<'_>, item: &hir::Item<'_>) -> bool {
    if item.span.from_expansion()
        && matches!(
            item.span.ctxt().outer_expn_data().kind,
            ExpnKind::Macro(MacroKind::Derive, _)
        )
    {
        return true;
    }
    matches!(item.kind, ItemKind::Impl(_))
        && tcx
            .hir_attrs(item.hir_id())
            .iter()
            .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::AutomaticallyDerived)))
}

/// A `#[test]` function, as the harness marks it or as a test attribute macro leaves it.
pub fn is_test_fn(tcx: TyCtxt<'_>, scan: &CrateScan, local_did: LocalDefId) -> bool {
    scan.test_fns.contains(&local_did)
        || tcx
            .hir_attrs(tcx.local_def_id_to_hir_id(local_did))
            .iter()
            .any(|attr| match attr {
                Attribute::Parsed(AttributeKind::RustcTestMarker(_)) => true,
                Attribute::Tool { item, .. } => item
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.as_str() == "test"),
                _ => false,
            })
}

/// Whether a `#[rustc_test_marker]` item sets `TestDesc { ignore: true, .. }`.
fn marker_is_ignored(tcx: TyCtxt<'_>, body_id: BodyId) -> bool {
    struct IgnoreField {
        found: bool,
    }
    impl<'tcx> Visitor<'tcx> for IgnoreField {
        fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
            if self.found {
                return;
            }
            if let ExprKind::Struct(_, fields, _) = expr.kind
                && fields.iter().any(|field| {
                    field.ident.as_str() == "ignore"
                        && matches!(
                            field.expr.kind,
                            ExprKind::Lit(lit) if matches!(lit.node, LitKind::Bool(true))
                        )
                })
            {
                self.found = true;
                return;
            }
            intravisit::walk_expr(self, expr);
        }
    }
    let mut finder = IgnoreField { found: false };
    finder.visit_expr(tcx.hir_body(body_id).value);
    finder.found
}

/// Whether the source lines directly adjacent to a test `fn` carry `#[ignore]` or
/// `#[ignore = "..."]` (catching cases where a custom `#[test]` proc-macro consumes it).
fn source_has_ignore_attr(tcx: TyCtxt<'_>, span: rustc_span::Span) -> bool {
    let span = span.source_callsite();
    if span.is_dummy() {
        return false;
    }
    let lo = tcx.sess.source_map().lookup_char_pos(span.lo());
    if lo.file.src.is_none() {
        return false;
    }
    let start_line = lo.line.saturating_sub(1);
    let Some(line_text) = lo.file.get_line(start_line) else {
        return false;
    };
    let start_trimmed = line_text.trim();
    if line_has_ignore_attr(start_trimmed) {
        return true;
    }
    let mut cur = start_line;
    let mut in_block_comment = false;
    while let Some(above) = cur.checked_sub(1).and_then(|at| lo.file.get_line(at)) {
        let trimmed = above.trim();
        if in_block_comment {
            cur -= 1;
            if trimmed.contains("/*") {
                in_block_comment = false;
            }
            continue;
        }
        if trimmed.ends_with("*/") && !trimmed.contains("/*") {
            in_block_comment = true;
            cur -= 1;
        } else if trimmed.starts_with("#[") {
            if line_has_ignore_attr(trimmed) {
                return true;
            }
            cur -= 1;
        } else if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*')
        {
            cur -= 1;
        } else {
            break;
        }
    }
    if start_trimmed.starts_with("#[") {
        let mut cur = start_line + 1;
        while let Some(below) = lo.file.get_line(cur) {
            let trimmed = below.trim();
            if trimmed.starts_with("#[") {
                if line_has_ignore_attr(trimmed) {
                    return true;
                }
                cur += 1;
            } else if trimmed.starts_with("//")
                || trimmed.starts_with("/*")
                || trimmed.starts_with('*')
            {
                cur += 1;
            } else {
                break;
            }
        }
    }
    false
}

fn line_has_ignore_attr(trimmed: &str) -> bool {
    if !trimmed.starts_with("#[") {
        return false;
    }
    let mut rest = trimmed;
    while let Some(after_hash) = rest.strip_prefix("#[") {
        let inner = after_hash.trim_start();
        if let Some(tail) = inner.strip_prefix("ignore")
            && tail
                .chars()
                .next()
                .is_some_and(|ch| matches!(ch, ']' | '=' | ' ' | '\t'))
        {
            return true;
        }
        let Some(end) = after_hash.find(']') else {
            break;
        };
        let Some(next) = after_hash.get(end + 1..) else {
            break;
        };
        rest = next.trim_start();
    }
    false
}
