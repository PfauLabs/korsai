<p align="center">
  <img src="assets/banner.jpg" alt="korsai" width="900" />
</p>

<p align="center">
  <a href="https://github.com/PfauLabs/korsai/releases/latest"><img src="https://img.shields.io/github/v/release/PfauLabs/korsai?style=flat-square&color=ea580c" alt="Latest release"></a>
  <a href="https://github.com/PfauLabs/korsai/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/PfauLabs/korsai/ci.yml?style=flat-square&label=CI" alt="CI"></a>
  <a href="#install"><img src="https://img.shields.io/badge/Rust-stable%20compatible-334155?style=flat-square" alt="Rust: stable compatible"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-334155?style=flat-square" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#what-it-catches-that-clippy-misses">Examples</a> ·
  <a href="#install">Install</a> ·
  <a href="#running-in-ci">CI</a> ·
  <a href="#on-real-rust-repositories">Repos</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#configuration-and-suppressions">Config</a> ·
  <a href="#limitations-and-when-to-skip-it">Limitations</a>
</p>

korsai is a whole-workspace Rust linter [tested across 16 real repositories](#on-real-rust-repositories). It hooks into `rustc` for every crate and test target, merges the resolved call and type graph, and catches bugs single-crate `rustc` and Clippy checks miss.

We built it for code written by coding agents, and ended up running it on our own hand-written Rust too because the same problems show up in both.

## What it catches that Clippy misses

### Blocking calls hidden behind another crate

`crates/storage/src/lib.rs` has a plain synchronous helper:

```rust
pub fn load_cached(path: &Path) -> io::Result<String> {
    std::fs::read_to_string(path)
}
```

`crates/api/src/main.rs` calls it from an async function:

```rust
async fn get_report(path: &Path) -> std::io::Result<String> {
    storage::load_cached(path)
}
```

Neither crate looks broken by itself. Across the merged call graph, korsai follows up to four synchronous call hops out of async code into blocking stdlib APIs or modeled crates like `rusqlite` and `ureq`.

```text
error[blocking-in-async]: async `api::get_report` transitively calls blocking operations: `std::fs::read_to_string`
  --> crates/api/src/main.rs:4:10
   |
 4 | async fn get_report(path: &Path) -> std::io::Result<String> {
   |          ^^^^^^^^^^
   = evidence: call chain: api::get_report -> storage::load_cached
   = evidence: crates/storage/src/lib.rs:5:5: `std::fs::read_to_string`
   = fix: call `storage::load_cached` through `tokio::task::spawn_blocking` from `api::get_report`; or make `storage::load_cached` async and, in it, use the async versions (`std::fs::read_to_string` → `tokio::fs::read_to_string`) or move the blocking calls into `tokio::task::spawn_blocking`
   = legit if: the calls cannot block for long, such as reading a small local file, or this code runs on a thread set aside for blocking work; then add `// korsai-ignore[blocking-in-async]: <reason>`
```

Work sent to `spawn_blocking` or a dedicated OS thread is skipped.

### Dead production code kept alive by tests

In an unpublished library crate, a `pub fn` with a passing unit test never triggers `dead_code` even when nothing in production reaches it:

```rust
pub fn format_cache_header(key: &str) -> String {
    format!("v1:{key}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats_header() {
        assert_eq!(super::format_cache_header("abc"), "v1:abc");
    }
}
```

Diffing the normal build against the `--test` build finds items that only tests call.

```text
error[unwired-code]: `storage::format_cache_header` is only referenced from tests (1 test reference)
  --> crates/storage/src/lib.rs:25:8
   |
25 | pub fn format_cache_header(key: &str) -> String {
   |        ^^^^^^^^^^^^^^^^^^^
   = evidence: 1 test reference and no production reference
   = fix: delete `storage::format_cache_header` and the tests that only exercise it, or call it from production code
   = legit if: `storage::format_cache_header` is used where korsai cannot see, such as by symbol name, through FFI, or by a build configuration not checked here; then add `#[allow(dead_code, reason = "<reason>")]`
```

Bare `#[allow(dead_code)]` without a `reason` is caught the same way. Public APIs of publishable libraries, and workspace libraries depended on by sibling Cargo projects in the same repo, are left alone.

### More examples

<details>
<summary><img src="https://img.shields.io/static/v1?label=error&message=duplicate-body&color=ea580c&style=flat-square" alt="error: duplicate-body"> &nbsp;<b>Copy-pasted functions across crates</b></summary>

<br>

`crates/storage` already has `sanitize_key`, and `crates/api` ends up with the same helper under different variable names:

```rust
// crates/storage/src/lib.rs
pub fn sanitize_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    out
}

// crates/api/src/main.rs
fn normalize_slug(input: &str) -> String {
    let clean = input.trim();
    let mut buf = String::with_capacity(clean.len());
    for c in clean.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            buf.push(c.to_ascii_lowercase());
        } else {
            buf.push('_');
        }
    }
    buf
}
```

Normalized bodies still match after renames and import changes. When one crate already depends on the other, the fix points right at it:

```text
error[duplicate-body]: `api::normalize_slug`, `storage::sanitize_key` have the same signature and body
  --> crates/api/src/main.rs:8:4
   |
 8 | fn normalize_slug(input: &str) -> String {
   |    ^^^^^^^^^^^^^^
   = evidence: here: `api::normalize_slug`
   = evidence: crates/storage/src/lib.rs:8:8: `storage::sanitize_key`
   = fix: delete `api::normalize_slug` and call `storage::sanitize_key` from the dependency instead
   = legit if: the copies must be able to change apart, for example because each follows its own external format; then add `// korsai-ignore[duplicate-body]: <reason>`
```

</details>

<details>
<summary><img src="https://img.shields.io/static/v1?label=error&message=error-source-erasure&color=ea580c&style=flat-square" alt="error: error-source-erasure"> &nbsp;<b>Erased error sources</b></summary>

<br>

```rust
pub fn parse_port(text: &str) -> io::Result<u16> {
    text.parse::<u16>().map_err(|e| io::Error::other(e.to_string()))
}
```

Stringifying an error drops `Error::source()` even when `io::Error` or `anyhow` could keep it.

```text
error[error-source-erasure]: `storage::parse_port` turns the `std::num::ParseIntError` from `str::parse` into text with `to_string()`, dropping its `source()` chain
  --> crates/storage/src/lib.rs:22:5
   |
22 |     text.parse::<u16>().map_err(|e| io::Error::other(e.to_string()))
   |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   = evidence: `map_err` only uses the error through `to_string()` to build the `std::io::Error`
   = evidence: `std::io::Error` can wrap the error as its source (`std::io::Error::other(e)`)
   = fix: in `map_err`, keep the `std::num::ParseIntError` from `str::parse` as the source of the `std::io::Error`: `std::io::Error` can wrap the error as its source (`std::io::Error::other(e)`)
   = legit if: the error crosses a boundary where its cause must not leak, such as a message sent to a client; then add `// korsai-ignore[error-source-erasure]: <reason>`
```

</details>

<details>
<summary><img src="https://img.shields.io/static/v1?label=warning&message=panic-reachable-from-pub&color=ca8a04&style=flat-square" alt="warning: panic-reachable-from-pub"> &nbsp;<b>Panics reachable from public functions</b></summary>

<br>

```rust
pub fn decode_header(buf: &[u8]) -> (u8, &[u8]) {
    let magic = if buf.is_empty() { 0 } else { buf[0] }; // proven safe, stays silent
    (magic, read_payload(buf))
}

fn read_payload(buf: &[u8]) -> &[u8] {
    &buf[4..] // panics when buf.len() < 4
}
```

Turning on `clippy::unwrap_used` or `clippy::indexing_slicing` across a workspace gets noisy fast. Here `buf[0]` stays silent because `is_empty()` guards it, and common patterns like `0..v.len()`, `binary_search`, or a constant `Regex::new("^a+$").unwrap()` are skipped as well. The unproven `&buf[4..]` gets traced back to the exported `pub` function (any `lib.rs` crate in the workspace, internal or published):

```text
warning[panic-reachable-from-pub]: `storage::read_payload` has a panic the compiler does not rule out (`indexing`), and the public `storage::decode_header` reaches it
  --> crates/storage/src/lib.rs:35:6
   |
35 |     &buf[4..]
   |      ^^^^^^^^
   = evidence: call path: storage::decode_header -> storage::read_payload
   = evidence: `indexing` panics when the index is out of bounds or the key is missing
   = fix: in `storage::read_payload`, make the index unnecessary: iterate or `zip` instead of counting, carry the item instead of its position, take a slice apart with `first`, `split_first`, `split_at_checked`, `chunk_by` or a slice pattern, take items out by what they are with `extract_if`, merge parallel lists into one list of structs, or index with a type that only valid positions construct (a `get` that skips an index that cannot miss hides a bug instead of fixing it); where real input can fail it, return the failure as an `Option` or a `Result` and pass it up to `storage::decode_header` (`get`, `checked_*`, `?`)
   = legit if: no input of `storage::decode_header` can make it panic and no type of this code can carry why: a contract of another crate, or a constant that a function korsai does not know to depend only on its arguments parses at run time (list that function under `pure` in `[models.panics]`); a check elsewhere in the code is a reason to restructure, not to suppress; then add `// korsai-ignore[panic-reachable-from-pub]: <reason>`
```

</details>

### 30+ rules

Rules are split into two profiles:

- `--profile slop` (errors by default): the two above, plus unnecessary heap `.clone()`s and owned parameters checked against `rustc`'s borrow checker (`needless-clone`, `needless-owned-param`), `Rc`/`Arc` pointers nothing in the workspace ever clones (`unshared-pointer`), locks or `tracing` spans held across `.await`, silently dropped `Result`s, spawned fallible tasks whose `JoinHandle` gets dropped, erased error sources, cross-crate duplicates, and tests sleeping on the real clock.
- `--profile architecture` (warnings by default): `panic-reachable-from-pub`, `unwrap-on-lookup`, `module-cycle`, `field-leak`, and other API or layout checks. Idiomatic crates trip some of these on purpose, which is why they default to warnings.

See [`docs/rules.md`](docs/rules.md) for the full rule list and individual rule pages.

## Install

Standalone bundles ship their own relocatable `rustc` sysroot for macOS, Linux, and Windows. Your project stays on stable Rust with no `rustup` changes. Build artifacts go into `target/korsai` instead of `target/`. That leaves `rust-analyzer` alone, and `RUSTC_WRAPPER` keeps working for `sccache`.

```bash
# macOS / Linux (Homebrew)
brew install PfauLabs/tap/korsai

# macOS / Linux (shell)
curl -LsSf https://github.com/PfauLabs/korsai/releases/latest/download/install.sh | sh

# Nix (binary cache for Linux via Cachix)
nix run github:PfauLabs/korsai -- check .
```

```powershell
# Windows (PowerShell)
irm https://github.com/PfauLabs/korsai/releases/latest/download/install.ps1 | iex
```

Run from a Cargo workspace root:

```bash
korsai check --profile slop   # error rules only
korsai check                  # slop errors + architecture warnings
korsai fix --dry-run          # preview mechanical fixes
```

`korsai fix` automates mechanical cleanup for unused items, `pub` items only used inside their own crate, shim re-exports, and redundant getters. While testing edits, `korsai-driver` feeds modified files to `rustc` in memory without modifying the working tree (`--dry-run` never writes at all). Any edit that breaks compilation is dropped, and `korsai fix` writes once after the workspace builds cleanly. It refuses a dirty git tree unless you pass `--allow-dirty`.

<details>
<summary><b>Cargo binstall, Bazel, Buck2, Cargo from source &amp; CLI flags</b></summary>

- Cargo binstall (binaries only, requires `rustup`): `cargo binstall korsai && korsai setup` (`korsai setup` installs the minimal pinned nightly without changing your default toolchain)
- Bazel (`rules_rust`, Bzlmod): [`docs/bazel.md`](docs/bazel.md) and [`examples/bazel/`](examples/bazel/)
- Buck2: [`docs/buck2.md`](docs/buck2.md) and [`examples/buck2/`](examples/buck2/)
- Cargo from source: needs the pinned nightly in [`rust-toolchain.toml`](rust-toolchain.toml) (`rustc-dev`, `llvm-tools-preview`). Source build commands, manual Windows ZIPs, `KORSAI_VERSION`, and CLI flags are in [`docs/configuration.md`](docs/configuration.md#other-install-methods).

</details>

## Running in CI

The GitHub Action pulls the pinned release, runs `korsai check`, and posts findings as PR annotations. Caching `target/korsai` avoids rebuilding dependencies on every push:

```yaml
- uses: actions/checkout@v7
- uses: actions/cache@v4
  with:
    path: target/korsai
    key: korsai-${{ runner.os }}-${{ hashFiles('**/Cargo.lock') }}
    restore-keys: korsai-${{ runner.os }}-
- uses: PfauLabs/korsai@vX.Y.Z
  with:
    profile: slop
    # path: backend                      # workspace directory, `.` by default
    # only: silent-error,duplicate-body
    # ignore: time-in-test
    # baseline: korsai-baseline.json     # fail only on new findings
    # since: HEAD^                       # report only what the pull request adds; needs fetch-depth: 2
    # sarif: korsai.sarif                # upload with github/codeql-action/upload-sarif
    # fail-on-findings: false            # annotate PR without failing the step
```

Put shared rule settings in `Cargo.toml` or `korsai.toml` to keep local runs and CI in sync.

On an existing codebase, `--since` reports only what a branch adds. korsai checks the whole workspace twice, now and as it was when the branch left `origin/main`, so it also sees that a change in one file leaves code in another one unused:

```bash
korsai check . --since origin/main
```

In a pull request, use `since: HEAD^` with `fetch-depth: 2` in `actions/checkout`. Without git history, record current findings once to fail CI only on new ones. Baseline entries key on resolved symbols instead of line numbers, which prevents diff churn when lines shift above a finding:

```bash
korsai check . --write-baseline korsai-baseline.json
korsai check . --baseline korsai-baseline.json
```

## On real Rust repositories

Cold build vs cached re-run times measured locally with `korsai 0.17.0 --profile slop` on an 18-core Apple M5 Pro. Expect slower cold runs on a 4-core CI runner; [`docs/build-cache.md`](docs/build-cache.md) breaks down where the cold time goes.

| Repository | Size | Cold run | Cached re-run |
|---|---:|---:|---:|
| `BurntSushi/ripgrep` | 43K LOC | 3.5s | 0.15s |
| `helix-editor/helix` | 74K LOC | 12.0s | 1.3s |
| `astral-sh/uv` | 491K LOC, 91 crates | 43.4s | 1.3s |

We also track a 16-repo regression corpus in [`docs/benchmarks.md`](docs/benchmarks.md) across libraries, apps, and agent-written repos (5.66M LOC). The chart below comes from `korsai 0.13.0`. None of those counts have been manually labeled true or false positive yet, so the chart shows raw finding density only:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/leaderboard-dark.png">
    <img src="assets/leaderboard-light.png" width="840" alt="Raw slop findings per 1,000 lines of Rust across 16 repositories (korsai 0.13.0)">
  </picture>
</p>

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/arch-dark.png">
    <img src="assets/arch-light.png" width="880" alt="Two-phase korsai architecture: korsai-driver per-crate extraction into *.korsai.json and whole-workspace analysis">
  </picture>
</p>

Phase 1 runs `korsai-driver` as `RUSTC_WORKSPACE_WRAPPER` during `cargo check --workspace --all-targets --keep-going`. Proc-macros and `build.rs` scripts execute normally, and the driver writes a `*.korsai.json` facts file next to each unit's `.rmeta` for both normal and `--test` targets.

Phase 2 merges those files into one workspace graph, diffs production calls against `--test`, loads matching crate models from [`models/`](models/), and runs the selected rules. Generated code in `OUT_DIR` or under `@generated` headers is skipped. If a crate fails to compile, korsai still reports local rules for the crates that built and exits with code `2`.

## Configuration and suppressions

No config file is needed. To customize rules, add `[workspace.metadata.korsai]` in your root `Cargo.toml` or put a `korsai.toml` at the workspace root:

```toml
[workspace.metadata.korsai]
profile = "slop"
ignore = ["time-in-test"]
exclude_paths = ["examples/**"]
exclude_packages = ["legacy-crate"]   # still compiled for the call graph
generated = ["src/proto/**"]
```

Inline suppressions require a reason after the colon. Bare comments are ignored, and stale suppressions that no longer match a finding are reported:

```rust
// korsai-ignore[silent-error]: best-effort socket close on shutdown
let _ = stream.shutdown();

// korsai-ignore-file[long-file]: single protocol state machine
```

<details>
<summary><b>Per-crate overrides &amp; custom crate models</b></summary>

Workspace members can override settings for themselves in their own `Cargo.toml`:

```toml
# crates/my-stdlib/Cargo.toml
[package.metadata.korsai]
ignore = ["bool-literal-argument"]
# exclude = true
# exclude_paths = ["src/vendor/**"]
```

Project-local crate models go under rule-specific subtables of `[workspace.metadata.korsai.models]`:

```toml
[workspace.metadata.korsai.models.blocking]
calls = ["my_ffi::blocking_read"]

[workspace.metadata.korsai.models.silent_error]
normal_err_types = ["my_crate::AlreadyInitialized"]
strict_errors = ["redis::RedisError"]
```

</details>

See [`docs/configuration.md`](docs/configuration.md) for rule options, crate model tables, declaration-level suppressions, and CLI flags.

## Using with coding agents

If you use coding agents on your repo, `--format json` outputs structured findings with `evidence`, `fix`, `legit_if`, and a symbol-keyed `fingerprint`. Our [`deslop-linters` plugin](https://github.com/PfauLabs/linters-agent-plugins) instructs agents to run `korsai fix` first and fix structural issues instead of muting warnings:

```bash
# Claude Code
claude plugin install deslop-linters --marketplace PfauLabs/linters-agent-plugins

# Codex
codex plugin marketplace add PfauLabs/linters-agent-plugins && codex plugin add deslop-linters@deslop-linters

# Antigravity
agy plugin install https://github.com/PfauLabs/linters-agent-plugins
```

Without the plugin, add one line to `AGENTS.md` or `CLAUDE.md`:

> After Rust changes, run `korsai check --format json` and fix what it reports (or add `// korsai-ignore[<rule>]: <reason>` only when `legit if` holds).

## Limitations and when to skip it

If you maintain a small single-crate published library with no async code, korsai won't add much over Clippy. Dead-code and workspace visibility rules intentionally skip publishable public APIs.

korsai runs alongside Clippy and Miri: it doesn't check formatting, style, micro-optimizations, or `unsafe` soundness.

Its call graph is static and checks one `--target` and one `--features` set per run, just like `cargo check`. Calls through `dyn Trait`, function pointers, or stored closures aren't followed. Items used only under another OS or feature flag will look unused unless you run with matching flags or suppress them.

The bundled `rustc` tracks a recent nightly pinned in [`rust-toolchain.toml`](rust-toolchain.toml) to build current stable workspaces out of the box. If your project adopts a newer Rust release or `std` API than the bundled nightly, you'll need to upgrade korsai first.

## Credits and license

korsai started as a port of [deslop-please](https://github.com/deterministic-machines/deslop-please) by [Xiangpeng Hao](https://github.com/XiangpengHao) and its contributors. `module-cycle`, `tangle`, `field-leak`, `wide-directory`, `long-file`, and `time-in-test` come from that project; its license is in [`THIRD_PARTY_LICENSES`](THIRD_PARTY_LICENSES).

Part of the [Pfau Labs linters](https://github.com/orgs/PfauLabs/repositories?q=topic:deslop) alongside [`tsuka`](https://github.com/PfauLabs/tsuka) (TypeScript), [`kotachi`](https://github.com/PfauLabs/kotachi) (Kotlin), and [`jakiri`](https://github.com/PfauLabs/jakiri) (Java). Notes for contributors are in [`AGENTS.md`](AGENTS.md). Licensed under [MIT](LICENSE).
