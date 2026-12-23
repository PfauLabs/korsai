use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::{FxHashMap, FxHashSet};

use super::program::{
    GenericParam, InstanceArg, InstanceSet, ItemFlags, ItemId, ItemKind, Program, TestInstance,
    TyArg,
};
use super::tree::{NodeKind, Tree};
use crate::wire::{CanonicalKey, CrateFacts, WireArgKind, WireTyArg};

/// Gives each parameter the concrete types it takes, directly and through the parameters of
/// other generic items that pass theirs on.
pub(super) fn instance_sets(program: &Program) -> FxHashMap<GenericParam, InstanceSet> {
    let markers = markers(program);
    let mut sets: FxHashMap<GenericParam, InstanceSet> = FxHashMap::default();
    let mut edges: BTreeMap<GenericParam, BTreeSet<GenericParam>> = BTreeMap::new();
    for instantiation in &program.instantiations {
        let set = sets.entry(instantiation.param).or_default();
        match &instantiation.arg {
            TyArg::Type {
                text,
                hash,
                key,
                kind,
            } => {
                let filler = match kind {
                    WireArgKind::Named => {
                        key.is_some_and(|key| markers.contains(&key))
                            && !program
                                .generic_params
                                .get(&instantiation.param)
                                .is_some_and(|decl| decl.picks_items)
                    }
                    WireArgKind::PhantomData => true,
                    WireArgKind::Unit | WireArgKind::Never => {
                        owned_by(program, instantiation.param, ItemKind::Type)
                    }
                };
                let arg = InstanceArg {
                    text: text.clone(),
                    key: *key,
                    site: Some((instantiation.file, instantiation.line, instantiation.column)),
                    via: None,
                };
                let list = if filler {
                    &mut set.fillers
                } else {
                    &mut set.counted
                };
                keep(list, *hash, arg);
            }
            TyArg::Opaque => set.open = true,
            TyArg::Param(source) if *source == instantiation.param => {}
            TyArg::Param(source) => {
                if is_own_trait_impl(program, source.owner, instantiation.param.owner) {
                    // `impl<K, V> Clone for Map<K, V>` re-states the type's own parameters in
                    // its header and methods; it does not supply new concrete instantiations.
                } else if program.filled_by_dispatch(source.owner)
                    || program.used_outside(source.owner)
                {
                    set.open = true;
                } else {
                    edges
                        .entry(*source)
                        .or_default()
                        .insert(instantiation.param);
                }
            }
        }
    }
    let mut work: BTreeSet<GenericParam> = edges.keys().copied().collect();
    while let Some(source) = work.pop_first() {
        let Some(from) = sets.get(&source).cloned() else {
            continue;
        };
        for &target in edges.get(&source).into_iter().flatten() {
            let set = sets.entry(target).or_default();
            let mut grew = !set.open && from.open;
            set.open |= from.open;
            for (into, list) in [
                (&mut set.counted, &from.counted),
                (&mut set.fillers, &from.fillers),
            ] {
                for (&hash, arg) in list {
                    let arg = InstanceArg {
                        text: arg.text.clone(),
                        key: arg.key,
                        site: None,
                        via: Some(source),
                    };
                    grew |= keep(into, hash, arg);
                }
            }
            if grew {
                work.insert(target);
            }
        }
    }
    sets
}

fn owned_by(program: &Program, param: GenericParam, kind: ItemKind) -> bool {
    program
        .item(param.owner)
        .is_some_and(|item| item.kind == kind)
}

/// The workspace type that `owner` declares parameters for: a type itself, or an inherent
/// `impl` block of that type.
fn target_type(program: &Program, owner: ItemId) -> Option<ItemId> {
    let item = program.item(owner)?;
    match item.kind {
        ItemKind::Type => Some(owner),
        ItemKind::Impl if !item.flags.contains(ItemFlags::TRAIT_IMPL) => item.parent,
        _ => None,
    }
}

/// Whether `source_owner` is a trait `impl` block whose `Self` type is the same type as
/// `target_owner` (e.g. `impl<K, V> Clone for LayeredHashMap<K, V>` or `Default` calling
/// `Self::new`). Its own impl parameters merely repeat the type's parameters.
fn is_own_trait_impl(program: &Program, source_owner: ItemId, target_owner: ItemId) -> bool {
    let Some(target_ty) = target_type(program, target_owner) else {
        return false;
    };
    program.item(source_owner).is_some_and(|item| {
        item.kind == ItemKind::Impl
            && item.flags.contains(ItemFlags::TRAIT_IMPL)
            && item.parent == Some(target_ty)
    })
}

fn keep(list: &mut BTreeMap<u64, InstanceArg>, hash: u64, arg: InstanceArg) -> bool {
    if list.len() >= InstanceSet::KEPT || list.contains_key(&hash) {
        return false;
    }
    list.insert(hash, arg);
    true
}

/// Workspace types without fields or variants that are the argument of one parameter only:
/// they exist to fill it. The parameters of an `impl` block repeat those of its type and do
/// not count.
fn markers(program: &Program) -> FxHashSet<ItemId> {
    let mut uses: FxHashMap<ItemId, FxHashSet<GenericParam>> = FxHashMap::default();
    for instantiation in &program.instantiations {
        if let TyArg::Type { key: Some(key), .. } = instantiation.arg
            && !owned_by(program, instantiation.param, ItemKind::Impl)
        {
            uses.entry(key).or_default().insert(instantiation.param);
        }
    }
    uses.into_iter()
        .filter(|(key, params)| {
            params.len() == 1
                && !program.with_members.contains(key)
                && program
                    .item(*key)
                    .is_some_and(|item| item.kind == ItemKind::Type)
        })
        .map(|(key, _)| key)
        .collect()
}

/// The concrete types test code gives type parameters, directly or through other generic
/// items that forward their parameters, for both the test-use exemption and finding evidence.
pub(super) fn merge_test_instances(
    crates: &[CrateFacts],
    key_to_id: &FxHashMap<CanonicalKey, ItemId>,
    program: &mut Program,
) {
    let mut edges: BTreeMap<GenericParam, BTreeSet<GenericParam>> = BTreeMap::new();
    for instantiation in &program.instantiations {
        if let TyArg::Param(source) = instantiation.arg
            && source != instantiation.param
        {
            edges.entry(source).or_default().insert(instantiation.param);
        }
    }

    for krate in crates {
        let package = program
            .tree
            .child(Tree::root(), NodeKind::Package, &krate.package);
        let all_test = !krate.is_production_unit() || program.dev_only_packages.contains(&package);
        for raw in krate
            .instantiations
            .iter()
            .filter(|raw| all_test || raw.test)
        {
            let Some(owner) = key_to_id.get(&raw.param.owner).copied() else {
                continue;
            };
            let param = GenericParam {
                owner,
                index: raw.param.index,
            };
            match &raw.arg {
                WireTyArg::Type {
                    text,
                    hash,
                    key,
                    kind,
                } => {
                    match program
                        .test_instances
                        .entry(param)
                        .or_default()
                        .entry(*hash)
                    {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(TestInstance {
                                text: text.clone(),
                                key: key.as_ref().and_then(|key| key_to_id.get(key).copied()),
                                kind: *kind,
                                path: raw.file.clone(),
                                line: raw.line,
                            });
                        }
                        std::collections::btree_map::Entry::Occupied(mut entry) => {
                            let known = entry.get_mut();
                            if (raw.file.as_str(), raw.line) < (known.path.as_str(), known.line) {
                                known.text.clone_from(text);
                                known.key =
                                    key.as_ref().and_then(|key| key_to_id.get(key).copied());
                                known.kind = *kind;
                                known.path.clone_from(&raw.file);
                                known.line = raw.line;
                            }
                        }
                    }
                }
                WireTyArg::Param(source) => {
                    if let Some(&source_owner) = key_to_id.get(&source.owner) {
                        let source = GenericParam {
                            owner: source_owner,
                            index: source.index,
                        };
                        if source != param {
                            edges.entry(source).or_default().insert(param);
                        }
                    }
                }
                WireTyArg::Opaque => {}
            }
        }
    }

    propagate_test_instances(&mut program.test_instances, &edges);
}

fn propagate_test_instances(
    test_instances: &mut FxHashMap<GenericParam, BTreeMap<u64, TestInstance>>,
    edges: &BTreeMap<GenericParam, BTreeSet<GenericParam>>,
) {
    const MAX_TEST_INSTANCES: usize = 32;

    let mut work: BTreeSet<GenericParam> = test_instances
        .keys()
        .copied()
        .filter(|param| edges.contains_key(param))
        .collect();
    while let Some(source) = work.pop_first() {
        let Some(from) = test_instances.get(&source).cloned() else {
            continue;
        };
        for &target in edges.get(&source).into_iter().flatten() {
            let entry = test_instances.entry(target).or_default();
            let mut grew = false;
            for (&hash, place) in &from {
                if let Some(known) = entry.get_mut(&hash) {
                    if (&place.path, place.line) < (&known.path, known.line) {
                        *known = place.clone();
                        grew = true;
                    }
                } else if entry.len() < MAX_TEST_INSTANCES {
                    entry.insert(hash, place.clone());
                    grew = true;
                }
            }
            if grew && edges.contains_key(&target) {
                work.insert(target);
            }
        }
    }
}
