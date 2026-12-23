pub mod swallow;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::facts::{
    ErrorTextMatch, FileId, ItemFlags, ItemId, ItemKind, Program, RefFlags, Reference,
    SwallowedError, Visibility,
};
use crate::lints::report::{
    HELD_IN_MIND, Site, is_production_site, item_display, item_location, legit, listed,
    push_overflow, subject, summarize_sites,
};
use crate::lints::{Diagnostic, Lint, Location};

pub fn silent_errors(program: &Program) -> Vec<Diagnostic> {
    let drop_only = drop_only_fns(program);
    let mut grouped: BTreeMap<(FileId, Option<ItemId>), Vec<&SwallowedError>> = BTreeMap::new();
    for swallowed in &program.swallowed_errors {
        if !is_production_site(program, swallowed.file, swallowed.holder)
            || swallowed
                .holder
                .is_some_and(|holder| drop_only.contains(&holder))
        {
            continue;
        }
        grouped
            .entry((swallowed.file, swallowed.holder))
            .or_default()
            .push(swallowed);
    }
    grouped
        .into_iter()
        .filter_map(|((file, holder), sites)| report_silent(program, file, holder, sites))
        .collect()
}

/// Functions that production code uses only from `impl Drop` blocks, directly or through other such
/// functions: like `drop` itself, they have no caller to report an error to. A function that code
/// outside the workspace can call is not one of them.
fn drop_only_fns(program: &Program) -> HashSet<ItemId> {
    let mut users: HashMap<ItemId, Vec<&Reference>> = HashMap::new();
    for reference in &program.references {
        // A function that calls itself says nothing about who starts it.
        if !reference.flags.contains(RefFlags::TEST) && reference.holder != Some(reference.item) {
            users.entry(reference.item).or_default().push(reference);
        }
    }
    users.retain(|&item, _| {
        program.item(item).is_some_and(|found| {
            found.kind == ItemKind::Function
                && !found
                    .flags
                    .intersects(ItemFlags::TRAIT_IMPL | ItemFlags::ENTRY_OR_FFI)
        }) && !program.used_outside(item)
    });
    let mut drop_only = HashSet::new();
    loop {
        let known = drop_only.len();
        for (&item, references) in &users {
            if references.iter().all(|reference| {
                reference.flags.contains(RefFlags::IN_DROP)
                    || reference
                        .holder
                        .is_some_and(|holder| drop_only.contains(&holder))
            }) {
                drop_only.insert(item);
            }
        }
        if drop_only.len() == known {
            return drop_only;
        }
    }
}

fn is_poison(entry: &SwallowedError) -> bool {
    entry.error == "std::sync::PoisonError" || entry.error == "std::sync::poison::PoisonError"
}

fn report_silent(
    program: &Program,
    file: FileId,
    holder: Option<ItemId>,
    sites: Vec<&SwallowedError>,
) -> Option<Diagnostic> {
    let path = &program.file(file)?.path;
    let subject = subject(program, file, holder)?;
    let poisoned = sites.iter().any(|entry| is_poison(entry));
    let sites = sites
        .into_iter()
        .map(|entry| Site {
            line: entry.line,
            column: entry.column,
            end: entry.end,
            label: entry.code.as_str(),
            here: if is_poison(entry) {
                format!(
                    "`{}` drops a `PoisonError`: another holder panicked under the lock, so the data it guards may be half updated",
                    entry.code
                )
            } else {
                format!(
                    "`{}` drops a `{}` without returning, logging or explaining it",
                    entry.code, entry.error
                )
            },
        })
        .collect();
    let summary = summarize_sites(path, sites, "more site");

    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::SilentError,
        message: format!("`{subject}` silently discards errors: {}", summary.labels),
        location: summary.location,
        evidence: summary.notes,
        fix: format!(
            "in `{subject}`, replace {} with `?` or real handling; where dropping an error is right, say why in a comment on that line{}",
            summary.labels,
            if poisoned {
                "; a `PoisonError` means code under the lock panicked, so make that code unable to panic, then propagate the error or stop"
            } else {
                ""
            }
        ),
        legit_if: legit(
            Lint::SilentError,
            "every error dropped here cannot happen or does not matter, such as best-effort cleanup",
        ),
        key: subject,
    })
}

pub fn stringly_errors(program: &Program) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (id, item) in program.iter_items() {
        if item.is_test()
            || !item.flags.contains(ItemFlags::STRINGLY_ERROR)
            || program.dev_only_gate(id).is_some()
            || program
                .tree
                .package_of(item.owner)
                .is_some_and(|pkg| program.dev_only_packages.contains(&pkg))
        {
            continue;
        }
        if item
            .parent
            .and_then(|parent| program.item(parent))
            .is_some_and(|parent| parent.visibility != Visibility::Public)
        {
            continue;
        }
        if item
            .file
            .and_then(|f| program.file(f))
            .is_some_and(|file| file.generated || file.test)
        {
            continue;
        }
        let Some(name) = item_display(program, id) else {
            continue;
        };
        diagnostics.push(Diagnostic {
            edits: Vec::new(),
            declarations: Vec::new(),
            lint: Lint::StringlyError,
            message: format!(
                "`{name}` returns a stringly-typed error (`Result<_, String>` or `&str`)"
            ),
            location: item_location(program, id),
            evidence: vec![format!(
                "`{name}` is public, so callers outside its module get the failure only as text"
            )],
            fix: format!(
                "give `{name}` an error enum with a variant per failure that implements `std::error::Error`, or return `anyhow::Error` when callers only report it"
            ),
            legit_if: legit(
                Lint::StringlyError,
                "every caller only shows the message to a person and never tells failures apart",
            ),
            key: name,
        });
    }
    diagnostics
}

pub fn matched_texts(program: &Program) -> Vec<Diagnostic> {
    let mut grouped: BTreeMap<ItemId, Vec<&ErrorTextMatch>> = BTreeMap::new();
    for found in &program.error_text_matches {
        if !is_production_site(program, found.file, None) {
            continue;
        }
        grouped.entry(found.producer).or_default().push(found);
    }
    grouped
        .into_iter()
        .filter_map(|(producer, sites)| report_matched(program, producer, sites))
        .collect()
}

fn report_matched(
    program: &Program,
    producer: ItemId,
    mut sites: Vec<&ErrorTextMatch>,
) -> Option<Diagnostic> {
    sites.sort_by_key(|site| {
        (
            program.file(site.file).map(|file| file.path.as_str()),
            site.line,
            site.column,
        )
    });
    let name = item_display(program, producer)?;
    let is_error_type = program
        .item(producer)
        .is_some_and(|item| item.kind == ItemKind::Type);
    let error = sites.first().map_or("", |site| site.error.as_str());
    let mut evidence: Vec<String> = sites
        .iter()
        .take(HELD_IN_MIND)
        .enumerate()
        .filter_map(|(index, site)| {
            let read = if is_error_type {
                format!("`{}` reads the text of `{name}`", site.code)
            } else {
                format!(
                    "`{}` reads the text of the `{}` that `{name}` returns",
                    site.code, site.error
                )
            };
            if index == 0 {
                Some(read)
            } else {
                let path = &program.file(site.file)?.path;
                Some(format!("{path}:{}:{}: {read}", site.line, site.column))
            }
        })
        .collect();
    push_overflow(&mut evidence, sites.len(), "more site");
    let checks: BTreeSet<&str> = sites.iter().map(|site| site.method.as_str()).collect();
    let checks: Vec<String> = checks.iter().map(|check| format!("`{check}`")).collect();
    let location = sites.first().and_then(|site| {
        Some(Location {
            file: program.file(site.file)?.path.clone(),
            line: site.line,
            column: site.column,
            end: Some(site.end),
        })
    });
    let fix = if is_text_type(error) {
        format!(
            "give `{name}` an error enum with a variant for each failure that callers check, and match on the variants instead of the text"
        )
    } else {
        format!(
            "match on the variants of `{error}` instead of its text; add a variant to `{error}` for a failure that has none"
        )
    };
    let message = if is_error_type {
        format!(
            "code tells `{name}` values apart by their text with {}",
            listed(&checks)
        )
    } else {
        format!(
            "callers tell the errors of `{name}` apart by their text with {}",
            listed(&checks)
        )
    };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::StringlyMatchedError,
        message,
        location,
        evidence,
        fix,
        legit_if: legit(
            Lint::StringlyMatchedError,
            "the text comes from outside the program and has no structure to match, such as the message of a remote peer",
        ),
        key: name,
    })
}

fn is_text_type(error: &str) -> bool {
    let inner = error.trim().trim_start_matches('&').trim_start();
    let inner = inner
        .strip_prefix('\'')
        .and_then(|rest| rest.split_once(char::is_whitespace))
        .map_or(inner, |(_, rest)| rest.trim_start());
    matches!(
        inner,
        "str" | "std::string::String" | "alloc::string::String"
    )
}

#[cfg(test)]
mod tests {
    use super::is_text_type;

    #[test]
    fn text_type_handles_any_reference_lifetime() {
        assert!(is_text_type("&str"));
        assert!(is_text_type("&'static str"));
        assert!(is_text_type("&'a str"));
        assert!(is_text_type("&'_ str"));
        assert!(is_text_type("std::string::String"));
        assert!(is_text_type("alloc::string::String"));
        assert!(!is_text_type("&'a MyError"));
        assert!(!is_text_type("std::io::Error"));
    }
}
