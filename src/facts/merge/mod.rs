mod decls;
mod items;
mod offload;
mod refs;
mod sites;

use rustc_hash::FxHashMap;

use self::offload::OffloadedCode;
use super::load::WorkspacePackages;
use super::program::{File, FileId, Item, ItemId, Program};
use super::tree::{NodeId, NodeKind, Tree};
use crate::wire::{CanonicalKey, CrateFacts, LineCount};

#[derive(Default)]
pub(super) struct Merger {
    pub(super) program: Program,
    pub(super) file_ids: FxHashMap<String, FileId>,
    pub(super) key_to_id: FxHashMap<CanonicalKey, ItemId>,
}

pub(super) fn merge(mut crates: Vec<CrateFacts>, packages: &WorkspacePackages) -> Program {
    crates.sort_by(|a, b| {
        (a.target_kind, a.is_test_harness, &a.package, &a.target_src).cmp(&(
            b.target_kind,
            b.is_test_harness,
            &b.package,
            &b.target_src,
        ))
    });
    super::fold::fold_targets(&mut crates);

    let mut merger = Merger::default();
    merger.merge_modules_and_files(&crates);
    merger.program.has_binary_target = packages.has_binary_target;
    for pkg in &packages.publishable_packages {
        let node = merger.package(pkg);
        merger.program.publishable_packages.insert(node);
    }
    for pkg in &packages.registry_packages {
        let node = merger.package(pkg);
        merger.program.registry_packages.insert(node);
    }
    for pkg in &packages.uncompiled_bin_packages {
        let node = merger.package(pkg);
        merger.program.uncompiled_bin_packages.insert(node);
    }
    for pkg in &packages.dev_only_packages {
        let node = merger.package(pkg);
        merger.program.dev_only_packages.insert(node);
    }
    for pkg in &packages.build_only_packages {
        let node = merger.package(pkg);
        merger.program.build_only_packages.insert(node);
    }
    for (pkg, deps) in &packages.dependencies.workspace_deps {
        let node = merger.package(pkg);
        let deps = deps.iter().map(|dep| merger.package(dep)).collect();
        merger.program.workspace_deps.insert(node, deps);
    }
    for (pkg, features) in &packages.dependencies.dev_only_features {
        let node = merger.package(pkg);
        merger
            .program
            .dev_only_features
            .insert(node, features.clone());
    }

    merger.merge_items(&crates);
    let offloaded = OffloadedCode::of(&crates);
    let (accesses, raw_forwarders, raw_accessors) =
        merger.merge_references_and_clocks(&crates, &offloaded);
    merger.merge_anti_slop_facts(&crates, &offloaded);
    merger.merge_traits(&crates);
    merger.merge_config_and_layers(
        &crates,
        &packages.publishable_packages,
        &packages.registry_packages,
    );
    merger.merge_declarations(&crates);
    merger.merge_bodies(&crates);

    merger.program.forwarders = merger.resolve_forwarders(&raw_forwarders);
    merger.program.wrappers = merger.resolve_wrappers(&raw_accessors);
    refs::relax(&mut merger.program, &accesses);
    merger.merge_instantiations(&crates);
    merger.program.item_ids = merger.key_to_id;
    merger
        .program
        .clock_uses
        .sort_by(|a, b| (a.file, a.line, a.call.as_str()).cmp(&(b.file, b.line, b.call.as_str())));
    merger.program
}

impl Merger {
    pub(super) fn package(&mut self, name: &str) -> NodeId {
        self.program
            .tree
            .child(Tree::root(), NodeKind::Package, name)
    }

    pub(super) fn ensure_module(&mut self, package: NodeId, path: &[String]) -> NodeId {
        let mut node = package;
        for segment in path {
            node = self.program.tree.child(node, NodeKind::Module, segment);
        }
        node
    }

    pub(super) fn file_id(&self, path: Option<&str>) -> Option<FileId> {
        let p = path?;
        self.file_ids.get(p).copied()
    }

    pub(super) fn item_id(&self, key: &CanonicalKey) -> Option<ItemId> {
        self.key_to_id.get(key).copied()
    }

    pub(super) fn register_file(
        &mut self,
        path: &str,
        module: NodeId,
        lines: LineCount,
        generated: bool,
    ) -> FileId {
        if let Some(&id) = self.file_ids.get(path) {
            if let Some(existing) = self.program.files.get_mut(id.index()) {
                existing.generated |= generated;
            }
            return id;
        }
        let id = FileId::new(self.program.files.len());
        self.program.files.push(File {
            path: path.to_owned(),
            module,
            test: false,
            generated,
            prod_lines: lines,
        });
        self.file_ids.insert(path.to_owned(), id);
        id
    }

    /// Whether any enclosing `#[cfg(feature = ...)]` on a raw site is only enabled via dev-deps.
    pub(super) fn has_dev_only_feature(&self, package: NodeId, cfg_features: &[String]) -> bool {
        !cfg_features.is_empty()
            && self
                .program
                .dev_only_features
                .get(&package)
                .is_some_and(|features| {
                    cfg_features
                        .iter()
                        .any(|feature| features.contains(feature))
                })
    }

    /// The file and holder of a production site, `None` for an unknown file or test code.
    pub(super) fn production_site(
        &mut self,
        package: NodeId,
        file: &str,
        module: &[String],
        holder: Option<&CanonicalKey>,
    ) -> Option<(FileId, Option<ItemId>)> {
        if self.program.dev_only_packages.contains(&package) {
            return None;
        }
        let &file = self.file_ids.get(file)?;
        let module = self.ensure_module(package, module);
        let holder = holder.and_then(|key| self.item_id(key));
        let test = self.program.tree.is_test(module)
            || holder
                .and_then(|h| self.program.item(h))
                .is_some_and(Item::is_test);
        (!test).then_some((file, holder))
    }
}
