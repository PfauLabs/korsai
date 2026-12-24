//! `needless-clone`: copies of heap data that a reference could replace.

use super::report::{is_production_site, legit, listed, subject};
use super::{Diagnostic, Lint, Location};
use crate::facts::{NeedlessClone, Program};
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
                (None, _) => "borrow the original instead of copying it".to_owned(),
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
