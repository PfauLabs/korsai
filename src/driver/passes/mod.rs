//! Rule-specific HIR passes. Each runs over the crate on its own after the shared walk
//! (`crate::walk`) and fills its own `CrateFacts` fields; `copies` looks at the code before
//! rustc analyses it.

mod awaits;
mod bodies;
mod code;
mod config_fields;
pub mod copies;
mod log_swallow;
mod passthrough;
mod pointers;
mod source_erasure;
mod stubs;
mod tasks;

use rustc_middle::ty::TyCtxt;

use korsai::models::schema::ActiveModels;
use korsai::wire::{CrateFacts, TargetKind};

use crate::files::FilePathCache;
use crate::keys::KeyBuilder;

pub fn run<'tcx>(
    tcx: TyCtxt<'tcx>,
    keys: &KeyBuilder<'_, 'tcx>,
    models: &ActiveModels,
    paths: &FilePathCache,
    production: bool,
    target_kind: TargetKind,
    facts: &mut CrateFacts,
) {
    if production {
        facts.log_swallows = log_swallow::collect(tcx, keys, models, paths);
        facts.source_erasures = source_erasure::collect(tcx, keys, models, paths);
        if target_kind != TargetKind::Example {
            facts.detached_tasks = tasks::collect(tcx, keys, models, paths);
            facts.held_across_await = awaits::collect(tcx, keys, models, paths);
            facts.stub_fns = stubs::collect(tcx, keys, models, paths);
        }
        passthrough::extract(tcx, keys, models, paths, facts);
        facts.body_sizes = bodies::collect(tcx, keys);
        if target_kind != TargetKind::Example {
            (facts.code_labels, facts.codes) = code::collect(tcx, keys);
        }
    }
    config_fields::extract(tcx, keys, models, paths, production, facts);
    pointers::extract(
        tcx,
        keys,
        paths,
        production && target_kind != TargetKind::Example,
        facts,
    );
}
