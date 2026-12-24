//! `unshared-pointer`: `Rc` and `Arc` with one owner.

use std::collections::BTreeMap;

use crate::facts::{Program, UnsharedPointer};
use crate::lints::report::{HELD_IN_MIND, is_production_site, legit, push_overflow, subject};
use crate::lints::{Diagnostic, Lint, Location};

/// One finding per pointer type, at the first place that makes one.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    let mut by_type: BTreeMap<&str, Vec<(&str, &UnsharedPointer)>> = BTreeMap::new();
    for site in &program.unshared_pointers {
        if is_production_site(program, site.file, site.holder)
            && let Some(file) = program.file(site.file)
        {
            by_type
                .entry(&site.key)
                .or_default()
                .push((&file.path, site));
        }
    }
    by_type
        .into_values()
        .filter_map(|sites| report(program, sites))
        .collect()
}

fn report(program: &Program, mut sites: Vec<(&str, &UnsharedPointer)>) -> Option<Diagnostic> {
    sites.sort_by_key(|&(path, site)| (path, site.line, site.column));
    let &(path, first) = sites.first()?;
    let subject = subject(program, first.file, first.holder)?;
    let ty = &first.ty;
    let pointer = if ty.starts_with("Rc") { "Rc" } else { "Arc" };
    let mut evidence = vec![format!(
        "no code of the workspace, tests included, clones an `{ty}`, takes a `Weak` to it or hands it to code that may"
    )];
    evidence.extend(
        sites
            .iter()
            .skip(1)
            .take(HELD_IN_MIND)
            .map(|(path, site)| format!("{path}:{}:{}: makes one too", site.line, site.column)),
    );
    push_overflow(&mut evidence, sites.len().saturating_sub(1), "more place");
    let fix = if first.is_unsized {
        format!("hold a `Box<{}>`", first.pointee)
    } else {
        format!(
            "hold the `{}` itself, or a `Box` of it where it needs a pointer",
            first.pointee
        )
    };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::UnsharedPointer,
        key: format!("{subject} {ty}"),
        message: format!("`{subject}` makes an `{ty}` that never gets a second owner"),
        evidence,
        fix,
        legit_if: legit(
            Lint::UnsharedPointer,
            &format!("code for another platform or feature shares the `{pointer}`"),
        ),
        location: Some(Location {
            file: path.to_owned(),
            line: first.line,
            column: first.column,
            end: Some(first.end),
        }),
    })
}
