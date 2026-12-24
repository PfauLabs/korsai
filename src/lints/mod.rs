mod architecture;
mod blocking;
mod clocks;
mod clones;
mod config_fields;
mod crate_allow;
mod errors;
mod ownership;
mod panics;
mod report;
mod stubs;
mod tasks;
mod test_api;
mod traits;
mod unwired;

use std::collections::BTreeSet;

pub use crate::diagnostic::{Diagnostic, Lint, Location};
use crate::facts::Program;
use crate::graph::Graph;
use crate::settings::RuleOptions;
pub use report::counted;

enum Task {
    Plain(fn(&Context<'_>) -> Vec<Diagnostic>),
    WithGraph(fn(&Context<'_>, &Graph) -> Vec<Diagnostic>),
    WithLiveness {
        crate_allow: bool,
        run: fn(&Context<'_>, &unwired::Liveness) -> Vec<Diagnostic>,
    },
}

struct Context<'a> {
    program: &'a Program,
    selected: &'a BTreeSet<Lint>,
    options: &'a RuleOptions,
}

pub fn check(
    program: &Program,
    selected: &BTreeSet<Lint>,
    options: &RuleOptions,
) -> Vec<Diagnostic> {
    let tasks = collect_tasks(selected);
    if tasks.is_empty() {
        return Vec::new();
    }
    let need_graph = tasks.iter().any(|task| matches!(task, Task::WithGraph(_)));
    let need_liveness = tasks
        .iter()
        .any(|task| matches!(task, Task::WithLiveness { .. }));
    let need_crate_allow = tasks.iter().any(|task| {
        matches!(
            task,
            Task::WithLiveness {
                crate_allow: true,
                ..
            }
        )
    });
    let (graph, liveness) = match (need_graph, need_liveness) {
        (true, true) => {
            let mut graph = None;
            let mut liveness = None;
            std::thread::scope(|scope| {
                let graph_slot = &mut graph;
                scope.spawn(move || {
                    *graph_slot = Some(Graph::new(program));
                });
                liveness = Some(unwired::Liveness::new(program, need_crate_allow));
            });
            (graph, liveness)
        }
        (true, false) => (Some(Graph::new(program)), None),
        (false, true) => (
            None,
            Some(unwired::Liveness::new(program, need_crate_allow)),
        ),
        (false, false) => (None, None),
    };
    let context = Context {
        program,
        selected,
        options,
    };
    let mut diagnostics: Vec<Diagnostic> = crate::parallel_map(&tasks, |task| match task {
        Task::Plain(run) => run(&context),
        Task::WithGraph(run) => graph.as_ref().map_or_else(Vec::new, |g| run(&context, g)),
        Task::WithLiveness { run, .. } => liveness
            .as_ref()
            .map_or_else(Vec::new, |live| run(&context, live)),
    })
    .into_iter()
    .flatten()
    .collect();
    diagnostics.sort_by(|a, b| {
        (&a.lint, &a.key, &a.location, &a.message).cmp(&(&b.lint, &b.key, &b.location, &b.message))
    });
    diagnostics
}

fn collect_tasks(selected: &BTreeSet<Lint>) -> Vec<Task> {
    let mut tasks: Vec<Task> = Vec::new();
    let has = |lint| selected.contains(&lint);
    if has(Lint::PanicReachableFromPub) {
        tasks.push(Task::Plain(|ctx| {
            panics::check(
                ctx.program,
                &ctx.options.panic_reachable_from_pub,
                ctx.selected.contains(&Lint::UnwrapOnLookup),
            )
        }));
    }
    if has(Lint::UnwrapOnLookup) {
        tasks.push(Task::Plain(|ctx| {
            panics::check_lookups(ctx.program, &ctx.options.panic_reachable_from_pub)
        }));
    }
    if has(Lint::SingleImplTrait) {
        tasks.push(Task::Plain(|ctx| {
            traits::check(ctx.program, ctx.options.single_impl_trait)
        }));
    }
    if has(Lint::TimeInTest) {
        tasks.push(Task::Plain(|ctx| clocks::check(ctx.program)));
    }
    if has(Lint::UnwiredCode) {
        tasks.push(Task::WithLiveness {
            crate_allow: true,
            run: |ctx, live| unwired::check(ctx.program, live),
        });
        tasks.push(Task::WithLiveness {
            crate_allow: true,
            run: |ctx, live| crate_allow::check(ctx.program, live),
        });
    }
    if has(Lint::BlockingInAsync) {
        tasks.push(Task::Plain(|ctx| blocking::check(ctx.program)));
    }
    architecture::push_tasks(&mut tasks, selected);
    if has(Lint::SynonymFunction) {
        tasks.push(Task::Plain(|ctx| clones::duplicates::check(ctx.program)));
    }
    if has(Lint::DuplicateBody) {
        tasks.push(Task::Plain(|ctx| clones::duplicates::bodies(ctx.program)));
    }
    if has(Lint::RepeatedLogic) {
        tasks.push(Task::Plain(|ctx| clones::repeated(ctx.program)));
    }
    if has(Lint::TestOnlyApi) {
        tasks.push(Task::Plain(|ctx| test_api::check(ctx.program)));
    }
    if has(Lint::SilentError) {
        tasks.push(Task::Plain(|ctx| errors::silent_errors(ctx.program)));
    }
    if has(Lint::StringlyError) {
        tasks.push(Task::Plain(|ctx| errors::stringly_errors(ctx.program)));
    }
    if has(Lint::StringlyMatchedError) {
        tasks.push(Task::Plain(|ctx| errors::matched_texts(ctx.program)));
    }
    if has(Lint::LogAndSwallow) {
        tasks.push(Task::Plain(|ctx| {
            errors::swallow::log_swallows(ctx.program)
        }));
    }
    if has(Lint::ErrorSourceErasure) {
        tasks.push(Task::Plain(|ctx| {
            errors::swallow::source_erasures(ctx.program)
        }));
    }
    if has(Lint::NeedlessClone) {
        tasks.push(Task::Plain(|ctx| ownership::clones::check(ctx.program)));
    }
    if has(Lint::UnsharedPointer) {
        tasks.push(Task::Plain(|ctx| ownership::pointers::check(ctx.program)));
    }
    if has(Lint::NeedlessOwnedParam) {
        tasks.push(Task::Plain(|ctx| {
            ownership::clones::owned_params(ctx.program)
        }));
    }
    if has(Lint::DetachedFallibleTask) {
        tasks.push(Task::Plain(|ctx| tasks::check(ctx.program)));
    }
    if has(Lint::HeldAcrossAwait) {
        tasks.push(Task::Plain(|ctx| tasks::held_across_await(ctx.program)));
    }
    if has(Lint::FakeImplementation) {
        tasks.push(Task::WithLiveness {
            crate_allow: false,
            run: |ctx, live| stubs::check(ctx.program, live),
        });
    }
    if has(Lint::InertConfigField) {
        tasks.push(Task::Plain(|ctx| config_fields::check(ctx.program)));
    }
    tasks
}
