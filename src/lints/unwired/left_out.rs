use rustc_hash::{FxHashMap, FxHashSet};

use crate::facts::{Item, ItemFlags, ItemId, ItemKind, NodeId, Program, Visibility};
use crate::lints::report::bare_name;
use crate::source::NameUse;

/// Names of methods that types of the standard library have too, in order. `list.is_empty()`
/// says little about an `is_empty` of the workspace.
const STANDARD_METHODS: [&str; 216] = [
    "all",
    "and_then",
    "any",
    "append",
    "arg",
    "args",
    "as_bytes",
    "as_deref",
    "as_mut",
    "as_mut_ptr",
    "as_os_str",
    "as_path",
    "as_ptr",
    "as_ref",
    "as_slice",
    "as_str",
    "await",
    "binary_search",
    "borrow",
    "borrow_mut",
    "bytes",
    "capacity",
    "chain",
    "chars",
    "checked_add",
    "checked_sub",
    "chunks",
    "clear",
    "clone",
    "cloned",
    "cmp",
    "collect",
    "components",
    "contains",
    "contains_key",
    "copied",
    "count",
    "create",
    "created",
    "dedup",
    "default",
    "deref",
    "display",
    "drain",
    "duration_since",
    "elapsed",
    "encode",
    "ends_with",
    "entry",
    "enumerate",
    "env",
    "eq",
    "err",
    "exists",
    "exit",
    "expect",
    "extend",
    "extension",
    "file_name",
    "file_stem",
    "fill",
    "filter",
    "filter_map",
    "find",
    "find_map",
    "finish",
    "first",
    "flat_map",
    "flatten",
    "flush",
    "fmt",
    "fold",
    "for_each",
    "get",
    "get_mut",
    "get_or_insert_with",
    "hash",
    "id",
    "insert",
    "into",
    "into_inner",
    "into_iter",
    "into_owned",
    "is_absolute",
    "is_dir",
    "is_empty",
    "is_err",
    "is_file",
    "is_none",
    "is_ok",
    "is_some",
    "is_some_and",
    "is_symlink",
    "iter",
    "iter_mut",
    "join",
    "keys",
    "kill",
    "kind",
    "last",
    "len",
    "lines",
    "load",
    "lock",
    "map",
    "map_err",
    "map_or",
    "map_or_else",
    "max",
    "metadata",
    "min",
    "modified",
    "name",
    "ne",
    "new",
    "next",
    "next_back",
    "nth",
    "ok",
    "ok_or",
    "ok_or_else",
    "open",
    "or",
    "or_else",
    "or_insert",
    "or_insert_with",
    "output",
    "parent",
    "parse",
    "partial_cmp",
    "path",
    "peek",
    "pop",
    "position",
    "product",
    "push",
    "push_back",
    "push_str",
    "range",
    "read",
    "read_dir",
    "read_line",
    "read_to_end",
    "read_to_string",
    "recv",
    "remove",
    "repeat",
    "replace",
    "reserve",
    "resize",
    "retain",
    "rev",
    "rfind",
    "saturating_sub",
    "seek",
    "send",
    "set",
    "skip",
    "sort",
    "sort_by",
    "sort_by_key",
    "sort_unstable",
    "spawn",
    "split",
    "split_at",
    "split_off",
    "split_once",
    "split_whitespace",
    "starts_with",
    "status",
    "stderr",
    "stdin",
    "stdout",
    "step_by",
    "store",
    "strip_prefix",
    "strip_suffix",
    "success",
    "sum",
    "swap",
    "take",
    "take_while",
    "then",
    "then_some",
    "to_lowercase",
    "to_owned",
    "to_path_buf",
    "to_str",
    "to_string",
    "to_string_lossy",
    "to_uppercase",
    "to_vec",
    "trim",
    "trim_end",
    "trim_start",
    "truncate",
    "try_from",
    "try_into",
    "try_lock",
    "try_recv",
    "unwrap",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "values",
    "values_mut",
    "wait",
    "windows",
    "with_extension",
    "wrapping_add",
    "wrapping_sub",
    "write",
    "write_all",
    "write_fmt",
    "write_str",
    "zip",
];

/// The items that the code this build leaves out, such as that of another platform, uses. Only
/// its text is there to go by, so an item is among them when its name and what it belongs to
/// fit.
pub fn used_in_other_builds(program: &Program) -> Vec<ItemId> {
    let mut by_name: FxHashMap<&str, Vec<(NodeId, &NameUse)>> = FxHashMap::default();
    let mut reached: FxHashMap<NodeId, FxHashSet<NodeId>> = FxHashMap::default();
    for (&package, names) in &program.left_out_names {
        reached.insert(package, program.dependencies(package).into_iter().collect());
        for used in names {
            by_name
                .entry(used.name())
                .or_default()
                .push((package, used));
        }
    }
    if by_name.is_empty() {
        return Vec::new();
    }
    program
        .iter_items()
        .filter(|&(id, item)| {
            let Some(uses) = bare_name(program, id).and_then(|name| by_name.get(name)) else {
                return false;
            };
            let Some(home) = program.tree.package_of(item.owner) else {
                return false;
            };
            uses.iter().any(|&(package, used)| {
                let in_reach = package == home
                    || (item.visibility == Visibility::Public
                        && reached
                            .get(&package)
                            .is_some_and(|deps| deps.contains(&home)));
                in_reach
                    && fits(program, item, used)
                    && (!is_common(used) || names_type(program, package, item))
            })
        })
        .map(|(id, _)| id)
        .collect()
}

fn is_common(used: &NameUse) -> bool {
    matches!(used, NameUse::Member(name) if STANDARD_METHODS.binary_search(&name.as_str()).is_ok())
}

/// Whether the code that `package` leaves out also names the type of the method `item`.
fn names_type(program: &Program, package: NodeId, item: &Item) -> bool {
    let owner = item.parent.and_then(|parent| bare_name(program, parent));
    program.left_out_names.get(&package).is_some_and(|names| {
        names.iter().any(|used| match used {
            NameUse::Bare(name) | NameUse::In(_, name) => owner == Some(name),
            NameUse::Member(_) | NameUse::InType(_) => false,
        })
    })
}

/// Whether `used`, which has the name of `item`, can stand for it.
fn fits(program: &Program, item: &Item, used: &NameUse) -> bool {
    if !matches!(
        item.kind,
        ItemKind::Function | ItemKind::Constant | ItemKind::Type
    ) {
        return false;
    }
    let owner = item.parent.and_then(|parent| bare_name(program, parent));
    match (used, owner) {
        (NameUse::Bare(_), owner) => owner.is_none(),
        (NameUse::Member(_), owner) => {
            owner.is_some() && item.flags.contains(ItemFlags::TAKES_SELF)
        }
        (NameUse::In(path, _), Some(owner)) => path == "Self" || path == owner,
        // `Clock::new` is no function `new` of a module.
        (NameUse::In(path, _), None) => !path.starts_with(char::is_uppercase),
        (NameUse::InType(_), owner) => owner.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::STANDARD_METHODS;

    #[test]
    fn standard_methods_are_in_order() {
        assert!(STANDARD_METHODS.is_sorted());
    }
}
