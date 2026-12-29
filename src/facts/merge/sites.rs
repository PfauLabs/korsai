use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::FxHashSet;

use super::Merger;
use super::offload::OffloadedCode;
use crate::facts::program::{
    BlockingCall, BoolArg, DetachedTask, ErrorTextMatch, FileId, ForcedClone, HeldAcrossAwait,
    Item, ItemId, JsonAccess, LockSection, LogSwallow, NeedlessClone, PanicSite, ReadParam,
    SourceErasure, StubFn, SwallowedError, TupleIndex, UnsharedPointer,
};
use crate::wire::{CanonicalKey, CrateFacts, TargetKind, WireLock, WireSection};

type JsonSeen<'a> = (FileId, u32, u32, Option<ItemId>, &'a [String]);
type LockSeen<'a> = (FileId, u32, u32, (u32, u32), Option<ItemId>, &'a WireLock);

impl Merger {
    pub(super) fn merge_anti_slop_facts(
        &mut self,
        crates: &[CrateFacts],
        offloaded: &OffloadedCode<'_>,
    ) {
        self.merge_errors_and_blocking(crates, offloaded);
        self.merge_json_accesses(crates);
        self.merge_swallows(crates);
        let faithful: FxHashSet<&CanonicalKey> = crates
            .iter()
            .flat_map(|krate| &krate.faithful_clones)
            .collect();
        self.merge_needless_clones(crates, &faithful);
        self.merge_owned_params(crates, &faithful);
        self.merge_pointers(crates);
        self.merge_tasks_and_stubs(crates);
        self.merge_bool_args(crates);
        self.merge_tuple_indexes(crates);
        self.merge_panics(crates);
        self.merge_locks(crates);
    }

    /// Production reads of a returned tuple's field by position, one per place.
    fn merge_tuple_indexes(&mut self, crates: &[CrateFacts]) {
        let mut seen: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.tuple_indexes {
                if raw.test {
                    continue;
                }
                let Some(callee) = self.item_id(&raw.callee) else {
                    continue;
                };
                let Some((file, _)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen.insert((file, raw.line, raw.column)) {
                    self.program.tuple_indexes.push(TupleIndex {
                        file,
                        line: raw.line,
                        column: raw.column,
                        callee,
                        index: raw.index,
                    });
                }
            }
        }
    }

    /// Production calls that pass a `bool` written in the code to a `bool` parameter of a
    /// workspace function whose name does not say what the parameter means.
    fn merge_bool_args(&mut self, crates: &[CrateFacts]) {
        let mut seen: FxHashSet<(FileId, u32, u32, u32)> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.bool_args {
                if raw.test {
                    continue;
                }
                let Some(callee) = self.item_id(&raw.callee) else {
                    continue;
                };
                let param_name = raw.param_name.trim_start_matches('_');
                let stem = ["is_", "has_"]
                    .iter()
                    .find_map(|prefix| param_name.strip_prefix(prefix))
                    .filter(|stem| !stem.is_empty())
                    .unwrap_or(param_name);
                if param_name.is_empty()
                    || self
                        .program
                        .item(callee)
                        .is_none_or(|item| item.name.contains(stem))
                {
                    continue;
                }
                let Some((file, _)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen.insert((file, raw.line, raw.column, raw.param_index)) {
                    self.program.bool_args.push(BoolArg {
                        file,
                        line: raw.line,
                        column: raw.column,
                        callee,
                        param_index: raw.param_index,
                        param_name: param_name.to_owned(),
                        code: raw.code.clone(),
                        via: raw.via,
                    });
                }
            }
        }
    }

    /// Panic sites and resolved trait calls of production code, one per place.
    fn merge_panics(&mut self, crates: &[CrateFacts]) {
        let mut seen_sites: FxHashSet<(FileId, u32, u32, Option<ItemId>)> = FxHashSet::default();
        let mut dispatches: BTreeSet<(ItemId, ItemId)> = BTreeSet::new();
        let mut test_dispatches: BTreeSet<(ItemId, ItemId)> = BTreeSet::new();
        for krate in crates {
            if !krate.is_production_unit() {
                for raw in &krate.dispatches {
                    if let (Some(holder), Some(callee)) =
                        (self.item_id(&raw.holder), self.item_id(&raw.callee))
                    {
                        test_dispatches.insert((holder, callee));
                    }
                }
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.panic_sites {
                if self.has_dev_only_feature(package, &raw.cfg_features) {
                    continue;
                }
                let Some((file_id, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                let (file_id, line, column, end, macro_body) = match &raw.written_in {
                    Some(body) if let Some(&body_file) = self.file_ids.get(&body.file) => (
                        body_file,
                        body.line,
                        body.column,
                        body.end,
                        Some(body.name.clone()),
                    ),
                    _ => (file_id, raw.line, raw.column, raw.end, None),
                };
                if seen_sites.insert((file_id, line, column, holder)) {
                    self.program.panic_sites.push(PanicSite {
                        file: file_id,
                        line,
                        column,
                        end,
                        holder,
                        kind: raw.kind,
                        call: raw.call.clone(),
                        error_type: raw.error_type.clone(),
                        expect_with_reason: raw.expect_with_reason,
                        const_input: raw.const_input,
                        lookup: raw.lookup.clone(),
                        macro_body,
                        closure: raw.closure,
                        declared: raw.declared,
                    });
                }
            }
            for raw in &krate.dispatches {
                if let (Some(holder), Some(callee)) =
                    (self.item_id(&raw.holder), self.item_id(&raw.callee))
                {
                    dispatches.insert((holder, callee));
                }
            }
        }
        self.program.dispatches = dispatches.into_iter().collect();
        self.program.test_dispatches = test_dispatches.into_iter().collect();
    }

    fn merge_errors_and_blocking(&mut self, crates: &[CrateFacts], offloaded: &OffloadedCode<'_>) {
        let mut seen_errors: FxHashSet<(FileId, u32, Option<ItemId>, &str)> = FxHashSet::default();
        let mut seen_blocking: FxHashSet<(FileId, u32, Option<ItemId>, &str, bool)> =
            FxHashSet::default();
        let mut seen_text_matches: FxHashSet<(FileId, u32, u32, ItemId)> = FxHashSet::default();

        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.swallowed_errors {
                if self.has_dev_only_feature(package, &raw.cfg_features) {
                    continue;
                }
                let Some((file_id, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen_errors.insert((file_id, raw.line, holder, raw.code.as_str())) {
                    self.program.swallowed_errors.push(SwallowedError {
                        file: file_id,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        code: raw.code.clone(),
                        error: raw.error.clone(),
                    });
                }
            }
            for raw in &krate.blocking_calls {
                if self.has_dev_only_feature(package, &raw.cfg_features)
                    || offloaded.holds(krate, &raw.file, raw.line, raw.column)
                {
                    continue;
                }
                let Some((file_id, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen_blocking.insert((
                    file_id,
                    raw.line,
                    holder,
                    raw.call.as_str(),
                    raw.in_async,
                )) {
                    self.program.blocking_calls.push(BlockingCall {
                        file: file_id,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        call: raw.call.clone(),
                        in_async: raw.in_async,
                    });
                }
            }
            for raw in &krate.error_text_matches {
                let Some(producer) = self.item_id(&raw.producer) else {
                    continue;
                };
                let Some((file_id, _)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if self.program.item(producer).is_none_or(Item::is_test) {
                    continue;
                }
                if seen_text_matches.insert((file_id, raw.line, raw.column, producer)) {
                    self.program.error_text_matches.push(ErrorTextMatch {
                        file: file_id,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        producer,
                        method: raw.method.clone(),
                        code: raw.code.clone(),
                        error: raw.error.clone(),
                    });
                }
            }
        }
        self.merge_error_text_helpers(crates, &mut seen_text_matches);
    }

    /// 1-hop caller -> callee `&str` helper propagation: intersects workspace functions that
    /// string-match a `&str`/`String` parameter with production callers passing workspace
    /// error text to that parameter.
    fn merge_error_text_helpers(
        &mut self,
        crates: &[CrateFacts],
        seen_text_matches: &mut FxHashSet<(FileId, u32, u32, ItemId)>,
    ) {
        let mut text_calls: BTreeMap<(ItemId, u32), BTreeSet<(ItemId, String)>> = BTreeMap::new();
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.error_text_calls {
                let (Some(callee), Some(producer)) =
                    (self.item_id(&raw.callee), self.item_id(&raw.producer))
                else {
                    continue;
                };
                if self
                    .production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                    .is_none()
                    || self.program.item(producer).is_none_or(Item::is_test)
                {
                    continue;
                }
                text_calls
                    .entry((callee, raw.param_index))
                    .or_default()
                    .insert((producer, raw.error.clone()));
            }
        }
        if text_calls.is_empty() {
            return;
        }
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.error_text_param_matches {
                let Some(callee) = self.item_id(&raw.callee) else {
                    continue;
                };
                let Some(origins) = text_calls.get(&(callee, raw.param_index)) else {
                    continue;
                };
                let Some((file_id, _)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                for (producer, error) in origins {
                    if seen_text_matches.insert((file_id, raw.line, raw.column, *producer)) {
                        self.program.error_text_matches.push(ErrorTextMatch {
                            file: file_id,
                            line: raw.line,
                            column: raw.column,
                            end: raw.end,
                            producer: *producer,
                            method: raw.method.clone(),
                            code: raw.code.clone(),
                            error: error.clone(),
                        });
                    }
                }
            }
        }
    }

    fn merge_json_accesses(&mut self, crates: &[CrateFacts]) {
        let mut seen: FxHashSet<JsonSeen<'_>> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.json_accesses {
                if self.has_dev_only_feature(package, &raw.cfg_features) {
                    continue;
                }
                let Some((file_id, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen.insert((file_id, raw.line, raw.column, holder, raw.keys.as_slice())) {
                    self.program.json_accesses.push(JsonAccess {
                        file: file_id,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        keys: raw.keys.clone(),
                        code: raw.code.clone(),
                    });
                }
            }
        }
    }

    /// `log-and-swallow` and `error-source-erasure` sites of production code, one per place.
    fn merge_swallows(&mut self, crates: &[CrateFacts]) {
        let mut seen_swallows: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        let mut seen_erasures: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.log_swallows {
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen_swallows.insert((file, raw.line, raw.column)) {
                    self.program.log_swallows.push(LogSwallow {
                        file,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        shape: raw.shape.clone(),
                        error: raw.error.clone(),
                        call: raw.call.clone(),
                        logger: raw.logger.clone(),
                        outcome: raw.outcome.clone(),
                        returns: raw.returns.clone(),
                    });
                }
            }
            for raw in &krate.source_erasures {
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen_erasures.insert((file, raw.line, raw.column)) {
                    self.program.source_erasures.push(SourceErasure {
                        file,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        error: raw.error.clone(),
                        call: raw.call.clone(),
                        target: raw.target.clone(),
                        via: raw.via.clone(),
                        holds: raw.holds.clone(),
                        shape: raw.shape.clone(),
                    });
                }
            }
        }
    }

    /// Copies in production code that a reference could replace, one per place.
    fn merge_needless_clones(
        &mut self,
        crates: &[CrateFacts],
        faithful: &FxHashSet<&CanonicalKey>,
    ) {
        let mut seen: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() || krate.target_kind == TargetKind::Example {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.needless_clones {
                if !raw.hand_cloned.iter().all(|key| faithful.contains(key)) {
                    continue;
                }
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen.insert((file, raw.line, raw.column)) {
                    self.program.needless_clones.push(NeedlessClone {
                        file,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        copied: raw.copied.clone(),
                        borrow: raw.borrow.clone(),
                        ty: raw.ty.clone(),
                        binding: raw.binding.clone(),
                        usage: raw.usage.clone(),
                        in_loop: raw.in_loop,
                    });
                }
            }
        }
    }

    /// Parameters that functions take by value but only read, and the copies that production
    /// code makes to fill them.
    fn merge_owned_params(&mut self, crates: &[CrateFacts], faithful: &FxHashSet<&CanonicalKey>) {
        // A function that something uses as a value cannot change its signature.
        let fixed: FxHashSet<&CanonicalKey> =
            crates.iter().flat_map(|krate| &krate.fn_values).collect();
        let mut seen: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() || krate.target_kind == TargetKind::Example {
                continue;
            }
            for raw in &krate.read_params {
                if !fixed.contains(&raw.function)
                    && let Some(function) = self.item_id(&raw.function)
                {
                    self.program.read_params.insert(
                        (function, raw.index),
                        ReadParam {
                            name: raw.name.clone(),
                            ty: raw.ty.clone(),
                            borrowed: raw.borrowed.clone(),
                        },
                    );
                }
            }
            let package = self.package(&krate.package);
            for raw in &krate.forced_clones {
                if !raw.hand_cloned.iter().all(|key| faithful.contains(key)) {
                    continue;
                }
                let (Some(callee), Some((file, holder))) = (
                    self.item_id(&raw.callee),
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref()),
                ) else {
                    continue;
                };
                if seen.insert((file, raw.line, raw.column)) {
                    self.program.forced_clones.push(ForcedClone {
                        file,
                        line: raw.line,
                        column: raw.column,
                        holder,
                        copied: raw.copied.clone(),
                        callee,
                        index: raw.index,
                    });
                }
            }
        }
    }

    /// The `Rc`s and `Arc`s that no crate, tests included, gives a second owner.
    fn merge_pointers(&mut self, crates: &[CrateFacts]) {
        let mut into: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut shared: BTreeSet<&str> = BTreeSet::new();
        for krate in crates {
            let package = self.package(&krate.package);
            let external = self.program.is_external_api_package(package);
            for pointer in &krate.pointer_types {
                if pointer.shared || pointer.exposed && external {
                    shared.insert(&pointer.key);
                }
                into.entry(&pointer.key)
                    .or_default()
                    .extend(pointer.becomes.iter().map(String::as_str));
            }
        }
        // An `Arc<Disk>` with two owners that becomes an `Arc<dyn Storage>` gives that one two.
        let mut stack: Vec<&str> = shared.iter().copied().collect();
        while let Some(key) = stack.pop() {
            for &to in into.get(key).into_iter().flatten() {
                if shared.insert(to) {
                    stack.push(to);
                }
            }
        }
        let is_shared = |key: &str| {
            let mut seen = BTreeSet::new();
            let mut stack = vec![key];
            while let Some(key) = stack.pop() {
                if shared.contains(key) {
                    return true;
                }
                if seen.insert(key) {
                    stack.extend(into.get(key).into_iter().flatten().copied());
                }
            }
            false
        };
        let mut seen: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() || krate.target_kind == TargetKind::Example {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.new_pointers {
                if is_shared(&raw.key) {
                    continue;
                }
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen.insert((file, raw.line, raw.column)) {
                    self.program.unshared_pointers.push(UnsharedPointer {
                        file,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        key: raw.key.clone(),
                        ty: raw.ty.clone(),
                        pointee: raw.pointee.clone(),
                        is_unsized: raw.is_unsized,
                    });
                }
            }
        }
    }

    /// Detached tasks and stub functions of production targets (not tests, benches or examples).
    fn merge_tasks_and_stubs(&mut self, crates: &[CrateFacts]) {
        let mut seen_tasks: FxHashSet<(FileId, u32, u32)> = FxHashSet::default();
        let mut seen_held: FxHashSet<(FileId, u32, u32, &str)> = FxHashSet::default();
        let mut seen_stubs: FxHashSet<ItemId> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() || krate.target_kind == TargetKind::Example {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.detached_tasks {
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen_tasks.insert((file, raw.line, raw.column)) {
                    self.program.detached_tasks.push(DetachedTask {
                        file,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        spawner: raw.spawner.clone(),
                        output: raw.output.clone(),
                        dropped: raw.dropped.clone(),
                        runs: raw.runs.clone(),
                        option_failure: raw.option_failure,
                    });
                }
            }
            for raw in &krate.held_across_await {
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if seen_held.insert((file, raw.line, raw.column, raw.guard_type.as_str())) {
                    self.program.held_across_await.push(HeldAcrossAwait {
                        file,
                        line: raw.line,
                        column: raw.column,
                        end: raw.end,
                        holder,
                        guard_type: raw.guard_type.clone(),
                        await_sites: raw.await_sites.clone(),
                    });
                }
            }
            for raw in &krate.stub_fns {
                let (Some(&file), Some(item)) =
                    (self.file_ids.get(&raw.file), self.item_id(&raw.item))
                else {
                    continue;
                };
                let module = self.ensure_module(package, &raw.module);
                if self.program.tree.is_test(module)
                    || self.program.item(item).is_none_or(Item::is_test)
                    || !seen_stubs.insert(item)
                {
                    continue;
                }
                self.program.stub_fns.push(StubFn {
                    file,
                    line: raw.line,
                    column: raw.column,
                    item,
                    returns: raw.returns.clone(),
                    unused: raw.unused.clone(),
                    marker: raw.marker.clone(),
                    trait_impl: raw.trait_impl,
                    from_string: raw.from_string,
                });
            }
        }
    }

    /// Acquisitions of locks in production code, one per place and lock.
    fn merge_locks(&mut self, crates: &[CrateFacts]) {
        let mut seen: FxHashSet<LockSeen<'_>> = FxHashSet::default();
        for krate in crates {
            if !krate.is_production_unit() {
                continue;
            }
            let package = self.package(&krate.package);
            for raw in &krate.lock_sections {
                let Some((file, holder)) =
                    self.production_site(package, &raw.file, &raw.module, raw.holder.as_ref())
                else {
                    continue;
                };
                if !seen.insert((file, raw.line, raw.column, raw.end, holder, &raw.lock)) {
                    continue;
                }
                let (mut blocker, keys) = match &raw.verdict {
                    WireSection::Clean { callees } => (None, callees),
                    WireSection::Unknown {
                        reason,
                        at,
                        callees,
                    } => (Some((reason.clone(), at.clone())), callees),
                };
                let callees: Vec<ItemId> =
                    keys.iter().filter_map(|key| self.item_id(key)).collect();
                if callees.len() != keys.len() && blocker.is_none() {
                    blocker = Some((
                        "a callee is not part of the analysed workspace".to_owned(),
                        format!("{}:{}", raw.file, raw.line),
                    ));
                }
                self.program.lock_sections.push(LockSection {
                    file,
                    line: raw.line,
                    column: raw.column,
                    holder,
                    lock: raw.lock.clone(),
                    unwrapped_at: raw.unwrapped_at,
                    scope: raw.scope,
                    blocker,
                    callees,
                    overflow: raw.overflow.clone(),
                });
            }
        }
    }
}
