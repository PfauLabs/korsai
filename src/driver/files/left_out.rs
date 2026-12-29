//! What the code that this build leaves out names. rustc drops that code before the analysis,
//! so an item that only another platform or feature uses would look unused.

use std::collections::BTreeSet;
use std::path::PathBuf;

use rustc_middle::ty::TyCtxt;
use rustc_span::Symbol;

use korsai::source::{Cfg, Gate, NameUse, module_files, production_names, regions};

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
    let mut files: BTreeSet<PathBuf> = BTreeSet::new();
    for file in tcx.sess.source_map().files().iter() {
        if file.is_imported() || !paths.is_in_ws_root(file) {
            continue;
        }
        let Some(text) = file.src.as_deref().filter(|text| text.contains("cfg")) else {
            continue;
        };
        for region in regions(text, &judge) {
            let code = text.get(region.from..region.to).unwrap_or_default();
            if region.gate != Gate::LeftOut || code.contains("#[test]") {
                continue;
            }
            names.extend(production_names(code));
            if let Some(path) = paths.abs_path(file) {
                files.extend(
                    region
                        .modules
                        .iter()
                        .flat_map(|module| module_files(&path, module)),
                );
            }
        }
    }
    let mut file_depinfo = tcx.sess.file_depinfo.lock();
    for file in files {
        if let Some(text) = paths.text(&file) {
            names.extend(production_names(&text));
        }
        // Cargo compiles the crate again when one of them changes.
        if let Some(file) = file.to_str() {
            file_depinfo.insert(Symbol::intern(file));
        }
    }
    names
}
