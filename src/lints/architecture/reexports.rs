use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::diagnostic::{Change, Edit, Location};
use crate::facts::{
    ImportPath, Item, ItemFlags, ItemId, ItemKind, NodeId, Program, Reexport, ReexportKind,
    RefFlags, TargetKind,
};
use crate::lints::report::{ancestors, clickable, item_display, item_location, key_path, legit};
use crate::lints::{Diagnostic, Lint};
use crate::models::normalize_crate_name;
use crate::settings::ShimReexportOptions;
use crate::wire::LayerFnFlags;

/// `pub use` and `pub type` names for another workspace package's item that the re-exporting
/// package's own API does not need, or that leave callers two paths to one item.
pub fn check(program: &Program, options: &ShimReexportOptions) -> Vec<Diagnostic> {
    let facades: HashSet<String> = options
        .facades
        .iter()
        .map(|name| normalize_crate_name(name))
        .collect();
    let gathering = gathering_packages(program);
    let named = named_by_signatures(program);
    let mut imports_by_target: HashMap<ItemId, Vec<&ImportPath>> = HashMap::new();
    for import in &program.import_paths {
        imports_by_target
            .entry(import.target)
            .or_default()
            .push(import);
    }
    let mut diagnostics = Vec::new();
    for reexport in &program.reexports {
        let (Some(alias), Some(target)) = (&reexport.alias, reexport.target) else {
            continue;
        };
        let Some(package) = program.tree.package_of(reexport.owner) else {
            continue;
        };
        if program
            .tree
            .node(package)
            .is_some_and(|node| facades.contains(&node.name))
            || gathering.contains(&package)
            || alias.module.iter().any(|module| is_prelude(module))
            || program.tree.is_test(reexport.owner)
            || program.item(target).is_none_or(Item::is_test)
            || reexport
                .file
                .and_then(|file| program.file(file))
                .is_some_and(|file| file.generated)
        {
            continue;
        }
        let target_imports = imports_by_target
            .get(&target)
            .map_or(&[][..], Vec::as_slice);
        let unused = !named.contains(&(package, target));
        let paths = import_paths(program, target_imports, package);
        let two_paths = paths.contains_key(&package) && paths.len() > 1;
        if unused || two_paths {
            let shim = Shim {
                reexport,
                alias: key_path(alias),
                target,
                package,
            };
            diagnostics.extend(shim.diagnostic(
                program,
                target_imports,
                unused,
                two_paths.then_some(&paths),
            ));
        }
    }
    diagnostics
}

/// A module whose name says it gathers names for a glob import: `prelude`, `test_prelude`.
fn is_prelude(module: &str) -> bool {
    module == "prelude" || module.ends_with("_prelude")
}

/// Packages whose library gathers the API of other workspace packages, as a facade or umbrella
/// crate does: it re-exports items of at least three of them and defines at most one type,
/// function or constant of its own for every ten names it re-exports.
fn gathering_packages(program: &Program) -> HashSet<NodeId> {
    let mut reexported: HashMap<NodeId, (usize, BTreeSet<NodeId>)> = HashMap::new();
    let mut aliases: HashSet<usize> = HashSet::new();
    for reexport in &program.reexports {
        if program.tree.is_test(reexport.owner) {
            continue;
        }
        let Some(package) = program.tree.package_of(reexport.owner) else {
            continue;
        };
        let (count, sources) = reexported.entry(package).or_default();
        *count += 1;
        sources.insert(reexport.target_package);
        if let Some(&alias) = reexport
            .alias
            .as_ref()
            .and_then(|alias| program.item_ids.get(alias))
        {
            aliases.insert(alias.index());
        }
    }
    let mut own: HashMap<NodeId, usize> = HashMap::new();
    for (index, item) in program.items.iter().enumerate() {
        if item.in_lib
            && !item.is_test()
            && item.parent.is_none()
            && matches!(
                item.kind,
                ItemKind::Type | ItemKind::Function | ItemKind::Constant
            )
            && !aliases.contains(&index)
            && let Some(package) = program.tree.package_of(item.owner)
        {
            *own.entry(package).or_default() += 1;
        }
    }
    reexported
        .into_iter()
        .filter(|(package, (count, sources))| {
            sources.len() >= 3 && own.get(package).copied().unwrap_or(0) * 10 <= *count
        })
        .map(|(package, _)| package)
        .collect()
}

struct Shim<'a> {
    reexport: &'a Reexport,
    alias: String,
    target: ItemId,
    package: NodeId,
}

impl Shim<'_> {
    fn diagnostic(
        &self,
        program: &Program,
        target_imports: &[&ImportPath],
        unused: bool,
        paths: Option<&BTreeMap<NodeId, Site>>,
    ) -> Option<Diagnostic> {
        let tree = &program.tree;
        let here = &tree.node(self.package)?.name;
        let target_path = item_display(program, self.target)?;
        let name = &program.item(self.target)?.name;
        let mut evidence = vec![item_location(program, self.target).map_or_else(
            || format!("the item is `{target_path}`"),
            |at| format!("the item is `{target_path}` at {}", clickable(&at)),
        )];
        let mut reasons = Vec::new();
        if unused {
            evidence.push(format!(
                "no public signature of `{here}` used from outside `{here}` names `{name}`"
            ));
            reasons.push(format!("no public signature of `{here}` names it"));
        }
        if let Some(paths) = paths {
            for site in paths.values() {
                evidence.push(format!(
                    "imported as `{}` at {}",
                    site.written,
                    clickable(&site.location)
                ));
            }
            reasons.push("callers import it through more than one path".to_owned());
        }
        Some(Diagnostic {
            edits: self.edits(program, target_imports),
            declarations: Vec::new(),
            lint: Lint::ShimReexport,
            key: self.alias.clone(),
            message: format!(
                "`{}` {} `{target_path}`, but {}",
                self.alias,
                match self.reexport.kind {
                    ReexportKind::TypeAlias => "is an alias of",
                    ReexportKind::Use | ReexportKind::Glob => "re-exports",
                },
                reasons.join(", and ")
            ),
            location: self.location(program),
            evidence,
            fix: format!(
                "delete the re-export `{}` and import `{target_path}` from its own crate where it is used",
                self.alias
            ),
            legit_if: legit(
                Lint::ShimReexport,
                &format!(
                    "`{here}` gathers the API of its dependencies for its users on purpose (list it under `facades` in `[rules.shim-reexport]` to exempt the whole package), or the alias picks between targets by `#[cfg]` across separate modules"
                ),
            ),
        })
    }

    /// Deletes the `pub use` and points the imports that go through it at the item's own
    /// crate, by the path other imports of it already use or by where it is defined. None for
    /// a `pub type`, a renaming `use`, or an import korsai cannot place.
    fn edits(&self, program: &Program, target_imports: &[&ImportPath]) -> Vec<Edit> {
        let (Some(target), Some(alias)) = (program.item(self.target), &self.reexport.alias) else {
            return Vec::new();
        };
        let Some(file) = self.reexport.file.and_then(|file| program.file(file)) else {
            return Vec::new();
        };
        if self.reexport.kind != ReexportKind::Use || alias.name != target.name {
            return Vec::new();
        }
        let width = |text: &str| u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        let name = &alias.name;
        let (line, column) = (self.reexport.line, self.reexport.column);
        let mut edits = vec![Edit {
            file: file.path.clone(),
            start: (line, column),
            end: (line, column.saturating_add(width(name))),
            change: Change::DeleteUse,
        }];
        let direct = target_imports
            .iter()
            .copied()
            .filter(|import| import.via == self.reexport.target_package)
            .min_by_key(|import| (import.test, import.written.len(), &import.written))
            .map(|import| import.written.join("::"))
            .or_else(|| item_display(program, self.target));
        let Some(direct) = direct else {
            return Vec::new();
        };
        // The path through the re-export, after the crate name.
        let shim: Vec<String> = alias.module.iter().chain([name]).cloned().collect();
        for &import in target_imports {
            if import.via != self.package || import.written.get(1..) != Some(shim.as_slice()) {
                continue;
            }
            let Some(file) = import.file.and_then(|file| program.file(file)) else {
                return Vec::new();
            };
            let written = import.written.join("::");
            let Some(before) = width(&written).checked_sub(width(name)) else {
                return Vec::new();
            };
            let Some(start) = import.column.checked_sub(before) else {
                return Vec::new();
            };
            edits.push(Edit {
                file: file.path.clone(),
                start: (import.line, start),
                end: (import.line, import.column.saturating_add(width(name))),
                change: Change::Replace {
                    from: written,
                    to: direct.clone(),
                },
            });
        }
        edits.sort();
        edits.dedup();
        edits
    }

    fn location(&self, program: &Program) -> Option<Location> {
        let file = self.reexport.file?;
        Some(Location::at(
            program.file(file)?.path.clone(),
            self.reexport.line,
            self.reexport.column,
        ))
    }
}

/// `(package, item)` for each item named by an exported signature of that package (a function,
/// `pub` field, `pub const`/`static`, type alias, `pub trait`/trait item, or exported type's
/// generic bounds)
/// that production code outside the package's library uses.
fn named_by_signatures(program: &Program) -> HashSet<(NodeId, ItemId)> {
    let mut called_outside: HashSet<ItemId> = HashSet::new();
    for reference in program
        .references
        .iter()
        .filter(|r| !r.flags.contains(RefFlags::TEST))
    {
        let Some(owner) = program.item(reference.item).map(|item| item.owner) else {
            continue;
        };
        if reference.unit != TargetKind::Lib
            || program.tree.package_of(reference.from) != program.tree.package_of(owner)
        {
            called_outside.insert(reference.item);
        }
    }
    let is_used_outside =
        |id: ItemId| ancestors(program, id).any(|up| called_outside.contains(&up));
    // `pub type Codec = core_lib::Codec;` is the second name itself, not a signature.
    let second_names: HashSet<ItemId> = program
        .reexports
        .iter()
        .filter_map(|reexport| program.item_ids.get(reexport.alias.as_ref()?).copied())
        .collect();
    let mut named = HashSet::new();
    for function in program
        .layer_fns
        .iter()
        .filter(|f| f.flags.contains(LayerFnFlags::EXPORTED))
    {
        let Some(&id) = program.item_ids.get(&function.item) else {
            continue;
        };
        if !called_outside.contains(&id) {
            continue;
        }
        let Some(package) = program
            .item(id)
            .and_then(|item| program.tree.package_of(item.owner))
        else {
            continue;
        };
        for key in &function.sig_types {
            if let Some(&named_id) = program.item_ids.get(key) {
                named.insert((package, named_id));
            }
        }
    }
    for (&id, sig_types) in &program.item_sig_types {
        let Some(item) = program
            .item(id)
            .filter(|item| item.flags.contains(ItemFlags::EXPORTED))
        else {
            continue;
        };
        if second_names.contains(&id) || !is_used_outside(id) {
            continue;
        }
        let Some(package) = program.tree.package_of(item.owner) else {
            continue;
        };
        for &named_id in sig_types {
            named.insert((package, named_id));
        }
    }
    named
}

struct Site {
    written: String,
    location: Location,
}

/// The first production import of `target` through each package, outside `package` itself.
fn import_paths(
    program: &Program,
    target_imports: &[&ImportPath],
    package: NodeId,
) -> BTreeMap<NodeId, Site> {
    let mut paths: BTreeMap<NodeId, Site> = BTreeMap::new();
    for &import in target_imports {
        if import.test || program.tree.package_of(import.from) == Some(package) {
            continue;
        }
        let Some(file) = import.file.and_then(|file| program.file(file)) else {
            continue;
        };
        let location = Location::at(file.path.clone(), import.line, import.column);
        match paths.entry(import.via) {
            Entry::Vacant(slot) => {
                slot.insert(Site {
                    written: import.written.join("::"),
                    location,
                });
            }
            Entry::Occupied(mut slot) => {
                if location < slot.get().location {
                    slot.insert(Site {
                        written: import.written.join("::"),
                        location,
                    });
                }
            }
        }
    }
    paths
}
