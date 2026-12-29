use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

use rustc_middle::ty::TyCtxt;

use korsai::models::schema::ActiveModels;
use korsai::source::NameUse;
use korsai::wire::{CrateFacts, Role, TargetInfo, WorkspacePlan};

use crate::collect::blocking::BlockingCalls;
use crate::collect::callsites::CallSites;
use crate::collect::clocks::Clocks;
use crate::collect::error_text::ErrorTextMatches;
use crate::collect::instances::Instances;
use crate::collect::items::Definitions;
use crate::collect::json::UntypedJson;
use crate::collect::offload::Offloads;
use crate::collect::panics::Panics;
use crate::collect::refs::References;
use crate::collect::sections::LockSections;
use crate::collect::swallowed::SwallowedErrors;
use crate::collect::wrappers::WrapperFns;
use crate::files::{EditedFiles, FilePathCache, normalize_lexical, relative_path};
use crate::keys::KeyBuilder;
use crate::passes::copies::{self, Copies};
use crate::walk::Walker;
use crate::walk::scan::CrateScan;
use crate::walk::sites::Sites;

/// The compiler run that the facts are about.
pub struct Unit<'a> {
    pub target: &'a TargetInfo,
    pub is_test_harness: bool,
    pub copies: Copies,
    pub left_out_names: BTreeSet<NameUse>,
}

pub fn extract(
    tcx: TyCtxt<'_>,
    ws_root: &Path,
    plan: &WorkspacePlan,
    models: &ActiveModels,
    edits: EditedFiles,
    unit: Unit<'_>,
) -> CrateFacts {
    let Unit {
        target,
        is_test_harness,
        copies,
        left_out_names,
    } = unit;
    let keys = KeyBuilder::new(tcx, plan, target);
    let paths = Rc::new(FilePathCache::new(ws_root, edits));
    let manifest_dir = plan
        .packages
        .iter()
        .find(|p| p.package == target.package)
        .map_or_else(
            || ws_root.to_path_buf(),
            |p| normalize_lexical(&ws_root.join(&p.manifest_dir)),
        );
    let src_path = normalize_lexical(&ws_root.join(&target.src_path));
    let test_target = target.role != Role::Normal;
    let production = target.role == Role::Normal && !is_test_harness;

    let mut scan = CrateScan::new(tcx, &keys, models, &paths, target, &src_path);
    let module_files = std::mem::take(&mut scan.module_files);
    let mut facts = CrateFacts {
        package: target.package.clone(),
        target_src: relative_path(ws_root, &src_path).unwrap_or_else(|| target.src_path.clone()),
        role: Some(target.role),
        target_kind: target.target_kind,
        is_test_harness,
        modules: std::mem::take(&mut scan.modules),
        left_out_names: left_out_names.into_iter().collect(),
        ..CrateFacts::default()
    };

    let sites = Sites::new(tcx, Rc::clone(&paths), &manifest_dir, module_files);
    let mut walker = Walker::new(tcx, &keys, &scan, models, test_target, production, sites);
    walker.add(Definitions::new(&scan, test_target, production));
    if production {
        walker.add(SwallowedErrors::default());
        walker.add(ErrorTextMatches::default());
        walker.add(BlockingCalls::default());
        walker.add(Offloads::default());
        walker.add(Panics::default());
        walker.add(LockSections::default());
        if tcx
            .crates(())
            .iter()
            .any(|&cnum| tcx.crate_name(cnum).as_str() == "serde_json")
        {
            walker.add(UntypedJson::default());
        }
    }
    walker.add(References::default());
    walker.add(WrapperFns::default());
    walker.add(CallSites::default());
    walker.add(Instances::new(production));
    let test_unit = target.role == Role::Test || (target.role == Role::Normal && is_test_harness);
    walker.add(Clocks::new(&scan, models, test_unit));
    walker.walk_crate();
    walker.finish(&mut facts);
    crate::passes::run(
        tcx,
        &keys,
        models,
        &paths,
        production,
        target.target_kind,
        &mut facts,
    );
    if production {
        copies::finish(tcx, &keys, &paths, copies, &mut facts);
    }
    if !is_test_harness {
        facts.faithful_clones = copies::faithful::collect(tcx, &keys);
    }
    facts
}
