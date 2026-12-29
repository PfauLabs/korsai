use rustc_hash::{FxHashMap, FxHashSet};

use super::Merger;
use crate::facts::program::{FileId, Gate, Item, ItemFlags, ItemId, ItemKind};
use crate::facts::tree::{NodeId, NodeKind};
use crate::wire::{CanonicalKey, CrateFacts, LineCount, RawItem, Role, TargetKind};

#[derive(Clone, Copy, Default)]
struct SeenPasses {
    prod: bool,
    test: bool,
}

impl SeenPasses {
    fn record(&mut self, is_test: bool) {
        if is_test {
            self.test = true;
        } else {
            self.prod = true;
        }
    }

    fn is_test_only(self) -> bool {
        self.test && !self.prod
    }
}

struct ItemGateFacts<'a> {
    parent: Option<&'a CanonicalKey>,
    in_normal_role: bool,
    in_prod_pass: bool,
    own_test: bool,
}

impl Merger {
    pub(super) fn merge_modules_and_files(&mut self, crates: &[CrateFacts]) {
        let mut module_passes: FxHashMap<NodeId, SeenPasses> = FxHashMap::default();
        let mut file_passes: FxHashMap<FileId, SeenPasses> = FxHashMap::default();
        let mut inline_mods: FxHashMap<NodeId, (&str, LineCount)> = FxHashMap::default();

        for krate in crates {
            let non_prod_unit = !krate.is_production_unit();
            let package = self.package(&krate.package);
            for module in &krate.modules {
                let node = self.ensure_module(package, &module.path);
                let test = non_prod_unit || module.test_only;
                module_passes.entry(node).or_default().record(test);
                if let Some(declared) = &module.declared {
                    self.program
                        .module_declarations
                        .entry(node)
                        .or_default()
                        .insert(declared.clone());
                }
                if let Some((ref file_path, span_lines)) = module.inline_in_file {
                    inline_mods
                        .entry(node)
                        .or_insert((file_path.as_str(), span_lines));
                }
                if let Some(path) = &module.file {
                    let file_id = self.register_file(path, node, module.lines, module.generated);
                    file_passes.entry(file_id).or_default().record(test);
                }
            }
            for file in &krate.files {
                let node = self.ensure_module(package, &file.module);
                let test = non_prod_unit || file.test;
                let file_id = self.register_file(&file.path, node, file.lines, file.generated);
                file_passes.entry(file_id).or_default().record(test);
            }
        }

        for node in self.program.tree.ids() {
            let passes = module_passes.get(&node).copied().unwrap_or_default();
            if self
                .program
                .tree
                .node(node)
                .is_some_and(|node| node.kind == NodeKind::Module)
            {
                self.program.tree.set_test(node, passes.is_test_only());
            }
        }
        for (index, file) in self.program.files.iter_mut().enumerate() {
            let id = FileId::new(index);
            let passes = file_passes.get(&id).copied().unwrap_or_default();
            file.test = passes.is_test_only() || self.program.tree.is_test(file.module);
        }

        // Subtract top-level inline `#[cfg(test)]` module lines from each file's `prod_lines`.
        for (node, (file_path, span_lines)) in inline_mods {
            let is_top_level_test_mod = self.program.tree.node(node).is_some_and(|node| node.test)
                && self
                    .program
                    .tree
                    .parent(node)
                    .is_none_or(|parent| !self.program.tree.is_test(parent));
            if is_top_level_test_mod
                && let Some(&file_id) = self.file_ids.get(file_path)
                && let Some(file) = self.program.files.get_mut(file_id.index())
            {
                let lines = &mut file.prod_lines;
                lines.code = lines.code.saturating_sub(span_lines.code);
                lines.blank = lines.blank.saturating_sub(span_lines.blank);
                lines.comment = lines.comment.saturating_sub(span_lines.comment);
            }
        }
    }

    pub(super) fn merge_items(&mut self, crates: &[CrateFacts]) {
        let mut gate_facts: Vec<ItemGateFacts<'_>> = Vec::new();

        for krate in crates {
            let role = krate.role.unwrap_or(Role::Normal);
            let package = self.package(&krate.package);
            for item in &krate.items {
                let id = if let Some(&existing) = self.key_to_id.get(&item.key) {
                    self.merge_existing_item(existing, package, item, krate.target_kind);
                    existing
                } else {
                    let owner = self.ensure_module(package, &item.owner);
                    let vis_scope = item
                        .vis_scope
                        .as_deref()
                        .map(|scope| self.ensure_module(package, scope));
                    let file = self.file_id(item.file.as_deref());
                    let id = ItemId::new(self.program.items.len());
                    self.program.items.push(Item {
                        name: item.key.name.clone(),
                        owner,
                        kind: item.key.kind,
                        parent: None,
                        file,
                        line: item.line,
                        column: item.column,
                        flags: item.flags,
                        gate: Gate::Production,
                        field: item.field,
                        crate_allow: item.crate_allow.clone(),
                        visibility: item.visibility,
                        vis_scope,
                        cfg_features: item.cfg_features.clone(),
                        pub_at: item.pub_at,
                        extent: item.extent,
                        in_lib: krate.target_kind == TargetKind::Lib,
                    });
                    self.key_to_id.insert(item.key.clone(), id);
                    gate_facts.push(ItemGateFacts {
                        parent: item.parent.as_ref(),
                        in_normal_role: false,
                        in_prod_pass: false,
                        own_test: false,
                    });
                    id
                };
                if let Some(facts) = gate_facts.get_mut(id.index()) {
                    let own_test = item.flags.contains(ItemFlags::OWN_TEST);
                    if role == Role::Normal {
                        facts.in_normal_role = true;
                        if !krate.is_test_harness && !own_test {
                            facts.in_prod_pass = true;
                        }
                    }
                    facts.own_test |= own_test;
                }
            }
        }

        let mut children_of: Vec<Vec<ItemId>> = vec![Vec::new(); self.program.items.len()];
        let mut with_members: FxHashSet<ItemId> = FxHashSet::default();
        for (index, facts) in gate_facts.iter().enumerate() {
            if let Some(parent_id) = facts.parent.and_then(|key| self.item_id(key))
                && let Some(item) = self.program.items.get_mut(index)
            {
                item.parent = Some(parent_id);
                let child_id = ItemId::new(index);
                if let Some(siblings) = children_of.get_mut(parent_id.index()) {
                    siblings.push(child_id);
                }
                if matches!(item.kind, ItemKind::Field | ItemKind::Variant) {
                    with_members.insert(parent_id);
                }
            }
        }
        self.program.children_of = children_of;
        self.program.with_members = with_members;

        self.settle_item_gates(&gate_facts);
    }

    fn merge_existing_item(
        &mut self,
        existing: ItemId,
        package: NodeId,
        item: &RawItem,
        target_kind: TargetKind,
    ) {
        let needs_vis_scope = self
            .program
            .items
            .get(existing.index())
            .is_some_and(|entry| entry.vis_scope.is_none());
        let vis_scope = if needs_vis_scope {
            item.vis_scope
                .as_deref()
                .map(|scope| self.ensure_module(package, scope))
        } else {
            None
        };
        let Some(entry) = self.program.items.get_mut(existing.index()) else {
            return;
        };
        entry.flags |= item.flags;
        if entry.crate_allow.is_none() {
            entry.crate_allow.clone_from(&item.crate_allow);
        }
        if let (Some(dst), Some(src)) = (entry.field.as_mut(), item.field) {
            dst.may_escape |= src.may_escape;
        }
        entry.in_lib |= target_kind == TargetKind::Lib;
        entry.pub_at = entry.pub_at.or(item.pub_at);
        entry.extent = entry.extent.or(item.extent);
        if entry.vis_scope.is_none() {
            entry.vis_scope = vis_scope;
        }
        // Definitions that share a key (`connect` of `impl Client<A>` and of `impl Client<B>`)
        // need on only the features that every one of them needs.
        entry
            .cfg_features
            .retain(|feature| item.cfg_features.contains(feature));
    }

    fn settle_item_gates(&mut self, gate_facts: &[ItemGateFacts<'_>]) {
        let initial_test: Vec<bool> = self
            .program
            .items
            .iter()
            .zip(gate_facts)
            .map(|(item, facts)| {
                let scope_test = self.program.tree.is_test(item.owner) || !facts.in_normal_role;
                facts.own_test || !facts.in_prod_pass || scope_test
            })
            .collect();
        let gates: Vec<Gate> = self
            .program
            .items
            .iter()
            .zip(gate_facts)
            .enumerate()
            .map(|(idx, (item, facts))| {
                let scope_test = self.program.tree.is_test(item.owner) || !facts.in_normal_role;
                if scope_test {
                    Gate::TestScope
                } else if initial_test.get(idx).copied().unwrap_or(false)
                    || has_test_ancestor(&self.program.items, &initial_test, item.parent)
                {
                    Gate::TestItem
                } else {
                    Gate::Production
                }
            })
            .collect();
        for (item, gate) in self.program.items.iter_mut().zip(gates) {
            item.gate = gate;
        }
    }
}

fn has_test_ancestor(items: &[Item], initial_test: &[bool], mut cursor: Option<ItemId>) -> bool {
    for _ in 0..16 {
        let Some(parent) = cursor else {
            return false;
        };
        if initial_test.get(parent.index()).copied().unwrap_or(false) {
            return true;
        }
        cursor = items.get(parent.index()).and_then(|p| p.parent);
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::facts::load::{Dependencies, WorkspacePackages};
    use crate::wire::{
        CanonicalKey, CrateFacts, ItemFlags, LineCount, RawItem, RawModule, Role, WireItemKind,
        WireVis,
    };

    fn connect(line: u32, cfg_features: &[&str]) -> RawItem {
        let key = CanonicalKey {
            package: "app".to_owned(),
            module: Vec::new(),
            kind: WireItemKind::Function,
            name: "Client::connect".to_owned(),
        };
        RawItem {
            owner: Vec::new(),
            key,
            parent: None,
            file: Some("src/lib.rs".to_owned()),
            line,
            column: 5,
            flags: ItemFlags::EMPTY,
            field: None,
            crate_allow: None,
            visibility: WireVis::Public,
            vis_scope: None,
            cfg_features: cfg_features.iter().map(|&f| f.to_owned()).collect(),
            pub_at: None,
            extent: None,
            sig_types: Vec::new(),
        }
    }

    /// `impl Client<Real> { pub fn connect() }` beside
    /// `#[cfg(feature = "testing")] impl Client<Mock> { pub fn connect() }`: one key, two
    /// definitions, and only one of them needs the dev-only feature.
    fn dev_only_gate(items: Vec<RawItem>) -> Option<String> {
        let krate = CrateFacts {
            package: "app".to_owned(),
            target_src: "src/lib.rs".to_owned(),
            role: Some(Role::Normal),
            modules: vec![RawModule {
                path: Vec::new(),
                file: Some("src/lib.rs".to_owned()),
                lines: LineCount::default(),
                generated: false,
                inline_in_file: None,
                test_only: false,
                declared: None,
            }],
            items,
            ..CrateFacts::default()
        };
        let dependencies = Dependencies {
            workspace_deps: BTreeMap::new(),
            dev_only_features: BTreeMap::from([(
                "app".to_owned(),
                BTreeSet::from(["testing".to_owned()]),
            )]),
        };
        let packages = WorkspacePackages {
            dependencies,
            ..WorkspacePackages::default()
        };
        let program = super::super::merge(vec![krate], &packages);
        let id = program.item_ids.values().next().copied()?;
        program.dev_only_gate(id).map(str::to_owned)
    }

    #[test]
    fn a_key_shared_by_definitions_is_gated_only_by_features_all_of_them_need() {
        assert_eq!(
            dev_only_gate(vec![connect(3, &[]), connect(9, &["testing"])]),
            None
        );
        assert_eq!(
            dev_only_gate(vec![connect(9, &["testing"]), connect(3, &[])]),
            None
        );
        assert_eq!(
            dev_only_gate(vec![connect(3, &["testing"]), connect(9, &["testing"])]).as_deref(),
            Some("testing")
        );
    }
}
