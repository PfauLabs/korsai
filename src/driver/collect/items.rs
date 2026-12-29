//! Facts about the definitions of a crate: items, fields, variants, associated items, traits
//! and trait impls.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use rustc_abi::ExternAbi;
use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::{
    self as hir, Impl, ImplItemKind, ItemKind, PathSegment, TraitItemKind, UseKind, UseTree,
    VariantData,
};
use rustc_lexer::{FrontmatterAllowed, TokenKind};
use rustc_middle::ty::{self, GenericArgKind, TyCtxt, elaborate};
use rustc_span::{BytePos, Ident, Span, Symbol, kw};

use korsai::models::schema::ActiveModels;
use korsai::wire::{
    CanonicalKey, CrateFacts, ItemFlags, RawCrateAllow, RawImportPath, RawItem, RawReexport,
    RawTraitImpl, RawTraitInfo, ReexportKind, WireFieldFacts, WireItemKind, WirePoint, WireVis,
};

use crate::attrs::{self, DeadCodeSuppression};
use crate::errors;
use crate::files::one_based;
use crate::hir_util;
use crate::keys::KeyBuilder;
use crate::paths;
use crate::types;
use crate::walk::scan::{self, CrateScan};
use crate::walk::sites::Sites;
use crate::walk::{Collector, Cx};

pub struct Definitions<'a> {
    scan: &'a CrateScan,
    test_target: bool,
    production: bool,
    items: Vec<RawItem>,
    traits: Vec<RawTraitInfo>,
    trait_impls: Vec<RawTraitImpl>,
    reexports: Vec<RawReexport>,
    import_paths: Vec<RawImportPath>,
    /// Workspace types named in the signature of a foreign function or static: part of an FFI
    /// boundary, which the other side of it uses.
    ffi_types: BTreeSet<CanonicalKey>,
    cfg_tokens: HashMap<BytePos, Vec<CodeToken>>,
    cfg_features_cache: HashMap<LocalDefId, Rc<[String]>>,
}

impl<'a> Definitions<'a> {
    pub fn new(scan: &'a CrateScan, test_target: bool, production: bool) -> Self {
        Definitions {
            scan,
            test_target,
            production,
            items: Vec::new(),
            traits: Vec::new(),
            trait_impls: Vec::new(),
            reexports: Vec::new(),
            import_paths: Vec::new(),
            ffi_types: BTreeSet::new(),
            cfg_tokens: HashMap::new(),
            cfg_features_cache: HashMap::new(),
        }
    }

    fn cfg_features(&mut self, tcx: TyCtxt<'_>, local_did: LocalDefId) -> Rc<[String]> {
        if let Some(cached) = self.cfg_features_cache.get(&local_did) {
            return Rc::clone(cached);
        }
        let parent_features = tcx
            .opt_local_parent(local_did)
            .map(|parent| self.cfg_features(tcx, parent));
        let (_, own) = scan::hir_cfg_gate(tcx, tcx.local_def_id_to_hir_id(local_did));
        let result: Rc<[String]> = match (parent_features, own.is_empty()) {
            (Some(parent), true) => parent,
            (None, true) => Rc::from([]),
            (parent, false) => {
                let mut merged: BTreeSet<String> =
                    parent.map_or_default(|p| p.iter().cloned().collect());
                merged.extend(own);
                merged.into_iter().collect::<Vec<_>>().into()
            }
        };
        self.cfg_features_cache
            .insert(local_did, Rc::clone(&result));
        result
    }
}

impl<'tcx> Collector<'tcx> for Definitions<'_> {
    fn stmt(&mut self, cx: &mut Cx<'_, 'tcx>, stmt: &'tcx hir::Stmt<'tcx>) {
        if let hir::StmtKind::Item(id) = stmt.kind
            && let ItemKind::Impl(imp) = &cx.tcx.hir_item(id).kind
            && imp.of_trait.is_some()
        {
            let test = self.test_target || cx.scope.is_test();
            self.trait_impl(cx, id.owner_id.def_id, test);
        }
    }

    fn top_item(&mut self, cx: &mut Cx<'_, 'tcx>, item: &'tcx hir::Item<'tcx>, generated: bool) {
        // Derived impls count for single-impl-trait too.
        if let ItemKind::Impl(imp) = &item.kind
            && imp.of_trait.is_some()
        {
            self.trait_impl(cx, item.owner_id.def_id, self.test_target);
        }
        if let ItemKind::Use(tree) = &item.kind
            && !generated
        {
            self.use_tree(cx, item.owner_id.def_id, tree, &[]);
        }
        if !generated {
            let mut item_cx = ItemCx {
                tcx: cx.tcx,
                keys: cx.keys,
                sites: cx.sites,
                scan: self.scan,
                models: cx.models,
                out: self,
            };
            item_cx.item(item);
        }
    }

    fn finish(mut self: Box<Self>, facts: &mut CrateFacts) {
        for item in &mut self.items {
            if self.ffi_types.contains(&item.key) {
                item.flags.set(ItemFlags::ENTRY_OR_FFI, true);
            }
        }
        facts.items = self.items;
        facts.traits = self.traits;
        facts.trait_impls = self.trait_impls;
        facts.reexports = self.reexports;
        facts.reexports.sort();
        facts.reexports.dedup();
        facts.import_paths = self.import_paths;
        facts.import_paths.sort();
        facts.import_paths.dedup();
    }
}

/// Whether a visibility written on a field lets code outside its module reach it; `pub(self)` says
/// the same as none.
fn opens_field(tcx: TyCtxt<'_>, written: Span) -> bool {
    !written.is_empty()
        && tcx
            .sess
            .source_map()
            .span_to_snippet(written)
            .is_ok_and(|text| {
                let text: String = text.split_whitespace().collect();
                !matches!(text.as_str(), "pub(self)" | "pub(inself)")
            })
}

impl Definitions<'_> {
    fn trait_impl(&mut self, cx: &Cx<'_, '_>, local_impl_did: LocalDefId, test: bool) {
        let impl_did = local_impl_did.to_def_id();
        let Some(trait_ref) = cx.tcx.impl_opt_trait_ref(impl_did) else {
            return;
        };
        let trait_did = trait_ref.instantiate_identity().skip_normalization().def_id;
        let Some(trait_key) = cx.keys.key_for_def(trait_did) else {
            return;
        };
        // An impl inside a function body is no item of its own; its path still tells it apart.
        let Some(impl_key) = cx.keys.key_for_def(impl_did).or_else(|| {
            let mut holder = cx.keys.holder(impl_did)?;
            holder.kind = WireItemKind::Impl;
            holder.name = cx.tcx.def_path(impl_did).to_string_no_crate_verbose();
            Some(holder)
        }) else {
            return;
        };
        let self_ty = self_type(cx.tcx, impl_did);
        self.trait_impls.push(RawTraitImpl {
            impl_key,
            trait_key,
            self_in_trait_crate: matches!(self_ty.kind(), ty::Adt(adt, _) if adt.did().krate == trait_did.krate),
            is_blanket: self_ty.walk().any(|arg| {
                matches!(arg.kind(), GenericArgKind::Type(ty) if matches!(ty.kind(), ty::Param(_)))
            }),
            test,
            self_key: match self_ty.kind() {
                ty::Adt(adt, _) => cx.keys.key_for_def(adt.did()),
                _ => None,
            },
            cfg_gated: scan::has_cfg_gate(cx.tcx, local_impl_did),
        });
    }

    /// Records a `pub` name for another package's definition, and each import through the
    /// crate of a workspace package. `outer` holds the segments of the enclosing `{..}` lists.
    fn use_tree<'tcx>(
        &mut self,
        cx: &Cx<'_, 'tcx>,
        def_id: LocalDefId,
        tree: &'tcx UseTree<'tcx>,
        outer: &[&'tcx PathSegment<'tcx>],
    ) {
        let mut segments = outer.to_vec();
        segments.extend(tree.prefix.segments.iter());
        let (res, name) = match tree.kind {
            UseKind::Nested { items } => {
                for (inner, _, inner_did) in items {
                    self.use_tree(cx, *inner_did, inner, &segments);
                }
                return;
            }
            UseKind::Single(ident) => (
                tree.prefix.res.type_ns.or(tree.prefix.res.value_ns),
                Some(ident),
            ),
            UseKind::Glob => (tree.prefix.res.type_ns, None),
        };
        let Some(Res::Def(def_kind, target_did)) = res else {
            return;
        };
        let target = match (name, def_kind) {
            (Some(_), DefKind::Mod) | (None, _) => None,
            (Some(_), _) => match cx.keys.key_for_def(target_did) {
                Some(key) => Some(key),
                None => return,
            },
        };
        let span = name.map_or(tree.prefix.span, |ident| ident.span);
        let (file, line, column) = cx.sites.definition(span);
        if let Some(target) = &target {
            self.import_path(cx, def_id, target, &segments, (file.clone(), line, column));
        }
        // A re-export that a macro writes is not the user's to delete.
        if !self.production
            || is_non_include_macro(span)
            || name.is_some_and(|ident| hir_util::respanned(cx.tcx, ident))
        {
            return;
        }
        let Some(current) = cx.keys.package_for_def(def_id.to_def_id()) else {
            return;
        };
        let Some(target_package) = cx.keys.package_for_def(target_did) else {
            return;
        };
        if target_package == current
            || !cx.tcx.effective_visibilities(()).is_reachable(def_id)
            || is_macro_support(cx.tcx, def_id, name.as_ref().map(Ident::as_str))
            || name.is_some_and(|ident| {
                self.has_cfg_sibling(
                    cx.tcx,
                    def_id,
                    span,
                    line,
                    ReexportKind::Use,
                    ident.as_str(),
                )
            })
        {
            return;
        }
        let alias = match (name, &target) {
            (Some(ident), Some(target)) => Some(alias_key(cx, def_id, current, target, ident)),
            _ => None,
        };
        self.reexports.push(RawReexport {
            module: cx.keys.module_path(def_id.to_def_id()),
            kind: if target.is_some() {
                ReexportKind::Use
            } else {
                ReexportKind::Glob
            },
            alias,
            target,
            target_package: target_package.to_owned(),
            file,
            line,
            column,
        });
    }

    fn import_path(
        &mut self,
        cx: &Cx<'_, '_>,
        def_id: LocalDefId,
        target: &CanonicalKey,
        segments: &[&PathSegment<'_>],
        (file, line, column): (Option<String>, u32, u32),
    ) {
        let mut written = segments
            .iter()
            .filter(|segment| segment.ident.name != kw::PathRoot)
            .peekable();
        let Some(first) = written.peek() else {
            return;
        };
        let Res::Def(DefKind::Mod, crate_did) = first.res else {
            return;
        };
        if crate_did.is_local() || !crate_did.is_crate_root() {
            return;
        }
        let Some(via) = cx.keys.package_for_def(crate_did) else {
            return;
        };
        self.import_paths.push(RawImportPath {
            module: cx.keys.module_path(def_id.to_def_id()),
            target: target.clone(),
            via: via.to_owned(),
            written: written
                .map(|segment| segment.ident.as_str().to_owned())
                .collect(),
            file,
            line,
            column,
        });
    }
}

fn alias_key(
    cx: &Cx<'_, '_>,
    def_id: LocalDefId,
    package: &str,
    target: &CanonicalKey,
    ident: Ident,
) -> CanonicalKey {
    CanonicalKey {
        package: package.to_owned(),
        module: cx.keys.module_path(def_id.to_def_id()),
        kind: target.kind,
        name: ident.as_str().to_owned(),
    }
}

/// Everything recording the facts of one top-level item needs.
struct ItemCx<'c, 'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    keys: &'c KeyBuilder<'c, 'tcx>,
    sites: &'c Sites<'tcx>,
    scan: &'a CrateScan,
    models: &'c ActiveModels,
    out: &'c mut Definitions<'a>,
}

/// Where and how a definition is written.
#[derive(Clone)]
struct Written {
    owner: Vec<String>,
    /// The span that locates the definition: its name, or the impl header.
    name: Span,
    exported: bool,
    from_macro: bool,
}

impl<'tcx> ItemCx<'_, '_, 'tcx> {
    fn item(&mut self, item: &'tcx hir::Item<'tcx>) {
        let local_did = item.owner_id.def_id;
        let def_id = local_did.to_def_id();
        let written = Written {
            owner: self.keys.module_path(def_id),
            name: item.kind.ident().map_or(item.span, |ident| ident.span),
            exported: self.tcx.effective_visibilities(()).is_reachable(local_did),
            from_macro: self.keys.moved.body_of(local_did).is_none()
                && (is_non_include_macro(item.span)
                    || hir_util::respanned_item(self.tcx, local_did)),
        };
        if let ItemKind::Impl(imp) = &item.kind {
            self.impl_items(local_did, imp, &written.owner);
            return;
        }
        if let ItemKind::ForeignMod { items, .. } = &item.kind {
            for &id in *items {
                let foreign = self.tcx.hir_foreign_item(id);
                let owner = foreign.owner_id.def_id;
                let named = match foreign.kind {
                    hir::ForeignItemKind::Fn(..) => self.keys.fn_sig_types(owner),
                    hir::ForeignItemKind::Static(ty, ..) => self.keys.ty_item_sig_types(
                        self.tcx
                            .type_of(owner)
                            .instantiate_identity()
                            .skip_normalization(),
                        ty,
                    ),
                    hir::ForeignItemKind::Type => Vec::new(),
                };
                self.out.ffi_types.extend(named);
            }
            return;
        }
        let Some(key) = self.keys.key_for_def(def_id) else {
            return;
        };
        match &item.kind {
            ItemKind::Struct(_, generics, fields) | ItemKind::Union(_, generics, fields) => {
                self.push_adt(local_did, &key, &written, item.span, generics);
                self.fields(fields, &written.owner, &key);
            }
            ItemKind::Enum(_, generics, enum_def) => {
                self.push_adt(local_did, &key, &written, item.span, generics);
                for variant in enum_def.variants {
                    if let Some(variant_key) = self.keys.key_for_def(variant.def_id.to_def_id()) {
                        let at = Written {
                            name: variant.ident.span,
                            from_macro: written.from_macro
                                || hir_util::respanned(self.tcx, variant.ident),
                            ..written.clone()
                        };
                        let raw =
                            self.raw(variant.def_id, variant_key.clone(), Some(key.clone()), &at);
                        self.out.items.push(raw);
                        self.fields(&variant.data, &written.owner, &variant_key);
                    }
                }
            }
            ItemKind::Trait {
                generics,
                bounds,
                items,
                ..
            } => {
                self.trait_items(local_did, &key, &written, generics, bounds, items);
            }
            ItemKind::TyAlias(_, _, ty) => {
                self.alias_reexport(local_did, &key, &written);
                let mut raw = self.raw(local_did, key, None, &written);
                if self.out.production && written.exported {
                    let aliased = self
                        .tcx
                        .type_of(local_did)
                        .instantiate_identity()
                        .skip_normalization();
                    raw.sig_types = self.keys.ty_item_sig_types(aliased, ty);
                }
                self.set_dead_code(&mut raw, local_did);
                self.out.items.push(raw);
            }
            ItemKind::Const(_, _, ty, _) | ItemKind::Static(_, _, ty, _) => {
                let ffi = attrs::is_entry_or_ffi(self.tcx, local_did, &key.name, item.span);
                let mut raw = self.raw(local_did, key, None, &written);
                if self.out.production && written.exported {
                    let item_ty = self
                        .tcx
                        .type_of(local_did)
                        .instantiate_identity()
                        .skip_normalization();
                    raw.sig_types = self.keys.ty_item_sig_types(item_ty, ty);
                }
                self.set_dead_code(&mut raw, local_did);
                raw.flags.set(ItemFlags::ENTRY_OR_FFI, ffi);
                self.out.items.push(raw);
            }
            ItemKind::Fn { sig, body, .. } => self.function(item, key, &written, sig, *body),
            _ => {}
        }
    }

    fn alias_reexport(&mut self, local_did: LocalDefId, key: &CanonicalKey, written: &Written) {
        if !self.out.production || written.from_macro {
            return;
        }
        let ty = self
            .tcx
            .type_of(local_did)
            .instantiate_identity()
            .skip_normalization();
        let ty::Adt(adt, args) = ty.kind() else {
            return;
        };
        if !args.is_empty() {
            return;
        }
        let Some(target_package) = self.keys.package_for_def(adt.did()) else {
            return;
        };
        if target_package == key.package
            || !self.tcx.effective_visibilities(()).is_reachable(local_did)
            || is_macro_support(self.tcx, local_did, Some(&key.name))
        {
            return;
        }
        let (file, line, column) = self.sites.definition(written.name);
        if self.out.has_cfg_sibling(
            self.tcx,
            local_did,
            written.name,
            line,
            ReexportKind::TypeAlias,
            &key.name,
        ) {
            return;
        }
        self.out.reexports.push(RawReexport {
            module: written.owner.clone(),
            alias: Some(key.clone()),
            target: self.keys.key_for_def(adt.did()),
            target_package: target_package.to_owned(),
            kind: ReexportKind::TypeAlias,
            file,
            line,
            column,
        });
    }

    fn push_adt(
        &mut self,
        local_did: LocalDefId,
        key: &CanonicalKey,
        written: &Written,
        span: Span,
        generics: &'tcx hir::Generics<'tcx>,
    ) {
        let mut raw = self.raw(local_did, key.clone(), None, written);
        if self.out.production && written.exported {
            raw.sig_types = self.keys.hir_bounds_sig_types(generics, &[], None);
        }
        self.set_dead_code(&mut raw, local_did);
        raw.flags.set(
            ItemFlags::ENTRY_OR_FFI,
            attrs::is_entry_or_ffi(self.tcx, local_did, &key.name, span)
                || self
                    .scan
                    .is_uniffi_export(&["INTERFACE", "RECORD", "ENUM", "ERROR"], &key.name),
        );
        raw.flags.set(
            ItemFlags::CLI_DTO,
            self.scan.cli_dto_types.contains(&local_did.to_def_id()),
        );
        self.out.items.push(raw);
    }

    fn trait_items(
        &mut self,
        local_did: LocalDefId,
        key: &CanonicalKey,
        written: &Written,
        generics: &'tcx hir::Generics<'tcx>,
        bounds: &'tcx [hir::GenericBound<'tcx>],
        items: &[hir::TraitItemId],
    ) {
        let (file, line, column) = self.sites.definition(written.name);
        self.out.traits.push(RawTraitInfo {
            key: key.clone(),
            file,
            line,
            column,
            exported: written.exported,
            has_members: !items.is_empty(),
            is_supertrait: self.scan.supertraits.contains(key),
            used_as_dyn: elaborate::supertrait_def_ids(self.tcx, local_did.to_def_id()).any(
                |supertrait| {
                    paths::lookup_set(
                        self.tcx,
                        supertrait,
                        &self.models.single_impl.dyn_supertraits,
                    )
                    .is_some()
                },
            ),
        });
        let mut raw = self.raw(local_did, key.clone(), None, written);
        if self.out.production && written.exported {
            raw.sig_types = self.keys.hir_bounds_sig_types(generics, bounds, None);
        }
        self.set_dead_code(&mut raw, local_did);
        self.out.items.push(raw);
        for &trait_item in items {
            let trait_item = self.tcx.hir_trait_item(trait_item);
            if let Some(item_key) = self.keys.key_for_def(trait_item.owner_id.to_def_id()) {
                let at = Written {
                    name: trait_item.ident.span,
                    from_macro: written.from_macro
                        || hir_util::respanned_item(self.tcx, trait_item.owner_id.def_id),
                    ..written.clone()
                };
                let mut raw =
                    self.raw(trait_item.owner_id.def_id, item_key, Some(key.clone()), &at);
                raw.flags.set(
                    ItemFlags::TAKES_SELF,
                    matches!(&trait_item.kind, TraitItemKind::Fn(sig, _) if sig.decl.implicit_self().has_implicit_self()),
                );
                if self.out.production && written.exported {
                    raw.sig_types = match &trait_item.kind {
                        TraitItemKind::Fn(..) => self.keys.fn_sig_types(trait_item.owner_id.def_id),
                        TraitItemKind::Const(ty, _) => {
                            let item_ty = self
                                .tcx
                                .type_of(trait_item.owner_id.def_id)
                                .instantiate_identity()
                                .skip_normalization();
                            self.keys.ty_item_sig_types(item_ty, ty)
                        }
                        TraitItemKind::Type(item_bounds, default_ty) => self
                            .keys
                            .hir_bounds_sig_types(trait_item.generics, item_bounds, *default_ty),
                    };
                }
                self.out.items.push(raw);
            }
        }
    }

    fn function(
        &mut self,
        item: &hir::Item<'tcx>,
        key: CanonicalKey,
        written: &Written,
        sig: &hir::FnSig<'tcx>,
        body: hir::BodyId,
    ) {
        let local_did = item.owner_id.def_id;
        let own_test = scan::is_test_fn(self.tcx, self.scan, local_did);
        let is_async = sig.header.is_async();
        let is_extern = !matches!(sig.header.abi, ExternAbi::Rust);
        let ffi = is_extern
            || attrs::is_entry_or_ffi(self.tcx, local_did, &key.name, item.span)
            || is_wasm_bindgen_export(&self.scan.wasm_exports, &key.name)
            || self.scan.is_uniffi_export(&["FUNC"], &key.name);
        let mut raw = self.raw(local_did, key, None, written);
        raw.flags.set(
            ItemFlags::TAKES_SELF,
            sig.decl.implicit_self().has_implicit_self(),
        );
        raw.flags.set(ItemFlags::OWN_TEST, own_test);
        self.set_dead_code(&mut raw, local_did);
        raw.flags.set(ItemFlags::ENTRY_OR_FFI, ffi);
        raw.flags.set(ItemFlags::ASYNC, is_async);
        raw.flags.set(
            ItemFlags::ASYNC_LIKE,
            !is_async && hir_util::is_async_like(self.tcx, local_did, self.tcx.hir_body(body)),
        );
        raw.flags.set(
            ItemFlags::STRINGLY_ERROR,
            !own_test
                && self.tcx.visibility(local_did).is_public()
                && !ffi
                && errors::is_stringly_error_fn(self.tcx, local_did, is_async),
        );
        self.out.items.push(raw);
    }

    fn fields(&mut self, fields: &VariantData<'tcx>, owner: &[String], parent: &CanonicalKey) {
        for field in fields.fields() {
            let field_did = field.def_id.to_def_id();
            let Some(key) = self.keys.key_for_def(field_did) else {
                continue;
            };
            let ty = self
                .tcx
                .type_of(field_did)
                .instantiate_identity()
                .skip_normalization();
            let written = Written {
                owner: owner.to_vec(),
                name: if field.is_positional() {
                    field.ty.span
                } else {
                    field.ident.span
                },
                exported: self
                    .tcx
                    .effective_visibilities(())
                    .is_reachable(field.def_id),
                from_macro: is_non_include_macro(field.span),
            };
            let mut raw = self.raw(field.def_id, key, Some(parent.clone()), &written);
            if self.out.production && written.exported {
                raw.sig_types = self.keys.ty_item_sig_types(ty, field.ty);
            }
            raw.field = Some(WireFieldFacts {
                shape: types::shape(self.tcx, ty),
                may_escape: opens_field(self.tcx, field.vis_span),
            });
            self.out.items.push(raw);
        }
    }

    fn impl_items(&mut self, impl_local_did: LocalDefId, imp: &Impl<'tcx>, owner: &[String]) {
        let impl_did = impl_local_did.to_def_id();
        let Some(impl_key) = self.keys.key_for_def(impl_did) else {
            return;
        };
        let local_target = self.keys.local_impl_target(impl_did);
        let impl_span = self.tcx.def_span(impl_did);
        let impl_from_macro = is_non_include_macro(impl_span);
        let trait_impl = imp.of_trait.is_some();
        let header = Written {
            owner: owner.to_vec(),
            name: impl_span,
            exported: true,
            from_macro: impl_from_macro,
        };
        let mut raw = self.raw(
            impl_local_did,
            impl_key.clone(),
            local_target.clone(),
            &header,
        );
        raw.flags.set(ItemFlags::TRAIT_IMPL, trait_impl);
        self.out.items.push(raw);
        let parent = local_target.unwrap_or(impl_key);
        let parent_exported = !trait_impl && impl_target_is_exported(self.tcx, impl_did);
        let self_ty = self
            .tcx
            .type_of(impl_did)
            .instantiate_identity()
            .skip_normalization();
        let object = match self_ty.kind() {
            ty::Adt(adt, _) if !trait_impl => Some(self.tcx.item_name(adt.did())),
            _ => None,
        };
        let object = object.as_ref().map(Symbol::as_str);

        for &impl_item in imp.items {
            let impl_item = self.tcx.hir_impl_item(impl_item);
            let local_did = impl_item.owner_id.def_id;
            let Some(key) = self.keys.key_for_def(local_did.to_def_id()) else {
                continue;
            };
            let public = !trait_impl && self.tcx.visibility(local_did).is_public();
            let written = Written {
                owner: owner.to_vec(),
                name: impl_item.ident.span,
                exported: self.tcx.effective_visibilities(()).is_reachable(local_did)
                    || (public && parent_exported),
                from_macro: impl_from_macro
                    || is_non_include_macro(impl_item.span)
                    || hir_util::respanned_item(self.tcx, local_did),
            };
            let is_extern = matches!(
                &impl_item.kind,
                ImplItemKind::Fn(sig, _) if !matches!(sig.header.abi, ExternAbi::Rust)
            );
            let name = impl_item.ident.as_str();
            let ffi = is_extern
                || attrs::is_entry_or_ffi(self.tcx, local_did, name, impl_item.span)
                || is_wasm_bindgen_export(&self.scan.wasm_exports, name)
                || object.is_some_and(|object| {
                    self.scan
                        .is_uniffi_export(&["METHOD", "CONSTRUCTOR"], &format!("{object}_{name}"))
                });
            let mut raw = self.raw(local_did, key, Some(parent.clone()), &written);
            raw.flags.set(ItemFlags::TRAIT_IMPL, trait_impl);
            self.set_dead_code(&mut raw, local_did);
            raw.flags.set(ItemFlags::ENTRY_OR_FFI, ffi);
            if let ImplItemKind::Fn(sig, body) = &impl_item.kind {
                let is_async = sig.header.is_async();
                raw.flags.set(
                    ItemFlags::TAKES_SELF,
                    sig.decl.implicit_self().has_implicit_self(),
                );
                raw.flags.set(ItemFlags::ASYNC, is_async);
                raw.flags.set(
                    ItemFlags::ASYNC_LIKE,
                    !is_async
                        && hir_util::is_async_like(self.tcx, local_did, self.tcx.hir_body(*body)),
                );
                let exported_conversion_trait = is_exported_conversion_trait(
                    self.tcx,
                    impl_did,
                    trait_impl,
                    raw.flags.contains(ItemFlags::FROM_MACRO),
                );
                raw.flags.set(
                    ItemFlags::STRINGLY_ERROR,
                    (public || exported_conversion_trait)
                        && !ffi
                        && errors::is_stringly_error_fn(self.tcx, local_did, is_async),
                );
            }
            self.out.items.push(raw);
        }
    }

    fn raw(
        &mut self,
        local_did: LocalDefId,
        key: CanonicalKey,
        parent: Option<CanonicalKey>,
        written: &Written,
    ) -> RawItem {
        let (file, line, column) = self.sites.definition(written.name);
        let (visibility, vis_scope) = if key.kind == WireItemKind::Impl {
            (WireVis::Private, None)
        } else {
            visibility(self.tcx, self.keys, local_did)
        };
        let mut flags = ItemFlags::EMPTY;
        flags.set(ItemFlags::EXPORTED, written.exported);
        flags.set(ItemFlags::FROM_MACRO, written.from_macro);
        let doc_hidden =
            std::iter::successors(Some(local_did.to_def_id()), |&did| self.tcx.opt_parent(did))
                .any(|did| {
                    self.tcx.is_doc_hidden(did)
                        || matches!(self.tcx.def_kind(did), DefKind::Impl { of_trait: false })
                            && matches!(
                                self.tcx
                                    .type_of(did)
                                    .instantiate_identity()
                                    .skip_normalization()
                                    .kind(),
                                ty::Adt(adt, _)
                                    if std::iter::successors(Some(adt.did()), |&d| {
                                        self.tcx.opt_parent(d)
                                    })
                                    .any(|d| self.tcx.is_doc_hidden(d))
                            )
                });
        flags.set(ItemFlags::DOC_HIDDEN, doc_hidden);
        RawItem {
            visibility,
            vis_scope,
            cfg_features: self.out.cfg_features(self.tcx, local_did).to_vec(),
            pub_at: pub_at(self.tcx, local_did),
            extent: extent(self.tcx, local_did),
            owner: written.owner.clone(),
            parent,
            file,
            line,
            column,
            flags,
            field: None,
            crate_allow: None,
            sig_types: Vec::new(),
            key,
        }
    }

    /// Records how `dead_code` is suppressed at an item: a bare allow, a justified one, or a
    /// bare crate-root allow (reported once at the attribute).
    fn set_dead_code(&self, raw: &mut RawItem, local_did: LocalDefId) {
        use DeadCodeSuppression::{Bare, CrateRoot, Justified};
        let suppression = attrs::dead_code_suppression(self.tcx, local_did);
        raw.flags
            .set(ItemFlags::ALLOW_DEAD_CODE, suppression == Bare);
        raw.flags.set(
            ItemFlags::DEAD_CODE_JUSTIFIED,
            matches!(suppression, Justified | CrateRoot { .. }),
        );
        raw.crate_allow = match suppression {
            CrateRoot { span, lint } => {
                let (file, line, column) = self.sites.definition(span);
                Some(RawCrateAllow {
                    file,
                    line,
                    column,
                    lint: lint.as_str().to_owned(),
                })
            }
            _ => None,
        };
    }
}

/// A name that only macro output writes: `#[doc(hidden)]`, or `__`-prefixed, on the item or on
/// a module around it.
fn is_macro_support(tcx: TyCtxt<'_>, local_did: LocalDefId, name: Option<&str>) -> bool {
    let hidden_name = |name: &str| name.starts_with("__");
    name.is_some_and(hidden_name)
        || std::iter::successors(Some(local_did.to_def_id()), |&did| tcx.opt_parent(did)).any(
            |did| {
                tcx.is_doc_hidden(did)
                    || tcx
                        .opt_item_name(did)
                        .is_some_and(|name| hidden_name(name.as_str()))
            },
        )
}

fn visibility(
    tcx: TyCtxt<'_>,
    keys: &KeyBuilder<'_, '_>,
    local_did: LocalDefId,
) -> (WireVis, Option<Vec<String>>) {
    match tcx.visibility(local_did) {
        ty::Visibility::Public => (WireVis::Public, None),
        ty::Visibility::Restricted(module) => {
            let module = module.to_def_id();
            let private = module == tcx.parent_module_from_def_id(local_did).to_def_id();
            // In the crate root `pub(crate)` reaches as far as nothing does.
            if private && !(module.is_crate_root() && is_written_pub(tcx, local_did)) {
                (WireVis::Private, None)
            } else if module.is_crate_root() {
                (WireVis::Crate, None)
            } else {
                (WireVis::Restricted, Some(keys.module_path(module)))
            }
        }
    }
}

/// Whether an item, not a member of one, has a `pub(crate)` of its own.
fn is_written_pub(tcx: TyCtxt<'_>, local_did: LocalDefId) -> bool {
    matches!(tcx.hir_node_by_def_id(local_did), hir::Node::Item(item)
        if tcx
            .sess
            .source_map()
            .span_to_snippet(item.vis_span)
            .is_ok_and(|written| written.starts_with("pub") && !written.contains("self")))
}

/// Where the visibility of the definition is written as a bare `pub`, outside a macro.
fn pub_at(tcx: TyCtxt<'_>, local_did: LocalDefId) -> Option<WirePoint> {
    let span = match tcx.hir_node_by_def_id(local_did) {
        hir::Node::Item(item) => item.vis_span,
        hir::Node::ImplItem(item) => match item.impl_kind {
            hir::ImplItemImplKind::Inherent { vis_span } => vis_span,
            hir::ImplItemImplKind::Trait { .. } => return None,
        },
        hir::Node::Field(field) => field.vis_span,
        hir::Node::ForeignItem(item) => item.vis_span,
        _ => return None,
    };
    if span.is_empty() || span.from_expansion() {
        return None;
    }
    let map = tcx.sess.source_map();
    (map.span_to_snippet(span).ok()? == "pub").then(|| point(tcx, span.lo()))
}

/// The code of the definition, its body included, from start to the point after its end;
/// `None` when a macro wrote it.
fn extent(tcx: TyCtxt<'_>, local_did: LocalDefId) -> Option<(WirePoint, WirePoint)> {
    let span = tcx.hir_span_with_body(tcx.local_def_id_to_hir_id(local_did));
    (!span.from_expansion() && !span.is_dummy())
        .then(|| (point(tcx, span.lo()), point(tcx, span.hi())))
}

fn point(tcx: TyCtxt<'_>, at: BytePos) -> WirePoint {
    let loc = tcx.sess.source_map().lookup_char_pos(at);
    WirePoint {
        line: one_based(loc.line),
        column: one_based(loc.col.0 + 1),
    }
}

fn self_type(tcx: TyCtxt<'_>, impl_did: DefId) -> ty::Ty<'_> {
    tcx.type_of(impl_did)
        .instantiate_identity()
        .skip_normalization()
        .peel_refs()
}

fn impl_target_is_exported(tcx: TyCtxt<'_>, impl_did: DefId) -> bool {
    match self_type(tcx, impl_did).kind() {
        ty::Adt(adt, _) => adt
            .did()
            .as_local()
            .is_some_and(|local| tcx.effective_visibilities(()).is_reachable(local)),
        _ => false,
    }
}

fn is_non_include_macro(span: Span) -> bool {
    span.from_expansion() && !hir_util::is_include_expansion(span)
}

fn is_wasm_bindgen_export(exports: &[String], fn_name: &str) -> bool {
    if exports.is_empty() {
        return false;
    }
    let lowered = fn_name.to_ascii_lowercase();
    let needle = format!("_{lowered}_");
    let suffix = format!("_{lowered}");
    exports
        .iter()
        .any(|export| export.contains(&needle) || export.ends_with(&suffix))
}

#[derive(Clone, Copy)]
struct CodeToken {
    kind: TokenKind,
    start: usize,
    end: usize,
    line: u32,
}

impl Definitions<'_> {
    /// Whether a `#[cfg(..)]`-gated `pub type` or `pub use` has another `#[cfg(..)]` declaration of
    /// the same name at the same lexical scope in the same source file (a feature/platform dispatch
    /// pair whose inactive branch rustc stripped before HIR).
    fn has_cfg_sibling(
        &mut self,
        tcx: TyCtxt<'_>,
        local_did: LocalDefId,
        span: Span,
        active_line: u32,
        kind: ReexportKind,
        name: &str,
    ) -> bool {
        if span.from_expansion() || active_line == 0 {
            return false;
        }
        let has_cfg = tcx
            .hir_attrs(tcx.local_def_id_to_hir_id(local_did))
            .iter()
            .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::CfgTrace(entries)) if !entries.is_empty()));
        if !has_cfg {
            return false;
        }
        let sf = tcx.sess.source_map().lookup_source_file(span.lo());
        let Some(src) = sf.src.as_deref() else {
            return false;
        };
        let tokens = self
            .cfg_tokens
            .entry(sf.start_pos)
            .or_insert_with(|| lex_code_tokens(src));
        has_cfg_sibling_in_tokens(src, tokens, active_line, kind, name)
    }
}

fn is_exported_conversion_trait(
    tcx: TyCtxt<'_>,
    impl_did: DefId,
    trait_impl: bool,
    from_macro: bool,
) -> bool {
    trait_impl
        && !from_macro
        && impl_target_is_exported(tcx, impl_did)
        && tcx.impl_opt_trait_ref(impl_did).is_some_and(|tr| {
            let trait_ref = tr.instantiate_identity().skip_normalization();
            let trait_did = trait_ref.def_id;
            if tcx.is_diagnostic_item(rustc_span::sym::TryFrom, trait_did) {
                // `TryFrom<String, Error = String>` / `TryFrom<&str, Error = &str>`
                // returns ownership of the rejected input, not an error message.
                !trait_ref
                    .args
                    .types()
                    .nth(1)
                    .is_some_and(|input| errors::is_string_type(tcx, input))
            } else {
                tcx.crate_name(trait_did.krate) == rustc_span::sym::core
                    && tcx.item_name(trait_did).as_str() == "FromStr"
            }
        })
}

fn lex_code_tokens(src: &str) -> Vec<CodeToken> {
    let mut tokens = Vec::new();
    let mut offset = 0usize;
    let mut line: u32 = 1;
    for token in rustc_lexer::tokenize(src, FrontmatterAllowed::No) {
        let len = usize::try_from(token.len).unwrap_or(0);
        let start = offset;
        let end = offset + len;
        let text = src.get(start..end).unwrap_or("");
        let token_line = line;
        line = line.saturating_add(u32::try_from(text.matches('\n').count()).unwrap_or(0));
        offset = end;
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            tokens.push(CodeToken {
                kind: token.kind,
                start,
                end,
                line: token_line,
            });
        }
    }
    tokens
}

fn has_cfg_sibling_in_tokens(
    src: &str,
    tokens: &[CodeToken],
    active_line: u32,
    kind: ReexportKind,
    name: &str,
) -> bool {
    let mut next_scope: u32 = 1;
    let mut scope_stack: Vec<u32> = vec![0];
    let mut active_scope: Option<u32> = None;
    let mut cfg_scope: Option<u32> = None;
    let mut candidates: Vec<(u32, u32)> = Vec::new();
    let mut i = 0;

    while let Some(&tok) = tokens.get(i) {
        let current_scope = *scope_stack.last().unwrap_or(&0);
        if active_scope.is_none() && tok.line >= active_line {
            active_scope = Some(current_scope);
        }
        match tok.kind {
            TokenKind::Pound
                if tokens.get(i + 1).map(|t| t.kind) == Some(TokenKind::OpenBracket) =>
            {
                let is_cfg = tokens.get(i + 2).copied().and_then(|t| ident_text(src, t))
                    == Some("cfg")
                    && tokens.get(i + 3).map(|t| t.kind) == Some(TokenKind::OpenParen);
                if is_cfg {
                    cfg_scope = Some(current_scope);
                }
                i += 2;
                let mut brackets = 1usize;
                while brackets > 0 && i < tokens.len() {
                    match tokens.get(i).map(|t| t.kind) {
                        Some(TokenKind::OpenBracket) => brackets += 1,
                        Some(TokenKind::CloseBracket) => brackets -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                continue;
            }
            TokenKind::Ident
                if token_str(src, tok) == "pub" && cfg_scope == Some(current_scope) =>
            {
                if kind == ReexportKind::TypeAlias
                    && tokens.get(i + 1).copied().and_then(|t| ident_text(src, t)) == Some("type")
                    && let Some(&next) = tokens.get(i + 2)
                    && let Some(decl) = ident_text(src, next)
                {
                    if decl == name {
                        candidates.push((current_scope, next.line));
                    }
                    cfg_scope = None;
                    i += 3;
                    continue;
                }
                if kind == ReexportKind::Use
                    && tokens.get(i + 1).copied().and_then(|t| ident_text(src, t)) == Some("use")
                {
                    let start = i + 2;
                    let mut end = start;
                    while let Some(&t) = tokens.get(end) {
                        if t.kind == TokenKind::Semi {
                            break;
                        }
                        end += 1;
                    }
                    if let Some(slice) = tokens.get(start..end)
                        && let Some(decl_line) = use_tree_exports(src, slice, name)
                    {
                        candidates.push((current_scope, decl_line));
                    }
                    cfg_scope = None;
                    i = end.saturating_add(1);
                    continue;
                }
                cfg_scope = None;
            }
            TokenKind::OpenBrace => {
                let id = next_scope;
                next_scope = next_scope.saturating_add(1);
                scope_stack.push(id);
                cfg_scope = None;
            }
            TokenKind::CloseBrace => {
                if scope_stack.len() > 1 {
                    scope_stack.pop();
                }
                cfg_scope = None;
            }
            TokenKind::Semi => {
                cfg_scope = None;
            }
            _ => {}
        }
        i += 1;
    }

    // The declaration itself, when recognized, gives its scope even if no token follows it.
    let Some(target_scope) = candidates
        .iter()
        .find(|&&(_, line)| line == active_line)
        .map(|&(scope, _)| scope)
        .or(active_scope)
    else {
        return false;
    };
    candidates
        .iter()
        .any(|&(s, l)| s == target_scope && l != active_line)
}

fn token_str(src: &str, tok: CodeToken) -> &str {
    src.get(tok.start..tok.end).unwrap_or("")
}

fn ident_text(src: &str, tok: CodeToken) -> Option<&str> {
    let text = token_str(src, tok);
    match tok.kind {
        TokenKind::Ident => Some(text),
        TokenKind::RawIdent => Some(text.strip_prefix("r#").unwrap_or(text)),
        _ => None,
    }
}

/// Returns the line of an exported identifier `name` inside the token slice of a `pub use ...;`.
fn use_tree_exports(src: &str, tokens: &[CodeToken], name: &str) -> Option<u32> {
    for (idx, &tok) in tokens.iter().enumerate() {
        if ident_text(src, tok) == Some(name) {
            let next = tokens.get(idx + 1).map(|t| t.kind);
            if matches!(next, None | Some(TokenKind::Comma | TokenKind::CloseBrace)) {
                return Some(tok.line);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cfg_sibling_distinguishes_separate_modules_at_same_depth() {
        let src = "\
mod a {
    #[cfg(feature = \"x\")]
    pub use foo::Bar;
}
mod b {
    #[cfg(feature = \"y\")]
    pub use baz::Bar;
}
";
        let tokens = lex_code_tokens(src);
        assert!(!has_cfg_sibling_in_tokens(
            src,
            &tokens,
            3,
            ReexportKind::Use,
            "Bar"
        ));
    }

    #[test]
    fn cfg_sibling_matches_grouped_use_at_end_of_file() {
        let src = "\
#[cfg(not(feature = \"x\"))]
pub use baz::Bar;
#[cfg(feature = \"x\")]
pub use foo::{
    Bar,
};
";
        let tokens = lex_code_tokens(src);
        assert!(has_cfg_sibling_in_tokens(
            src,
            &tokens,
            5,
            ReexportKind::Use,
            "Bar"
        ));
    }

    #[test]
    fn cfg_sibling_matches_same_scope_pair() {
        let src = "\
mod a {
    #[cfg(feature = \"x\")]
    pub use foo::Bar;
    #[cfg(not(feature = \"x\"))]
    pub use baz::Bar;
}
";
        let tokens = lex_code_tokens(src);
        assert!(has_cfg_sibling_in_tokens(
            src,
            &tokens,
            3,
            ReexportKind::Use,
            "Bar"
        ));
    }
}
