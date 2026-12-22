use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::Merger;
use crate::facts::program::{
    Callee, ClockContext, ClockUse, FileId, Forwarder, Item, ItemId, ItemKind, Program, RefFlags,
    Reference, Wrapper,
};
use crate::facts::tree::NodeId;
use crate::wire::{
    CanonicalKey, ClockContextKind, CrateFacts, ForwardTarget, RawAccessor, RawForwarder, RawRef,
    Role, WireAccess,
};

type RefDedupKey = (
    FileId,
    u32,
    NodeId,
    Option<ItemId>,
    ItemId,
    WireAccess,
    Option<WireAccess>,
    bool,
    bool,
);

#[derive(Default)]
struct ClockAccum<'a> {
    seen_clocks: HashSet<(FileId, u32, Option<ItemId>, &'a str)>,
    contexts: BTreeMap<(ItemId, ClockContextKind), String>,
    env_gate_calls: BTreeSet<(ItemId, ItemId)>,
}

struct RefAccum {
    seen_prod: HashSet<RefDedupKey>,
    seen_all: HashSet<(RefDedupKey, bool)>,
    entries: Vec<(Reference, WireAccess)>,
    unindexed_cross_pkg: BTreeMap<(NodeId, NodeId), BTreeSet<CanonicalKey>>,
}

impl Merger {
    pub(super) fn merge_references_and_clocks<'a>(
        &mut self,
        crates: &'a [CrateFacts],
    ) -> (Vec<WireAccess>, Vec<&'a RawForwarder>, Vec<&'a RawAccessor>) {
        let prod_refs: usize = crates
            .iter()
            .filter(|k| k.is_production_unit())
            .map(|k| k.references.len())
            .sum();
        let total_refs: usize = crates.iter().map(|k| k.references.len()).sum();
        let mut refs = RefAccum {
            seen_prod: HashSet::with_capacity(prod_refs),
            seen_all: HashSet::with_capacity(total_refs),
            entries: Vec::with_capacity(prod_refs),
            unindexed_cross_pkg: BTreeMap::new(),
        };
        let mut clocks = ClockAccum::default();
        let mut raw_forwarders: Vec<&'a RawForwarder> = Vec::new();
        let mut raw_accessors: Vec<&'a RawAccessor> = Vec::new();

        let targets_with_prod: HashSet<(&str, &str)> = crates
            .iter()
            .filter(|k| k.is_production_unit())
            .map(|k| (k.package.as_str(), k.target_src.as_str()))
            .collect();

        for krate in crates {
            let role = krate.role.unwrap_or(Role::Normal);
            let has_prod_pass =
                targets_with_prod.contains(&(krate.package.as_str(), krate.target_src.as_str()));
            let package = self.package(&krate.package);
            self.merge_crate_refs(krate, role, has_prod_pass, package, &mut refs);
            raw_forwarders.extend(krate.forwarders.iter());
            raw_accessors.extend(krate.accessors.iter());
            self.merge_crate_clocks(krate, role, package, &mut clocks);
        }

        self.program.clock_contexts = clocks
            .contexts
            .into_iter()
            .map(|((holder, kind), call)| ClockContext { holder, kind, call })
            .collect();
        self.program.env_gate_calls = clocks.env_gate_calls.into_iter().collect();

        self.program.unindexed_cross_pkg_refs = refs
            .unindexed_cross_pkg
            .into_iter()
            .map(|(pair, targets)| (pair, targets.len()))
            .collect();
        refs.entries
            .sort_by_key(|(reference, _)| (reference.file, reference.line));
        let (references, accesses): (Vec<Reference>, Vec<WireAccess>) =
            refs.entries.into_iter().unzip();
        self.program.references = references;
        (accesses, raw_forwarders, raw_accessors)
    }

    fn merge_crate_refs(
        &mut self,
        krate: &CrateFacts,
        role: Role,
        has_prod_pass: bool,
        package: NodeId,
        accum: &mut RefAccum,
    ) {
        let unit_is_test = role != Role::Normal || (krate.is_test_harness && has_prod_pass);
        for raw in &krate.references {
            let Some(item_id) = self.item_id(&raw.item) else {
                self.record_unindexed_cross_pkg_ref(krate, unit_is_test, package, raw, accum);
                continue;
            };
            let Some(&file_id) = self.file_ids.get(&raw.file) else {
                continue;
            };
            let from = self.ensure_module(package, &raw.from);
            let holder = raw.holder.as_ref().and_then(|key| self.item_id(key));
            let dedup_key: RefDedupKey = (
                file_id,
                raw.line,
                from,
                holder,
                item_id,
                raw.access,
                raw.result,
                raw.flags.contains(RefFlags::FOREIGN_MACRO),
                raw.flags.contains(RefFlags::IN_ASYNC),
            );
            if role == Role::Normal && krate.is_test_harness && accum.seen_prod.contains(&dedup_key)
            {
                continue;
            }
            // Under `--test`, a reference absent from the target's production pass is test-only.
            let test = role != Role::Normal
                || (krate.is_test_harness && has_prod_pass)
                || raw.flags.contains(RefFlags::TEST)
                || self.program.tree.is_test(from)
                || holder
                    .and_then(|h| self.program.item(h))
                    .is_some_and(Item::is_test);
            if !test {
                accum.seen_prod.insert(dedup_key);
            }
            if !accum.seen_all.insert((dedup_key, test)) {
                continue;
            }
            let copies = field_copies(&self.program, item_id, raw.access);
            let mut flags = raw.flags;
            flags.set(RefFlags::TEST, test);
            let reference = Reference {
                file: file_id,
                line: raw.line,
                column: raw.column,
                from,
                holder,
                item: item_id,
                copies,
                flags,
                unit: krate.target_kind,
            };
            accum
                .entries
                .push((reference, raw.result.unwrap_or(raw.access)));
        }
    }

    fn record_unindexed_cross_pkg_ref(
        &mut self,
        krate: &CrateFacts,
        unit_is_test: bool,
        package: NodeId,
        raw: &RawRef,
        accum: &mut RefAccum,
    ) {
        if unit_is_test
            || raw.item.package == krate.package
            || raw.flags.contains(RefFlags::TEST)
            || !self.file_ids.contains_key(&raw.file)
        {
            return;
        }
        let from = self.ensure_module(package, &raw.from);
        let holder = raw.holder.as_ref().and_then(|key| self.item_id(key));
        if self.program.tree.is_test(from)
            || holder
                .and_then(|h| self.program.item(h))
                .is_some_and(Item::is_test)
        {
            return;
        }
        let dep = self.package(&raw.item.package);
        if package != dep {
            accum
                .unindexed_cross_pkg
                .entry((package, dep))
                .or_default()
                .insert(raw.item.clone());
        }
    }

    fn merge_crate_clocks<'a>(
        &mut self,
        krate: &'a CrateFacts,
        role: Role,
        package: NodeId,
        accum: &mut ClockAccum<'a>,
    ) {
        for context in &krate.clock_contexts {
            let Some(holder) = self.item_id(&context.holder) else {
                continue;
            };
            accum
                .contexts
                .entry((holder, context.kind))
                .and_modify(|existing| {
                    if context.call < *existing {
                        existing.clone_from(&context.call);
                    }
                })
                .or_insert_with(|| context.call.clone());
        }
        for gate in &krate.env_gate_calls {
            if let (Some(test), Some(helper)) =
                (self.item_id(&gate.test), self.item_id(&gate.helper))
            {
                accum.env_gate_calls.insert((test, helper));
            }
        }
        for clock in &krate.clocks {
            let Some(&file_id) = self.file_ids.get(&clock.file) else {
                continue;
            };
            let module = self.ensure_module(package, &clock.module);
            let holder = clock.holder.as_ref().and_then(|key| self.item_id(key));
            let is_test_clock = clock.in_test
                || role == Role::Test
                || self.program.tree.is_test(module)
                || holder
                    .and_then(|h| self.program.item(h))
                    .is_some_and(Item::is_test);
            if !is_test_clock {
                continue;
            }
            if accum
                .seen_clocks
                .insert((file_id, clock.line, holder, clock.call.as_str()))
            {
                self.program.clock_uses.push(ClockUse {
                    file: file_id,
                    line: clock.line,
                    column: clock.column,
                    end: clock.end,
                    holder,
                    call: clock.call.clone(),
                    is_now: clock.is_now,
                });
            }
        }
    }

    /// One forwarder per function, by item; one whose keys do not resolve is left out.
    pub(super) fn resolve_forwarders(&self, raw_forwarders: &[&RawForwarder]) -> Vec<Forwarder> {
        let mut forwarders: Vec<Forwarder> = raw_forwarders
            .iter()
            .filter_map(|raw| {
                let target = match &raw.target {
                    ForwardTarget::Workspace(key) => Callee::Workspace(self.item_id(key)?),
                    ForwardTarget::External(path) => Callee::External(path.clone()),
                };
                let fields: Option<Vec<ItemId>> =
                    raw.fields.iter().map(|field| self.item_id(field)).collect();
                Some(Forwarder {
                    item: self.item_id(&raw.item)?,
                    target,
                    fields: fields?,
                    arg_map: raw.arg_map.clone(),
                    instance: raw.instance,
                    stripped: raw.stripped,
                    never_returns: raw.never_returns,
                })
            })
            .collect();
        forwarders.sort_by_key(|forwarder| forwarder.item);
        forwarders.dedup_by_key(|forwarder| forwarder.item);
        forwarders
    }

    /// Wrappers that field and layer rules see through: forwarders to a workspace function that
    /// call it as written, and accessors.
    pub(super) fn resolve_wrappers(
        &self,
        raw_accessors: &[&RawAccessor],
    ) -> HashMap<ItemId, Wrapper> {
        let mut wrappers = HashMap::new();
        for forwarder in &self.program.forwarders {
            let Callee::Workspace(target) = forwarder.target else {
                continue;
            };
            if forwarder.stripped || reaches(&wrappers, target, forwarder.item) {
                continue;
            }
            wrappers.insert(
                forwarder.item,
                Wrapper::Forwarder {
                    target,
                    fields: forwarder.fields.clone(),
                },
            );
        }
        let resolve_ids = |keys: &[CanonicalKey]| -> Vec<ItemId> {
            keys.iter().filter_map(|key| self.item_id(key)).collect()
        };
        for raw in raw_accessors {
            let Some(item) = self.item_id(&raw.item) else {
                continue;
            };
            wrappers.entry(item).or_insert_with(|| Wrapper::Accessor {
                lent: resolve_ids(&raw.lent),
                copied: resolve_ids(&raw.copied),
                stored: resolve_ids(&raw.stored),
                to_read: raw.to_read,
                unwraps: raw.unwraps,
            });
        }
        let read: HashSet<ItemId> = wrappers
            .values()
            .filter_map(|wrapper| match wrapper {
                Wrapper::Accessor {
                    lent,
                    copied,
                    stored,
                    ..
                } => Some(
                    lent.iter()
                        .chain(copied)
                        .filter(move |field| !stored.contains(field)),
                ),
                Wrapper::Forwarder { .. } => None,
            })
            .flatten()
            .copied()
            .collect();
        for wrapper in wrappers.values_mut() {
            if let Wrapper::Accessor {
                lent,
                copied,
                stored,
                ..
            } = wrapper
            {
                for field in stored.iter().filter(|field| read.contains(field)) {
                    copied.retain(|other| other != field);
                    if !lent.contains(field) {
                        lent.push(*field);
                    }
                }
            }
        }
        wrappers
    }
}

fn reaches(wrappers: &HashMap<ItemId, Wrapper>, from: ItemId, to: ItemId) -> bool {
    let mut at = from;
    let mut seen = HashSet::new();
    loop {
        if at == to {
            return true;
        }
        if !seen.insert(at) {
            return false;
        }
        match wrappers.get(&at) {
            Some(Wrapper::Forwarder { target, .. }) => at = *target,
            _ => return false,
        }
    }
}

fn field_copies(program: &Program, field: ItemId, access: WireAccess) -> bool {
    program
        .item(field)
        .is_some_and(|item| item.kind == ItemKind::Field)
        && fields_copy(program, &[field], access)
}

fn fields_copy(program: &Program, fields: &[ItemId], access: WireAccess) -> bool {
    match access {
        WireAccess::CopyOrRead => true,
        WireAccess::Work => false,
        WireAccess::SharedBorrow => fields.iter().all(|&field| program.field(field).plain()),
        WireAccess::MethodCall => fields.iter().all(|&field| program.field(field).scalar()),
    }
}

pub(super) fn relax(program: &mut Program, accesses: &[WireAccess]) {
    for (index, &access) in accesses.iter().enumerate() {
        let Some(reference) = program.references.get(index) else {
            continue;
        };
        let mut item = reference.item;
        for _ in 0..256 {
            match program.wrappers.get(&item) {
                Some(Wrapper::Forwarder { target, .. }) => item = *target,
                _ => break,
            }
        }
        let copies = match program.wrappers.get(&item) {
            Some(Wrapper::Accessor {
                lent,
                to_read: true,
                ..
            }) if !lent.is_empty() => Some(fields_copy(program, lent, access)),
            _ => None,
        };
        if let Some(copies) = copies
            && let Some(reference) = program.references.get_mut(index)
        {
            reference.copies = copies;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::facts::load::WorkspacePackages;
    use crate::wire::{
        CanonicalKey, CrateFacts, RawModule, RawRef, RefFlags, Role, WireAccess, WireItemKind,
    };

    #[test]
    fn counts_distinct_unindexed_cross_package_production_refs() {
        let missing_a = CanonicalKey {
            package: "dep".to_owned(),
            module: Vec::new(),
            kind: WireItemKind::Constant,
            name: "Flags::A".to_owned(),
        };
        let missing_b = CanonicalKey {
            package: "dep".to_owned(),
            module: Vec::new(),
            kind: WireItemKind::Constant,
            name: "Flags::B".to_owned(),
        };
        let same_pkg = CanonicalKey {
            package: "app".to_owned(),
            module: Vec::new(),
            kind: WireItemKind::Constant,
            name: "Local::X".to_owned(),
        };
        let make_ref = |line: u32, item: CanonicalKey, flags: RefFlags| RawRef {
            file: "app/src/main.rs".to_owned(),
            line,
            column: 1,
            from: Vec::new(),
            holder: None,
            item,
            access: WireAccess::CopyOrRead,
            result: None,
            flags,
        };
        let app = CrateFacts {
            package: "app".to_owned(),
            target_src: "app/src/main.rs".to_owned(),
            role: Some(Role::Normal),
            modules: vec![RawModule {
                path: Vec::new(),
                file: Some("app/src/main.rs".to_owned()),
                lines: 10,
                generated: false,
                inline_in_file: None,
                test_only: false,
                declared: None,
            }],
            references: vec![
                make_ref(1, missing_a.clone(), RefFlags::EMPTY),
                make_ref(2, missing_a, RefFlags::EMPTY),
                make_ref(3, missing_b, RefFlags::TEST),
                make_ref(4, same_pkg, RefFlags::EMPTY),
            ],
            ..CrateFacts::default()
        };
        let program = super::super::merge(vec![app], &WorkspacePackages::default());
        let app_pkg = program
            .tree
            .ids()
            .into_iter()
            .find(|&n| program.tree.node(n).is_some_and(|node| node.name == "app"))
            .unwrap();
        let dep_pkg = program
            .tree
            .ids()
            .into_iter()
            .find(|&n| program.tree.node(n).is_some_and(|node| node.name == "dep"))
            .unwrap();
        assert_eq!(
            program.unindexed_cross_pkg_refs.get(&(app_pkg, dep_pkg)),
            Some(&1)
        );
    }
}
