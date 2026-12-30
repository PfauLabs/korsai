//! What the macros of a crate gave, as one hash.
//!
//! A procedural macro can read a file, a variable or the clock without telling rustc, so no list
//! of inputs says whether it gives the same again. The driver runs the macros and compares: after
//! the same expansion of the same sources, everything that follows is the same too.

use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::stable_hash::{StableHash as _, StableHasher};
use rustc_middle::ty::TyCtxt;

/// The crate after the expansion of its macros, with the place and the hygiene of each token, and
/// the files and variables that the macros declared: the kept dep-info has those of the last run.
pub fn hash(tcx: TyCtxt<'_>) -> String {
    let mut hasher = StableHasher::new();
    tcx.with_stable_hashing_context(|mut state| {
        for owner in tcx.hir_crate_items(()).owners() {
            let nodes = tcx.hir_owner_nodes(owner);
            owner.def_id.stable_hash(&mut state, &mut hasher);
            nodes.node().stable_hash(&mut state, &mut hasher);
            for (id, body) in nodes.bodies.iter() {
                id.stable_hash(&mut state, &mut hasher);
                body.stable_hash(&mut state, &mut hasher);
            }
            let attributes = tcx.hir_attr_map(owner);
            attributes.map.stable_hash(&mut state, &mut hasher);
            attributes
                .define_opaque
                .stable_hash(&mut state, &mut hasher);
        }
        // The HIR has only the position of a `pub`.
        tcx.resolutions(())
            .visibilities_for_hashing
            .stable_hash(&mut state, &mut hasher);
        declared(tcx).stable_hash(&mut state, &mut hasher);
    });
    let hash: Fingerprint = hasher.finish();
    hash.to_hex()
}

/// The files and the variables that the dep-info will list, without those of korsai: the plan
/// changes with other packages too, and the record of the unit looks at its own part.
fn declared(tcx: TyCtxt<'_>) -> Vec<String> {
    let mut declared: Vec<String> = tcx
        .sess
        .env_depinfo
        .lock()
        .iter()
        .filter(|(name, _)| !name.as_str().starts_with("KORSAI_"))
        .map(|(name, value)| format!("{name}={value:?}"))
        .collect();
    declared.extend(tcx.sess.file_depinfo.lock().iter().map(ToString::to_string));
    // Also a file that a macro includes and that has no code yet.
    declared.extend(
        tcx.sess
            .source_map()
            .files()
            .iter()
            .filter(|file| file.is_real_file() && !file.is_imported())
            .map(|file| file.name.prefer_local_unconditionally().to_string()),
    );
    declared.sort_unstable();
    declared
}
