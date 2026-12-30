//! What the code that this build leaves out names. rustc drops that code before the analysis,
//! so an item that only another platform or feature uses would look unused.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::path::Path;

use rustc_middle::ty::TyCtxt;

use korsai::source::{Cfg, Gate, NameUse, TestModules, module_files, production_names, regions};

use super::FilePathCache;

/// The names in code that a production build without this one's `cfg` would compile.
pub fn names(tcx: TyCtxt<'_>, paths: &FilePathCache) -> BTreeSet<NameUse> {
    let set = tcx
        .sess
        .config
        .iter()
        .map(|(name, value)| match value {
            Some(value) => format!("{name}=\"{value}\""),
            None => name.to_string(),
        })
        .collect();
    let cfg = Cfg::of_unit(set);
    let judge = |predicate: &str| cfg.production(predicate);
    let mut names = BTreeSet::new();
    for file in tcx.sess.source_map().files().iter() {
        if file.is_imported() || !paths.is_in_ws_root(file) {
            continue;
        }
        let Some(text) = file.src.as_deref().filter(|text| text.contains("cfg")) else {
            continue;
        };
        let Some(path) = paths.abs_path(file) else {
            continue;
        };
        for region in regions(text, &judge) {
            if region.gate != Gate::LeftOut {
                continue;
            }
            names.extend(production_names(
                text.get(region.from..region.to).unwrap_or_default(),
            ));
            let read = |path: &Path| -> Result<String, Infallible> {
                paths.track_unloaded(tcx, path);
                Ok(paths.text(path).unwrap_or_default())
            };
            let Ok(files) = module_files(
                (&path, text),
                &region.modules,
                TestModules::Skip,
                |path| paths.is_file(tcx, path),
                read,
            );
            for (_, text) in files {
                names.extend(production_names(&text));
            }
        }
    }
    names
}
