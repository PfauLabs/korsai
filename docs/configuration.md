# Configuration and CLI reference

korsai needs no configuration file to run. When you do want to override defaults, put settings in one of three places at the workspace root:

- `[workspace.metadata.korsai]` in the root `Cargo.toml`
- `[package.metadata.korsai]` in a single-package `Cargo.toml`
- `korsai.toml` at the workspace root (handy for Bazel or Buck2 projects without a root `Cargo.toml`)

Keep only one root location; having settings in more than one is an error. Command-line flags override file settings.

## Workspace settings

```toml
[workspace.metadata.korsai]
profile = "slop"                         # "slop", "architecture", "all" (default), or a list
# only = ["blocking-in-async"]           # mutually exclusive with `profile`
ignore = ["bool-literal-argument", "field-leak"]
exclude_paths = ["examples/**"]
exclude_packages = ["legacy-crate"]      # still compiled so cross-crate calls stay accurate
generated = ["src/proto/**"]
include_xtask = false                    # xtask packages are skipped by default
disable_models = ["hmac"]                # turn off specific built-in crate models
```

Excluded packages and generated files are still compiled and kept in the call graph, so cross-crate references into or out of them stay accurate; korsai only hides findings located in them.

## Per-crate settings in workspace members

Any member crate can disable rules or exclude paths for itself in its own `Cargo.toml`:

```toml
# crates/my-stdlib/Cargo.toml
[package.metadata.korsai]
ignore = ["bool-literal-argument"]
exclude_paths = ["src/vendor/**"]        # relative to this crate's directory
generated = ["src/gen/**"]
# exclude = true                         # hide all findings in this crate

[package.metadata.korsai.rules.long-file]
exclude_paths = ["src/builtins.rs"]
# enabled = false                        # members can disable rules, not re-enable them
```

## Per-rule options and scoping

`long-file`, `wide-directory` and `wide-file` are off by default, because how large a file or a directory may be is up to the project. No profile runs them, `all` included, until the workspace settings say `enabled = true` or set one of the rule's own options. `--only` and `only` run them too.

Any rule accepts `enabled`, `exclude_packages`, and `exclude_paths` under `[workspace.metadata.korsai.rules.<rule>]`. Six rules take extra options:

```toml
[workspace.metadata.korsai.rules.bool-literal-argument]
exclude_packages = ["my-stdlib"]
exclude_paths = ["crates/my-stdlib/src/builtins/**"]

[workspace.metadata.korsai.rules.single-impl-trait]
count_test_impls = false                 # count test doubles as a second impl (default: true)
self_scope = "workspace"                 # "trait-crate" (default) or "workspace"

[workspace.metadata.korsai.rules.panic-reachable-from-pub]
# Allowed panic kinds: "expect", "poisoned", "assert", "unreachable", "panic", "indexing".
# "expect" covers non-empty .expect("...") / .expect_err("...") here and in unwrap-on-lookup.
allow = ["expect", "poisoned"]
ignore_error_types = ["std::sync::PoisonError"]

[workspace.metadata.korsai.rules.shim-reexport]
facades = ["my-facade"]                  # packages allowed to aggregate workspace re-exports

[workspace.metadata.korsai.rules.long-file]
max_lines = 250                          # default: 2000
skip_blank_lines = true                  # default: false
skip_comments = true                     # default: false; doc comments never count

[workspace.metadata.korsai.rules.wide-directory]
max_entries = 30                         # default: 15

[workspace.metadata.korsai.rules.wide-file]
max_items = 5                            # default: 15
```

## Crate models

korsai ships built-in TOML packs under [`models/`](../models/) for common crates (`tokio`, `sqlx`, `axum`, `rusqlite`, `reqwest`, `hyper`, `tonic`, `tracing`, `parking_lot`, `madsim`, `rayon`, `walkdir`, `gpui`, `salsa`, and others). They activate automatically when matching crate versions appear in `cargo metadata`.

To disable a built-in pack, add its name to `disable_models = ["hmac"]`.

To load extra model TOML files (relative to the workspace root):

```toml
[workspace.metadata.korsai]
models = ["korsai-models/internal.toml"]
```

To add project-local rules inline (optionally alongside `files = [...]`), nest them under rule-specific subtables of `[workspace.metadata.korsai.models]`:

```toml
[workspace.metadata.korsai.models]
files = ["korsai-models/internal.toml"]

[workspace.metadata.korsai.models.blocking]
calls = ["my_ffi::blocking_read"]
offload = ["my_pool::spawn_blocking"]

[workspace.metadata.korsai.models.held_across_await]
types = ["my_crate::ThreadGuard"]

[workspace.metadata.korsai.models.silent_error]
normal_err = ["my_crate::close"]
normal_err_types = ["my_crate::AlreadyInitialized"]
optional_api = ["my_crate::try_from_env"]
strict_errors = ["redis::RedisError"]
log_crates = ["my_log"]
channel_crates = ["my_channel"]
timeout_waits = ["my_sync::Signal::wait"]
error_containers = ["my_err::Report"]

[workspace.metadata.korsai.models.panics]
infallible = ["my_crate::always_ok"]
len_methods = ["my_buf::Buf::len"]
slice_types = ["my_buf::Buf"]
context_methods = ["my_err::Context::context"]
pure = ["my_crate::parse_layout"]

[workspace.metadata.korsai.models.time_in_test]
clocks = ["my_clock::Instant"]
real_io = ["my_io::*"]
sleep = ["my_rt::sleep"]
now = ["my_clock::now"]
fake = ["my_clock::pause"]
timeouts = ["my_rt::timeout"]
test_macros = ["my_test::test"]
paused_test_macros = ["my_sim::test"]

[workspace.metadata.korsai.models.tasks]
spawner_crates = ["my_rt"]
detach_methods = ["my_rt::Task::detach"]

[workspace.metadata.korsai.models.config]
cli_traits = ["my_cli::Parser"]
extractors = ["my_web::Json"]
config_crates = ["my_cfg"]

[workspace.metadata.korsai.models.passthrough]
locks = ["my_sync::Mutex::lock"]

[workspace.metadata.korsai.models.single_impl]
dyn_supertraits = ["my_framework::Database"]
```

Look at existing files in [`models/`](../models/) for examples of standalone pack files (`[crate]` or `[[crates]]` headers with version requirements).

## Suppressions

Inline suppressions require a reason after the colon. Bare `// korsai-ignore[rule]` comments are ignored, and suppressions that no longer match any finding are reported so dead comments do not pile up.

```rust
// korsai-ignore[silent-error]: best-effort socket close on shutdown
let _ = stream.shutdown();

// korsai-ignore-file[long-file]: single protocol state machine
```

Multiple rules can share one comment: `// korsai-ignore[rule-a, rule-b]: <reason>`.

A few rules also accept the suppression on a declaration instead of at a call or use site:

- `field-leak` on the field declaration
- `module-cycle` on the `mod` item of any module in the cycle
- `panic-reachable-from-pub` and `unwrap-on-lookup` on an `impl Index<I> for T` block (covers both `index` and `IndexMut::index_mut`)
- `unwired-code` and `inert-config-field` also honor `#[allow(dead_code, reason = "...")]`

## Only new findings

`--since` leaves out the findings that the workspace had before a branch or a change:

```bash
korsai check . --since origin/main   # what this branch adds
korsai check . --since HEAD          # what the uncommitted changes add
```

korsai checks the whole workspace a second time as it was, in a temporary directory, and hides the findings of that run. A comparison of changed lines would miss code that a change somewhere else leaves unused. If there are no findings now, the second run is skipped.

- The older state is the commit where `HEAD` left the history of the revision, so later commits on `origin/main` do not matter.
- Both runs use the settings and model files of today. Turning a rule on brings no old findings.
- A finding is known by the rule and the names of the code, as in a baseline. Renaming the code makes it new. So does a second binary with a `main` of its own in a package: korsai then puts the name of the binary into the names of its items.
- The older state has to compile too, with the features and the `--target` of the command line.
- Dependencies that the first run compiled are used again. The packages of the workspace, and dependencies in other versions, are compiled each time. The copy and its build output need space in the temporary directory; `TMPDIR` (`TMP` on Windows) moves it.
- Files that git ignores, such as generated code, `Cargo.lock` or an embedded web page, are copied as they are today. Build output, `node_modules` and hidden directories other than `.cargo` are left out, and so are single files above 64 MiB. Files in Git LFS are pointers in the older state. Without a `Cargo.lock` in the older state, the versions of today are used.
- A path dependency outside of the repository only works with an absolute path.

In GitHub Actions, `actions/checkout` fetches a single commit. For a pull request, two are enough:

```yaml
- uses: actions/checkout@v7
  with:
    fetch-depth: 2
- uses: PfauLabs/korsai@vX.Y.Z
  with:
    since: HEAD^
```

`--since` needs Cargo, so it does not work with `--facts-manifest` (Bazel and Buck2). Use a baseline there.

## Baselines

A baseline does the same with a file in place of the git history. Record current findings once and fail CI only on new ones:

```bash
korsai check . --write-baseline korsai-baseline.json
korsai check . --baseline korsai-baseline.json
```

Baseline entries are keyed by resolved symbol and diagnostic key rather than line number, so unrelated edits above a finding do not invalidate the baseline.

## CLI reference

```text
korsai [check] [<workspace>] [options]
korsai fix [<workspace>] [options] [--dry-run] [--allow-dirty]
korsai setup [--target <triple>]
```

You can also invoke it as `cargo korsai`.

Common flags:

```bash
korsai check path/to/workspace --profile slop
korsai check . --only blocking-in-async,unwired-code
korsai check . --ignore bool-literal-argument,field-leak
korsai check . --exclude legacy-crate --all-features
korsai check . --no-default-features -F feature_a,feature_b
korsai check . --target x86_64-unknown-linux-gnu
korsai check . --since origin/main
korsai check . --format json
korsai check . --format sarif > korsai.sarif
korsai check . --color always   # auto (default), always, never
korsai check . --reuse strict   # auto (default: strict when CI is set), fast, strict
korsai check . --facts-manifest out/korsai-manifest.json
```

Exit codes:

- `0`: clean (no findings)
- `1`: findings reported
- `2`: compiler, configuration, or CLI error (on a partial workspace build, korsai still prints findings from rules that do not need the whole workspace for the crates that compiled, then exits `2`)

## Other install methods

Pin a release version with the shell or PowerShell installers by setting `KORSAI_VERSION=<version>`.

**Nix (binary cache for Linux via Cachix):**

```bash
nix run github:PfauLabs/korsai -- check .
```

**Cargo binstall (executables only, requires `rustup`):** downloads the small executable-only archive instead of the standalone bundle, then fetches the minimal pinned nightly via `rustup` without changing your default toolchain:

```bash
cargo binstall korsai
korsai setup
```

**Manual Windows ZIP:** download `korsai-<version>-x86_64-pc-windows-msvc.zip` from [GitHub Releases](https://github.com/PfauLabs/korsai/releases), unpack it, and put `bin/` on `PATH`.

**Build from source with Cargo (requires `rustup`):** `korsai-driver` links against `rustc_private`, so source builds need the exact nightly pinned in [`rust-toolchain.toml`](../rust-toolchain.toml) (`nightly-2026-12-25`) with `rustc-dev` and `llvm-tools-preview`. Because `cargo install --git` ignores `rust-toolchain.toml`, pass the toolchain explicitly:

```bash
rustup toolchain install nightly-2026-12-25 --component rustc-dev llvm-tools-preview
cargo +nightly-2026-12-25 install --git https://github.com/PfauLabs/korsai --locked korsai
```

When running from a `cargo binstall` or source install (not a standalone bundle), `korsai setup` installs the minimal profile of the pinned nightly via `rustup` (without `rustc-dev` or `llvm-tools`, leaving your default toolchain unchanged), and `korsai setup --target <triple>` adds a cross-compilation target's standard library.
