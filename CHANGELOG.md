# Changelog

All notable changes to `korsai` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- `long-file` has the options `max_lines`, `skip_blank_lines` and `skip_comments`, and `wide-directory` has `max_entries`. The defaults keep the limits of 2,000 lines and 15 entries.

## [0.23.0] - 2026-12-28

### Added

- `korsai check --since origin/main` reports only the findings that a branch adds, also those in files that it did not touch. The GitHub Action has the input `since`, and JSON reports have the number `preexisting`.

## [0.22.0] - 2026-12-26

### Fixed

- `install.ps1` no longer replaces variables such as `%JAVA_HOME%` in the user's `PATH` with their current values.
- `single-impl-trait` counts a test double declared in production code when a test puts it behind `dyn Trait`, as in `store: Arc::new(FakeStore { .. })`.
- `test-only-api` no longer reports the items of a feature that a `[[bin]]` target names in `required-features`.
- `time-in-test` recognizes a bounded polling loop that sleeps and calls `continue` while the condition does not hold, and returns after that.
- `pub-without-workspace-user` no longer reports an item that another crate reaches through a type alias, a trait method, a supertrait or a constant.

## [0.21.1] - 2026-12-25

### Changed

- The bundled compiler is now Rust 1.103 (`nightly-2026-12-25`). If you installed korsai with Cargo, run `korsai setup` again after the update.
- `panic-reachable-from-pub` no longer reports the `unwrap` of a `Mutex` or `RwLock` when nothing under the lock can panic. It still does when an atomic can replace the lock, and when arithmetic under it can overflow, with a fix for each. The advice to move the data behind a channel is gone.

### Fixed

- `panic-reachable-from-pub` knows that `Option::take`, `Option::replace`, `mem::take`, `mem::replace` and `mem::swap` do not panic under a lock, and neither does the drop of a `String` or a `Vec<u32>`.
- `panic-reachable-from-pub` follows the lock of a field into a private function that takes it as a `&Mutex<T>` or `&RwLock<T>`.
- `unshared-pointer` sees that an `Arc<dyn Bus<E>>` is cloned when the trait has a type parameter.
- `unshared-pointer` no longer reports an `Arc<OsSource>` passed as `Arc<dyn Source>` when another pointer passed that way, such as a test's `Arc<ManualSource>`, is cloned.

## [0.21.0] - 2026-12-24

### Added

- `repeated-logic` finds a shared block that is only a short part of two long functions. Expect new warnings in large workspaces.
- `repeated-logic` reports code that repeats a function which asks for more than the code needs, such as a parameter that it never reads. The fix is a new function that both call.

### Changed

- `repeated-logic` takes `v1_20_2::parse` and `v1_20_3::parse` for two versions that have to stay apart, as it did `v1::parse` and `v2::parse`.
- A function that shares code with others, but does not fit in with all of them, gets a finding with one that it fits. It used to be left out.

### Fixed

- `repeated-logic` no longer asks for a function whose caller would have to lend a value and a part of it at once, which does not compile.
- `repeated-logic` also finds a changed copy when the original has an exact twin in another binary. It used to miss it.

## [0.20.0] - 2026-12-24

### Added

- `repeated-logic` (architecture): code that was copied and then changed. It reports functions that are the same but for a few places and says what differs, code that writes out what an existing function already does, and blocks of statements that several functions share, when one function could replace them.
- `duplicate-body` also reports copies within one package, copies under `#[async_trait]`, and copies that call copies of each other's helpers.

### Changed

- `duplicate-body` compares exact copies only. Copies in several packages that differ in literals or in the order of operands are for `repeated-logic`, a warning that says what differs. The fix names the copy whose generic bounds ask for the least, and says when a copy has to be exported or a dependency added first.
- `duplicate-body` holds methods of trait impls in several packages to the same bar as in one package (20 expressions), and leaves out examples and the `main` of build scripts, which cannot call each other.

### Fixed

- `duplicate-body` no longer reports the functions of one source file that several crates include with `#[path]`, and no longer tells you to call a copy that sits in a binary or behind a feature. It took functions that read two bytes in another order for copies.

## [0.19.0] - 2026-12-24

### Added

- `needless-clone` (slop): copies of heap data (`clone`, `to_owned`, `to_string`, `to_vec`, `to_path_buf`, `to_os_string`) that production code only reads while the original stays in place, and copies of a whole struct of which only one field is used. Whether a reference could stand in for the copy comes from the facts of rustc's own borrow checker.
- `needless-owned-param` (slop): parameters that a function takes by value (`String`, `Vec`, a struct with heap data) but only reads, when production calls copy a value to fill them.
- `unshared-pointer` (slop): `Rc` and `Arc` values that nothing in the workspace, tests included, ever clones, points to with a `Weak` or hands to a library or generic code that may share them.

### Fixed

- The Crate Models example in the README, and the `silent-error` and `blocking-in-async` pages, name settings that korsai accepts.

## [0.18.1] - 2026-12-23

### Fixed

- The macOS bundles are back. A wrong check in the release workflow kept them out of 0.18.0.

## [0.18.0] - 2026-12-23

### Added

- `cargo binstall --git https://github.com/PfauLabs/korsai korsai` followed by `korsai setup` installs korsai without the 140-200 MB bundle: releases now also have a small archive with the executables only, and korsai finds the compiler's libraries in the toolchain that `rustup` installed.

### Changed

- `korsai setup` installs the minimal profile of the pinned nightly, without `rustc-dev` and `llvm-tools`, which only building korsai from source needs. It no longer makes that nightly the default toolchain when `rustup` had none.

### Fixed

- A library of the workspace that another Cargo project of the same repository uses by path, such as a tool under `[workspace] exclude`, now counts as a library with users outside the workspace. Before, `unwired-code` and `pub-without-workspace-user` reported what only that project used, and `korsai fix` deleted it or made it `pub(crate)`, so that the project no longer compiled.
- `korsai fix` also leaves a finding alone when such a project mentions a name that the fix would remove or narrow, and says so.
- `korsai fix` no longer hangs when a directory holds symlinks that lead back to it.
- korsai no longer takes another compiler next to it (a `rustc` in the same `bin`, such as `/usr/local/bin`) for its own bundle.

## [0.17.0] - 2026-12-23

### Added

- GitHub Action: `uses: PfauLabs/korsai@v<version>` runs that version of korsai and annotates the pull request. It takes `path`, `profile`, `only`, `ignore`, `baseline`, `sarif` and `fail-on-findings`.
- `dyn_supertraits` in `[workspace.metadata.korsai.models.single_impl]`: traits whose subtraits a framework takes as `dyn Trait` only, which `single-impl-trait` then leaves alone.

### Changed

- korsai needs about a third less memory of its own on large workspaces, and a run after which nothing changed is faster. On rust-analyzer it now takes about 0.5 s and 400 MB instead of 0.7 s and 620 MB.

### Fixed

- korsai now reads the body of a function that an attribute macro of another package turns into a wrapper, such as `#[salsa::tracked] fn`. Before, it skipped the body and the function, so it missed errors, panics and unused queries there, and `single-instantiation-generic` did not count the types used there.
- `panic-reachable-from-pub` no longer takes `std::panic::set_hook`, `take_hook` and `update_hook` for a `panic!`. They panic only on a thread that is already panicking.
- `korsai fix` no longer changes files while it tries its fixes. Before, also `--dry-run` wrote every change into the workspace and put the files back at the end, so a run that was killed (a timeout, Ctrl-C) left them changed, often in a state that does not compile. Now the compiler gets the changed text from korsai, `--dry-run` never writes to the workspace, and `korsai fix` writes once, when the result is known to build. When a file changes while korsai tries the fixes, it writes none of them and says so.
- `single-impl-trait` no longer reports salsa database traits, which tracked functions take as `&dyn Db` only.
- Release archives now contain `LICENSE` and `THIRD_PARTY_LICENSES`.

## [0.16.0] - 2026-12-22

### Added

- Buck2 support: `korsai_test`, `korsai_bundle` and `korsai_rust_toolchain` in the `buck2/` directory, which Buck2 loads as a git external cell. `buck2 test -c korsai.enabled=true` checks the listed Rust targets and the crates of yours they depend on, with the features, renamed dependencies and flags of their Buck2 rules. See `docs/buck2.md`.
- An entry of `facts` in a facts manifest can now be an object with `path`, `test` (a test target, matched to the crate it tests) and `compiler_output` (shown when the crate did not compile).
- A `korsai-ignore[module-cycle]` comment on the `mod` item of any module in the cycle now silences the finding, so it no longer has to sit on whichever use comes first.

### Changed

- The `legit if:` of `module-cycle` now names recursive grammars and syntax tree walks, and the `mod` item that takes the comment.
- `silent-error` no longer reports errors dropped in a function that production code calls only from `impl Drop` blocks, such as a private `cleanup` method. Before, only code written directly in the `impl Drop` was left alone.

### Fixed

- `single-impl-trait` now sees implementations inside function bodies; before, it said that such a trait has no implementation and told you to delete it.
- `single-impl-trait` now counts fieldless types whose methods do real work, such as stateless parsers, and implementations that calls reach through the trait. Only stand-ins that give a constant are left out.
- `silent-error` no longer reports a dropped `Err(())` of a function in the same crate that reports the failure itself, an `if let Ok(..)` that returns and leaves the failure to the statements below, or a stored `Result` taken out with `Vec::remove`, and accepts "discard" in a comment as a stated intent.
- `silent-error` no longer reports discards whose failure shows anyway: `fs::create_dir_all` before the function creates a file, `child.kill()` with the `child.wait()` after it, `ErrorGuaranteed`, `salsa::Cancelled`, and a fallback that holds a variant named `Err` or `Error`.
- `field-leak` now treats a `pub(self)` field like one without a visibility, which means the same.
- `single-instantiation-generic` now counts types without fields that fill a parameter bounded by a trait with associated types or constants, such as LSP requests; before, it told you to delete a parameter that the code needs. It also no longer lists types of production code under `tests also use`.
- `forwarding-wrapper` no longer reports a type whose constructor or `From` changes its input in place (`ids.sort()`) or with a common std method (`name.to_lowercase()`) before it stores it.
- `synonym-function` no longer pairs a getter that hands out an `Option` with one that unwraps it.
- `panic-reachable-from-pub` no longer reports a public function that is declared to return `!` for the panic it ends with, unless other code that the public API reaches calls it.
- `bool-literal-argument` no longer reports a local that has the name of the parameter it is passed for.

## [0.15.0] - 2026-12-22

### Added

- A `korsai-ignore[field-leak]` comment on the field declaration now silences the finding, so it no longer has to sit on whichever use comes first. The finding's `legit if:` names the field's location.
- A `korsai-ignore[panic-reachable-from-pub]` or `korsai-ignore[unwrap-on-lookup]` comment on an `impl Index<I> for T` block now silences the panics in its `index` and in the `index_mut` of `impl IndexMut<I> for T`.

### Changed

- `unwrap-on-lookup` now follows `allow` of `[rules.panic-reachable-from-pub]`: with `allow = ["expect"]`, an `expect` with a non-empty reason on a lookup is no longer reported (`unwrap()` and `expect("")` still are).
- `field-leak` now says when outside code only sets the field: "`Input::offset` is set from outside `Input` through `Input::rewind`", with a fix about the setter, instead of "is known outside".

### Fixed

- `field-leak` no longer counts uses in generated files (a header such as `// This file is automatically generated`, or `generated = [...]`). Before, a finding could point into generated code, and with `generated = [...]` such a finding was dropped together with its handwritten uses.
- The `panic-reachable-from-pub` options in the README example (`allow_expect`, `ignore_kinds`) did not exist; it now shows `allow`.

## [0.14.3] - 2026-12-21

### Fixed

- `panic-reachable-from-pub` now identifies `unreachable!`, `todo!`, `unimplemented!`, and `assert*!` instead of the internal `core::panic!` they expand through, so `allow = ["unreachable"]` silences `unreachable!()` / `unreachable!("...")` (including inside macros) and `allow = ["panic"]` no longer silences `unreachable!`, `todo!("...")`, or `unimplemented!("...")`.
- `panic-reachable-from-pub` now recognizes byte index `0` and proven char boundaries for `String::insert`, `String::insert_str`, `String::split_off`, `String::truncate`, and `str::split_at`/`split_at_mut`, eliminating false positives on calls like `out.insert(0, '\'')` while still flagging non-zero or unproven indices and `String::remove(0)`.

## [0.14.2] - 2026-12-21

### Fixed

- `held-across-await`, `detached-fallible-task`, and external `#[derive(...)]` expansions no longer leak findings from macro-generated glue code (such as `#[wasm_bindgen]` `async` shims borrowing `core::cell::Ref` across `.await`), while still checking user-written code inside attribute macros and across macro-expanded `.await` sites.
- `build.rs` now verifies at build time that `rustc` matches the exact nightly pinned in `rust-toolchain.toml` and has `rustc-dev` installed, failing fast with clear install instructions instead of cryptic `rustc_private` compiler errors (bypass with `KORSAI_ALLOW_UNPINNED_RUSTC=1`). Updated `README.md` source-build instructions to pass `+<pinned-nightly>` to `cargo install --git` after installing `rustc-dev` and `llvm-tools-preview`.

## [0.14.1] - 2026-12-21

### Added

- Per-crate `[package.metadata.korsai]` overrides in workspace member `Cargo.toml` files (`exclude = true`, `ignore = [...]`, `exclude_paths`, `generated`, and `[package.metadata.korsai.rules.<name>]` `enabled = false` / `exclude_paths`), plus workspace-level `exclude_packages` and per-rule `exclude_packages` / `exclude_paths` under `[rules.<name>]`. Excluded packages stay in the whole-workspace call graph so cross-crate references remain accurate.

## [0.14.0] - 2026-12-21

### Added

- First-class Bazel (`rules_rust`) support via a Bzlmod module (`MODULE.bazel`, `bazel/`): `korsai` toolchain extension (`korsai.download` and `korsai.local_bundle`), `korsai_aspect` (per-crate extraction via `korsai-driver` using public `rules_rust` APIs, skipping external repos), `korsai_test`, `korsai_check`, and a tested multi-crate example workspace in `examples/bazel/`.
- Decoupled Phase 1 (`korsai-driver`) and Phase 2 (`korsai`) from Cargo for non-Cargo build systems such as Bazel (`rules_rust`): `korsai-driver` now supports direct `rustc`-style invocation (without a leading `rustc` wrapper arg), `@argfile` response file expansion, explicit `KORSAI_FACTS_OUT` output paths, and symlinked sandbox execroots; `korsai check --facts-manifest <file>` runs whole-workspace analysis directly from pre-extracted `*.korsai.json` files without `cargo metadata` or `cargo check`. See `docs/bazel.md`.

## [0.13.0] - 2026-12-21

### Added

- Standalone Windows PowerShell installer (`install.ps1`), verifying SHA-256 checksums, checking the `.korsai-install` directory marker before replacing an existing install, and adding `bin\` to the user `PATH`.
- Built-in Crate Models for `walkdir` and `globwalk` (`blocking-in-async`), `gpui::Task::detach` (`detached-fallible-task`, skipping `normal_err`-only tasks), and `tokio::sync::watch::Ref` (`held-across-await`).
- `silent-error` now also catches silent `let Ok(..) = ... else { return / continue / return Default }`, `let _ = writeln!(file, ...)` / `write!(out, ...).ok()` on fallible writers, expression-position `Err(_) => Ok(())` / `Default::default()` / `Vec::new()` / `String::new()`, and bare `Err(_) => return`.
- `blocking-in-async` now also catches blocking `std::io::{Read, Write, BufRead, Seek}` on `Stdin`, `ChildStdin`/`ChildStdout`/`ChildStderr`, `TcpStream`, and `UnixStream`, plus `TcpStream::connect_timeout` and `TcpListener::accept`.
- `stringly-matched-error` now tracks workspace `Error`-typed parameters and 1-hop caller→callee `&str` helper functions; `stringly-error` now checks exported non-macro `FromStr` and non-ownership-returning `TryFrom` impls; `duplicate-body` matches exact cross-crate methods that do not use `self`; `fake-implementation` detects constant struct and `serde_json::json!({...})` placeholder returns; `panic-reachable-from-pub` traces `std::thread_local!` initializers and `slice::sort*` calls to workspace `Ord` impls; `single-instantiation-generic` no longer lets manual `Clone`/`Default` impls on a private struct mark its generics open.

### Changed

- `unwired-code`, `pub-without-workspace-user`, `single-impl-trait`, `single-instantiation-generic`, and `overwide-bound` now align with `inert-config-field` by treating libraries in workspaces with binaries as external public API only when crates.io-publishable (`description` + `license` or explicit `publish`), while preserving standalone library workspaces.

### Fixed

- `test-only-api`: publishable registry libraries enabling their own optional features in `[dev-dependencies]` (e.g. `serde`, `static`, `tzdb`) are no longer misclassified as test-only APIs.
- `unwired-code`: `#[allow(dead_code)]` no longer un-exempts exported public library APIs; type aliases and `where`-clause types referenced in live `impl` headers are kept alive instead of auto-deleted; library crates backing uncompiled `required-features` `[[bin]]` targets keep their exported entry points alive.
- `inert-config-field`: exempted clap parse-time declarative flags (`()` unit flags, `overrides_with`, `conflicts_with`, `requires`, `group`, and fields referenced by sibling `default_value_if*`) and explicitly constructed `Serialize` output struct fields.
- `error-source-erasure`: removed unrelated enum-variant fallback matching and stopped suggesting impossible `std::io::Error::other(e)` replacements when `format!` attaches context text or preserves a specific `ErrorKind`.
- `single-impl-trait`: stopped treating `dyn Trait` as a concrete type or discarding stateless unit-struct impls in `&[&dyn Trait]` dispatch tables, and exempted single compiled impls behind target/feature `#[cfg(...)]` gates.
- `blocking-in-async`: matched `rayon-core` (`rayon_core::spawn*`) offload functions in `models/rayon.toml` and excluded synchronous preambles before `async move` in `ASYNC_LIKE` functions.
- `silent-error` & `log-and-swallow`: exempted discards inside `return Err(...)`, guarded `Err` match arms, `.ok_or(..)` tails, catch-all `Err(_)` arms after guarded/propagating `Err` arms, diverging `.unwrap_or_else(|_| -> !)` closures, `SendTimeoutError`, unit `Result<(), RecvError>` drop barriers, consecutive discards sharing an intent comment, and `std::path::absolute` / `{fs_err,dunce}::canonicalize`; benign `fmt::Error`/`Stdout`/`Stderr` writes no longer defeat `log-and-swallow`'s `main_effect`.
- `time-in-test`: recognized workspace `Instant` newtype wrappers in deadline checks, counter-bounded `loop`/`while` retry loops, and `#[ignore]` on custom `#[test]` proc-macros.
- `panic-reachable-from-pub` & `unwrap-on-lookup`: recognized `str::{floor_char_boundary, ceil_char_boundary}`, `find(pat)` + `pat.len()`, `Option::is_some_and`/`map` with `as_bytes()`, `Vec::pop`/`.into_iter()` guards, and excluded `#[doc(hidden)]` items from seeding public API roots.
- `dependency-for-one-item`, `accessor-beside-pub-field`, `shim-reexport`, `bool-literal-argument`, `field-leak`, and `single-instantiation-generic`: guarded coupled/private-referencing moves and counted unindexed macro-generated cross-crate refs; prevented destructive `narrow_pub` auto-fixes when fields are wider than accessors and skipped `dev_only_packages`; checked `effective_visibilities` on `pub use`/`pub type`; exempted single-bool builder/setter methods; avoided suggesting "make private" on already-private fields and exempted chaining lock setters; parenthesized `&mut (dyn A + B)` in suggested types.

## [0.12.1] - 2026-12-20

### Changed

- `korsai check` keeps the caller's `RUSTC_WRAPPER`, so a compile cache that keys on the compiler, such as sccache, serves the dependency units. `docs/build-cache.md` gives the measured cost of a cold check.
- The workspace plan names paths relative to the workspace root, and `korsai-driver` writes the facts of a unit next to its metadata (`lib<crate>-<hash>.korsai.json`), not under `target/korsai/facts/`. Two checkouts of one workspace give the same plan and the same facts, so a compile cache can share the member units between worktrees.

### Fixed

- A workspace crate compiled with `--remap-path-prefix` keeps its findings: `korsai-driver` resolves the relative file names in the metadata of the crate against the workspace root. Before, code that a workspace proc macro writes was reported at each user, not once at the macro.
- Targets with `harness = false` (which Cargo compiles in test mode with `--cfg test` instead of `--test`, such as custom test harnesses on `[lib]` or `[[bin]]` targets) are now recognized as test builds by `korsai-driver`, so `korsai` no longer fails to match their test units and treats their `#[cfg(test)]` items and calls as test-only.
- Failed builds no longer falsely report `korsai-driver crashed` for external dependency compiler errors or ICEs, or for indented build-script panics alongside ordinary compile errors.

## [0.12.0] - 2026-12-19

### Added

- `unwrap-on-lookup` (architecture): an `unwrap` or `expect` on what a lookup in a collection returns (`get`, `get_mut`, `remove`, `first`, `last`, `pop`, `max`, `find`, `position`), in libraries and binaries, whether the public API reaches it or not. The fix follows the shape of the lookup, and the evidence names it. `first`, `last`, `pop` or `max` of a collection that is never empty: a type that holds the item outside the list. A search over a range without an end (`(1..).map(..).find(..)`): a `loop` that `break`s with the value. A search in a `const` or `static` table: an enum and a `match`; when constants alone pick the row, a `const` for the row or a `const fn` that finds it while compiling. Another search: carry what the first search found. `get_mut` after `insert` or `contains_key` in the same function: the `&mut` that `entry` returns, or `if let`. A key that other code puts in: handle its absence, or keep the value with what holds the key.

### Changed

- Facts wire format updated (`WIRE_VERSION` 60).
- `panic-reachable-from-pub`: an `unwrap` or `expect` on a lookup in a collection is left to the new `unwrap-on-lookup`, which reports it in all production code. When `unwrap-on-lookup` does not run (`--only panic-reachable-from-pub`, or `enabled = false`), it is reported as before, with the fix for the shape of the lookup. The fix for constant input says that `Option::unwrap` and `Option::expect` run in `const { .. }` since Rust 1.83.

### Fixed

- `panic-reachable-from-pub`: `text.split(..).next().unwrap()` is no longer reported: a text without the separator is its own first item, so the `Option` always holds one.
- `panic-reachable-from-pub`: a function or closure that a `const` table holds (`const CHECKS: &[(&str, fn(&str) -> bool)] = &[("skills", |dir| &dir[..15] == "..")]`) is reached from every function that reads the table, so a panic in it is reported, with the table in the call path. What a `const` calls while compiling (`const LIMIT: u32 = limit();`) and the closure of a `static` (`LazyLock::new(|| ..)`) still are not.

## [0.11.0] - 2026-12-18

### Added

- A built-in `gpui` model: discarding the error of `WeakEntity::update`, `update_in` and `read_with`, of `WindowHandle` and `AnyWindowHandle` updates and reads, of `AsyncWindowContext::update` and `AppContext::update_window` is not a `silent-error` (the only error is that the entity or window is gone), and `BackgroundExecutor::spawn` and `AppContext::background_spawn` run their work off the window thread for `blocking-in-async`.
- Crate models take `[panics] pure = [...]`: functions whose result depends only on their arguments. Built-in models list `regex::Regex::new` (a new `regex` model), `url::Url::parse`, `serde_json::from_str`, `toml::from_str` and `serde_yaml::from_str`.

### Changed

- `panic-reachable-from-pub`: an `unwrap`/`expect` or a panicking library call whose input is the same on every run is no longer reported when a function that is not a `const fn` computes it (`"127.0.0.1".parse::<Ipv4Addr>().unwrap()`, `Regex::new("^a+$").unwrap()`, `serde_json::from_str(DEFAULTS).unwrap()`): it fails on the first run or never. Constant input is built from literals, `const` items and immutable locals through operators, `vec!`, stable `const fn`s, the parsing and conversion traits and the `pure` calls of crate models. When only `const fn`s compute it (`NonZeroU32::new(LIMIT).unwrap()`), the finding stays and its fix says to compute the value in a named `const` (which `cargo check` evaluates) or in `const { .. }`. Parameters, statics, `mut` locals and calls such as `std::env::var("HOME")` are input that can differ between runs and are reported as before. So is the `unwrap` of a `const` that is itself an `Option` or a `Result`, which some build leaves empty on purpose.
- `shim-reexport`: re-exports in a module named `prelude` or ending in `_prelude`, and in a package whose library gathers the API of other workspace packages (re-exports of at least three of them, and at most one type, function or constant of its own per ten re-exports), are no longer reported: they are deliberate API, as if the package were listed under `facades`. A package that re-exports one package only, or beside code of its own, is still checked.
- A workspace in which some packages do not compile (a build script that needs a missing `protoc`, say) is no longer all or nothing: `korsai check` prints the errors and which packages failed, reports the findings of the rules that judge code where it is written (`silent-error`, `blocking-in-async`, `module-cycle`, ...) for the packages that compiled, skips the rules that need the whole workspace (`unwired-code`, `pub-without-workspace-user`, `shim-reexport`, ...), and still exits with code `2`. `korsai fix` and `--write-baseline` still need a workspace that compiles.
- `panic-reachable-from-pub`: code that a proc macro of another workspace crate writes is reported once, at the macro's definition, like a workspace `macro_rules!` body, instead of once per item the macro expands on.
- `panic-reachable-from-pub`: one place of the source that a macro compiles into many functions (one impl per tuple arity with `impl_for_tuples`) is one finding, in the function closest to the public API, with the number of functions as evidence.
- `panic-reachable-from-pub`: the message states what the rule checks: "`X` has a panic the compiler does not rule out (`Result::unwrap`), and the public `Y` reaches it", "the public `Y` has a panic the compiler does not rule out: `indexing`", and "`M` writes code with a panic the compiler does not rule out (...) into N functions", instead of "can panic", which read as a claim that the panic happens when a check elsewhere keeps it from happening. The fix of a poisoned lock says the same of its holder. Keys, and so baselines and inline suppressions, do not change.
- Facts wire format updated (`WIRE_VERSION` 58).

### Fixed

- `--target` for a target that has no standard library (`aarch64-unknown-none`): when a unit needs `std` there, such as the tests of a crate that is `#![no_std]` only outside `cfg(test)`, korsai no longer stops with "install it with `korsai setup --target ...`", which cannot help. That unit counts as a package that failed to compile, and the rest of the workspace is analyzed as in any partial build.
- `accessor-beside-pub-field` (and the getters `synonym-function` compares): a method that builds a new value from a field (`Some(Config { tests: None, ..config })`) or whose body holds code for other configurations (`#[cfg(target_os = "macos")] return self.preedit.as_deref();` beside a `None` for the other platforms, where the field exists on one platform only) is no longer taken for a getter that hands out the field.
- `unwired-code`: a `const` used only as the end of a range pattern (`1..=MAX_SIZE`) and a type named only in the signature of a foreign function or static (`type Callback = extern "C" fn(..)` passed to an `extern` block) are no longer reported as never referenced, and `korsai fix` no longer deletes them. A type in a foreign signature is part of the FFI boundary, like an `extern "C" fn`.
- `blocking-in-async`: a future handed to a call that a crate model lists under `offload` (`executor.spawn(async move { std::fs::read(..) })`) runs where that call runs its work, off the executor, and is no longer reported, as a closure handed to `spawn_blocking` already was not.
- `panic-reachable-from-pub`: indexing that a proc macro writes with the span of a token of its input (`values[0]` placed at the attribute that asks for it) is treated as code of that macro, like such calls already are, instead of being reported in the user's code.
- `synonym-function`: proc-macro entry points (`#[proc_macro_attribute]` functions that call one helper), exported symbols, and functions whose body only panics (`unimplemented!()`, `todo!()`) are no longer reported as synonyms: an entry point goes by its name, and a stub is not a second name for the panic.
- `single-impl-trait`: a trait that a macro writes (a versioned copy of the user's trait that a proc macro adds, a helper trait a `macro_rules!` defines) is no longer reported, as `unwired-code` and `pub-without-workspace-user` already leave macro-written items out.
- `single-impl-trait`: implementations of two traits of one name (`alpha::Config` and `beta::Config`, `fmt::Write` and `io::Write`) for one type in one module are no longer merged into one, which reported the second trait as having no implementation or no test double. `impl-away-from-type` and `single-instantiation-generic` see both implementations too.
- Code that build scripts generate under `OUT_DIR` and that the workspace `include!`s is treated as generated: no finding is located in it any more (before, `silent-error`, `impl-away-from-type`, `tangle`, `unwired-code` and others reported in `target/korsai/debug/build/.../out/*.rs`), while what it calls still counts as used.
- The errors korsai prints for a failed `cargo check` no longer include the `help:` suggestions of Cargo's warnings.
- `shim-reexport`: a `pub use` in an `include!`d file that holds nothing else no longer comes out without a location, or merged with another such `pub use` on the same line and column; it points at the `pub use`, and is not reported when the file is build script output.
- `panic-reachable-from-pub`: a match arm whose pattern needs a value of an uninhabited type (`Self::Unused(_, Never) => unreachable!()`) and `unwrap`/`expect` on a `Result` whose error type is uninhabited (`Infallible`, `!`, an empty enum) are no longer reported.
- `panic-reachable-from-pub`: panics in a `proc-macro = true` crate are no longer reported: they run in the compiler and fail the build of the crate that uses the macro.
- `unwired-code`, `pub-without-workspace-user` and `shim-reexport`: items and re-exports that a proc macro writes are no longer reported, also when the macro gives them the span of a token of its input (`quote_spanned!`), so that they look written by hand at that token: an alias with a bare `#[allow(dead_code)]` written at the attribute that asks for it, a prefix type named after the item it belongs to, or a wrapper function that takes the user's function name and the span of its `fn`. A name or a `pub` not written where its span points is the macro's; the items the macro passes through keep their own names and are still reported, and what the written code uses still counts as used.
- `panic-reachable-from-pub`: a call that a proc macro writes with the span of a token of its input (a `.expect(..)` placed at the attribute that asks for it) is treated as code of that macro, reported once at a workspace macro's definition and not at all for a macro of a dependency, instead of being reported in the user's code.
- `silent-error` and `error-source-erasure`: an intent comment counts anywhere in the block of `//` lines right above the discard, not only on the line right above it, and "don't really care" / "do not really care" state intent like "don't care"; so do "is gone", "already gone" and "already closed", which say the other end of a write or send no longer exists (`// A failed write means the host is gone`).
- `panic-reachable-from-pub`: a slice cut at the length of the same slice divided by a constant or taken modulo a constant (`&s[..s.len() / 2]`, `&s[s.len() / 2..]`, `&x[x.len() % 2..]`) is no longer reported: the bound is at most the length. An index `v[v.len() / 2]`, `v[i % v.len()]` (the remainder panics on an empty `v`) and such cuts of a `str` are still reported.
- `silent-error`, `log-and-swallow` and `error-source-erasure`: a `Result` whose error type has no values (an empty enum, also one of the workspace) is no longer reported: discarding, logging or stringifying its error drops nothing.

## [0.10.0] - 2026-12-18

### Changed

- Public `korsai::Error` is now a structured enum preserving underlying `std::io::Error`, `toml::de::Error`, and `serde_json::Error` sources via `std::error::Error::source()`, and `korsai::render` returns `Result<String, Error>` instead of swallowing JSON/SARIF serialization failures.
- CLI parsing now uses `lexopt` (native `OsString` paths, `--` separator, attached `-F<features>`), handles `check`, `fix`, and `setup` uniformly, rejects inline values on boolean flags (e.g. `--dry-run=false`, `--all-features=false`), rejects non-setup flags under `korsai setup`, and errors when both `[workspace.metadata.korsai]` and `[package.metadata.korsai]` are configured.
- Facts wire format updated (`WIRE_VERSION` 52) with compact bitflags and unused wire fields removed; the driver fixes below also change the extracted facts.

### Fixed

- `korsai fix`: fixed an out-of-bounds panic on trailing whitespace at EOF without a newline and an adjacent-span deletion bug that could clip closing braces; resolved `rustc` via the configured/bundled sysroot instead of bare `PATH`; switched `#[cfg]` and `Cargo.toml` inspection to proper Rust lexical and TOML parsing; skipped redundant full `check` passes and avoided rewriting untouched files.
- `korsai-ignore` suppressions: switched line and attribute scanning to a full Rust lexical scanner (handling raw strings, escaped backslashes, `'"'` char literals, `"korsai:"` inside string literals before trailing comments, and brackets inside comments); multi-rule `korsai-ignore[a, b]` now reports individual unused rules.
- `generated = [...]` configuration now applies consistently across all rules (instead of only `panic-reachable-from-pub` and `impl-away-from-type`), uses a linear-time Unicode-aware glob matcher, and config files are validated even when `--only` or `--profile` is passed.
- Determinism and cross-compilation: replaced `HashSet` workspace package sets with `BTreeSet` for deterministic `NodeId` allocation, fixed unsorted diagnostic ordering in `panic-reachable-from-pub`, `unused-generic-param`, `single-impl-trait`, and `redundant-reexport`, switched `build.rs` from host `cfg!` to target `CARGO_CFG_*`, and handled `BrokenPipe` cleanly on `--help`, `--version`, and `fix`.
- Driver & analysis soundness: fixed `fold_targets` missing `vis_scope` unsegmenting for folded targets; fixed `semver` partial-comparator prerelease matching (`<=1.2`) and `+build` validation; fixed `facts_file` suffix parsing on targets ending in hex words; fixed lock-section transitive-callee memoization and `unwrap_or_else` closure scanning; fixed `is_non_zero_constant` treating `const ZERO = 0` as non-zero; switched panic proof offset math to checked arithmetic and fixed right-shift bit-width bounds; added `visit_nested_body` `typeck` swaps for inline `const { ... }` blocks and `OnlyBodies` traversal for closures/`async` blocks; switched driver comment scanning to `rustc_lexer::tokenize` so URLs (`https://...`) are not treated as comments; fixed `GuardFinder` cache poisoning; fixed `fake-implementation` on `dev_only_packages`, `unwired-code` lead ordering and test-ref double counting, and `impl-away-from-type` shortest-cycle BFS.
- `blocking-in-async`: a trait method called inside `std::thread::spawn` / `spawn_blocking` from an async function is no longer reported as blocking the executor (a regression in the shared call graph).
- `fake-implementation`: a code line ending in a `/* .. */` comment no longer makes the comment scan climb past it and take an unrelated `TODO` elsewhere in the file as a function's placeholder marker.
- `log-and-swallow`: a doc comment that says what happens when something is "missing" or what runs "without" it again counts as a stated intent (a regression in the last refactor).
- Dev-only and build-only crate detection: a library that names itself as a dev-dependency, or whose test-helper crate depends back on it, is no longer treated as test or build code, which had silently dropped all of its production findings.
- Feature gating: a function whose key is shared by several definitions (`connect` of `impl Client<A>` and of `impl Client<B>`) is gated by a dev-only feature only when every definition is, so `test-only-api` no longer reports the ungated one.
- `panic-reachable-from-pub`: no longer crashes the driver on a trait constant without a default (`v.chunks(T::N)`), and reads a trait constant from the implementation the code uses instead of the trait's default.
- `panic-reachable-from-pub`: no longer proves an index in bounds from a range returned by another function as if it were `a..=b` of its arguments, from a local bound to `len()` or to another variable after that sequence or variable changed, or from a `saturating_sub` that can be zero on an empty sequence (`v[i.saturating_sub(1)]`, `0..=v.len().saturating_sub(1)`).
- `panic-reachable-from-pub`: the lock advice no longer becomes "undecided" when a struct pattern skips the lock with `_` or `..` (`let Self(first, _) = self`).
- `shim-reexport`: the `#[cfg]` sibling of a multi-line grouped `pub use a::{..};` that ends its file is now recognized.
- `korsai-ignore`: a suppression above `#[attr] item` written on one line no longer also suppresses findings on the next line.
- `korsai fix`: sees the whole body of a `#[cfg]`-gated item whose signature has generic arguments (`-> Result<(), E>`, `HashMap<K, V>`), so it no longer removes items only another platform's build uses; keeps the closing brace in place when it removes the last name of a multi-line `pub use` group; restores a file whose write failed part-way instead of assuming it still holds the original.
- Errors in korsai settings no longer print a trailing blank line.

## [0.9.9] - 2026-12-17

### Fixed

- `panic-reachable-from-pub`: `RefCell::borrow` / `RefCell::borrow_mut` and `Duration::from_secs_f32` / `Duration::from_secs_f64` now emit targeted `evidence` and `fix` messages (`try_borrow`, dropping guards before reentrant calls, `Cell`; `Duration::try_from_secs_f32`/`f64`, integer constructors) instead of the generic slice-indexing advice.

## [0.9.8] - 2026-12-17

### Added

- New `architecture` rule `untyped-json` (`Architecture & state`): catches production functions that traverse `serde_json::Value` by nested literal string keys (depth >= 2 across `v["a"]["b"]`, `v.get("a")?.get("b")`, `v.get("a").and_then(|x| x.get("b"))`, intermediate immutable locals, or `v.pointer("/a/b")`) or extract 3+ distinct literal string keys from `serde_json::Value` in one function, while exempting shallow 1–2 key lookups, dynamic keys, `IndexMut` writes, tests, debug-only code, and generated files. The facts format changed (`WIRE_VERSION` 50).

### Changed

- `fake-implementation`: `legit if` now also mentions `// korsai-ignore[fake-implementation]: <reason>` alongside rewording the placeholder comment.

### Fixed

- `tangle`: module-private free helper functions in a single-module tangle no longer count toward the 7-member threshold, and when reporting a tangle, cross-module and non-helper ties are preferred over same-module private helper ties for the reported cycle, location, and `fix`.

## [0.9.7] - 2026-12-17

### Added

- `time-in-test`: built-in crate model for `madsim` and `madsim-tokio` (`models/madsim.toml`) and a new declarative `time_in_test.paused_test_macros` model field so `#[madsim::test]`, `madsim::runtime::Runtime` / `Builder` tests, and test helpers reachable only from them are recognized as running under a simulated clock (while real `std::thread::sleep` is still reported).
- `panic-reachable-from-pub`: per-rule options under `[rules.panic-reachable-from-pub]`: `allow` (`"expect"` for non-empty `.expect("...")`/`.expect_err("...")`, `"poisoned"`, `"assert"`, `"unreachable"`, `"panic"`, `"indexing"`; `unwrap`, `todo!`, and `unimplemented!` stay reported) and `ignore_error_types` (e.g. `["std::sync::PoisonError"]`, supporting re-exports, `std`/`core`/`alloc` aliases, and `::*` wildcards). The facts format changed (`WIRE_VERSION` 48).

### Changed

- `panic-reachable-from-pub`: the fix for a poisoned `Mutex`/`RwLock` no longer suggests `parking_lot` or `PoisonError::into_inner`. It now says to make the code that runs under the lock unable to panic (it returns an error instead), keeps `expect` on the lock result, and the `legit_if` for a deliberate panic is reworded.
- `silent-error`: a dropped `PoisonError` from `Mutex::lock`, `RwLock::read` or `RwLock::write` is now reported also for `if let Ok(..) = m.lock()` and `if let Some(..) = m.lock().ok()` without an `else`. The message says another holder panicked and the data under the lock may be half updated, and the fix says to make the code under the lock unable to panic and then propagate the error or stop. `try_lock`, `try_read` and `try_write` are unchanged.
- `panic-reachable-from-pub`: the fix of a poisoned-lock finding now follows the analysis of the code under every guard of the lock, gathered from all crates: remove the panic that runs under the lock, pack scalar data of at most 64 bits into one atomic word, move other data into one owning task behind a channel, or the reason korsai cannot decide. The findings, keys, locations and messages do not change; the finding gains one `lock analysis` evidence line. The facts format changed (`WIRE_VERSION` 49).

### Fixed

- Diagnostic locations and `^^^^` underlines on tab-indented lines: the driver now consistently records 1-based character columns (`col.0 + 1`) instead of rustc's pre-expanded `col_display + 1`, eliminating double tab expansion and shifted carets in text output, and snippet rendering expands tabs using 4-column tab stops.
- `panic-reachable-from-pub` and the other panic rules: code inside the branch of a literal `if false` never runs, so its panic sites and calls are ignored. This removes the `unreachable!` reports on sqlx's `query!`, `query_as!` and `query_scalar!` bind arguments. `if !true`, `const` conditions, `cfg!(..)` conditions and `while` are unchanged.
- `wide-directory`: no longer counts header-detected generated files (`file.generated`) as directory members, so directories holding only generated code are not reported and mixed directories are measured by their handwritten files.

## [0.9.6] - 2026-12-17

### Fixed

- `module-cycle`: skips cycles whose member modules contain only header-detected generated files (cycles involving at least one handwritten module are still reported).
- `field-leak`, `shim-reexport`, and `inert-config-field`: now also skip items declared in header-detected generated files (`file.generated`).

## [0.9.5] - 2026-12-17

### Fixed

- `silent-error`: no longer flags borrowed `Result` key-extractor expressions (`.as_ref()`/`.as_deref()` with `.copied()`/`.cloned()`/`.map(..)` inside `sort_by_key`, `sort_by_cached_key`, `min_by_key`, `max_by_key`, and related read-only comparator methods) when the `Result` comes from a closure parameter whose collection retains the `Err` elements, and now peels `.copied()`/`.cloned()` in the handled-later check. Fresh fallible calls inside those closures are still reported.
- `impl-away-from-type`: now skips types defined in header-detected generated files (`file.generated`), not only paths listed under `generated = [...]` in config.
- Generated-file header detection now recognizes Cornucopia-style headers (`generated with ` and `do not modify`). The facts format changed (`WIRE_VERSION` 46).

## [0.9.4] - 2026-12-16

### Added

- Nix flake (`flake.nix`, built with `flake-parts` and `oxalica/rust-overlay` from `rust-toolchain.toml`) exposing `packages.{default,korsai}`, `apps.{default,korsai}`, `devShells.default`, `overlays.default`, and offline `checks.smoke`, backed by the `pfaulabs.cachix.org` binary cache.

### Changed

- Major end-to-end performance improvements with zero changes to diagnostics or byte-identical determinism:
  - **Compact wire format (`WIRE_VERSION` 45)**: interned string, module-path, and `CanonicalKey` tables plus bitpacked flags cut `target/korsai/facts/` size by ~5× and stream facts via `BufWriter`.
  - **Phase 1 driver & Cargo**: cached `SourceFile` canonicalization (`FilePathCache`, eliminating repeated `realpath` syscalls on macro expansions), skipped production-only collectors on test targets and `tasks`/`awaits`/`stubs` on `example` targets, pre-filtered `tcx.optimized_mir` in `held-across-await` via `typeck` types with memoized `find_guard`, memoized `KeyBuilder` / `access` trait queries / `def_token` / `lex_code_tokens`, orphan-rule pre-filtered `Instance::try_resolve` and `clauses_of` instantiations, indexed `paths::lookup*`, switched driver flags to `--cap-lints=allow` (inspecting raw HIR lint attributes for `dead_code`), added `debug=0` / `opt-level=0` profile overrides and `--filter-platform` on `cargo metadata`, and disabled incremental artifacts in `CI` when `CARGO_INCREMENTAL` is unset.
  - **Phase 2 analysis & parallelism**: parallelized fact reading (`read_facts`), rule execution (`lints::check`), and suppression scanning (`suppress::apply`) via `std::thread::scope`; skipped disabled rules and unnecessary `Graph`/`Liveness` construction (e.g. under `--profile slop` or `--only`); eliminated quadratic/cubic bottlenecks in `impl-away-from-type`, `unwired-code` (`delete_items`), `shim-reexport`, `single-instantiation-generic`, `Program::filled_by_dispatch`, `blocking-in-async`, `single-impl-trait`, `synonym-function`, `duplicate-body`, `pub-without-workspace-user`, `forwarding-wrapper`, `time-in-test`, `Graph::new`, and zero-allocation `Tree::common_ancestor` / O(1) `package_of` & `is_test`.

## [0.9.3] - 2026-12-16

### Added

- New `slop` rule `held-across-await` (`Async safety`): inspects rustc's MIR `CoroutineLayout` to catch non-suspendable guards held alive across `.await` points in production async code (`async fn`, `async {}`, `async || {}`, `if let`/`match` temporary lifetime extension, and owning wrappers). Covers `std::sync::{MutexGuard, MappedMutexGuard, RwLockReadGuard, RwLockWriteGuard, MappedRwLockReadGuard, MappedRwLockWriteGuard}` and `core::cell::{Ref, RefMut}` out of the box, `tracing::span::{Entered, EnteredSpan}`, `tracing::dispatcher::DefaultGuard`, and `lock_api` / `parking_lot` guards via built-in Crate Models (`models/tracing.toml`, `models/parking-lot.toml`), plus custom types via `[workspace.metadata.korsai.models.held_across_await]`. The facts format changed (`WIRE_VERSION` 44).

## [0.9.2] - 2026-12-16

### Fixed

- `korsai-driver` no longer crashes with a rustc ICE (`has escaping bound vars` in `is_freeze_raw`) when a method call or field returns a function pointer or trait object with higher-ranked lifetimes (such as `fn(JoinRequest<'_>)` or `dyn for<'a> Fn(..)`), and stops descending into `FnPtr`/`FnDef` signatures when checking interior mutability.
- `shim-reexport` now counts types named by exported `pub` struct/enum fields, `pub const`/`static` items, `pub trait` declarations and trait items, and exported type generic bounds (when used from outside the crate) as part of a crate's public signature. The facts format changed (`WIRE_VERSION` 43).
- `shim-reexport` no longer reports `#[cfg(...)]`-gated `pub type` or `pub use` aliases that have a `#[cfg(...)]` sibling of the same name in the same module (feature/platform dispatch pairs), and names cross-module `#[cfg]` selection in `legit if`.

## [0.9.1] - 2026-12-16

### Changed

- `panic-reachable-from-pub` now leads its `fix` with how to make the panic impossible by the shape of the code: for indexing and panicking calls, iterating or zipping instead of counting, carrying the item instead of its position, `split_first`, `split_at_checked`, `chunk_by`, slice patterns, `extract_if`, one list of structs instead of parallel lists, and index types; for `unwrap`, assertions and `unreachable!`, `match`/`let else` and enums that hold only what each state has. Returning an `Option` or a `Result` stays for failures that real input can cause, and the `fix` warns that a `get` which skips an index that cannot miss hides the bug. `legit if` now covers only reasons no type can carry (a contract of another crate, a constant parsed at run time), and says a check elsewhere in the code is a reason to restructure. The rule's page has a table of these shapes.

## [0.9.0] - 2026-12-15

### Added

- Declarative, versioned **Crate Models** (`models/*.toml` built-in packs embedded at compile time via `include_str!` + user overrides via `models = [...]`, `disable_models = [...]`, and inline `[models]` tables in `korsai.toml` / `[workspace.metadata.korsai]` / `[package.metadata.korsai]`). Built-in packs auto-activate from `cargo metadata` using a zero-dependency Cargo-compatible semver matcher, support sound matching of trait methods on concrete `Self` ADTs (including type aliases such as `hmac::Hmac<D>` -> `digest::CoreWrapper<hmac::HmacCore>` while still flagging fallible `KeyInit` implementors like `aes_gcm::Aes256Gcm` and generics), migrate third-party crate hardcodes out of core driver logic, and ship 41 ecosystem packs (`tokio`, `async-std`, `smol`, `futures`, `crossbeam`, `flume`, `parking-lot`, `once-cell`, `rayon`, `reqwest`, `hyper`, `axum`, `actix`, `tonic`, `ureq`, `tungstenite`, `rustls`, `url`, `sqlx`, `tokio-postgres`, `rusqlite`, `diesel`, `redis`, `chrono`, `time`, `jiff`, `quanta`, `serde-json`, `serde-yaml`, `toml`, `csv`, `bytes`, `bstr`, `smallvec`, `alloy`, `hmac`, `anyhow`, `eyre`, `tracing`, `log`, `clap`). Resolved active models are written deterministically to `target/korsai/models.json` and hashed into `KORSAI_MODELS_HASH` for automatic cache invalidation. The facts format changed (`WIRE_VERSION` 42).

## [0.8.3] - 2026-12-15

### Fixed

- Dev-only workspace packages no longer poison `dev_only_features` when they enable features of other workspace crates in `[dependencies]`, and dev-only packages / dev-only feature gates (including statement- and expression-level `#[cfg(any(test, feature = "..."))]`) are consistently exempted across `panic-reachable-from-pub`, `blocking-in-async`, `field-leak`, `silent-error`, `unwired-code`, `tuple-return-indexed`, and `bool-literal-argument`. Non-registry build-dependency-only crates are also exempted from `panic-reachable-from-pub`.
- `time-in-test` now propagates env-gated helpers through wrapper helpers returning `bool`/`Option`/`Result`, scans closure bodies inside env-gate helpers (e.g. `.then(|| std::env::var(...))`), and recognizes early-return env gates (including `?` and `let Some(..) = .. else { return }`) inside shared test-runner helpers.
- `single-instantiation-generic` now propagates concrete test instantiations transitively through `Param -> Param` forwarding chains (matching production instantiation sets) and skips reporting when the sole concrete type lives in a workspace crate unreachable from the generic's crate in `workspace_deps`.
- `panic-reachable-from-pub` adds sound local proofs for:
  - `windows(N)` / `chunks_exact(N)` inside iterator closures (`any`, `filter`, `map`, etc.) and item-preserving adapters;
  - deref-to-slice byte buffers (`bytes::Bytes`, `alloy_primitives::Bytes`, `Deref<Target = [u8]>`) with `.len()` / `Ord::min`;
  - `.as_slice()` / `.as_mut_slice()` on fixed arrays and `Index`-forwarding newtypes (`FixedBytes`, `Address`), `get_mut(o..o + K)`, and `anyhow::Context::{context, with_context}`;
  - `Vec::insert(0, x)` on arbitrary receiver expressions, commutative `const + expr` / `const & expr`, and unsigned `.saturating_sub(k)` upper bounds (e.g. `v.drain(..v.len().saturating_sub(k))`);
  - `str::split_at` / `str::split_at_mut` on proven character boundaries (including `str::find` / `str::rfind`), `slice::rotate_left` / `slice::rotate_right` on inclusive subslices (`get_mut(..=i)`), and search chains (`position().or_else(|| position())`, `position().unwrap_or(0)` when non-empty, `enumerate().find()`, `enumerate().max_by().map(|(i, _)| i)`);
  - `let Some(_) = opt.as_mut() else { diverge }; ... opt.take().expect(...)`, `match` arm guards, `Option::is_none_or`, and `Vec::push` / `if v.last().is_none_or(..) { v.push(..); }` proving non-emptiness for `last_mut().unwrap()`.
- `field-leak` no longer flags strictly read-only reads of `Freeze` fields (`Copy + Freeze` / `&T` fields or `&self` / `&` reads on nested `self.child.field` projections) inside `&mut self` parent methods that mutate other fields; mutable accesses and interior-mutability fields (including `Arc<Mutex<T>>`) are still reported.
- `accessor-beside-pub-field` now compares `pub(in ...)` / `pub(super)` module visibility scopes rather than treating every restricted field as covering non-exported wider getters.
- `stringly-error` now checks the parent type's visibility for inherent methods so `pub fn` on a `pub(crate)` or private type is not flagged as public API.
- `module-cycle` now treats split inherent `impl Type` blocks in descendant submodules under `Type`'s module as code of `Type`'s module (matching `impl-away-from-type`).
- `duplicate-body` counts each macro invocation once toward body `size` (plus its handwritten arguments) instead of inflating small formatters with macro-expanded synthetic nodes.
- `silent-error` now also recognizes direct `.as_deref()` / `.as_deref_mut()` calls in `borrowed_result_handled_later`. The facts format changed (`WIRE_VERSION` 41).

## [0.8.2] - 2026-12-15

### Changed

- `time-in-test` tailors its evidence and fix when a reported test reaches real external/async I/O (sockets, HTTP/DB clients, subprocesses, `tokio::fs`, OS threads) or production wall-clock reads (`std::time::Instant::now`, `SystemTime::now`, `chrono::{Utc, Local}::now`, including project clock wrappers) through the workspace call graph: it notes the reached call, stops recommending `#[tokio::test(start_paused = true)]` where real I/O would auto-advance past in-flight work, and for elapsed-time assertions over real I/O suggests `tokio::time::timeout` or asserting on the fast-fail error/counter instead of injecting a clock.

### Fixed

- `silent-error` no longer reports:
  - `r.as_ref().map(..).unwrap_or*` / `r.as_mut()...` (for both locals and field projections like `p.read`) when the borrowed `Result` place is itself handled later in the enclosing block (`match`, `?`, `return`, `if let Err`, etc.);
  - `.unwrap_or*` fallbacks evaluated directly inside `log::*` or `tracing::*` macro arguments (diagnostic formatting only; `format!` and `println!` are still reported);
  - normal-outcome idioms: `OnceLock::set` / `OnceCell::set` / `SetOnce::set`, `rustls::crypto::CryptoProvider::install_default`, `tokio::task::LocalKey::try_with` (`tokio`'s `AccessError`), `handle.abort()` followed by `let _ = handle.await` on the same `tokio::task::JoinHandle`, `tokio::time::timeout` wrapping `Notify::notified` or `CancellationToken::cancelled`, `EnvFilter::try_from_default_env` / `try_from_env` with `.unwrap_or*`, `std::time::SystemTimeError`, and `chrono::OutOfRangeError`;
  - code inside dev-only test-support workspace packages or gated on dev-only features.
- `time-in-test` no longer reports:
  - test helpers whose only callers run on a paused Tokio clock (`#[tokio::test(start_paused = true)]` or `tokio::time::pause()`), resolved across the whole-workspace call graph (`std::thread::sleep` is still reported);
  - `#[ignore]` tests (and helpers called only by them) and `#[test]` functions that return early when a `std::env::var` / `var_os` — directly or through a workspace helper returning `bool`/`Option`/`Result` — is missing;
  - bounded polling loops (a `loop`/`while`/`for` with a conditional early exit and a deadline check, enclosing `tokio::time::timeout`, or `for` bound) and their deadline assertions. Bare sleeps, unbounded loops, fixed-delay `for` loops, and pure time-delay `while` loops are still reported. The facts format changed (`WIRE_VERSION` 40).

## [0.8.1] - 2026-12-14

### Changed

- `single-instantiation-generic` counts a type that test code gives a parameter directly as a second type, so a generic that production fills with `f64` and the tests with `usize` is no longer reported. A fieldless fake in the tests still does not count
- `panic-reachable-from-pub` says that `unwrap` on `Mutex::lock`, `RwLock::read` or `RwLock::write` panics when an earlier holder of the lock panicked, and suggests `parking_lot`'s locks, which cannot be poisoned, or `unwrap_or_else(PoisonError::into_inner)` without a new dependency. The facts format changed (`WIRE_VERSION` 38)

### Fixed

- `panic-reachable-from-pub` no longer reports code that cannot panic:
  - reading a `serde_json::Value` with `value["key"]` or `value[0]`, which returns `Null`;
  - writing `body["key"] = x` into a local bound to `json!({..})`, `Value::Object(..)` or `Value::Null` that no code reassigns, borrows mutably or indexes with a position;
  - an index or a constant range within the length of a newtype whose `Index` passes the index on to an array, as `derive_more::Index` writes it (alloy's `Address`, `B256`, `FixedBytes<N>`);
  - an index within the length of a `for` item over `windows(n)` or `chunks_exact(n)`.

  A `serde_json::Map` index, a position into an object, an index past the end of these types and an index into a `chunks(n)` item are still reported. The facts format changed (`WIRE_VERSION` 39)

## [0.8.0] - 2026-12-14

### Added

- `korsai fix` makes the changes that findings ask for where they are mechanical: `pub` to `pub(crate)` for `pub-without-workspace-user`, a private field for `accessor-beside-pub-field`, deleting code that nothing references for `unwired-code`, deleting the re-export and rewriting the imports through it for `shim-reexport`, and keeping one of the synonym getters and pointing the callers of the others at it for `synonym-function`. It takes the same rule selection as `check`, edits only those words and lines, builds the workspace and puts back each change that breaks it, leaves alone changes to names that `#[cfg]`-gated code mentions (that code is not in the build it checks with), runs `cargo fmt` when the code was formatted before, and ends with the findings left for a person, by rule. It refuses uncommitted changes without `--allow-dirty`; `--dry-run` puts the files back. `korsai check` says how many findings `fix` can take. The facts format changed (`WIRE_VERSION` 37)

- Settings live in the root `Cargo.toml` under `[workspace.metadata.korsai]` (`[package.metadata.korsai]` in a single package), with the keys of `korsai.toml`. The docs describe only the table now; `korsai.toml` is still read, and settings in both places are an error
- `include_xtask = true` in the settings reports findings in the `xtask` package again

### Changed

- `impl-away-from-type` no longer reports an `impl` written in a module inside the module of its type or trait: such a module sees the type's private fields, and splitting a long `impl` into files under the type's module keeps it beside the type
- `#[uniffi::export]` functions and methods, and types that uniffi exports (`Object`, `Record`, `Enum`, `Error`), count as FFI entry points, like `#[no_mangle]` and `#[wasm_bindgen]`: `pub-without-workspace-user` and `unwired-code` no longer report them

- Findings in the workspace's `xtask` package are dropped as if `exclude_paths` listed its directory: by the cargo-xtask convention it holds the workspace's own build and release scripts. It is still analyzed, so an item that only `xtask` uses is not reported as unused

## [0.7.0] - 2026-12-13

### Added

- `single-impl-trait` also reports a trait with several production implementations when every bound site that names it (`T: Trait`, an `impl Trait` argument, a coercion to `dyn Trait`) gets one `Self` type only in production code, or when calls and bound sites reach at most one of its implementations. A bound site counts only when the parameter reaches a call through the trait, directly or through the generics it is passed on to, or a coercion to `dyn Trait`. A fieldless type that fills only the bound sites of the trait (a dummy or an empty host) does not count beside the real type; the evidence names it. With `count_test_impls = true` (the default) the types that test code passes to a bound site count too. A bound that korsai does not follow (on an associated type, a return-position `impl Trait`, a type that is not a parameter, the parameter of a trait impl, an item that a publishable library exports, or a `dyn` value of an unknown type) leaves the trait alone, and so does a test double while `count_test_impls` is `true`. The facts format changed (`WIRE_VERSION` 18).

### Fixed

- `panic-reachable-from-pub` reports an index `x - k` again when nothing shows that `x` is at least `k`, such as `v[v.len() - 1]` without a check that `v` is not empty: below `k` the subtraction wraps to a huge index in a release build. A length that a check shows is long enough, the item of `for i in 1..n`, and a guard `i > 0`, `i != 0` or `i == 0 || v[i - 1]` count. The facts format changed (`WIRE_VERSION` 36).
- `panic-reachable-from-pub` no longer reports more indices and `unwrap`s that the code around them proves safe: `len()` compared with a constant by any operator and a `match` arm on `len()`; an earlier `if` or `match` whose other branches return, break, continue or panic (`if i >= v.len() { return; }`, an early exit on `is_none()`); a `Some` arm of a `match` on `first()` or `get(i)`; a read of `bytes[i]` that finds an ASCII byte; a counter that only grows as the start of a range. A check of a sequence covers `as_bytes()`, `as_slice()` and the field of a one-field `Deref` wrapper, and a `Vec` from `vec![x; n]` or from `collect()` of `v.iter()` has the length of `n` or `v`. A cut of a `str` is safe when it is in bounds and falls at the start or the end, next to a byte that a check found to be ASCII (`bytes[i] == b')'`, `matches!`, a `match` on the byte, `starts_with("--")`, `ends_with('\n')`), or where `find` or `rfind` over the same `str` matched (also `unwrap_or(s.len())`). `unwrap` is safe on `first()`, `get(i)` or `v.iter().max()` after a length check, and on `write!` into a `String`. An array index is safe when its shape keeps it below the length (`TABLE[byte as usize]` with 256 entries, `x & 0x0f`, `x % N`), and so is a literal index into the areas of a ratatui `Layout::split` with an array of constraints. A check outside a closure counts inside it when nothing can change the receiver, and `v = &v[1..]` no longer counts as a change before the read. The facts format changed (`WIRE_VERSION` 34).
- `panic-reachable-from-pub` no longer reports `chunks`, `chunks_exact`, `windows` and `step_by` with a signed size above zero that is cast to an unsigned type at least as wide (`data.chunks(width.max(1) as usize)`, `max(MIN, width) as usize`, also through an immutable local). `min`, `max(0)`, a cast to a narrower type, arithmetic on the value and a mutable local are still reported. The facts format changed (`WIRE_VERSION` 35).
- `panic-reachable-from-pub` follows more searches over one place: `iter().rposition(..)` like `position`, the `count()` of `iter()` through `take_while`, `skip_while`, `take`, `skip`, `filter` and `step_by` (up to the length), and `iter().rposition(..).map_or(v.len(), |i| i + 1)` with the length of the searched place as the default (up to the length). A `map_or` with another default or closure, a `chain` or `map` before `count`, a count over another place, and any change of the place between the search and the call are still reported. `get_mut`, `iter_mut`, `front_mut`, `back_mut` and `swap` of a `VecDeque` no longer count as a change of its length. The facts format changed (`WIRE_VERSION` 33).
- `panic-reachable-from-pub` knows the length of a sub-slice that `get` or `get_mut` returns for a range whose size is a constant (`get(4..16)`, `get(at..at + 4)`, also behind `?`, `ok_or`, an immutable local or an `if let Some(..)` binding), so `copy_from_slice` from an array of that length and `split_at` with a constant position inside it (also on the halves of a `let (head, tail) = x.split_at(k)`) are not reported. A default from `unwrap_or_default`, an inclusive range and a source of another length are still reported. The facts format changed (`WIRE_VERSION` 32).
- `panic-reachable-from-pub` no longer reports `copy_from_slice` between two sub-slices that one tuple pattern takes apart (`if let (Some(to), Some(from)) = (a.get_mut(at..at + n), b.get(start..start + n))`, also `let .. else`), each name paired with the tuple element at its position, and counts the same `as` cast of one immutable local (`rows as usize`) on both sides as one length. A tuple pattern with `..`, a different cast and a mutable local are still reported. The facts format changed (`WIRE_VERSION` 31).
- `panic-reachable-from-pub` no longer reports `chunks`, `chunks_exact`, `windows` and `step_by` with a size that `?` took out of `Option::filter` (also through `ok_or` and `ok_or_else`) whose predicate passes only a positive item (`usize::try_from(rows).ok().filter(|&n| n > 0)?`). A predicate that can pass zero, tests another value or joins the test with `||`, and a size that `unwrap_or` supplies, are still reported. The facts format changed (`WIRE_VERSION` 30).
- `panic-reachable-from-pub` names a function outside the generated files as the public root of a macro finding, when one calls the macro and the public API reaches it. The count of calling functions does not change.
- `panic-reachable-from-pub` reports a panic that the body of a workspace `macro_rules!` writes once, at the macro body and keyed by the crate and the name of the macro (`dep::must!`), instead of once in each function that calls the macro. The finding counts the calling functions, also those in generated files. A panic in code that the caller passes to the macro stays with the caller. The facts format changed (`WIRE_VERSION` 29).
- `panic-reachable-from-pub` no longer reports `Duration::from_secs_f32` or `from_secs_f64` with a float literal or a named float constant that is finite, not negative and below `1.8e19`, or with such a value divided by `f64::from(n)` or `n as f64` of an unsigned `n` that is not zero. `unwrap` and `expect` of an `Option` or a `Result` are not reported when `is_some`, `is_some_and`, `is_ok` or `is_ok_and` of the same place (also through `as_ref()` or `as_mut()`) holds at the call, on the left of `&&` or as the condition of an `if`, and the place does not change between them; the unwrapped value can also be its `take()`. The facts format changed (`WIRE_VERSION` 28).
- `impl-away-from-type` names the circle of modules when moving an `impl` block beside its type would close one: the block uses an item of a module that, through the code that stays, uses the module of the type. The finding keeps its severity and key; the fix says the impl and its type are in the wrong layering and to resolve the dependency (move the code the impl uses down, split the module of the type, or move the type), never to leave the impl where it is. The rule reports every such block. For a trait impl, the fix names only the module of the type or of the trait that closes no circle (a trait of another package always closes one). A method of the type written in a sibling module counts as code of the type's module.
- `panic-reachable-from-pub` no longer reports `String::truncate` to the length of a prefix that `trim_end`, `trim_end_matches` or `trim_ascii_end` of the same string returned (`text.truncate(text.trim_end_matches('0').len())`, also through an immutable local), when the string does not change between that read and the call. The facts format changed (`WIRE_VERSION` 27).
- `panic-reachable-from-pub` no longer reports `copy_from_slice` between slices of one length: a place and a sub-slice of `place.len()` (`bytes.get_mut(..source.len())?.copy_from_slice(source)`, `if let Some(buf) = buf.get(..out.len()) { out.copy_from_slice(buf) }`), or two sub-slices (`get`, `get_mut` behind `?`, `ok_or` or `ok_or_else`) whose ranges are `..n` or `start..start + n` (also `start.checked_add(n)`) with one constant or one immutable local `n`. A copy of an integer or of a shared reference no longer counts as a change of it. The facts format changed (`WIRE_VERSION` 26).
- `panic-reachable-from-pub` no longer reports a position that cannot pass the length: `insert(0, _)`, `split_at(0)`, an argument capped by `a.min(v.len())`, `min(a, v.len())` or `a.clamp(low, v.len())` (also through an immutable local, and also for an index or a range end), and a `v.len()` read inside the call's own arguments. `chunks`, `chunks_exact`, `windows` and `step_by` are not reported with `NonZero::get()`, `a.max(1)` or a widening of either. The facts format changed (`WIRE_VERSION` 25).
- `panic-reachable-from-pub` follows a search through one free function or inherent method of the crate whose body is only a `binary_search*`, `partition_point` or `position` over a parameter or a field of one (`fn slot(&self, key) -> Result<usize, usize> { self.items.binary_search(&key) }`): the caller's argument for that parameter is the searched receiver. A `match` on a tuple (`match (add, found) { (true, Err(at)) => .. }`) takes apart the search at the position of the pattern. The facts format changed (`WIRE_VERSION` 24).
- `panic-reachable-from-pub` no longer reports an index, `remove`, `swap_remove`, `insert`, `split_at`, `split_off` or `drain` on a slice, an array or a `Vec` whose argument is known to be within the length at the call: the item of `for i in 0..v.len()` or of a closure that `filter`, `map` and the like call on `(0..v.len())`, the index of `enumerate()` over the same receiver, a value plus or minus a constant, or a value that a guard compares with the length (`i < v.len() && v[i]`, `if from > base && from <= items.len() { items.drain(base..from) }`). The receiver and the compared value must not change between the read and the call, and a loop or a closure around the call that does not hold the read must not change them at all. Indexing and the methods of a slice no longer count as a change of the receiver. The facts format changed (`WIRE_VERSION` 23).
- `panic-reachable-from-pub` no longer reports an index into a fixed-size array whose value is known to be below the length: a literal or a named constant (the compiler evaluates it, also through `+`, `-`, `*` and `/`), `x as usize` or `usize::from(x)` of a fieldless enum with no negative discriminant (its largest discriminant), of `bool`, `u8` or `u16`, the item of `for i in 0..N` or `0..=N`, the index of `enumerate()` over a fixed-size array, and an immutable local bound to one of these. A range into a fixed-size array is not reported when its end is at most the length and its start is not after its end (`&block[..HEADER]`, `ALL[1..]`). `copy_from_slice` between a constant range of an array (`array[..8]`) and an array of that length is not reported either. The facts format changed (`WIRE_VERSION` 22).
- `shim-reexport` skips a `pub type` alias that applies generic or const arguments (it names a new type shape, not a rename), and an item that is `#[doc(hidden)]` or has a name or an enclosing module name that starts with `__` (macro support). A bare path alias and a `pub use` are still reported. The facts format changed (`WIRE_VERSION` 19).
- `test-only-api` reports a `#[cfg(test)]` item only when the crate exports it. An item that is `pub` in a private module, or `pub(crate)` (a method or field of a type of the crate, or a free fixture), is white-box access for the unit tests of the crate and is no longer reported.
- `dependency-for-one-item` reports an edge only when no other workspace crate uses the item, so the item has no shared home to keep. It also leaves out an item that reaches every other item that the dependency exports, through its members and the items that their bodies name within the dependency: the entry point of the dependency, such as a plugin that wires the systems of its crate, or the only item that the dependency exports.
- `pub-without-workspace-user` no longer reports a `pub` item that the crate root does not reach, such as a `pub fn` in a private module that nothing re-exports. Outside the crate nobody can name it anyway, and rustc's `dead_code` already sees it.
- `panic-reachable-from-pub` no longer reports reading the first element of a slice or a `Vec` (`v[0]`, `&v[1..]`, `&v[..1]`) after a check that the same receiver is not empty: `!v.is_empty() && f(&v[1..])`, `v.first() == Some(b) && ..`, `if v.is_empty() { .. } else { v[0] }`, a `len()` comparison, `is_some` or `is_some_and` of `first()`, `last()` or `get(0)` (also after `map`, `and_then`, `filter` and the like), `if let Some(..) = v.first()`, or an immutable local that holds such a check. A `str` is still reported. The facts format changed (`WIRE_VERSION` 20).
- `single-instantiation-generic` skips three kinds of parameter that are not hollow: the parameter of a function that only names the return type of an `Fn`, `FnMut` or `FnOnce` bound (the combinator's output); a parameter that a workspace trait bounds when that trait has two or more production implementations (the generic is the dispatch point of the trait); and a parameter of a function with no bound beyond `Sized` and `Copy` that appears only as a type argument of a type of another crate, in the signature and in the body. The facts format changed (`WIRE_VERSION` 21).

## [0.6.0] - 2026-12-13

### Changed

- `single-instantiation-generic` names the other types that test code fills the parameter with (`tests also use: ...` with the first place of each). The fix then says that those tests must use the production type or a fixture built from it, and `legit if` names the crate's one empty host for a kernel trait. The reported items do not change. The facts format changed (`WIRE_VERSION` 17).
- `tuple-return-indexed` follows the tuple through `?` and `.await`: `f()?.0`, `f().await.0`, `f().await?.0` and a local bound to `f()?` or `f().await?` that is later indexed. The declared return type decides: a tuple, `Result<(A, B), E>` or `Option<(A, B)>` for `?`, an `async fn` or `impl Future<Output = (A, B)>` for `.await`. A generic type filled with a tuple and a tuple struct are still not reported.
- korsai is licensed under MIT alone, like tsuka and kotachi, with the text in `LICENSE`; it was MIT OR Apache-2.0, with no license file.

### Added

- `single-instantiation-generic` (`architecture`): a type parameter of a workspace function or type that production code fills with one concrete type only, at calls, method calls, type annotations, struct literals, signatures, fields and impl headers, directly or through the parameters of other workspace generics that pass it on. `PhantomData`, a fieldless workspace type that fills no other parameter, and `()` and `!` for a parameter of a type do not count beside that type; test code and dev-only packages do not count at all. An `impl Trait` argument, a parameter that a closure, an `impl Trait` value or a trait call fills, an item that a publishable library exports, and a parameter that such an item passes on are not reported. The facts format changed (`WIRE_VERSION` 16).
- `forwarding-wrapper` (`architecture`): a one-field tuple struct with at least one visible method that only forwards to the field, whose other visible methods do no work of their own (one expression over `self.0`, with no control flow, closure, call that is not on `self.0` or a constructor of `Self`, and no parameter, `self`, local or static beside the field), that a visible field, a visible constructor or a `From` impl in any workspace crate builds without a check, and that no function of its own, `TryFrom` or `FromStr` checks. A branch, a `None` or `Err` that the body builds, and a constructor that returns `Option<Self>` or `Result<Self, _>` count as a check. `pass-through-layer` leaves out a type that this rule reports. The facts format changed (`WIRE_VERSION` 15).
- `synonym-function` also reports two or more free functions or inherent methods, in any workspace crate, that only forward to the same function with the same generic arguments, pass their parameters in the same positions, go through the same fields of `self`, take the same parameter types and are methods of the same type (or all free functions). `.clone()`, an `as` cast to the same type and `+ 0` do not hide a copy. The facts format changed (`WIRE_VERSION` 12).
- `panic-reachable-from-pub` (`architecture`): a panic in production code (`unwrap`, `expect`, a panicking macro, indexing, or a standard API that panics on some arguments) that an exported function of a library reaches through calls inside the workspace. The evidence gives the call path. Code under `debug_assertions`, `const` contexts, code that a macro of a dependency writes, and an index that a search over the same receiver bounds are out of scope. The facts format changed (`WIRE_VERSION` 14).
- `tuple-return-indexed` (`architecture`): a workspace function that declares a tuple of two or more values as its return type, where production calls from any workspace crate read a field of the result by position, on the call (`f().0`) or on an immutable local bound to it (`let x = f(); x.1`). Calls that destructure the tuple, a generic return filled with a tuple and the fields of a tuple struct are not reported. One finding covers one function and lists the reads. The facts format changed (`WIRE_VERSION` 11).
- `duplicate-body` (`slop`): functions of different packages whose signature and body are the same after locals are numbered by binding order and paths are resolved to their definitions, with at least 8 expressions in the body. With at least 16 expressions, copies that also differ in literal values or in the order of the operands of `+`, `*`, `&`, `|`, `^`, `==` and `!=` on primitive types are reported too. When one copy sits in a package that another copy's package depends on, the fix names it as the one to call. Impls of standard library traits and functions written by macros are not compared. The facts format changed (`WIRE_VERSION` 10).
- `bool-literal-argument` (`architecture`): a `bool` parameter of a workspace function that production calls, from any workspace crate, fill with `true` or `false`, with an immutable local bound to one, or with a constant of the calling crate set to one. A function whose name contains the parameter name (`set_visible(visible)`), a generic parameter and a value from data are not reported. One finding covers one parameter and lists its calls. The facts format changed (`WIRE_VERSION` 8).
- `stringly-matched-error` (`slop`): production code that tells the errors of a workspace function apart by their text: `contains`, `starts_with` or `ends_with` on the `Err` value or its `to_string()`, `==` / `!=` against a string literal, or a `match` with string literal arms. The error is followed from an `Err(e)` pattern, a `map_err` / `or_else` / `unwrap_or_else` / `inspect_err` closure, `unwrap_err` and `let` bindings. One finding per function, at its first such caller. The facts format changed (`WIRE_VERSION` 9).
- `single-impl-trait` option `self_scope`: `"trait-crate"` (the default, the behaviour so far) exempts a trait implemented for a type of another crate as an extension trait; `"workspace"` counts an implementation for a type of any workspace crate, so only a type outside the workspace exempts the trait.
- `dependency-for-one-item` (`architecture`): a normal dependency on another workspace crate of which production code uses one item. A `use` through the dependency and a re-export of its items count as uses; a glob re-export exempts the dependency.
- `test-only-api` (`slop`): a library item gated by a feature that only `[dev-dependencies]` entries switch on, or a `#[cfg(test)]` item that is not private and that tests of another module use. `unwired-code` no longer reports an item that is not private and that such a feature gates.
- `pub-without-workspace-user` (`architecture`): a `pub` function, type or constant of a library with `publish = false` that no other workspace crate and no binary, test or example target of its package uses. The fix is `pub(crate)`.
- `shim-reexport` (`architecture`): a `pub use` or `pub type` alias of an item of another workspace crate that no called public function of the re-exporting crate names in its signature, or that code outside the crate imports beside another path to the same item. The `facades` option exempts packages that gather the API of their dependencies on purpose.
- `generated` in `korsai.toml`: globs of generated files, read like `exclude_paths`. Every rule drops findings located in them, and `impl-away-from-type` also drops an `impl` written by hand for a type declared in one. Dropped findings are out of scope and are not counted as suppressed.

### Fixed

- `bool-literal-argument` strips a leading `_` and an `is_` or `has_` prefix from the parameter name before it looks for that name in the function name (`precipitation(has_precipitation)` is not reported), and the message shows the parameter without its leading `_`.
- `single-impl-trait` no longer reports a trait whose implementation is for a type of another crate (an extension trait, where the orphan rule forbids an inherent `impl`), or whose implementation is generic over a type parameter (`impl<V: Bound> Trait for Wrapper<V>`). The facts format changed (`WIRE_VERSION` 5). An implementation behind a `#[cfg]` that is off is still not seen; the rule page says so.
- `blocking-in-async` no longer reports blocking calls in a task spawned with `IoTaskPool::get().spawn(..)` of `bevy_tasks`: that pool exists for blocking I/O. `ComputeTaskPool` is still checked.
- `error-source-erasure` takes a variant that holds an error as evidence only when the erased error converts into what that variant holds, or the erased error is a workspace type that holds an error itself. Leaf errors (syntax errors, `Utf8Error`) turned into text for a target whose only error-holding variant takes an unrelated error type (`Pack(PackError)` beside `Syntax { message }`) are no longer reported.
- `silent-error` no longer reports `.unwrap_or(Err(..))` and `.unwrap_or_else(|_| Err(..))`: the failure of an outer wrapper (a join, a spawn, a budget) becomes a typed error.
- `field-leak` no longer reports a drain: a `&mut self` method that moves a field out with `take` or `mem::take` and returns the owned value hands out no access to the field. It no longer reports a read of a field through provably shared access (`&T`, or a smart pointer with `Deref` and no `DerefMut`, such as Bevy's `Res<T>`) when the field has no interior mutability. A read through `&mut T` or `ResMut<T>` still counts. A getter that returns a slice of function pointers is a read-only getter again: the `&mut` in a pointer's signature is no lent borrow. Raises `WIRE_VERSION` to 6.
- `accessor-beside-pub-field` reports only pure getters: a method that takes `&self`, writes nothing and hands out exactly one field. Builders, setters and methods that read several fields are no longer reported.

## [0.5.0] - 2026-12-13

### Added

- `synonym-function` (`architecture`): two or more inherent getters of one type that read the same field of `self` the same way (as a copy, or as a borrow) under different names, through `return`, a `let` binding, `.clone()` or `.as_str()` too.
- `accessor-beside-pub-field` (`architecture`): an inherent getter or setter that only hands out a field of `self` (returned, copied with `.clone()`, borrowed, or stored into) while the field is visible at least as far as the method: both are in a library's public API, or the method is not and the field has any `pub(..)` visibility. A `pub(crate)` field with a public getter of a library is not reported.
- `impl-away-from-type` (`architecture`): an inherent `impl` block written in a module other than the module of its type, and an `impl` of a workspace trait for a workspace type in a module of neither the type nor the trait. Aliases and re-exported paths resolve to the type. Impls from macros, in tests, of traits from outside the workspace and for types of another package are not judged.
- Rule options in `korsai.toml` under `[rules.<name>]`, checked like every other key. `enabled` is now optional there, so a table can set options without changing the selection. The first option is `single-impl-trait`'s `count_test_impls` (default `true`); `false` counts only production implementations, so a trait with one production implementation and a test double is reported too.
- `--color auto|always|never` colors text output with tsuka's palette. `auto`, the default, colors only when standard output is a terminal and `NO_COLOR` is unset or empty; plain output is unchanged.
- Windows x86_64 (MSVC) support and a release bundle, `korsai-<version>-x86_64-pc-windows-msvc.zip`. korsai used to refuse to run on Windows; it now strips the `\\?\` prefix Windows puts on canonical paths, so the driver's paths match the plan's, and puts the sysroot's `bin` on `PATH` for `korsai-driver.exe`, which finds `rustc_driver`'s DLL there. CI runs the tests and a bundle smoke test on Windows.

### Changed

- `silent-error` quotes the discard as written (`let _pending = fallible()`, `fetch().ok()`, `Err(_) => return Ok(0)`) instead of a template (`let _x = <Result>`), and its evidence names the error type it drops.
- Carets underline the whole construct a finding is about: the discard, the call with its arguments, the `match` arm, the `match` or `if let` head, the spawn call or the conversion, to the end of its first line. They used to stop after the first word. JSON `end_line`/`end_column` and SARIF `endLine`/`endColumn` follow; findings about a name still underline the name.
- Evidence no longer repeats the location in `-->`: the site there gets a sentence of its own (`` `std::fs::read` holds the executor thread until it returns ``), and only other sites keep their locations.
- Fingerprints and the JSON shape are unchanged. The facts format is at version 4, so the first run after updating rebuilds the facts cache.
- Release bundles carry only the linker tools rustc ships (`rust-lld`, `gcc-ld`, `rust-objcopy`, `wasm-component-ld`), not the LLVM tools installed next to them, which rustc never runs.

### Fixed

- A bench or test target with `harness = false` no longer fails with "korsai-driver wrote no valid facts": Cargo builds it in test mode, but rustc gets no `--test`, so its facts never matched the unit.

## [0.4.0] - 2026-12-13

### Added

- Suppression comments in the syntax tsuka and kotachi use: `// korsai-ignore[<rule>, ...]: <reason>` covers the next line of code (past blank lines, comments and attribute lines, down to the item), or its own line when it follows code, and `// korsai-ignore-file[<rule>]: <reason>` covers the whole file. The `suppress` hint in JSON and every `legit_if` name the new form.

### Changed

- The command line runs every rule by default (`all`); it ran only `slop`. `--profile slop` or `profile = "slop"` in `korsai.toml` keeps the old choice. Findings of `architecture` rules are warnings.
- Every finding says what to do about it: `evidence` (the facts behind it, formerly `notes`), a `fix` that names the items involved, and `legit_if`, when the code is fine as it is and how to say so. They replace the rule-wide `help` line, which only SARIF rule metadata keeps. Findings, keys and fingerprints do not change.
- Severity follows the profile: findings of `slop` rules are errors, the others warnings, in text, JSON and SARIF. Any finding still exits with 1.
- Text output matches tsuka and kotachi: each finding shows its source line with carets under what it is about (tabs expanded, long lines windowed), then `= evidence:`, `= fix:` and `= legit if:`. Notes print their location on a `-->` line. The summary reads `2 findings in 1 file (1 suppressed, 3 baselined)`, or `korsai: no findings` (it was `korsai: ok`).
- JSON output has schema version 2, the shape tsuka and kotachi use: `schema_version`, `tool` (`name`, `version`), `count`, `suppressed`, `baselined`, `findings` (formerly `diagnostics`) and `notes`. A finding has `rule`, `severity`, `profile`, `category`, `fingerprint`, `message`, `location` (with `end_line` and `end_column`; `null` without one), `evidence`, `fix`, `legit_if`, `suppress` and `docs_url` (formerly `docs`); the duplicate `lint`, the bare `key` (still in the baseline file), `notes` and `help` are gone. A note is an object with `message` and `location`.
- SARIF regions have `endLine` and `endColumn`, results and rules carry the level of their profile, rules are tagged with their category and profile, and a result's message includes its evidence, fix and legit-if. `columnKind` is `unicodeCodePoints`.
- A suppression comment without a rule, with an unknown rule or without a reason is ignored with a note at the comment (it was noted on the finding), and an unused one is noted as `unused korsai-ignore[<rule>]: nothing here is reported any more; remove it`. A comment naming an unknown rule is ignored as a whole.
- Each rule page under `docs/rules/` names the rule's profile, severity and category, shows an example finding from a run on its fixture, and explains how to keep code the finding is wrong about.
- `// korsai: allow(<rule>) — <reason>` and `//! korsai: allow(<rule>) — <reason>` in a file's header still work, and each use adds a note naming the new form. An old comment now also covers its item across blank lines.

## [0.3.0] - 2026-12-13

### Added

- `error-source-erasure` (slop): code that only uses an error as text (`e.to_string()`, `format!`/`anyhow!`/`eyre!`/`bail!` arguments, `anyhow::Error::msg`) to build an error type that could have kept it as its source (`anyhow::Error`, `eyre::Report`, `std::io::Error`, `Box<dyn Error>`, a workspace error type with a field holding an error, or a type with an associated function that takes the error itself, such as alloy's `TransportErrorKind::custom` beside `custom_str`). Covers `.map_err(|e| ..)` closures, `Err(e) => Err(..)` / `return Err(..)` / `bail!(..)` arms and `if let Err(e)` branches, and errors a method gives back (`e.into_inner()`). Sources that are no `std::error::Error` or not `Send + Sync + 'static`, text-only targets, `map_err(|_| ..)`, `{e:#}` of an `anyhow::Error` and text passed through a function before it becomes the error (`redact(&e.to_string())`) are not reported.
- `log-and-swallow` (architecture): errors handled only by `warn!`/`error!` (`log`, `tracing`) or std's print macros, after which the code falls through, returns `Ok(..)` or continues with a constant, in a function or closure returning `Result`; covers `Err` arms, `if let Err`, `else` of `if let Ok`/`let Ok(..) else`, `unwrap_or_else`/`or_else` closures, `.inspect_err(log).ok()` and `.map_err(log).unwrap_or*()`. Unless the branch returns `Ok(..)` itself, the swallowed call must be the function's main effect: it runs on every path (not in an `if` branch or `match` arm) and no other fallible call or `?` follows it. `Option` functions, loops, fallbacks after an early success return, `debug!`/`info!` levels, non-`Error` reasons, any comment in the branch or on the line above, and a doc comment saying what a failure does stay silent, and no site is reported by both this rule and `silent-error`.
- `detached-fallible-task` (slop): a task or thread spawned with `tokio::spawn`, `tokio::task::{spawn_local,spawn_blocking}`, `tokio::runtime::Handle::spawn*`, `std::thread::spawn`, `std::thread::Builder::spawn`, `async_std::task::spawn*` or `async_task::Task::detach` (`smol`) whose output is a `Result` (or an `Option` the task body bails out of with `?`) while its handle is dropped at the end of a statement (also through `?`, `.unwrap()`, `.expect()`, `if` / `match` arms), discarded by `let _ =` or a `_` pattern, passed to `drop`, or bound to a local (any name, also in a tuple pattern, after a move to another local, pushed into a local `Vec` or `.map(..).collect()`ed into one) that no use awaits, joins, aborts, returns, passes to a function or stores; a local only read by `.is_finished()`, `.len()` and the like counts as lost. The output type comes from the `JoinHandle<T>` the compiler infers, so `tokio::spawn(worker.run())` is judged by what `run` returns; `()` tasks, `Infallible` and channel `SendError` outputs, `JoinSet` and kept handles are not reported.
- `fake-implementation` (slop): a function production reaches whose body is a constant success value (`Ok(())`, and bare or in `Ok(..)`: `Default::default()`, `Vec::new()`, `vec![]`, `String::new()`, empty `HashMap` / `BTreeMap` / `HashSet` / `BTreeSet`, `Some(T::default())`, `None`, `true`, `false`, `0`, `0.0`, `json!({})`, `serde_json::Value::Null`; bare `""`) apart from `let _ = param;` and printing or logging (`println!`, `log` and `tracing` macros however they are named), while it ignores at least one parameter besides `self` and a comment in or above it calls it a placeholder in whole words ("in a real implementation", "for now", "simulated", "placeholder", "stub", `TODO` / `FIXME` in capitals or followed by `:`, "in production" only next to "would" / "should" / "will" / "needs", ...). The finding lists the ignored parameters and quotes the comment. Trait default methods, impls of trait methods with a default body, trait impls for non-ADT types, functions of types or traits named as no-ops or test doubles (`Noop*`, `Mock*`, `Null*`, ...) and platform variants (a target `cfg` such as `unix`, `windows` or `target_os`, or a `not(..)` fallback such as `not(feature = "x")`) are not reported; a plain feature gate is.
- `inert-config-field` (`slop`): fields of a struct or enum with a derived `serde::Deserialize` or clap parser (`Parser`, `Args`, `Subcommand`) that production code loads as configuration (clap parsers; `Deserialize` types loaded through `toml`, `serde_yaml`, `config`, `figment`, `envy` and other configuration crates, or named like configuration, such as `*Config`, `*Settings`, `*Options`, `*Args`, including those taken by an `axum::Json`/`Query`/`Form` or rmcp `Parameters` handler parameter; and the config types nested in them), but that nothing outside derived impls reads. Protocol messages read through `serde_json` or an HTTP client, and request bodies not named like configuration, are not judged. Reads are field projections and struct patterns resolved by typeck; assignments, derive-generated code and tests do not count, and a test-only read is named in a note. Silent for types exported by a library that can be published (`publish` names a registry, or the package has the `description` and `license` crates.io requires), `#[serde(skip)]`/`#[arg(skip)]` and `flatten` fields, `#[allow(dead_code, reason = "...")]`, and types that production code serializes but never deserializes, with the config types nested in them; settings loaded from a store and saved back are judged.
- `pass-through-layer` (`architecture`): types and modules with at least 3 public functions of which at least 70% only forward, with their arguments unchanged, to one other type, trait or module, including `async fn` bodies with `.await`, `?`, `Ok(..)` and `let x = call?; Ok(x)`, calls through a `Mutex`/`RwLock` guard (`self.repo.lock().await.get(id)`) and fields of parameters as arguments (`self.repo.get(req.id)`). Constructors are left out of the count. Silent for trait impls, `Deref` adapters, one-field tuple newtypes that expose a subset of a larger API, and a publishable library's public facade over internal functions.

### Changed

- Every location has its real 1-based character column: text output prints `file:line:column` (it printed `:1`), JSON `location.column` is a number (it was `null`), and SARIF results set `region.startColumn`. Definitions are located at their name, not at the visibility keyword; enum variants and trait members at their own name instead of their enum's or trait's line; items a local macro defines at the name in the macro call. `silent-error` points at the arm that drops the error or at the `.ok()` / `unwrap_or*` call, so a suppression comment for it goes above that line. Baseline fingerprints do not change.
- `silent-error` leaves discards that log the error first (`.map_err(|e| warn!(..)).unwrap_or_default()`, `.unwrap_or_else(|_| { warn!(..); x })`, `.inspect_err(|e| warn!(..)).ok();`, at any log level) to `log-and-swallow`: they do not discard silently.
- Diagnostics are sorted by rule, key, file, line, column and message (text output by file, line, column, rule, key and message), so findings at one line have a fixed order.
- Facts files, the facts directory and the plan hash Cargo records are named with a stable FNV-1a hash instead of Rust's `DefaultHasher`, whose algorithm may change between Rust releases. The first run after upgrading extracts facts again.

### Removed

- `shallow-module`, replaced by `pass-through-layer` in the `architecture` profile. Naming `shallow-module` in `--only`, `--ignore` or `korsai.toml` (`only`, `ignore`, `[rules.shallow-module]`) is now an error that points to `pass-through-layer`; korsai does not map it to the new rule because the two judge different things. A `// korsai: allow(shallow-module)` comment is reported as a note naming an unknown rule; delete or rewrite it.

### Fixed

- `silent-error`: a function nested in a `drop` or a `saturating_*` function no longer inherits its exemption; its discarded errors are reported under the enclosing function.
- `korsai-driver` reads an anonymous constant's body (in a generic argument, array length or const parameter default) with type information only when the compiler has it, instead of risking an internal compiler error.

## [0.2.0] - 2026-12-13

### Added

- `silent-error`: report `let _x = <Result>` when `_x` is never used, `drop(<Result>)`, `Err(_) => return Ok(..)` / `return Default::default()` (success on failure), and `if let Ok(..) = <Result>` without `else` when the error is an I/O, parse, network or database error (except `read_dir`, where a missing directory means nothing to walk), each under its own kind.
- `blocking-in-async`: report `Path::{exists,try_exists,is_file,is_dir,metadata,symlink_metadata,read_dir,read_link,canonicalize}`, `fs::{OpenOptions::open,read_link,hard_link,set_permissions,exists}`, `Child::{wait,wait_with_output}`, `mpsc::Receiver::{recv,recv_timeout}`, `JoinHandle::join`, `Barrier::wait`, `Condvar::wait*`, `ToSocketAddrs::to_socket_addrs`, `futures::executor::block_on`, `tokio::runtime::{Runtime,Handle}::block_on`, `reqwest::blocking`, `ureq` and `rusqlite` calls, and `std::io::{Read,Write,BufRead,Seek}` methods on a `std::fs::File`; treat `async || {}` closures as async, and start the transitive search from functions that return a future built from an `async` block (`-> impl Future`, `-> Pin<Box<dyn Future>>`, `#[async_trait]`).
- `unwired-code`: a bare crate-root `#![allow(dead_code)]` / `#![allow(unused)]` (no `reason`, not through `cfg_attr`) is reported once at the attribute when it hides production-unreferenced items, listing up to 10 of them; the hidden items are not reported one by one.
- `--exclude <package>` (repeatable or comma-separated) leaves workspace packages out of `cargo check` and the analysis; excluded packages need not compile and are treated like external crates.
- `korsai setup --target <triple>` installs the pinned nightly's standard library for another target: via `rustup target add` for rustup installs, or by downloading and checksumming `rust-std` from static.rust-lang.org into a standalone bundle.
- A progress line (`korsai: checking <crate> (<n> units)`) on stderr while Cargo runs, only when stderr is a terminal.
- Rule profiles: `slop` (`silent-error`, `stringly-error`, `blocking-in-async`, `unwired-code`, `single-impl-trait`, `time-in-test`) and `architecture` (`tangle`, `module-cycle`, `shallow-module`, `field-leak`, `wide-directory`, `long-file`), chosen with `--profile slop|architecture|all` (repeatable or comma-separated), plus `--only <rules>`.
- `korsai.toml` at the workspace root with `profile`, `only`, `ignore`, `exclude_paths` (globs) and per-rule `[rules.<name>] enabled`; command-line flags override it, and unknown keys, rules or profiles are errors.
- Inline suppressions with a required reason: `// korsai: allow(<rule>) — <reason>` on the reported line or the line above, and `//! korsai: allow(<rule>) — <reason>` in a file's header. Suppressions without a reason are ignored with a note; unused suppressions and unknown rule names are reported as notes. The summary counts suppressed findings (`korsai: ok (3 suppressed)`).
- Baselines: `--write-baseline <file>` records line-independent fingerprints of the current findings, and `--baseline <file>` reports only findings that are not in it.
- `--format text|json|sarif` (`--json` stays as an alias). SARIF 2.1.0 output works with GitHub code scanning.
- Per-rule documentation in `docs/rules/`, linked from every finding.
- Intel macOS (`x86_64-apple-darwin`) release bundles, built on `macos-15-intel`, and the matching `on_intel` block in the Homebrew formula.
- A `cargo-korsai` binary for `cargo install` users, and a `cargo-korsai` link in release bundles (`bin/cargo-korsai`), in `install.sh` (next to `korsai` in `KORSAI_BIN_DIR`) and in the Homebrew formula, so `cargo korsai` works after a standalone install.
- `install.sh` falls back to `wget` when `curl` is missing, prints the installed `korsai --version`, and accepts `KORSAI_RELEASES_URL` to install from a mirror.
- Reproducible corpus harness (`scripts/corpus/`): commit-pinned gold and slop manifest, per-rule counts with KLOC normalization, a labeling sheet, per-rule precision with 95% Wilson intervals, and a nightly `corpus` workflow. Method in `docs/benchmarks.md`.

### Changed

- `unwired-code`: decide liveness by reachability from production roots (binary `main`s, entry/FFI items, exported API of publishable libraries, dev-only packages, trait impls of live types) instead of "has one production reference", so dead clusters that only call each other are reported and a used method no longer keeps its type's unused methods alive; each dead group is reported once with its members listed in the notes.
- `time-in-test`: report only real sleeps and timestamps whose elapsed-time measurement is asserted on; plain `now()` calls are no longer reported.
- `blocking-in-async`: name non-`async` subjects accurately ("`x` runs on the async executor", "async code in `x`") and mark blocking in `main` as startup code.
- A workspace that does not compile is now always an error (exit code `2`) that prints only rustc's errors of the failed units, instead of silently analyzing leftover facts from an earlier run. A `korsai-driver` crash names the crate it was analyzing and asks for a bug report; crash reports go to `target/korsai` instead of the workspace root.
- `korsai` reads exactly the facts of the units the current `cargo check` reported. Fresh units whose facts are missing, unreadable or from another facts format version (new `wire_version`) are recompiled automatically; a new or rebuilt `korsai-driver` re-runs only workspace crates, through Cargo's own dep-info tracking instead of `cargo clean`.
- `korsai-driver` caps lints at `warn` for workspace crates, so `#![deny(warnings)]`, `-D warnings` or lints new in korsai's nightly no longer stop the analysis.
- `korsai` uses a private copy of `Cargo.lock` under `target/korsai`, so its nightly Cargo never creates or rewrites the workspace's lockfile, and keeps its units in `target/korsai` even when `build.build-dir` is configured.
- `--target` triples, or `build.target` in `.cargo/config.toml`, without an installed standard library now fail with a pointer to `korsai setup --target <triple>`.
- Windows now fails fast with an "unsupported platform" error instead of producing empty results.
- The command line runs the `slop` profile by default; the architecture rules are opt-in because they fired 44 times on idiomatic designs across `bstr`, `serde_json`, `regex-automata`, `clap_builder` and `jiff`. The library API (`Configuration::default()`) still runs every rule.
- Text output groups findings by file and line and adds `= help:`, `= allow:` and `= docs:` lines; the summary says `1 error` instead of `1 errors`.
- JSON output adds a schema `version`, `suppressed`, `baselined` and `notes` at the top level, and `rule`, `severity`, `profile`, `fingerprint`, `location.column` (`null` for now), `help`, `suppress` and `docs` to each diagnostic. Existing fields are unchanged.
- An unknown first argument that is not an existing path (`korsai chekc`) is reported as an unknown command or path, and unknown rule names list the known rules.
- Linux release bundles are built in `manylinux_2_28` and require glibc 2.28 or newer (Debian 10+, Ubuntu 20.04+, RHEL 8+). Release CI fails if any bundled binary needs a newer `GLIBC_*` symbol and smoke-tests the bundles on AlmaLinux 8, Debian 11/12 and Ubuntu 20.04/22.04.
- `install.sh` resolves the latest release from the `releases/latest` redirect instead of the rate-limited GitHub API, and only replaces a `KORSAI_HOME` that is empty or holds an earlier korsai install (marked with `.korsai-install`); any other directory is left untouched and the install aborts.
- README benchmark numbers from 0.1.0 are withdrawn pending re-measurement with the new harness: they reported finding counts as precision and were not normalized per KLOC.

### Removed

- `korsai` no longer exports `DYLD_LIBRARY_PATH` / `LD_LIBRARY_PATH` to the whole `cargo check` process tree (build scripts, proc-macros, bindgen); the driver finds its libraries through its rpaths.

### Fixed

- `field-leak`: respect Rust's module-scoped privacy for strictly private fields accessed by sibling peers inside the declaring module, treat read-only `&self -> &T` accessors without interior mutability as benign inspection, and classify pure scalar observer methods (`len`, `is_empty`, `capacity`, `contains`, `contains_key`, `is_some`, `is_none`, `is_ok`, `is_err`, `count`) as read-only.
- `module-cycle` and `tangle`: build cycle graphs on behavioral/value dependencies rather than pure type-name signature annotations, ignore split inherent `impl` files (`error.rs` ↔ `fmt.rs`), skip single-module mutually recursive parser/visitor functions and constant tables, and skip static `const` lookup tables paired with a single type.
- `shallow-module`: deduplicate parent modules whose shallow surface comes almost entirely from an already-reported child submodule.
- `long-file`: recognize `// Generated by ...` and `// Code generated ...` headers and exclude block doc comments (`/** ... */`, `/*! ... */`) from line counts.
- `wide-directory`: exclude a directory's own module root file (`mod.rs`, `lib.rs`, `main.rs`) from its sibling member count.
- `time-in-test`: allow single `SystemTime::now().duration_since(UNIX_EPOCH)` unique-ID / temp-dir nonces when no sleep or elapsed-time assertion is present.
- `unwired-code`: skip test-only warnings on transitive `[dev-dependencies]`-only test-support / fixture workspace crates unless suppressed with bare `#[allow(dead_code)]`.
- `unwired-code`: never report items generated outside the workspace (`include!(concat!(env!("OUT_DIR"), ...))`), which had no location, and credit uses made inside an `impl` nested in a function body to the enclosing function.
- `blocking-in-async`: treat `tokio::task::block_in_place`, `actix_web::web::block`, and `blocking::unblock` / `smol::unblock` as offloading.
- `silent-error`: judge `Err` arms on the source (a logging macro compiled out by a feature, or an explaining comment, is not silence); skip discards explained by a comment on the same or previous line that states the intent (`ignore`, `best effort`, `swallow`, `ok if`, `broken pipe`, ...; narrating comments do not count, and `korsai: allow(..)` comments are left to the inline suppressions, which require a reason), cleanup errors dropped before `return Err(..)` or inside error-handler closures, `#[cold]` and error-returning functions, `try_*` control-flow errors (`TryLockError`, `TryReserveError`, `TryRecvError`), and borrowed rest-of-input errors (`&OsStr`); match the ignored error types, channel senders and `flush()` against their real std/Tokio/crossbeam/futures definitions instead of any type with the same name.
- `time-in-test`: a `tokio::time::pause()` outside any item no longer silences every clock in the crate, a pause inside a helper the test calls is recognized, pausing no longer hides `std::thread::sleep`, and `start_paused = true` is read from the attribute's tokens.
- `wide-directory`: skip `src/bin/` and directories whose members are different workspace packages (`crates/` in a monorepo).
- Item identity across targets: a binary, example, test, bench or build script that declares a module with the same path as the library's (`src/bin/tool/util.rs` vs `src/util.rs`) no longer merges with it, which produced false `module-cycle`s and merged dead items. Such a target's items are keyed under a target segment and shown as `app::bin:tool::util::helper` (`bin:`, `example:`, `test:`, `bench:`, `build-script:`); targets that only share files with the library (`#[path]`, `include!`, `mod` compiled twice) or define nothing conflicting keep plain names.
- Impl identity: impl keys include the generic arguments of the trait and of the self type, so `impl Handler<u8> for Svc` and `impl Handler<u16> for Svc` (or `impl Wrap<u8>` and `impl Wrap<u16>`) stay distinct. `single-impl-trait` counts each of them as an implementation and no longer reports a generic trait implemented by one type at several instantiations.
- `unwired-code`: references written inside another workspace package's `macro_rules!` (`common::log_event!` expanding to `$crate::telemetry::emit(..)`) now keep their target alive; they are positioned at the call site and ignored by `module-cycle`, `tangle`, `field-leak` and `shallow-module`.
- `unwired-code`: `dead_code` suppression follows the compiler's effective lint level. Module-level `#![allow(dead_code)]`, `#[cfg_attr(.., allow(dead_code))]`, `allow`/`expect` with a `reason`, and command-line allows count as justified; a bare item-level (or enclosing `impl`) `#[allow(dead_code)]` or `#[expect(dead_code)]` is still reported as suppressed.
- Facts are byte-identical across runs (`derive_used` and test clock grouping were emitted in hash order), and diagnostics are sorted by lint, key, location and message.
- Automatically override unstable `codegen-backend` (e.g. Cranelift in Bevy workspaces) with LLVM for the `dev` and `test` profiles, their build overrides and dependency overrides during `cargo check`, wherever it is configured (`.cargo/config.toml` in any parent directory or `$CARGO_HOME`, or `Cargo.toml` with `cargo-features`), so workspaces using custom dev codegen backends analyze out of the box.
- Add `preserve_rpath` to the generated Homebrew formula so macOS installs do not fail Mach-O dylib ID relocation on bundled `rustc` libraries.
- A crate compiled twice (for the host and for `--target`, or as a build-dependency with other features) no longer has one build's facts overwrite the other's; `korsai` deterministically uses the build for the requested target, then the one with more features.
- A failure to write facts now fails the crate's compilation, so Cargo re-runs the driver next time instead of keeping the crate fresh without facts.
- Linux bundles built on the CI runner's glibc 2.39 could fail to start on older distributions such as Debian 11/12, Ubuntu 20.04/22.04 and RHEL 8 (`version GLIBC_2.3x not found`).
- `install.sh` on Intel Macs now fails with an explicit message when a release has no Intel bundle instead of a bare 404.
- `korsai-driver` in release bundles no longer embeds the build machine's sysroot path; `scripts/package-bundle.sh` now fails on any embedded sysroot path or absolute rpath and prints the bundle size.

## [0.1.0] - 2026-12-13

### Added

- Whole-workspace deterministic Rust linter built on a two-phase `rustc_driver` architecture (`korsai` + `korsai-driver`), producing exact compiler-resolved semantic analysis with byte-identical output and zero LLM calls.
- 12 corpus-validated rules (tuned across 12 real-world Rust repositories) covering architectural hygiene and AI-generated slop:
  - Error discipline: `silent-error`, `stringly-error`.
  - Async & runtime safety: `blocking-in-async`.
  - Dead & over-engineered structure: `unwired-code`, `single-impl-trait`, `shallow-module`.
  - Encapsulation & coupling: `field-leak`, `module-cycle`, `tangle`.
  - Codebase hygiene & tests: `long-file`, `wide-directory`, `time-in-test`.
- CLI and Cargo subcommand (`korsai check`, `cargo korsai`, `korsai setup`) with `--json`, `--ignore`, `--all-features`, `-F`/`--features`, `--no-default-features`, and `--target`, isolating build artifacts under `target/korsai`.
- Relocatable standalone release bundles (embedding the pinned `rustc` runtime with no nightly toolchain required on user machines), POSIX one-line installer (`install.sh`), and Homebrew formula automation (`OneMoreLint/homebrew-tap`).

[unreleased]: https://github.com/PfauLabs/korsai/compare/v0.23.0...HEAD
[0.23.0]: https://github.com/PfauLabs/korsai/compare/v0.22.0...v0.23.0
[0.22.0]: https://github.com/PfauLabs/korsai/compare/v0.21.1...v0.22.0
[0.21.1]: https://github.com/PfauLabs/korsai/compare/v0.21.0...v0.21.1
[0.21.0]: https://github.com/PfauLabs/korsai/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/PfauLabs/korsai/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/PfauLabs/korsai/compare/v0.18.1...v0.19.0
[0.18.1]: https://github.com/PfauLabs/korsai/compare/v0.18.0...v0.18.1
[0.18.0]: https://github.com/PfauLabs/korsai/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/PfauLabs/korsai/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/PfauLabs/korsai/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/PfauLabs/korsai/compare/v0.14.3...v0.15.0
[0.14.3]: https://github.com/PfauLabs/korsai/compare/v0.14.2...v0.14.3
[0.14.2]: https://github.com/PfauLabs/korsai/compare/v0.14.1...v0.14.2
[0.14.1]: https://github.com/PfauLabs/korsai/compare/v0.14.0...v0.14.1
[0.14.0]: https://github.com/PfauLabs/korsai/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/PfauLabs/korsai/compare/v0.12.1...v0.13.0
[0.12.1]: https://github.com/PfauLabs/korsai/compare/v0.12.0...v0.12.1
[0.12.0]: https://github.com/PfauLabs/korsai/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/PfauLabs/korsai/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/PfauLabs/korsai/compare/v0.9.9...v0.10.0
[0.9.9]: https://github.com/PfauLabs/korsai/compare/v0.9.8...v0.9.9
[0.9.8]: https://github.com/PfauLabs/korsai/compare/v0.9.7...v0.9.8
[0.9.7]: https://github.com/PfauLabs/korsai/compare/v0.9.6...v0.9.7
[0.9.6]: https://github.com/PfauLabs/korsai/compare/v0.9.5...v0.9.6
[0.9.5]: https://github.com/PfauLabs/korsai/compare/v0.9.4...v0.9.5
[0.9.4]: https://github.com/PfauLabs/korsai/compare/v0.9.3...v0.9.4
[0.9.3]: https://github.com/PfauLabs/korsai/compare/v0.9.2...v0.9.3
[0.9.2]: https://github.com/PfauLabs/korsai/compare/v0.9.1...v0.9.2
[0.9.1]: https://github.com/PfauLabs/korsai/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/PfauLabs/korsai/compare/v0.8.3...v0.9.0
[0.8.3]: https://github.com/PfauLabs/korsai/compare/v0.8.2...v0.8.3
[0.8.2]: https://github.com/PfauLabs/korsai/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/PfauLabs/korsai/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/PfauLabs/korsai/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/PfauLabs/korsai/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/PfauLabs/korsai/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/PfauLabs/korsai/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/PfauLabs/korsai/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/PfauLabs/korsai/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/PfauLabs/korsai/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/PfauLabs/korsai/releases/tag/v0.1.0
