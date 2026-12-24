use rustc_hash::{FxHashMap, FxHashSet};

use crate::wire::{
    CanonicalKey, CodeKind, CrateFacts, ForwardTarget, RawAccessor, RawBlockingCall, RawBodySize,
    RawBoolArg, RawBoundSite, RawClock, RawClockContext, RawCode, RawCodeLabel, RawConfigField,
    RawConfigUse, RawConversion, RawDetachedTask, RawDispatch, RawEnvGateCall, RawErrorTextMatch,
    RawFieldRead, RawFile, RawForcedClone, RawForwarder, RawGenericParam, RawHeldAcrossAwait,
    RawImportPath, RawInstantiation, RawItem, RawJsonAccess, RawLayerFn, RawLayerType,
    RawLockSection, RawLogSwallow, RawModule, RawNeedlessClone, RawNewPointer, RawPanicSite,
    RawReadParam, RawReexport, RawSourceErasure, RawStubFn, RawSwallowedError, RawTraitImpl,
    RawTraitInfo, RawTupleIndex, References, WireBoundKind, WireLayer, WireLock, WireSection,
    WireTyArg,
};

/// Where an item is defined: file and line.
type Defined = (Option<String>, u32);

/// The `bin:<name>`-style segment a non-library target's facts start with, read off its root
/// module (the driver records the crate root first).
pub(super) fn target_segment(krate: &CrateFacts) -> Option<&str> {
    match krate.modules.first().map(|root| root.path.as_slice()) {
        Some([segment]) if segment.contains(':') => Some(segment),
        _ => None,
    }
}

/// Folds non-library targets into their package's plain namespace where that is safe.
///
/// The driver keys a non-library target's own items under a leading segment (`bin:tool`), so
/// a binary's `mod util` never merges with the library's `mod util`. Most targets do not need
/// it: a lone binary, an integration test, or a target sharing a file with the library through
/// `#[path]`/`include!` defines nothing that disagrees with the package. A target is folded
/// (segment dropped from all its keys and paths) when every item it defines is either unknown to
/// the package so far or already defined at the same file and line, i.e. is the same definition. Targets
/// are visited in crate order (library first), and all passes of one target (normal and
/// `--test`) are decided together so they keep agreeing on keys.
pub(super) fn fold_targets(crates: &mut [CrateFacts]) {
    // Several definitions can share a key (split `impl Foo` blocks), so a key maps to every place
    // it is defined at.
    let mut namespace: FxHashMap<String, FxHashMap<CanonicalKey, FxHashSet<Defined>>> =
        FxHashMap::default();
    let mut target_index: FxHashMap<(String, String), usize> = FxHashMap::default();
    let mut groups: Vec<(String, String, Vec<usize>)> = Vec::new();
    for (idx, krate) in crates.iter().enumerate() {
        match target_segment(krate) {
            None => {
                let pkg_ns = namespace.entry(krate.package.clone()).or_default();
                for item in &krate.items {
                    pkg_ns
                        .entry(item.key.clone())
                        .or_default()
                        .insert((item.file.clone(), item.line));
                }
            }
            Some(segment) => {
                let key = (krate.package.clone(), segment.to_owned());
                if let Some(&group_idx) = target_index.get(&key) {
                    if let Some((_, _, indices)) = groups.get_mut(group_idx) {
                        indices.push(idx);
                    }
                } else {
                    let group_idx = groups.len();
                    target_index.insert(key, group_idx);
                    groups.push((krate.package.clone(), segment.to_owned(), vec![idx]));
                }
            }
        }
    }

    let mut to_unsegment: Vec<Option<String>> = vec![None; crates.len()];
    for (package, segment, indices) in groups {
        let items: Vec<(CanonicalKey, Defined)> = indices
            .iter()
            .filter_map(|&idx| crates.get(idx))
            .flat_map(|k| &k.items)
            .map(|item| {
                let mut key = item.key.clone();
                unsegment_key(&mut key, &package, &segment);
                (key, (item.file.clone(), item.line))
            })
            .collect();
        let pkg_ns = namespace.get(&package);
        let agrees = items.iter().all(|(key, at)| {
            pkg_ns
                .and_then(|ns| ns.get(key))
                .is_none_or(|known| known.contains(at))
        });
        if agrees {
            let pkg_ns = namespace.entry(package).or_default();
            for (key, at) in items {
                pkg_ns.entry(key).or_default().insert(at);
            }
            for idx in indices {
                if let Some(slot) = to_unsegment.get_mut(idx) {
                    *slot = Some(segment.clone());
                }
            }
        }
    }

    for (krate, segment) in crates.iter_mut().zip(to_unsegment) {
        if let Some(segment) = segment {
            rekey_crate(krate, Some(&segment), None);
        }
    }
}

/// Moves the own items of `krate`, a test unit, to `package` and its leading `segment`; for the
/// test build of a crate, those of its normal build (`None` for a library's segment).
pub(super) fn assign_package(krate: &mut CrateFacts, package: &str, segment: Option<&str>) {
    let own_segment = target_segment(krate).map(str::to_owned);
    rekey_crate(krate, own_segment.as_deref(), Some((package, segment)));
    package.clone_into(&mut krate.package);
}

fn unsegment_path(path: &mut Vec<String>, segment: &str) {
    if path.first().is_some_and(|first| first == segment) {
        path.remove(0);
    }
}

fn unsegment_key(key: &mut CanonicalKey, package: &str, segment: &str) {
    if key.package == package {
        unsegment_path(&mut key.module, segment);
    }
}

/// Moves a target's own items out of its leading segment and, with `target`, into another
/// package and segment.
struct Rekeyer<'a> {
    package: &'a str,
    segment: Option<&'a str>,
    target: Option<(&'a str, Option<&'a str>)>,
}

impl<'a> Rekeyer<'a> {
    const fn new(
        package: &'a str,
        segment: Option<&'a str>,
        target: Option<(&'a str, Option<&'a str>)>,
    ) -> Self {
        Self {
            package,
            segment,
            target,
        }
    }
}

impl Rekeyer<'_> {
    fn path(&self, path: &mut Vec<String>) {
        if let Some(segment) = self.segment {
            unsegment_path(path, segment);
        }
        if let Some((_, Some(segment))) = self.target {
            path.insert(0, segment.to_owned());
        }
    }

    fn key(&self, key: &mut CanonicalKey) {
        self.owned(&mut key.package, &mut key.module);
    }

    fn owned(&self, package: &mut String, path: &mut Vec<String>) {
        if package == self.package {
            self.path(path);
            if let Some((target, _)) = self.target {
                target.clone_into(package);
            }
        }
    }

    fn keys(&self, list: &mut [CanonicalKey]) {
        for key in list {
            self.key(key);
        }
    }

    fn site(&self, module: &mut Vec<String>, holder: &mut Option<CanonicalKey>) {
        self.path(module);
        if let Some(holder) = holder {
            self.key(holder);
        }
    }

    fn modules(&self, modules: &mut [RawModule], files: &mut [RawFile]) {
        for module in modules {
            self.path(&mut module.path);
        }
        for file in files {
            self.path(&mut file.module);
        }
    }

    fn items(&self, items: &mut [RawItem]) {
        for RawItem {
            key: item_key,
            owner,
            parent,
            file: _,
            line: _,
            column: _,
            flags: _,
            field: _,
            crate_allow: _,
            visibility: _,
            vis_scope,
            cfg_features: _,
            pub_at: _,
            extent: _,
            sig_types,
        } in items
        {
            self.key(item_key);
            self.path(owner);
            if let Some(parent) = parent {
                self.key(parent);
            }
            if let Some(scope) = vis_scope {
                self.path(scope);
            }
            self.keys(sig_types);
        }
    }

    fn calls(
        &self,
        references: &mut References,
        dispatches: &mut [RawDispatch],
        panic_sites: &mut [RawPanicSite],
        lock_sections: &mut [RawLockSection],
    ) {
        for module in &mut references.modules {
            self.path(module);
        }
        self.keys(&mut references.keys);
        for raw in dispatches {
            self.key(&mut raw.holder);
            self.key(&mut raw.callee);
        }
        for raw in panic_sites {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in lock_sections {
            self.site(&mut raw.module, &mut raw.holder);
            if let WireLock::Field { field, .. } = &mut raw.lock {
                self.key(field);
            }
            match &mut raw.verdict {
                WireSection::Clean { callees } | WireSection::Unknown { callees, .. } => {
                    self.keys(callees);
                }
            }
        }
    }

    fn generics(
        &self,
        generic_params: &mut [RawGenericParam],
        instantiations: &mut [RawInstantiation],
        bound_sites: &mut [RawBoundSite],
    ) {
        for raw in generic_params {
            self.key(&mut raw.param.owner);
        }
        for raw in instantiations {
            self.key(&mut raw.param.owner);
            self.site(&mut raw.module, &mut raw.holder);
            match &mut raw.arg {
                WireTyArg::Type { key: arg, .. } => {
                    if let Some(arg) = arg {
                        self.key(arg);
                    }
                }
                WireTyArg::Param(source) => self.key(&mut source.owner),
                WireTyArg::Opaque => {}
            }
        }
        for raw in bound_sites {
            self.key(&mut raw.trait_key);
            self.site(&mut raw.module, &mut raw.holder);
            match &mut raw.kind {
                WireBoundKind::Param(bounded) => self.key(&mut bounded.owner),
                WireBoundKind::Dyn(WireTyArg::Type { key: arg, .. }) => {
                    if let Some(arg) = arg {
                        self.key(arg);
                    }
                }
                WireBoundKind::Dyn(WireTyArg::Param(source)) => self.key(&mut source.owner),
                WireBoundKind::Dyn(WireTyArg::Opaque) | WireBoundKind::Untracked => {}
            }
        }
    }

    fn layer(&self, layer: &mut WireLayer) {
        match layer {
            WireLayer::Type(key) | WireLayer::Trait(key) => self.key(key),
            WireLayer::Module {
                package: owner,
                path,
            } => self.owned(owner, path),
        }
    }

    fn clocks_and_errors(
        &self,
        clocks: &mut [RawClock],
        clock_contexts: &mut [RawClockContext],
        env_gate_calls: &mut [RawEnvGateCall],
        swallowed_errors: &mut [RawSwallowedError],
        blocking_calls: &mut [RawBlockingCall],
        log_swallows: &mut [RawLogSwallow],
    ) {
        for raw in clocks {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in clock_contexts {
            self.key(&mut raw.holder);
        }
        for raw in env_gate_calls {
            self.key(&mut raw.test);
            self.key(&mut raw.helper);
        }
        for raw in swallowed_errors {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in blocking_calls {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in log_swallows {
            self.site(&mut raw.module, &mut raw.holder);
        }
    }

    fn sites(
        &self,
        source_erasures: &mut [RawSourceErasure],
        detached_tasks: &mut [RawDetachedTask],
        held_across_await: &mut [RawHeldAcrossAwait],
        bool_args: &mut [RawBoolArg],
        error_text_matches: &mut [RawErrorTextMatch],
        tuple_indexes: &mut [RawTupleIndex],
    ) {
        for raw in source_erasures {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in detached_tasks {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in held_across_await {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in bool_args {
            self.site(&mut raw.module, &mut raw.holder);
            self.key(&mut raw.callee);
        }
        for raw in error_text_matches {
            self.site(&mut raw.module, &mut raw.holder);
            self.key(&mut raw.producer);
        }
        for raw in tuple_indexes {
            self.site(&mut raw.module, &mut raw.holder);
            self.key(&mut raw.callee);
        }
    }

    fn error_text_helpers(
        &self,
        error_text_calls: &mut [crate::wire::RawErrorTextCall],
        error_text_param_matches: &mut [crate::wire::RawErrorTextParamMatch],
    ) {
        for raw in error_text_calls {
            self.site(&mut raw.module, &mut raw.holder);
            self.key(&mut raw.callee);
            self.key(&mut raw.producer);
        }
        for raw in error_text_param_matches {
            self.site(&mut raw.module, &mut raw.holder);
            self.key(&mut raw.callee);
        }
    }

    fn wrappers_and_traits(
        &self,
        forwarders: &mut [RawForwarder],
        accessors: &mut [RawAccessor],
        traits: &mut [RawTraitInfo],
        trait_impls: &mut [RawTraitImpl],
        reexports: &mut [RawReexport],
        import_paths: &mut [RawImportPath],
    ) {
        for raw in forwarders {
            self.key(&mut raw.item);
            if let ForwardTarget::Workspace(target) = &mut raw.target {
                self.key(target);
            }
            self.keys(&mut raw.fields);
        }
        for raw in accessors {
            self.key(&mut raw.item);
            self.keys(&mut raw.lent);
            self.keys(&mut raw.copied);
            self.keys(&mut raw.stored);
        }
        for raw in traits {
            self.key(&mut raw.key);
        }
        for raw in trait_impls {
            self.key(&mut raw.impl_key);
            self.key(&mut raw.trait_key);
            raw.self_key.iter_mut().for_each(|k| self.key(k));
        }
        for raw in reexports {
            self.path(&mut raw.module);
            raw.alias.iter_mut().for_each(|k| self.key(k));
            raw.target.iter_mut().for_each(|k| self.key(k));
        }
        for raw in import_paths {
            self.path(&mut raw.module);
            self.key(&mut raw.target);
        }
    }

    fn config_and_layers(
        &self,
        config_fields: &mut [RawConfigField],
        field_reads: &mut [RawFieldRead],
        config_uses: &mut [RawConfigUse],
        layer_fns: &mut [RawLayerFn],
        layer_types: &mut [RawLayerType],
        conversions: &mut [RawConversion],
    ) {
        for raw in config_fields {
            self.key(&mut raw.field);
            self.key(&mut raw.owner);
            self.keys(&mut raw.nested);
        }
        for raw in field_reads {
            self.key(&mut raw.field);
        }
        for raw in config_uses {
            self.key(&mut raw.owner);
        }
        for raw in layer_fns {
            self.key(&mut raw.item);
            self.layer(&mut raw.layer);
            if let Some((target, layer)) = &mut raw.target {
                self.key(target);
                self.layer(layer);
            }
            self.keys(&mut raw.sig_types);
        }
        for raw in layer_types {
            self.key(&mut raw.key);
        }
        for raw in conversions {
            self.key(&mut raw.target);
        }
    }

    fn ownership(
        &self,
        needless: &mut [RawNeedlessClone],
        forced: &mut [RawForcedClone],
        pointers: &mut [RawNewPointer],
    ) {
        for raw in needless {
            self.site(&mut raw.module, &mut raw.holder);
            self.keys(&mut raw.hand_cloned);
        }
        for raw in forced {
            self.site(&mut raw.module, &mut raw.holder);
            self.key(&mut raw.callee);
            self.keys(&mut raw.hand_cloned);
        }
        for raw in pointers {
            self.site(&mut raw.module, &mut raw.holder);
        }
    }

    fn signatures(
        &self,
        params: &mut [RawReadParam],
        fn_values: &mut [CanonicalKey],
        faithful_clones: &mut [CanonicalKey],
    ) {
        for raw in params {
            self.key(&mut raw.function);
        }
        self.keys(fn_values);
        self.keys(faithful_clones);
    }

    /// The paths of the target's own items start with the crate, not the target, from here on.
    fn labels(&self, labels: &mut [RawCodeLabel]) {
        let Some((own, (_, krate))) = self
            .segment
            .and_then(|own| Some((own, own.split_once(':')?)))
        else {
            return;
        };
        let (from, to) = (format!("{own}::"), format!("{krate}::"));
        for RawCodeLabel(kind, text) in labels {
            if *kind != CodeKind::Literal && text.contains(&from) {
                *text = text.replace(&from, &to);
            }
        }
    }

    fn misc(
        &self,
        derive_used: &mut [CanonicalKey],
        json_accesses: &mut [RawJsonAccess],
        stub_fns: &mut [RawStubFn],
        body_sizes: &mut [RawBodySize],
        codes: &mut [RawCode],
    ) {
        self.keys(derive_used);
        for raw in json_accesses {
            self.site(&mut raw.module, &mut raw.holder);
        }
        for raw in stub_fns {
            self.path(&mut raw.module);
            self.key(&mut raw.item);
        }
        for raw in body_sizes {
            self.key(&mut raw.item);
        }
        for raw in codes {
            self.key(&mut raw.item);
        }
    }
}

fn rekey_crate(
    krate: &mut CrateFacts,
    segment: Option<&str>,
    target: Option<(&str, Option<&str>)>,
) {
    let CrateFacts {
        wire_version: _,
        package,
        target_src: _,
        role: _,
        target_kind: _,
        is_test_harness: _,
        modules,
        files,
        items,
        references,
        forwarders,
        accessors,
        clocks,
        clock_contexts,
        env_gate_calls,
        swallowed_errors,
        blocking_calls,
        error_text_matches,
        error_text_calls,
        error_text_param_matches,
        traits,
        trait_impls,
        derive_used,
        log_swallows,
        source_erasures,
        needless_clones,
        forced_clones,
        read_params,
        fn_values,
        new_pointers,
        pointer_types: _,
        faithful_clones,
        detached_tasks,
        held_across_await,
        stub_fns,
        config_fields,
        field_reads,
        config_uses,
        layer_fns,
        layer_types,
        conversions,
        reexports,
        import_paths,
        bool_args,
        body_sizes,
        code_labels,
        codes,
        tuple_indexes,
        panic_sites,
        lock_sections,
        dispatches,
        generic_params,
        instantiations,
        bound_sites,
        json_accesses,
    } = krate;
    let u = Rekeyer::new(package, segment, target);

    u.modules(modules, files);
    u.items(items);
    u.calls(references, dispatches, panic_sites, lock_sections);
    u.generics(generic_params, instantiations, bound_sites);
    u.clocks_and_errors(
        clocks,
        clock_contexts,
        env_gate_calls,
        swallowed_errors,
        blocking_calls,
        log_swallows,
    );
    u.sites(
        source_erasures,
        detached_tasks,
        held_across_await,
        bool_args,
        error_text_matches,
        tuple_indexes,
    );
    u.error_text_helpers(error_text_calls, error_text_param_matches);
    u.wrappers_and_traits(
        forwarders,
        accessors,
        traits,
        trait_impls,
        reexports,
        import_paths,
    );
    u.config_and_layers(
        config_fields,
        field_reads,
        config_uses,
        layer_fns,
        layer_types,
        conversions,
    );
    u.misc(derive_used, json_accesses, stub_fns, body_sizes, codes);
    u.labels(code_labels);
    u.ownership(needless_clones, forced_clones, new_pointers);
    u.signatures(read_params, fn_values, faithful_clones);
}

#[cfg(test)]
mod tests {
    use super::fold_targets;
    use crate::wire::{
        CanonicalKey, CrateFacts, ItemFlags, RawItem, RawModule, TargetKind, WireItemKind, WireVis,
    };

    #[test]
    fn fold_targets_unsegments_item_vis_scope() {
        let mut crates = vec![CrateFacts {
            package: "app".to_owned(),
            target_kind: TargetKind::Bin,
            modules: vec![RawModule {
                path: vec!["bin:app".to_owned()],
                file: Some("src/main.rs".to_owned()),
                lines: 10,
                generated: false,
                inline_in_file: None,
                test_only: false,
                declared: None,
            }],
            items: vec![RawItem {
                key: CanonicalKey {
                    package: "app".to_owned(),
                    module: vec!["bin:app".to_owned(), "inner".to_owned()],
                    kind: WireItemKind::Function,
                    name: "helper".to_owned(),
                },
                owner: vec!["bin:app".to_owned(), "inner".to_owned()],
                parent: None,
                file: Some("src/inner.rs".to_owned()),
                line: 3,
                column: 1,
                flags: ItemFlags::EMPTY,
                field: None,
                crate_allow: None,
                visibility: WireVis::Restricted,
                vis_scope: Some(vec!["bin:app".to_owned(), "inner".to_owned()]),
                cfg_features: Vec::new(),
                pub_at: None,
                extent: None,
                sig_types: Vec::new(),
            }],
            ..CrateFacts::default()
        }];

        fold_targets(&mut crates);

        let item = &crates[0].items[0];
        assert_eq!(item.key.module, vec!["inner"]);
        assert_eq!(item.owner, vec!["inner"]);
        assert_eq!(item.vis_scope, Some(vec!["inner".to_owned()]));
    }
}
