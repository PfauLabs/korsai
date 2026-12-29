use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::{FxHashMap, FxHashSet};

use super::Merger;
use crate::facts::instances;
use crate::facts::program::{
    BodySize, BoundKind, BoundSite, ConfigField, FileId, GenericParam, ImportPath, Instantiation,
    ItemId, ParamDecl, Reexport, TraitImpl, TraitInfo, TyArg,
};
use crate::facts::tree::NodeId;
use crate::wire::{
    CanonicalKey, ConfigFieldFlags, CrateFacts, ItemFlags, LayerFnFlags, RawLayerFn, WireBoundKind,
    WireLayer, WireParam, WireTyArg,
};

impl Merger {
    pub(super) fn merge_traits(&mut self, crates: &[CrateFacts]) {
        let mut seen_traits: FxHashMap<ItemId, usize> = FxHashMap::default();
        // An impl goes by `<Self as Trait>`, which two traits of one name share: the trait
        // tells them apart.
        let mut seen_prod_impls: FxHashSet<(&CanonicalKey, &CanonicalKey)> = FxHashSet::default();
        let mut seen_test_impls: FxHashSet<(&CanonicalKey, &CanonicalKey)> = FxHashSet::default();

        for krate in crates {
            let production = krate.is_production_unit();
            if production {
                if !krate.left_out_names.is_empty() {
                    let package = self.package(&krate.package);
                    self.program
                        .left_out_names
                        .entry(package)
                        .or_default()
                        .extend(krate.left_out_names.iter().cloned());
                }
                for key in &krate.derive_used {
                    if let Some(id) = self.item_id(key) {
                        self.program.derive_used.insert(id);
                    }
                }
            }
            for raw in &krate.traits {
                let Some(item) = self.item_id(&raw.key) else {
                    continue;
                };
                if let Some(&idx) = seen_traits.get(&item) {
                    if let Some(info) = self.program.traits.get_mut(idx) {
                        info.exported |= raw.exported;
                        info.has_members |= raw.has_members;
                        info.is_supertrait |= raw.is_supertrait;
                    }
                    continue;
                }
                let file = self.file_id(raw.file.as_deref());
                seen_traits.insert(item, self.program.traits.len());
                self.program.trait_ids.insert(item);
                self.program.traits.push(TraitInfo {
                    item,
                    file,
                    line: raw.line,
                    column: raw.column,
                    exported: raw.exported,
                    has_members: raw.has_members,
                    is_supertrait: raw.is_supertrait,
                    used_as_dyn: raw.used_as_dyn,
                });
            }

            for raw in &krate.trait_impls {
                let Some(trait_item) = self.item_id(&raw.trait_key) else {
                    continue;
                };
                let test = !production || raw.test;
                let key = (&raw.impl_key, &raw.trait_key);
                if seen_prod_impls.contains(&key) || (test && seen_test_impls.contains(&key)) {
                    continue;
                }
                if test {
                    seen_test_impls.insert(key);
                } else {
                    seen_prod_impls.insert(key);
                }
                self.program.trait_impls.push(TraitImpl {
                    trait_item,
                    impl_item: self.item_id(&raw.impl_key),
                    self_in_trait_crate: raw.self_in_trait_crate,
                    self_key: raw.self_key.as_ref().and_then(|key| self.item_id(key)),
                    is_blanket: raw.is_blanket,
                    test,
                    cfg_gated: raw.cfg_gated,
                });
            }
        }
    }

    /// Collects the facts of `inert-config-field` and `pass-through-layer`. Config fields and layer
    /// functions come from production units only; field reads from every unit, a read in a test
    /// unit counting as a test read. A config type counts as public API only in a library a
    /// registry would accept (`registry`): agent workspaces often leave out `publish = false`.
    pub(super) fn merge_config_and_layers(
        &mut self,
        crates: &[CrateFacts],
        publishable: &BTreeSet<String>,
        registry: &BTreeSet<String>,
    ) {
        let mut fields: BTreeMap<CanonicalKey, ConfigField> = BTreeMap::new();
        let mut layer_fns: BTreeMap<CanonicalKey, RawLayerFn> = BTreeMap::new();
        for krate in crates {
            let production = krate.is_production_unit();
            for read in &krate.field_reads {
                let Some(&file_id) = self.file_ids.get(&read.file) else {
                    continue;
                };
                let reads = self
                    .program
                    .field_reads
                    .entry(read.field.clone())
                    .or_default();
                let slot = if production && !read.test {
                    &mut reads.production
                } else {
                    &mut reads.test
                };
                let is_earlier = slot.is_none_or(|(first_file, first_line, first_col)| {
                    let first_path = self
                        .program
                        .files
                        .get(first_file.index())
                        .map_or("", |f| f.path.as_str());
                    (read.file.as_str(), read.line, read.column)
                        < (first_path, first_line, first_col)
                });
                if is_earlier {
                    *slot = Some((file_id, read.line, read.column));
                }
            }
            if !production {
                continue;
            }
            for raw in &krate.config_fields {
                fields
                    .entry(raw.field.clone())
                    .and_modify(|existing| {
                        existing.raw.flags |= raw.flags;
                        existing.public_api |= raw.flags.contains(ConfigFieldFlags::EXPORTED)
                            && registry.contains(&raw.owner.package);
                    })
                    .or_insert_with(|| ConfigField {
                        public_api: raw.flags.contains(ConfigFieldFlags::EXPORTED)
                            && registry.contains(&raw.owner.package),
                        raw: raw.clone(),
                    });
            }
            self.program
                .config_uses
                .extend(krate.config_uses.iter().cloned());
            for raw in &krate.layer_fns {
                layer_fns
                    .entry(raw.item.clone())
                    .or_insert_with(|| raw.clone());
            }
            for raw in &krate.layer_types {
                self.program
                    .layer_types
                    .entry(raw.key.clone())
                    .or_insert_with(|| raw.clone());
            }
            self.program
                .conversions
                .extend(krate.conversions.iter().cloned());
        }
        self.program.conversions.sort();
        self.program.conversions.dedup();
        self.program.config_fields = fields.into_values().collect();
        self.program.layer_fns = layer_fns.into_values().collect();
        self.program.public_layer_fns = self
            .program
            .layer_fns
            .iter()
            .filter(|raw| {
                raw.flags.contains(LayerFnFlags::EXPORTED)
                    && publishable.contains(&raw.item.package)
            })
            .map(|raw| raw.item.clone())
            .collect();
        let module_layers: Vec<WireLayer> = self
            .program
            .layer_fns
            .iter()
            .flat_map(|raw| {
                std::iter::once(&raw.layer).chain(raw.target.as_ref().map(|(_, layer)| layer))
            })
            .filter(|layer| matches!(layer, WireLayer::Module { .. }))
            .cloned()
            .collect();
        for layer in module_layers {
            if !self.program.layer_modules.contains_key(&layer)
                && let WireLayer::Module { package, path } = &layer
            {
                let package = self.package(package);
                let node = self.ensure_module(package, path);
                self.program.layer_modules.insert(layer, node);
            }
        }
    }

    /// Collects the code and the body sizes of production units, one per function.
    pub(super) fn merge_bodies(&mut self, crates: &[CrateFacts]) {
        let mut seen: FxHashSet<ItemId> = FxHashSet::default();
        let mut seen_codes: FxHashSet<ItemId> = FxHashSet::default();
        let units = crates.iter().enumerate();
        for (target, krate) in units.filter(|(_, krate)| krate.is_production_unit()) {
            let labels = self.program.code.translate(&krate.code_labels);
            for raw in &krate.codes {
                if let Some(item) = self.item_id(&raw.item)
                    && seen_codes.insert(item)
                {
                    let target = (target, krate.target_kind);
                    self.program.code.add(item, target, raw, &labels);
                }
            }
            for raw in &krate.body_sizes {
                let Some(item) = self.item_id(&raw.item) else {
                    continue;
                };
                if seen.insert(item) {
                    self.program.body_sizes.push(BodySize {
                        item,
                        size: raw.size,
                    });
                }
            }
        }
        let (mut entries, mut others) = (FxHashSet::default(), FxHashSet::default());
        for item in self.program.items.iter().filter(|item| item.in_lib) {
            let package = self.program.tree.package_of(item.owner);
            if item.flags.contains(ItemFlags::ENTRY_OR_FFI) {
                entries.extend(package);
            } else if item.flags.contains(ItemFlags::EXPORTED) {
                others.extend(package);
            }
        }
        self.program.macro_packages = entries.difference(&others).copied().collect();
    }

    /// Collects re-exports from production units, and import paths from every unit; an import
    /// that only a test unit or a test module compiles is a test import.
    pub(super) fn merge_declarations(&mut self, crates: &[CrateFacts]) {
        let mut seen_reexports: FxHashSet<(Option<FileId>, u32, u32)> = FxHashSet::default();
        let mut seen_imports: FxHashSet<(Option<FileId>, u32, u32)> = FxHashSet::default();
        for krate in crates {
            let production = krate.is_production_unit();
            let package = self.package(&krate.package);
            if production {
                for raw in &krate.items {
                    if raw.sig_types.is_empty() {
                        continue;
                    }
                    let Some(id) = self.item_id(&raw.key) else {
                        continue;
                    };
                    let entry = self.program.item_sig_types.entry(id).or_default();
                    for sig_key in &raw.sig_types {
                        if let Some(named_id) = self.key_to_id.get(sig_key).copied() {
                            entry.push(named_id);
                        }
                    }
                }
                for raw in &krate.reexports {
                    let file = self.file_id(raw.file.as_deref());
                    if !seen_reexports.insert((file, raw.line, raw.column)) {
                        continue;
                    }
                    let owner = self.ensure_module(package, &raw.module);
                    let target_package = self.package(&raw.target_package);
                    self.program.reexports.push(Reexport {
                        owner,
                        target_package,
                        alias: raw.alias.clone(),
                        target: raw.target.as_ref().and_then(|key| self.item_id(key)),
                        kind: raw.kind,
                        file,
                        line: raw.line,
                        column: raw.column,
                    });
                }
            }
            for raw in &krate.import_paths {
                let Some(target) = self.item_id(&raw.target) else {
                    continue;
                };
                let file = self.file_id(raw.file.as_deref());
                if !seen_imports.insert((file, raw.line, raw.column)) {
                    continue;
                }
                let from = self.ensure_module(package, &raw.module);
                let via = self.package(&raw.via);
                self.program.import_paths.push(ImportPath {
                    from,
                    target,
                    via,
                    written: raw.written.clone(),
                    test: !production || self.program.tree.is_test(from),
                    file,
                    line: raw.line,
                    column: raw.column,
                });
            }
        }
        for sig_types in self.program.item_sig_types.values_mut() {
            sig_types.sort_unstable();
            sig_types.dedup();
        }
    }

    /// The type parameters of workspace items and the arguments production code gives them.
    pub(super) fn merge_instantiations(&mut self, crates: &[CrateFacts]) {
        let mut seen: FxHashSet<(GenericParam, TyArg, Option<ItemId>)> = FxHashSet::default();
        let mut seen_bounds: FxHashSet<(ItemId, BoundKind, Option<ItemId>)> = FxHashSet::default();
        for krate in crates.iter().filter(|krate| krate.is_production_unit()) {
            let package = self.package(&krate.package);
            for raw in &krate.generic_params {
                if let Some(param) = self.generic_param(&raw.param) {
                    let file = self.file_id(raw.file.as_deref());
                    self.program
                        .generic_params
                        .entry(param)
                        .or_insert_with(|| ParamDecl {
                            name: raw.name.clone(),
                            file,
                            line: raw.line,
                            column: raw.column,
                            closure_output: raw.closure_output,
                            forwarded_only: raw.forwarded_only,
                            picks_items: raw.picks_items,
                        });
                }
            }
            if self.program.dev_only_packages.contains(&package) {
                continue;
            }
            for raw in krate.instantiations.iter().filter(|raw| !raw.test) {
                let Some(target) = self.generic_param(&raw.param) else {
                    continue;
                };
                let arg = self.ty_arg(&raw.arg);
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen.insert((target, arg.clone(), holder)) {
                    self.program.instantiations.push(Instantiation {
                        param: target,
                        arg,
                        holder,
                        file,
                        line: raw.line,
                        column: raw.column,
                    });
                }
            }
            self.merge_bound_sites(krate, package, &mut seen_bounds);
        }
        self.merge_test_objects(crates);
        instances::merge_test_instances(crates, &self.key_to_id, &mut self.program);
        self.program.bound_sites.sort_by(|a, b| {
            (a.trait_item, a.file, a.line, a.column, &a.kind).cmp(&(
                b.trait_item,
                b.file,
                b.line,
                b.column,
                &b.kind,
            ))
        });
        self.program.instantiations.sort_by(|a, b| {
            (a.param, a.file, a.line, a.column, &a.arg)
                .cmp(&(b.param, b.file, b.line, b.column, &b.arg))
        });
        self.program.instance_sets = instances::instance_sets(&self.program);
    }

    /// The bound sites of one production unit.
    fn merge_bound_sites(
        &mut self,
        krate: &CrateFacts,
        package: NodeId,
        seen: &mut FxHashSet<(ItemId, BoundKind, Option<ItemId>)>,
    ) {
        for raw in krate.bound_sites.iter().filter(|raw| !raw.test) {
            let Some(trait_item) = self.item_id(&raw.trait_key) else {
                continue;
            };
            let kind = match &raw.kind {
                WireBoundKind::Param(bounded) => match self.generic_param(bounded) {
                    Some(bounded) => BoundKind::Param(bounded),
                    None => BoundKind::Untracked,
                },
                WireBoundKind::Dyn(object) => BoundKind::Dyn(self.ty_arg(object)),
                WireBoundKind::Untracked => BoundKind::Untracked,
            };
            let Some((file, holder)) =
                self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
            else {
                continue;
            };
            if seen.insert((trait_item, kind.clone(), holder)) {
                self.program.bound_sites.push(BoundSite {
                    trait_item,
                    kind,
                    file,
                    line: raw.line,
                    column: raw.column,
                });
            }
        }
    }

    /// The coercions to `dyn Trait` in test code, dev-only packages included.
    fn merge_test_objects(&mut self, crates: &[CrateFacts]) {
        for krate in crates {
            let package = self.package(&krate.package);
            let all_test =
                !krate.is_production_unit() || self.program.dev_only_packages.contains(&package);
            for raw in krate.bound_sites.iter().filter(|raw| all_test || raw.test) {
                if let WireBoundKind::Dyn(object) = &raw.kind
                    && let Some(trait_item) = self.item_id(&raw.trait_key)
                {
                    let object = self.ty_arg(object);
                    self.program
                        .test_objects
                        .entry(trait_item)
                        .or_default()
                        .insert(object);
                }
            }
        }
    }

    fn generic_param(&self, raw: &WireParam) -> Option<GenericParam> {
        self.item_id(&raw.owner).map(|owner| GenericParam {
            owner,
            index: raw.index,
        })
    }

    fn ty_arg(&self, raw: &WireTyArg) -> TyArg {
        match raw {
            WireTyArg::Type {
                text,
                hash,
                key,
                kind,
            } => TyArg::Type {
                text: text.clone(),
                hash: *hash,
                key: key.as_ref().and_then(|key| self.item_id(key)),
                kind: *kind,
            },
            WireTyArg::Param(source) => self
                .generic_param(source)
                .map_or(TyArg::Opaque, TyArg::Param),
            WireTyArg::Opaque => TyArg::Opaque,
        }
    }
}
