use super::report::{is_production_site, item_display};
use super::unwired::Liveness;
use super::{Diagnostic, Lint, Location};
use crate::facts::{Program, StubFn};

/// Functions production can run whose body is a constant success value that ignores their
/// parameters.
pub fn check(program: &Program, liveness: &Liveness) -> Vec<Diagnostic> {
    if program.stub_fns.is_empty() {
        return Vec::new();
    }
    program
        .stub_fns
        .iter()
        .filter(|stub| {
            is_production_site(program, stub.file, Some(stub.item))
                && liveness.is_reachable(stub.item)
        })
        .filter_map(|stub| report(program, stub))
        .collect()
}

/// "`a`", "`a` and `b`", "`a`, `b` and `c`".
fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn report(program: &Program, stub: &StubFn) -> Option<Diagnostic> {
    let name = item_display(program, stub.item)?;
    let unused: Vec<String> = stub
        .unused
        .iter()
        .map(|param| format!("`{param}`"))
        .collect();
    let mut evidence = vec![if stub.from_string {
        format!(
            "its return value calls it a placeholder: \"{}\"",
            stub.marker
        )
    } else {
        format!("its comment calls it a placeholder: \"{}\"", stub.marker)
    }];
    if stub.trait_impl {
        evidence.push("it implements a trait method that has no default body".to_owned());
    }
    let legit_if = if stub.from_string {
        format!(
            "returning `{}` is the intended behavior, such as a deliberate no-op; then add `{}`",
            stub.returns,
            Lint::FakeImplementation.rule().suppression(),
        )
    } else {
        format!(
            "returning `{}` is the intended behavior, such as a deliberate no-op; then reword the comment to say so instead of calling it a placeholder, or add `{}`",
            stub.returns,
            Lint::FakeImplementation.rule().suppression(),
        )
    };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::FakeImplementation,
        key: name.clone(),
        message: format!(
            "`{name}` ignores {} and always returns `{}`",
            unused.join(", "),
            stub.returns
        ),
        location: Some(Location::at(
            program.file(stub.file)?.path.clone(),
            stub.line,
            stub.column,
        )),
        evidence,
        fix: format!(
            "implement `{name}` so that it uses {}; until then, make the placeholder fail loudly with `todo!()` or an error",
            and_list(&unused)
        ),
        legit_if,
    })
}
