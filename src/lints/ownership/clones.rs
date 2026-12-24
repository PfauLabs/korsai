//! `needless-clone` and `needless-owned-param`: copies of heap data that a reference could
//! replace, where they are made or where a parameter asks for them.

use std::collections::BTreeMap;

use crate::facts::{ForcedClone, ItemFlags, ItemId, NeedlessClone, Program};
use crate::lints::report::{
    HELD_IN_MIND, counted, handwritten, is_production_site, item_display, item_location, legit,
    listed, push_overflow, subject,
};
use crate::lints::{Diagnostic, Lint, Location};
use crate::wire::CopyUse;

pub fn check(program: &Program) -> Vec<Diagnostic> {
    program
        .needless_clones
        .iter()
        .filter(|site| is_production_site(program, site.file, site.holder))
        .filter_map(|site| report(program, site))
        .collect()
}

fn report(program: &Program, site: &NeedlessClone) -> Option<Diagnostic> {
    let subject = subject(program, site.file, site.holder)?;
    let copied = &site.copied;
    let (what, mut evidence, fix) = match &site.usage {
        CopyUse::Read => (
            format!("copies `{copied}` only to read it"),
            vec![
                format!("the copy is a `{}`, which owns heap memory", site.ty),
                format!(
                    "nothing changes, moves or drops `{copied}` while the copy is in use, so the borrow checker accepts a reference"
                ),
            ],
            match (&site.borrow, &site.binding) {
                (Some(borrow), Some(name)) => format!("borrow it: `let {name} = {borrow};`"),
                (Some(borrow), None) => format!("use `{borrow}` in place of the copy"),
                (None, Some(name)) => format!("let `{name}` borrow the original instead"),
                (None, None) => format!("in `{subject}`, borrow the original instead"),
            },
        ),
        CopyUse::Field { used, wasted } => {
            let wasted: Vec<String> = wasted.iter().map(|name| format!("`{name}`")).collect();
            (
                format!("copies all of `{copied}` to use only `{used}`"),
                vec![
                    format!("the copy is a `{}`, which owns heap memory", site.ty),
                    format!("nothing uses its copy of {}", listed(&wasted)),
                ],
                format!("copy only `{used}` out of `{copied}`"),
            )
        }
    };
    if site.in_loop {
        evidence.push("a loop makes the copy again on every turn".to_owned());
    }
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::NeedlessClone,
        key: format!("{subject} {copied}"),
        message: format!("`{subject}` {what}"),
        evidence,
        fix,
        legit_if: legit(
            Lint::NeedlessClone,
            "the original can change in a way that the borrow checker does not see, such as through FFI",
        ),
        location: Some(Location {
            file: program.file(site.file)?.path.clone(),
            line: site.line,
            column: site.column,
            end: Some(site.end),
        }),
    })
}

/// By-value parameters that their function only reads and for which production calls copy.
pub fn owned_params(program: &Program) -> Vec<Diagnostic> {
    let mut by_param: BTreeMap<(ItemId, u32), Vec<&ForcedClone>> = BTreeMap::new();
    for site in &program.forced_clones {
        if is_production_site(program, site.file, site.holder) {
            by_param
                .entry((site.callee, site.index))
                .or_default()
                .push(site);
        }
    }
    by_param
        .into_iter()
        .filter_map(|(param, sites)| report_param(program, param, &sites))
        .collect()
}

fn report_param(
    program: &Program,
    param: (ItemId, u32),
    sites: &[&ForcedClone],
) -> Option<Diagnostic> {
    let read = program.read_params.get(&param)?;
    let (function, _) = param;
    let item = program.item(function)?;
    if !handwritten(program, item)
        || item.flags.contains(ItemFlags::ENTRY_OR_FFI)
        || program.used_outside(function)
    {
        return None;
    }
    let name = item_display(program, function)?;
    let mut copies: Vec<(&str, u32, u32, &str)> = sites
        .iter()
        .filter_map(|site| {
            let path = program.file(site.file)?.path.as_str();
            Some((path, site.line, site.column, site.copied.as_str()))
        })
        .collect();
    copies.sort_unstable();
    let mut evidence: Vec<String> = copies
        .iter()
        .take(HELD_IN_MIND)
        .map(|(path, line, column, copied)| {
            format!("{path}:{line}:{column}: copies `{copied}` for this call")
        })
        .collect();
    push_overflow(&mut evidence, copies.len(), "more call");
    let (param, ty, borrowed) = (&read.name, &read.ty, &read.borrowed);
    let calls = counted(copies.len(), "call");
    let verb = if copies.len() == 1 { "copies" } else { "copy" };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::NeedlessOwnedParam,
        key: format!("{name}({param})"),
        message: format!(
            "`{name}` takes `{param}: {ty}` but only reads it, and {calls} {verb} a value for it"
        ),
        evidence,
        fix: format!("take `{param}: {borrowed}` and drop the copies at the calls"),
        legit_if: legit(
            Lint::NeedlessOwnedParam,
            "the function must own the value, such as to wipe a secret when it is done",
        ),
        location: item_location(program, function),
    })
}
