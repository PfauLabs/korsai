//! References to workspace definitions: what keeps items alive and ties modules together.

use std::collections::HashMap;
use std::hash::Hash;

use rustc_hir::def::Res;
use rustc_hir::def_id::DefId;

use korsai::wire::{self, CanonicalKey, CrateFacts, RawRef, RefFlags};

use crate::walk::{Collector, Cx, Reference};

#[derive(Default)]
pub struct References {
    known: wire::References,
    /// The indices of what the tables of `known` hold.
    files: HashMap<String, u32>,
    modules: HashMap<Vec<String>, u32>,
    keys: HashMap<CanonicalKey, u32>,
}

/// The index of `value` in `table`, which gets it when it is new.
fn index<T: Clone + Eq + Hash>(ids: &mut HashMap<T, u32>, table: &mut Vec<T>, value: T) -> u32 {
    if let Some(&id) = ids.get(&value) {
        return id;
    }
    let id = u32::try_from(table.len()).unwrap_or(u32::MAX);
    table.push(value.clone());
    ids.insert(value, id);
    id
}

impl<'tcx> Collector<'tcx> for References {
    fn reference(&mut self, cx: &mut Cx<'_, 'tcx>, reference: &Reference) {
        let def_id: DefId = match reference.res {
            Res::Def(_, def_id)
            | Res::SelfTyAlias {
                alias_to: def_id, ..
            }
            | Res::SelfCtor(def_id) => def_id,
            _ => return,
        };
        let Some(item) = cx.keys.key_for_def(def_id) else {
            return;
        };
        // A reference expanded from another package's macro (`common::log_event!` expanding to
        // `$crate::telemetry::emit(..)`) still keeps its target alive; it is recorded at the
        // user's call site and flagged so structural rules can ignore it.
        let foreign_macro = cx.sites.written_by_another_package(reference.span);
        let span = if foreign_macro {
            reference.span.source_callsite()
        } else {
            reference.span
        };
        let Some(site) = cx.position(span) else {
            return;
        };
        let mut flags = RefFlags::EMPTY;
        flags.set(RefFlags::TEST, cx.scope.is_test());
        flags.set(RefFlags::OFFLOADED, cx.scope.in_offload());
        flags.set(RefFlags::FOREIGN_MACRO, foreign_macro);
        flags.set(RefFlags::DEBUG_ONLY, cx.scope.debug_only());
        flags.set(RefFlags::IN_ASYNC, cx.scope.in_async());
        flags.set(RefFlags::IN_DROP, cx.scope.in_drop());
        let known = &mut self.known;
        let file = index(&mut self.files, &mut known.files, site.file);
        let from = index(&mut self.modules, &mut known.modules, cx.scope.module());
        let holder = cx
            .scope
            .holder()
            .map(|holder| index(&mut self.keys, &mut known.keys, holder));
        let item = index(&mut self.keys, &mut known.keys, item);
        known.refs.push(RawRef {
            file,
            line: site.line,
            column: site.column,
            from,
            holder,
            item,
            access: reference.access,
            result: reference.result,
            flags,
        });
    }

    fn finish(self: Box<Self>, facts: &mut CrateFacts) {
        facts.references = self.known;
    }
}
