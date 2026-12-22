use super::report::{HELD_IN_MIND, is_production_site, legit, push_overflow, subject};
use super::{Diagnostic, Lint, Location};
use crate::facts::{DetachedTask, HeldAcrossAwait, Program};

/// One finding per spawn site whose fallible output nobody can observe.
pub fn check(program: &Program) -> Vec<Diagnostic> {
    program
        .detached_tasks
        .iter()
        .filter(|task| is_production_site(program, task.file, task.holder))
        .filter_map(|task| report(program, task))
        .collect()
}

fn report(program: &Program, task: &DetachedTask) -> Option<Diagnostic> {
    let path = &program.file(task.file)?.path;
    let subject = subject(program, task.file, task.holder)?;
    let mut evidence = Vec::new();
    if let Some(runs) = &task.runs {
        evidence.push(format!(
            "the task runs `{runs}`; its `{}` goes nowhere",
            task.output
        ));
    }
    if let Some(line) = task.option_failure {
        evidence.push(format!(
            "{path}:{line}: the task gives up with `?` on an `Option`, so `None` is its failure"
        ));
    }
    if evidence.is_empty() {
        evidence.push(format!(
            "the task returns `{}`, and its handle is {}",
            task.output, task.dropped
        ));
    }
    let fix = if task.spawner.contains("thread") {
        format!(
            "keep the handle from `{}` and `.join()` it, or handle the error inside the thread so it returns `()`",
            task.spawner
        )
    } else {
        format!(
            "keep the handle from `{}` and `.await` it (a `JoinSet` holds many), or handle the error inside the task so it returns `()`",
            task.spawner
        )
    };
    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::DetachedFallibleTask,
        key: subject.clone(),
        message: format!(
            "`{}` in `{subject}` detaches a task returning `{}`: its handle is {}, so the error is never seen",
            task.spawner, task.output, task.dropped
        ),
        location: Some(Location {
            file: path.clone(),
            line: task.line,
            column: task.column,
            end: Some(task.end),
        }),
        evidence,
        fix,
        legit_if: legit(
            Lint::DetachedFallibleTask,
            &format!(
                "the task never returns an `Err` in practice, for example a loop that runs until the process exits, so its `{}` holds nothing to see",
                task.output
            ),
        ),
    })
}

/// One finding per non-suspendable guard held alive across `.await` in production async code.
pub fn held_across_await(program: &Program) -> Vec<Diagnostic> {
    program
        .held_across_await
        .iter()
        .filter(|held| is_production_site(program, held.file, held.holder))
        .filter_map(|held| report_held(program, held))
        .collect()
}

fn report_held(program: &Program, held: &HeldAcrossAwait) -> Option<Diagnostic> {
    let path = &program.file(held.file)?.path;
    let subject = subject(program, held.file, held.holder)?;
    let (why, fix, legit_why) = guard_copy(&held.guard_type, &subject);
    let mut evidence = Vec::new();
    evidence.push(why);
    for site in held.await_sites.iter().take(HELD_IN_MIND) {
        evidence.push(format!(
            "{}:{}:{}: held across `.await`",
            site.file, site.line, site.column
        ));
    }
    push_overflow(&mut evidence, held.await_sites.len(), "more `.await` site");

    Some(Diagnostic {
        edits: Vec::new(),
        declarations: Vec::new(),
        lint: Lint::HeldAcrossAwait,
        key: format!("{subject}:{}", held.guard_type),
        message: format!(
            "`{}` is held across `.await` in `{subject}`",
            held.guard_type
        ),
        location: Some(Location {
            file: path.clone(),
            line: held.line,
            column: held.column,
            end: Some(held.end),
        }),
        evidence,
        fix,
        legit_if: legit(Lint::HeldAcrossAwait, legit_why),
    })
}

fn guard_copy(guard_type: &str, subject: &str) -> (String, String, &'static str) {
    if guard_type.contains("::span::Entered") {
        (
            format!(
                "`{guard_type}` stores the active span in thread-local state; yielding at `.await` leaves it entered while other tasks run on the same thread"
            ),
            format!(
                "in `{subject}`, attach the span to the future with `tracing::Instrument::instrument` (`fut.instrument(span).await`) or `#[tracing::instrument]`, or drop `{guard_type}` before `.await`"
            ),
            "this future drives a dedicated single-task executor with no concurrent tasks sharing thread-local tracing state",
        )
    } else if matches!(guard_type, "core::cell::Ref" | "core::cell::RefMut") {
        (
            format!(
                "`{guard_type}` keeps a `RefCell` borrow active across `.await`, so another task polling on the same thread can panic with `BorrowError` / `BorrowMutError`"
            ),
            format!(
                "in `{subject}`, drop `{guard_type}` before `.await` (limit the `RefCell` borrow to a sync block `{{ ... }}`)"
            ),
            "no other task on the same thread can borrow this `RefCell` while the future is suspended",
        )
    } else if guard_type.ends_with("MutexGuard")
        || guard_type.ends_with("RwLockReadGuard")
        || guard_type.ends_with("RwLockWriteGuard")
        || guard_type.ends_with("RwLockUpgradableReadGuard")
        || guard_type.ends_with("ReentrantMutexGuard")
    {
        (
            format!(
                "`{guard_type}` holds a synchronous OS lock across `.await`, which can block or deadlock other tasks sharing the executor thread"
            ),
            format!(
                "in `{subject}`, drop `{guard_type}` before `.await` (scope the lock in `{{ ... }}` and clone or extract what you need), or switch to an async lock (`tokio::sync::Mutex` / `RwLock`) if it must stay locked across `.await`"
            ),
            "nothing else can contend on this lock while the future is suspended, and the awaited work cannot block on it",
        )
    } else {
        (
            format!(
                "`{guard_type}` is marked as non-suspendable and stays alive across `.await` until dropped"
            ),
            format!(
                "in `{subject}`, drop `{guard_type}` before `.await` (limit it to a sync block `{{ ... }}`) so it is not held while the task is suspended"
            ),
            "holding this guard across `.await` is safe in this executor because no concurrent task shares its thread-local or exclusive resource",
        )
    }
}
