use std::collections::{BTreeMap, BTreeSet};

use crate::facts::{FileId, ItemId, JsonAccess, Program};
use crate::lints::report::{
    Site, counted, is_production_site, legit, listed, subject, summarize_sites,
};
use crate::lints::{Diagnostic, Lint};

/// Minimum nested literal-key depth that triggers `untyped-json`.
const MIN_CHAIN_DEPTH: usize = 2;

/// Minimum distinct literal string keys in one function that triggers `untyped-json` even when flat.
const MIN_FLAT_KEYS: usize = 3;

pub fn untyped_json(program: &Program) -> Vec<Diagnostic> {
    let mut grouped: BTreeMap<(FileId, Option<ItemId>), Vec<&JsonAccess>> = BTreeMap::new();
    for access in &program.json_accesses {
        if !is_production_site(program, access.file, access.holder) {
            continue;
        }
        grouped
            .entry((access.file, access.holder))
            .or_default()
            .push(access);
    }
    grouped
        .into_iter()
        .filter_map(|((file, holder), accesses)| report_untyped(program, file, holder, &accesses))
        .collect()
}

fn report_untyped(
    program: &Program,
    file: FileId,
    holder: Option<ItemId>,
    accesses: &[&JsonAccess],
) -> Option<Diagnostic> {
    let max_depth = accesses
        .iter()
        .map(|access| access.keys.len())
        .max()
        .unwrap_or(0);
    let distinct_keys: BTreeSet<&str> = accesses
        .iter()
        .flat_map(|access| access.keys.iter().map(String::as_str))
        .collect();
    let has_chain = max_depth >= MIN_CHAIN_DEPTH;
    let has_multi_keys = distinct_keys.len() >= MIN_FLAT_KEYS;
    if !has_chain && !has_multi_keys {
        return None;
    }

    let path = &program.file(file)?.path;
    let subject = subject(program, file, holder)?;
    let selected = select_display_sites(accesses, has_chain, has_multi_keys);
    let sites = selected
        .into_iter()
        .map(|entry| Site {
            line: entry.line,
            column: entry.column,
            end: entry.end,
            label: entry.code.as_str(),
            here: if entry.keys.len() >= MIN_CHAIN_DEPTH {
                format!(
                    "`{}` traverses nested keys `{}` on `serde_json::Value`",
                    entry.code,
                    chain_path(&entry.keys)
                )
            } else {
                let key = entry.keys.first().map_or("", String::as_str);
                format!(
                    "`{}` reads key `\"{key}\"` from `serde_json::Value`",
                    entry.code
                )
            },
        })
        .collect();
    let summary = summarize_sites(path, sites, "more access");

    let quoted_keys: Vec<String> = distinct_keys
        .iter()
        .map(|key| format!("`\"{key}\"`"))
        .collect();
    let message = if has_chain {
        format!(
            "`{subject}` traverses `serde_json::Value` by nested string keys (depth {max_depth}, {}): {}",
            counted(distinct_keys.len(), "distinct key"),
            listed(&quoted_keys)
        )
    } else {
        format!(
            "`{subject}` extracts {} from `serde_json::Value`: {}",
            counted(distinct_keys.len(), "literal string key"),
            listed(&quoted_keys)
        )
    };

    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::UntypedJson,
        message,
        location: summary.location,
        evidence: summary.notes,
        fix: format!(
            "in `{subject}`, define a `#[derive(Deserialize)]` struct for the expected JSON shape and deserialize with `serde_json::from_value` or `serde_json::from_str` instead of indexing `serde_json::Value` (for a dynamic or deferred sub-payload inside a typed envelope, hold `Box<serde_json::value::RawValue>`)"
        ),
        legit_if: legit(
            Lint::UntypedJson,
            "the JSON payload has a dynamic or arbitrary schema that cannot be modeled statically as a struct",
        ),
        key: subject,
    })
}

fn select_display_sites<'a>(
    accesses: &[&'a JsonAccess],
    has_chain: bool,
    has_multi_keys: bool,
) -> Vec<&'a JsonAccess> {
    if !has_chain {
        return accesses.to_vec();
    }
    if !has_multi_keys {
        return accesses
            .iter()
            .copied()
            .filter(|access| access.keys.len() >= MIN_CHAIN_DEPTH)
            .collect();
    }
    let chain_roots: BTreeSet<&str> = accesses
        .iter()
        .filter(|access| access.keys.len() >= MIN_CHAIN_DEPTH)
        .filter_map(|access| access.keys.first().map(String::as_str))
        .collect();
    accesses
        .iter()
        .copied()
        .filter(|access| {
            access.keys.len() >= MIN_CHAIN_DEPTH
                || access
                    .keys
                    .first()
                    .is_none_or(|key| !chain_roots.contains(key.as_str()))
        })
        .collect()
}

fn chain_path(keys: &[String]) -> String {
    keys.iter()
        .map(|key| format!("\"{key}\""))
        .collect::<Vec<_>>()
        .join(" -> ")
}
