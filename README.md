<p align="center">
  <img src="assets/banner.jpg" alt="korsai — Compiler-grade anti-slop linter for Rust." width="900" />
</p>

<p align="center">
  <a href="https://github.com/PfauLabs/korsai/releases/latest"><img src="https://img.shields.io/github/v/release/PfauLabs/korsai?style=flat-square&color=ea580c" alt="Latest release"></a>
  <a href="https://github.com/PfauLabs/korsai/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/PfauLabs/korsai/ci.yml?style=flat-square&label=CI" alt="CI"></a>
  <a href="#install"><img src="https://img.shields.io/badge/Rust-stable%20compatible-334155?style=flat-square" alt="Stable Rust compatible"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-334155?style=flat-square" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#measured-on-566m-lines-of-rust">Benchmarks</a> ·
  <a href="#coding-agents--ci">Coding agents</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#what-it-catches">What it catches</a> ·
  <a href="#configuration--suppressions">Config</a>
</p>

> **`cargo check` passes. `clippy` is silent. Every test is green — and cross-crate bugs still ship.**

`rustc` and Clippy only see one crate at a time. Tree-sitter linters cannot resolve macros, trait impls, or distinguish `std::sync::MutexGuard` from `tokio::sync::MutexGuard`. LLM reviewers are slow, pricey, and say something different on every run.

**korsai** hooks directly into `rustc_driver` (`TyCtxt`) across every crate and `--test` target in your Cargo workspace, merges the full call and type graph, and **proves cross-crate bugs and AI-generated bloat deterministically**:

- **Sees the whole workspace** — traces calls across crates and separates production reachability from `#[cfg(test)]`.
- **Zero LLMs, byte-identical output** — fast enough for local loops and deterministic enough for CI gates.
- **No nightly required** — ships its own relocatable `rustc` sysroot and builds in `target/korsai`, leaving your project on stable Rust and `rust-analyzer` untouched.
- **Verified `korsai fix`** — mechanically removes dead code, shim re-exports, redundant accessors, and unused `pub` exports, verifying every batch with `cargo check`.

<p align="center">
  <img src="assets/demo.gif" width="900" alt="cargo clippy passes with 0 warnings, then korsai check catches blocking-in-async, unwrap-on-lookup, and unwired-code, and korsai fix cleans up dead code verified by cargo check">
</p>

## Install

Standalone bundles include a relocatable `rustc` sysroot for **macOS**, **Linux**, and **Windows** — no nightly toolchain or `rustup` changes needed:

```bash
# macOS / Linux (Homebrew)
brew install PfauLabs/tap/korsai

# macOS / Linux (shell)
curl -LsSf https://github.com/PfauLabs/korsai/releases/latest/download/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://github.com/PfauLabs/korsai/releases/latest/download/install.ps1 | iex
```

[`cargo binstall`](https://github.com/cargo-bins/cargo-binstall) installs the executables only, so `korsai setup` gets the compiler they need through `rustup`:

```bash
cargo binstall korsai
korsai setup   # the pinned nightly, minimal profile; your default toolchain stays as it is
```

Run from any Cargo workspace root:

```bash
korsai check --profile slop   # high-precision structural bugs & AI slop
korsai check                  # all rules (slop errors + architecture warnings)
korsai fix --dry-run          # preview mechanical fixes verified by cargo check
```

<details>
<summary><b>Bazel (<code>rules_rust</code>), Buck2, Nix, Cargo, manual Windows ZIP &amp; CLI flags</b></summary>

**Bazel (`rules_rust`, Bzlmod):** `korsai` ships a Bazel module (`korsai_aspect`, `korsai_test`, `korsai_check`, and toolchain extension) that extracts per-crate facts in parallel without Cargo. See [`docs/bazel.md`](docs/bazel.md) and [`examples/bazel/`](examples/bazel/).

**Buck2:** `korsai_test` checks your Rust targets with `buck2 test -c korsai.enabled=true`, without Cargo. See [`docs/buck2.md`](docs/buck2.md) and [`examples/buck2/`](examples/buck2/).

**Nix (binary cache via Cachix):**

```bash
nix run github:PfauLabs/korsai -- check .
```

**Cargo (from source, requires `rustup`):** `korsai-driver` links against `rustc_private`, so building from source requires the exact nightly pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (`nightly-2026-12-12`) with `rustc-dev` and `llvm-tools-preview` (`cargo install --git` ignores `rust-toolchain.toml`):

```bash
rustup toolchain install nightly-2026-12-12 --component rustc-dev llvm-tools-preview
cargo +nightly-2026-12-12 install --git https://github.com/PfauLabs/korsai --locked korsai
```

**Manual Windows ZIP:** download `korsai-<version>-x86_64-pc-windows-msvc.zip` from [GitHub Releases](https://github.com/PfauLabs/korsai/releases), unpack it, and put `bin/` on `PATH`.

**Useful flags:**

```bash
korsai check path/to/workspace --only blocking-in-async,unwired-code
korsai check . --ignore long-file,wide-directory
korsai check . --exclude legacy-crate --all-features
korsai check . --format json
korsai check . --format sarif > korsai.sarif
korsai check . --write-baseline korsai-baseline.json
korsai check . --baseline korsai-baseline.json
```

Also supports `--target <triple>`, `-F`/`--features`, `--no-default-features`, `--color` (`auto`, `always`, `never`), and `--allow-dirty` on `korsai fix`. Exit codes: `0` clean, `1` findings, `2` compiler or config error. Pin installer versions with `KORSAI_VERSION=<version>`.

</details>

## Measured on 5.66M lines of Rust

Measured with **`korsai 0.13.0`** across **16 pinned open-source Rust repositories** (6 reference libraries, 5 reference apps including async `uv`, `helix`, and `nushell`, and 5 agent-written projects including `vibesql`, `rscode`, and 3.26M-LOC `horizon`). Cold check speed: `ripgrep` (43K LOC) in **3.0s**, `uv` (491K LOC, 91 crates) in **34.8s**, `horizon` (3.26M LOC, 89 crates) in **137s**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/leaderboard-dark.png">
    <img src="assets/leaderboard-light.png" width="880" alt="slop findings per 1,000 lines of Rust across 16 real repositories (5.66M LOC)">
  </picture>
</p>

<details>
<summary><b>Full 16-repository numbers &amp; cold timings (korsai 0.13.0)</b></summary>

| Repository | Kind | KLOC | `slop` | `slop`/KLOC | Cold time |
|---|---|---:|---:|---:|---:|
| [`dtolnay/anyhow`](https://github.com/dtolnay/anyhow) | reference library | 3.88 | 0 | 0.00 | 8.3s |
| [`tokio-rs/bytes`](https://github.com/tokio-rs/bytes) | reference library | 7.50 | 0 | 0.00 | 3.1s |
| [`serde-rs/json`](https://github.com/serde-rs/json) | reference library | 16.99 | 0 | 0.00 | 5.0s |
| [`BurntSushi/bstr`](https://github.com/BurntSushi/bstr) | reference library | 6.65 | 0 | 0.00 | 6.4s |
| [`BurntSushi/jiff`](https://github.com/BurntSushi/jiff) | reference library | 77.36 | 3 | 0.04 | 12.7s |
| [`CertainLach/jrsonnet`](https://github.com/CertainLach/jrsonnet) | reference library | 8.25 | 5 | 0.61 | 4.1s |
| [`BurntSushi/ripgrep`](https://github.com/BurntSushi/ripgrep) | reference app | 42.97 | 13 | 0.30 | 3.0s |
| [`astral-sh/uv`](https://github.com/astral-sh/uv) | reference app (async) | 490.91 | 241 | 0.49 | 34.8s |
| [`nushell/nushell`](https://github.com/nushell/nushell) | reference app | 412.16 | 214 | 0.52 | 98.5s |
| [`sharkdp/fd`](https://github.com/sharkdp/fd) | reference app | 7.13 | 5 | 0.70 | 2.6s |
| [`helix-editor/helix`](https://github.com/helix-editor/helix) | reference app (async) | 73.94 | 61 | 0.82 | 23.5s |
| [`rokartur/rscode`](https://github.com/rokartur/rscode) | agent-written | 577.69 | 509 | 0.88 | 162.5s |
| [`2AMLogic/vibesql`](https://github.com/2AMLogic/vibesql) | agent-written | 541.12 | 496 | 0.92 | 33.5s |
| [`horizon-rust/horizon`](https://github.com/horizon-rust/horizon) | agent-written | 3,263.52 | 3,739 | 1.15 | 137.1s |
| [`ultraworkers/claw-code`](https://github.com/ultraworkers/claw-code) | agent-written | 118.55 | 485 | 4.09 | 9.3s |
| [`StartripAI/claw_code`](https://github.com/StartripAI/claw_code) | agent-written | 10.52 | 115 | 10.93 | 7.6s |

Raw finding density without full manual precision labeling — reproduce with `python3 scripts/corpus/corpus.py run` ([`scripts/corpus/manifest.csv`](scripts/corpus/manifest.csv), methodology in [`docs/benchmarks.md`](docs/benchmarks.md)).

</details>

## Coding agents &amp; CI

Every finding (`--format json`) is structured as a repair contract — `evidence`, `fix`, `legit_if`, a ready-to-paste `suppress` comment, and a symbol-keyed `fingerprint` (or `--format sarif` for GitHub Code Scanning).

Install the [**deslop-linters** agent plugin](https://github.com/PfauLabs/linters-agent-plugins) once for Claude Code, Codex, and Antigravity so coding agents run `korsai fix` first and fix structural issues instead of muting warnings:

```bash
# Claude Code
claude plugin install deslop-linters --marketplace PfauLabs/linters-agent-plugins
# Codex
codex plugin marketplace add PfauLabs/linters-agent-plugins && codex plugin add deslop-linters@deslop-linters
# Antigravity
agy plugin install https://github.com/PfauLabs/linters-agent-plugins
```

Without the plugin, add one line to `AGENTS.md` / `CLAUDE.md`:

> After Rust changes, run `korsai check --format json` and fix what it reports (or add `// korsai-ignore[<rule>]: <reason>` only when `legit if` holds).

<details>
<summary><b>GitHub Action</b></summary>

```yaml
- uses: actions/checkout@v7
- uses: PfauLabs/korsai@vX.Y.Z
  # with:
  #   path: backend                      # the project, `.` by default
  #   profile: slop                      # all rules by default
  #   only: silent-error,duplicate-body  # run just these rules
  #   ignore: time-in-test               # skip these rules
  #   baseline: korsai-baseline.json     # accept the findings in this file
  #   sarif: korsai.sarif                # a report for github/codeql-action/upload-sarif
  #   fail-on-findings: false            # report without failing the step
```

Set up the rules in `Cargo.toml` or `korsai.toml`, so that local runs and CI agree, and leave `with:` for what only CI needs, such as `sarif`.

The tag is the korsai release to run. Findings become annotations on the pull request and fail the step. Settings from `Cargo.toml` or `korsai.toml` apply, and `with:` overrides them. Cache `target/korsai` to make later runs faster.

</details>

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/arch-dark.png">
    <img src="assets/arch-light.png" width="880" alt="Two-phase korsai architecture: korsai-driver per-crate extraction into *.korsai.json and whole-workspace analysis">
  </picture>
</p>

- **Zero disruption to `target/` or `rust-analyzer`.** Compiles into `target/korsai` with its own bundled sysroot; your workspace stays on stable Rust.
- **Worktree &amp; `sccache` friendly.** Preserves `RUSTC_WRAPPER` and writes `*.korsai.json` beside `.rmeta` using workspace-relative paths — see [`docs/build-cache.md`](docs/build-cache.md).
- **Honest on real workspaces.** Publishable libraries keep reachable public APIs while internal workspace crates are checked like application code; `@generated` / `OUT_DIR` files are skipped; partial builds report local findings for compiled crates and exit `2`.

## What it catches

All rules run by default (`slop` as errors, `architecture` as warnings). Use `--profile slop` for high-precision structural bugs only:

- **Async &amp; concurrency** — [`blocking-in-async`](docs/rules/blocking-in-async.md) (`async fn` transitively hitting `rusqlite`, `std::fs`, or `ureq` across crates), [`held-across-await`](docs/rules/held-across-await.md) (sync locks, `RefCell` borrows, or `tracing` spans held across `.await`), [`detached-fallible-task`](docs/rules/detached-fallible-task.md).
- **Dead &amp; unwired code** — [`unwired-code`](docs/rules/unwired-code.md) *(autofix)* (`pub` items alive only in `#[cfg(test)]`), [`inert-config-field`](docs/rules/inert-config-field.md) (deserialized fields never read), [`fake-implementation`](docs/rules/fake-implementation.md), [`test-only-api`](docs/rules/test-only-api.md).
- **Errors &amp; panics** — [`unwrap-on-lookup`](docs/rules/unwrap-on-lookup.md) (`.get_mut().expect()` → `entry()` / typed invariants), [`panic-reachable-from-pub`](docs/rules/panic-reachable-from-pub.md), [`silent-error`](docs/rules/silent-error.md), [`error-source-erasure`](docs/rules/error-source-erasure.md), [`stringly-error`](docs/rules/stringly-error.md), [`stringly-matched-error`](docs/rules/stringly-matched-error.md).
- **Workspace hygiene** — [`duplicate-body`](docs/rules/duplicate-body.md) (copy-pasted functions across crates), [`single-impl-trait`](docs/rules/single-impl-trait.md), [`time-in-test`](docs/rules/time-in-test.md), [`pub-without-workspace-user`](docs/rules/pub-without-workspace-user.md) *(autofix)*, [`shim-reexport`](docs/rules/shim-reexport.md) *(autofix)*, [`module-cycle`](docs/rules/module-cycle.md), [`tangle`](docs/rules/tangle.md).

<details>
<summary><b>Full rule catalog (17 <code>slop</code> + 20 <code>architecture</code> rules)</b></summary>

| Rule (`slop`) | Autofix | Catches |
|---|:---:|---|
| [`blocking-in-async`](docs/rules/blocking-in-async.md) | — | Blocking std / SQLite / sync HTTP calls reached transitively from `async` |
| [`held-across-await`](docs/rules/held-across-await.md) | — | Sync locks, `RefCell` borrows, or `tracing` spans held across `.await` |
| [`unwired-code`](docs/rules/unwired-code.md) | Yes | Production items &amp; dead clusters unreachable outside `#[cfg(test)]` |
| [`silent-error`](docs/rules/silent-error.md) | — | Production `Result`s dropped via `let _ =`, `.ok()`, `.unwrap_or*`, empty `Err(_)` |
| [`error-source-erasure`](docs/rules/error-source-erasure.md) | — | `.map_err(\|e\| e.to_string())` discarding `Error::source()` |
| [`stringly-error`](docs/rules/stringly-error.md) | — | Public APIs returning `Result<_, String>` / `&str` / `Cow<str>` |
| [`stringly-matched-error`](docs/rules/stringly-matched-error.md) | — | Branching on error message strings (`contains`, `starts_with`, `==`) |
| [`detached-fallible-task`](docs/rules/detached-fallible-task.md) | — | Spawned fallible tasks/threads whose `JoinHandle` is dropped |
| [`time-in-test`](docs/rules/time-in-test.md) | — | Wall-clock sleeps/asserts outside paused clocks (`madsim`, `tokio::time::pause`) |
| [`test-only-api`](docs/rules/test-only-api.md) | — | Library APIs gated on dev-only features or public `#[cfg(test)]` helpers |
| [`single-impl-trait`](docs/rules/single-impl-trait.md) | — | Internal traits with 0 impls, or 1 impl and no test double |
| [`inert-config-field`](docs/rules/inert-config-field.md) | — | `Deserialize` / `clap` config fields parsed in prod but never read |
| [`fake-implementation`](docs/rules/fake-implementation.md) | — | Reachable placeholder bodies returning constant success under `TODO`/stub |
| [`duplicate-body`](docs/rules/duplicate-body.md) | — | Identical normalized function bodies copy-pasted across crates |
| [`needless-clone`](docs/rules/needless-clone.md) | — | `clone()` / `to_owned()` of heap data that is only read, or of a whole struct for one field |
| [`needless-owned-param`](docs/rules/needless-owned-param.md) | — | `fn f(name: String)` that only reads `name`, so callers `.clone()` for it |
| [`unshared-pointer`](docs/rules/unshared-pointer.md) | — | `Rc` / `Arc` that nothing in the workspace ever clones |

| Group | Rules (`architecture`) |
|---|---|
| **Visibility &amp; boundaries** | [`pub-without-workspace-user`](docs/rules/pub-without-workspace-user.md) *(autofix)* · [`shim-reexport`](docs/rules/shim-reexport.md) *(autofix)* · [`field-leak`](docs/rules/field-leak.md) · [`impl-away-from-type`](docs/rules/impl-away-from-type.md) · [`dependency-for-one-item`](docs/rules/dependency-for-one-item.md) |
| **Hollow &amp; redundant APIs** | [`accessor-beside-pub-field`](docs/rules/accessor-beside-pub-field.md) *(autofix)* · [`synonym-function`](docs/rules/synonym-function.md) *(autofix)* · [`pass-through-layer`](docs/rules/pass-through-layer.md) · [`forwarding-wrapper`](docs/rules/forwarding-wrapper.md) · [`single-instantiation-generic`](docs/rules/single-instantiation-generic.md) · [`bool-literal-argument`](docs/rules/bool-literal-argument.md) |
| **Error &amp; panic safety** | [`panic-reachable-from-pub`](docs/rules/panic-reachable-from-pub.md) · [`unwrap-on-lookup`](docs/rules/unwrap-on-lookup.md) · [`log-and-swallow`](docs/rules/log-and-swallow.md) · [`tuple-return-indexed`](docs/rules/tuple-return-indexed.md) · [`untyped-json`](docs/rules/untyped-json.md) |
| **Cycles &amp; layout** | [`module-cycle`](docs/rules/module-cycle.md) · [`tangle`](docs/rules/tangle.md) · [`wide-directory`](docs/rules/wide-directory.md) · [`long-file`](docs/rules/long-file.md) |

</details>

## Configuration &amp; suppressions

Zero configuration required. Optional overrides live in root `Cargo.toml` (`[workspace.metadata.korsai]`), `[package.metadata.korsai]`, or `korsai.toml`:

```toml
[workspace.metadata.korsai]
profile = "slop"                         # slop, architecture, or all (default)
ignore = ["long-file", "wide-directory"]
exclude_paths = ["examples/**"]
exclude_packages = ["legacy-crate"]      # still compiled for cross-crate call graph
generated = ["src/proto/**"]
```

Workspace members can also scope overrides to a single crate in their own `Cargo.toml` (`[package.metadata.korsai]`):

```toml
# crates/my-stdlib/Cargo.toml
[package.metadata.korsai]
ignore = ["bool-literal-argument"]       # disable specific rule(s) in this crate only
# exclude = true                         # or hide all findings in this crate
# exclude_paths = ["src/vendor/**"]      # relative to this crate's directory
```

<details>
<summary><b>Per-rule options, per-rule exclusions &amp; custom Crate Models</b></summary>

```toml
[workspace.metadata.korsai.rules.bool-literal-argument]
exclude_packages = ["my-stdlib"]
exclude_paths = ["crates/my-stdlib/src/builtins/**"]

[workspace.metadata.korsai.rules.single-impl-trait]
count_test_impls = false
self_scope = "workspace"                      # trait-crate (default) or workspace

[workspace.metadata.korsai.rules.panic-reachable-from-pub]
allow = ["expect", "poisoned"]                # "expect" also covers unwrap-on-lookup

# Extend or override built-in Crate Models (see models/)
[workspace.metadata.korsai.models]
files = ["korsai-models/my-ffi.toml"]

[workspace.metadata.korsai.models.blocking]
calls = ["my_ffi::blocking_read"]

[workspace.metadata.korsai.models.silent_error]
normal_err_types = ["my_crate::AlreadyInitialized"]
strict_errors = ["redis::RedisError"]
```

Disable a built-in model pack with `disable_models = ["hmac"]` under `[workspace.metadata.korsai]`.

</details>

Suppressions always require a reason; bare comments are ignored and unused suppressions are reported as notes:

```rust
// korsai-ignore[silent-error]: best-effort socket close on shutdown
let _ = stream.shutdown();

// korsai-ignore-file[long-file]: cohesive protocol state machine
```

Three rules also take the comment on a declaration, instead of on the code that uses it: `field-leak` on the field, `module-cycle` on the `mod` item of a module in the cycle, and `panic-reachable-from-pub` / `unwrap-on-lookup` on an `impl Index`.

Adopt gradually on existing codebases with `--write-baseline korsai-baseline.json` / `--baseline korsai-baseline.json` (keyed by symbol, not line number).

## Credits

korsai started as a port of [deslop-please](https://github.com/deterministic-machines/deslop-please) by [Xiangpeng Hao](https://github.com/XiangpengHao) and the other contributors there. `module-cycle`, `tangle`, `field-leak`, `wide-directory`, `long-file` and `time-in-test` come from that project. Thank you! The license of the ported code is in [`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES).

---

Part of the [Pfau Labs `#deslop` linters](https://github.com/orgs/PfauLabs/repositories?q=topic:deslop) alongside [`tsuka`](https://github.com/PfauLabs/tsuka) (TypeScript), [`kotachi`](https://github.com/PfauLabs/kotachi) (Kotlin), and [`jakiri`](https://github.com/PfauLabs/jakiri) (Java). Architecture &amp; contributor invariants live in [`AGENTS.md`](AGENTS.md). Licensed under [MIT](LICENSE).
