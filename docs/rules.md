# Rules catalog

korsai splits its rules into two profiles:

- **`slop` (errors):** bugs, dropped errors, async hazards, unnecessary heap clones and unshared pointers, dead production code, and copy-paste. Start here if you want a strict CI gate.
- **`architecture` (warnings):** API hygiene, panic reachability, encapsulation, and module structure. Idiomatic crates trip some of these on purpose, so they report as warnings.

Running `korsai check` without `--profile` runs both profiles. Pass `--profile slop` for errors only, or `--profile architecture` for design warnings only. Rules marked **off by default** run only when you [turn them on](configuration.md#per-rule-options-and-scoping).

## `slop` profile (errors)

| Rule | Autofix | What it catches |
|---|:---:|---|
| [`blocking-in-async`](rules/blocking-in-async.md) | | Blocking stdlib or modeled crate calls (`std::fs`, `rusqlite`, `ureq`, `Command::output`, etc.) reached directly or transitively from `async` code |
| [`held-across-await`](rules/held-across-await.md) | | Sync locks, `RefCell` borrows, `tracing` span guards, or modeled non-suspendable guards held across `.await` (including inside wrapper structs), checked via MIR `CoroutineLayout` |
| [`detached-fallible-task`](rules/detached-fallible-task.md) | | Spawned tasks and threads returning `Result` (or `?`-exiting `Option`) whose `JoinHandle` is dropped |
| [`unwired-code`](rules/unwired-code.md) | Yes | Production items never reached outside `#[cfg(test)]`, or hidden behind a bare `#[allow(dead_code)]` without a `reason` |
| [`inert-config-field`](rules/inert-config-field.md) | | `serde::Deserialize` or `clap` config fields parsed in production but never read outside derived impls |
| [`fake-implementation`](rules/fake-implementation.md) | | Reachable functions that ignore their arguments, return a constant success value, and carry a `TODO` / placeholder comment |
| [`silent-error`](rules/silent-error.md) | | Production `Result` errors dropped via `let _ =`, `.ok()`, `.unwrap_or*`, empty `Err(_)`, or unhandled `PoisonError` |
| [`error-source-erasure`](rules/error-source-erasure.md) | | Converting an error to text (`to_string()`, `format!`, `anyhow!("{e}")`) when the target error type can keep `Error::source()` |
| [`stringly-error`](rules/stringly-error.md) | | Public functions returning `Result<_, String>`, `&str`, or `Cow<str>` |
| [`stringly-matched-error`](rules/stringly-matched-error.md) | | Callers distinguishing a workspace function's errors by string matching (`contains`, `starts_with`, `==`, string-literal `match`) |
| [`single-impl-trait`](rules/single-impl-trait.md) | | Internal traits with 0 implementations, or 1 implementation and no test double (or multi-impl traits whose bound sites only ever receive one type) |
| [`duplicate-body`](rules/duplicate-body.md) | | Functions with the same resolved signature and body, ignoring local renames and import aliases |
| [`needless-clone`](rules/needless-clone.md) | | Heap copies (`clone`, `to_owned`, `to_string`, `to_vec`, `to_path_buf`, `to_os_string`) only read while the original stays in place, or copying a whole struct for one field, verified against `rustc`'s borrow checker |
| [`needless-owned-param`](rules/needless-owned-param.md) | | Workspace function parameters taken by value (`String`, `Vec`, structs with heap data) that are only read while production callers `.clone()` to fill them |
| [`unshared-pointer`](rules/unshared-pointer.md) | | `Rc` and `Arc` values that nothing in the workspace, tests included, ever clones or shares |
| [`time-in-test`](rules/time-in-test.md) | | Tests calling real wall-clock sleeps or elapsed-time checks outside paused/simulated clocks (`tokio::time::pause`, `madsim`) |
| [`test-only-api`](rules/test-only-api.md) | | Library items gated on a feature enabled only by `[dev-dependencies]`, or `#[cfg(test)]` helpers exported across modules |

## `architecture` profile (warnings)

| Rule | Autofix | What it catches |
|---|:---:|---|
| [`pub-without-workspace-user`](rules/pub-without-workspace-user.md) | Yes | `pub` items in a workspace-internal library used only inside that library (`pub(crate)` is enough) |
| [`shim-reexport`](rules/shim-reexport.md) | Yes | Cross-crate `pub use` / `pub type` shims unused by the crate's public signatures or bypassed by callers importing from two paths |
| [`accessor-beside-pub-field`](rules/accessor-beside-pub-field.md) | Yes | Pure `&self` getters for a field callers can already read directly |
| [`repeated-logic`](rules/repeated-logic.md) | | Code that was copied and then changed: functions that are the same but for a few places, code that writes out an existing function, blocks that several functions share |
| [`synonym-function`](rules/synonym-function.md) | Yes | Multiple getters on the same type returning the same field in the same way under different names |
| [`panic-reachable-from-pub`](rules/panic-reachable-from-pub.md) | | Unproven panics (`unwrap`, `expect`, indexing, `panic!`, `assert!`, panicking std calls, poisoned locks) reachable from a library's public API |
| [`unwrap-on-lookup`](rules/unwrap-on-lookup.md) | | `unwrap` / `expect` on collection lookups (`get`, `get_mut`, `first`, `last`, `pop`, `find`, `position`, `max`) in any production code |
| [`log-and-swallow`](rules/log-and-swallow.md) | | `Result`-returning functions that only log an error and continue or return `Ok` as if their main effect succeeded |
| [`field-leak`](rules/field-leak.md) | | Struct fields mutated from outside their owning type when the struct keeps other fields encapsulated |
| [`impl-away-from-type`](rules/impl-away-from-type.md) | | Inherent `impl` blocks written outside their type's module, or trait `impl`s outside both the type's and trait's modules |
| [`dependency-for-one-item`](rules/dependency-for-one-item.md) | | A normal workspace dependency from which production code uses only a single item |
| [`pass-through-layer`](rules/pass-through-layer.md) | | Types or modules where at least 70% of public functions just forward arguments unchanged to one other workspace layer |
| [`forwarding-wrapper`](rules/forwarding-wrapper.md) | | One-field tuple structs whose methods only forward to the inner field and that enforce no invariant |
| [`single-instantiation-generic`](rules/single-instantiation-generic.md) | | Generic type parameters that production code only ever instantiates with one concrete type |
| [`bool-literal-argument`](rules/bool-literal-argument.md) | | `bool` parameters where production calls pass a hard-coded `true` or `false` |
| [`tuple-return-indexed`](rules/tuple-return-indexed.md) | | Workspace functions returning a tuple whose fields callers read by `.0`, `.1` position |
| [`untyped-json`](rules/untyped-json.md) | | Production code traversing `serde_json::Value` by nested literal keys or extracting 3+ literal keys instead of deserializing a struct |
| [`module-cycle`](rules/module-cycle.md) | | Circular dependencies between sibling modules in a package |
| [`tangle`](rules/tangle.md) | | Strongly connected cycles of tightly coupled types and functions spanning modules (or exceeding 7 members) |
| [`wide-directory`](rules/wide-directory.md) | | **Off by default.** Directories holding more than 15 non-generated source files or subdirectories (configurable) |
| [`long-file`](rules/long-file.md) | | **Off by default.** Non-generated production files longer than 2,000 lines (configurable) |
| [`wide-file`](rules/wide-file.md) | | **Off by default.** Files that define more than 15 functions, types, traits, constants and statics for the code outside them (configurable) |
