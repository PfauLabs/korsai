//! Rules of the `architecture` profile: design opinions about the shape of the code.

mod calls;
mod cycles;
mod deps;
mod generics;
mod json;
mod layout;
mod leaks;
mod passthrough;
mod placement;
mod reexports;
mod tangles;
mod visibility;

use std::collections::BTreeSet;

use crate::facts::{NodeId, Program};
use crate::lints::{Lint, Task};

pub(super) fn push_tasks(tasks: &mut Vec<Task>, selected: &BTreeSet<Lint>) {
    let has = |lint| selected.contains(&lint);
    if has(Lint::ImplAwayFromType) {
        tasks.push(Task::WithGraph(|ctx, graph| {
            placement::impls_away(ctx.program, graph)
        }));
    }
    if has(Lint::ModuleCycle) {
        tasks.push(Task::Plain(|ctx| cycles::check(ctx.program)));
    }
    if has(Lint::PubWithoutWorkspaceUser) {
        tasks.push(Task::Plain(|ctx| visibility::check(ctx.program)));
    }
    if has(Lint::DependencyForOneItem) {
        tasks.push(Task::Plain(|ctx| deps::check(ctx.program)));
    }
    if has(Lint::ShimReexport) {
        tasks.push(Task::Plain(|ctx| {
            reexports::check(ctx.program, &ctx.options.shim_reexport)
        }));
    }
    if has(Lint::Tangle) {
        tasks.push(Task::WithGraph(|ctx, graph| {
            tangles::check(ctx.program, graph)
        }));
    }
    if has(Lint::FieldLeak) {
        tasks.push(Task::WithGraph(|ctx, graph| {
            leaks::check(ctx.program, graph)
        }));
    }
    if has(Lint::PassThroughLayer) || has(Lint::ForwardingWrapper) {
        tasks.push(Task::Plain(|ctx| {
            passthrough::check(ctx.program, ctx.selected)
        }));
    }
    if has(Lint::SingleInstantiationGeneric) {
        tasks.push(Task::Plain(|ctx| generics::check(ctx.program)));
    }
    if has(Lint::BoolLiteralArgument) {
        tasks.push(Task::Plain(|ctx| {
            calls::bool_literal_arguments(ctx.program)
        }));
    }
    if has(Lint::TupleReturnIndexed) {
        tasks.push(Task::Plain(|ctx| calls::tuple_returns_indexed(ctx.program)));
    }
    if has(Lint::LongFile) {
        tasks.push(Task::Plain(|ctx| {
            layout::long_files(ctx.program, ctx.options.long_file)
        }));
    }
    if has(Lint::WideDirectory) {
        tasks.push(Task::Plain(|ctx| {
            layout::wide_directories(ctx.program, ctx.options.wide_directory)
        }));
    }
    if has(Lint::WideFile) {
        tasks.push(Task::Plain(|ctx| {
            layout::wide_files(ctx.program, ctx.options.wide_file)
        }));
    }
    if has(Lint::AccessorBesidePubField) {
        tasks.push(Task::Plain(|ctx| {
            placement::accessors_beside_pub_fields(ctx.program)
        }));
    }
    if has(Lint::UntypedJson) {
        tasks.push(Task::Plain(|ctx| json::untyped_json(ctx.program)));
    }
}

/// Which module files to inspect when checking whether a group of modules is generated.
#[derive(Clone, Copy)]
pub(super) enum GeneratedScope {
    /// Only files directly in each listed module.
    Direct,
    /// Files in each listed module and any of its submodules.
    WithSubmodules,
}

/// Whether every non-test file belonging to `modules` is generated.
pub(super) fn is_all_generated<'a>(
    program: &Program,
    modules: impl IntoIterator<Item = &'a NodeId>,
    scope: GeneratedScope,
) -> bool {
    let mut any = false;
    for &module in modules {
        any = true;
        let mut files = program
            .files
            .iter()
            .filter(|file| {
                !file.test
                    && match scope {
                        GeneratedScope::WithSubmodules => {
                            program.tree.is_within(file.module, module)
                        }
                        GeneratedScope::Direct => file.module == module,
                    }
            })
            .peekable();
        if files.peek().is_none() || !files.all(|file| file.generated) {
            return false;
        }
    }
    any
}
