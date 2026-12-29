use std::collections::{BTreeMap, BTreeSet};

use crate::facts::{File, FileId, Item, ItemFlags, ItemKind, NodeId, Program, Visibility};
use crate::lints::report::{leaf_name, listed};
use crate::lints::{Diagnostic, Lint, Location};
use crate::settings::{LongFileOptions, WideDirectoryOptions, WideFileOptions};
use crate::wire::LineCount;

const ROOT_FILES: [&str; 3] = ["mod.rs", "lib.rs", "main.rs"];

pub fn long_files(program: &Program, options: LongFileOptions) -> Vec<Diagnostic> {
    program
        .files
        .iter()
        .filter(|file| !file.test && !file.generated)
        .filter_map(|file| {
            let lines = counted(file.prod_lines, options);
            (lines > options.max_lines).then(|| long_file(file, lines, options))
        })
        .collect()
}

/// The lines that count toward the limit.
fn counted(lines: LineCount, options: LongFileOptions) -> usize {
    let mut counted = lines.code;
    if !options.skip_blank_lines {
        counted += lines.blank;
    }
    if !options.skip_comments {
        counted += lines.comment;
    }
    counted
}

pub fn wide_directories(program: &Program, options: WideDirectoryOptions) -> Vec<Diagnostic> {
    let most = options.max_entries;
    let mut diagnostics = Vec::new();
    let mut directories: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut packages: BTreeMap<&str, BTreeMap<NodeId, BTreeSet<&str>>> = BTreeMap::new();
    for file in program
        .files
        .iter()
        .filter(|file| !file.test && !file.generated)
    {
        let package = program.tree.package_of(file.module);
        for (directory, member) in holders(&file.path) {
            if let Some(package) = package {
                packages
                    .entry(directory)
                    .or_default()
                    .entry(package)
                    .or_default()
                    .insert(member);
            }
            if ROOT_FILES.contains(&member) {
                continue;
            }
            directories.entry(directory).or_default().insert(member);
        }
    }
    diagnostics.extend(
        directories
            .iter()
            .filter(|(_, members)| members.len() > most)
            .filter(|(directory, _)| !is_bin_directory(directory))
            .filter(|(directory, _)| !packages.get(*directory).is_some_and(holds_packages))
            .map(|(directory, members)| wide_directory(program, directory, members, most)),
    );
    diagnostics
}

/// `src/bin/` holds one binary crate per member.
fn is_bin_directory(directory: &str) -> bool {
    directory == "src/bin" || directory.ends_with("/src/bin")
}

/// A directory like `crates/` whose members are the roots of different workspace
/// packages is a workspace layout, not a module that grew too wide.
fn holds_packages(by_package: &BTreeMap<NodeId, BTreeSet<&str>>) -> bool {
    by_package.len() > 1 && by_package.values().all(|members| members.len() == 1)
}

/// Files that many items outside them can use, such as a `models.rs` that takes in every type.
pub fn wide_files(program: &Program, options: WideFileOptions) -> Vec<Diagnostic> {
    let mut by_file: BTreeMap<FileId, Vec<&Item>> = BTreeMap::new();
    for item in &program.items {
        if let Some(file_id) = item.file
            && let Some(file) = program.file(file_id)
            && !file.test
            && !file.generated
            && item.owner == file.module
            && is_offered(item)
        {
            by_file.entry(file_id).or_default().push(item);
        }
    }
    by_file
        .into_iter()
        .filter(|(_, items)| items.len() > options.max_items)
        .filter_map(|(id, items)| Some(wide_file(program.file(id)?, items, options.max_items)))
        .collect()
}

/// A function, type, trait, constant or static, not a member of one, that code outside its
/// module can name.
fn is_offered(item: &Item) -> bool {
    matches!(
        item.kind,
        ItemKind::Function | ItemKind::Type | ItemKind::Constant
    ) && item.parent.is_none()
        && item.visibility != Visibility::Private
        && !item.is_test()
        && !item
            .flags
            .intersects(ItemFlags::FROM_MACRO | ItemFlags::TRAIT_IMPL)
}

fn holders(path: &str) -> impl Iterator<Item = (&str, &str)> {
    let ends = path
        .match_indices('/')
        .map(|(at, _)| at + 1)
        .chain([path.len()]);
    let mut start = 0usize;
    ends.map(move |end| {
        let directory = path.get(..start.saturating_sub(1)).unwrap_or_default();
        let member = path.get(start..end).unwrap_or_default();
        start = end;
        (directory, member)
    })
}

fn long_file(file: &File, lines: usize, options: LongFileOptions) -> Diagnostic {
    let left_out = match (options.skip_blank_lines, options.skip_comments) {
        (false, false) => "doc comments and",
        (true, false) => "blank lines, doc comments and",
        (false, true) => "comments and",
        (true, true) => "blank lines, comments and",
    };
    Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::LongFile,
        key: file.path.clone(),
        message: format!(
            "`{}` is long: it has {lines} lines, more than {}",
            file.path, options.max_lines
        ),
        location: Some(Location::file_start(file.path.clone())),
        evidence: vec![format!(
            "{lines} lines, not counting {left_out} `#[cfg(test)]` modules"
        )],
        fix: format!(
            "split `{}` along its responsibilities into submodules",
            file.path
        ),
        legit_if: format!(
            "the file is one cohesive unit, such as a table or a state machine that reads best in one place; then add `{}` at its top",
            Lint::LongFile.rule().file_suppression()
        ),
    }
}

fn wide_file(file: &File, mut items: Vec<&Item>, most: usize) -> Diagnostic {
    items.sort_by_key(|item| (item.line, item.column));
    let evidence = [
        (ItemKind::Type, "type or trait", "types and traits"),
        (ItemKind::Function, "function", "functions"),
        (
            ItemKind::Constant,
            "constant or static",
            "constants and statics",
        ),
    ]
    .into_iter()
    .filter_map(|(kind, one, many)| {
        let names: Vec<String> = items
            .iter()
            .filter(|item| item.kind == kind)
            .map(|item| leaf_name(&item.name).to_owned())
            .collect();
        let noun = if names.len() == 1 { one } else { many };
        (!names.is_empty()).then(|| format!("{} {noun}: {}", names.len(), listed(&names)))
    })
    .collect();
    Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::WideFile,
        key: file.path.clone(),
        message: format!(
            "`{}` is wide: it defines {} items that code outside it can use, more than {most}",
            file.path,
            items.len()
        ),
        location: Some(Location::file_start(file.path.clone())),
        evidence,
        fix: format!(
            "move the items of `{}` that belong together into files of their own",
            file.path
        ),
        legit_if: format!(
            "the items are one family that reads best in one place, such as a table of constants or the messages of one protocol; then add `{}` at its top",
            Lint::WideFile.rule().file_suppression()
        ),
    }
}

fn wide_directory(
    program: &Program,
    directory: &str,
    members: &BTreeSet<&str>,
    most: usize,
) -> Diagnostic {
    let inside = if directory.is_empty() {
        String::new()
    } else {
        format!("{directory}/")
    };
    let shown = if directory.is_empty() {
        "./"
    } else {
        inside.as_str()
    };
    let (directories, files): (Vec<String>, Vec<String>) = members
        .iter()
        .map(|&member| member.to_owned())
        .partition(|member| member.ends_with('/'));
    let evidence = [
        (files, "file", "files"),
        (directories, "directory", "directories"),
    ]
    .into_iter()
    .filter(|(names, ..)| !names.is_empty())
    .map(|(names, one, many)| {
        let noun = if names.len() == 1 { one } else { many };
        format!("{} {noun}: {}", names.len(), listed(&names))
    })
    .collect();
    let beside = format!("{directory}.rs");
    let declaring = ROOT_FILES
        .into_iter()
        .map(|name| format!("{inside}{name}"))
        .filter(|path| program.files.iter().any(|file| file.path == *path))
        .chain(
            (!directory.is_empty() && program.files.iter().any(|file| file.path == beside))
                .then_some(beside),
        )
        .next();
    Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::WideDirectory,
        key: shown.to_owned(),
        message: format!(
            "`{shown}` is wide: it holds {} files and directories, more than {most}",
            members.len()
        ),
        location: declaring.map(Location::file_start),
        evidence,
        fix: format!(
            "group related files in `{shown}` into submodules, or split it by responsibility"
        ),
        legit_if: format!(
            "the entries are parallel and independent, such as one file per command or per format; then add `{}` at the top of the file that declares them",
            Lint::WideDirectory.rule().file_suppression()
        ),
    }
}
