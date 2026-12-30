# Bazel (`rules_rust`) & Non-Cargo Integration

`korsai` ships a Bzlmod module (`MODULE.bazel`, `bazel/`) that plugs into `rules_rust` without `cargo metadata` or `cargo check`:

- **Phase 1 (`korsai_aspect` -> `korsai-driver`)**: extracts one `*.korsai.json` per workspace crate in parallel (cached in Bazel / RBE, skipping third-party crates from `crate_universe`).
- **Phase 2 (`korsai_test` / `korsai_check` -> `korsai check --facts-manifest`)**: reads the pre-extracted `*.korsai.json` files and runs whole-workspace lints, `korsai.toml`, inline `korsai-ignore` suppressions, baselines, and text/JSON/SARIF output with zero Cargo or Rust toolchain dependency.

See [`examples/bazel/`](../examples/bazel/) for a complete working multi-crate Bazel workspace (library, unit test harness, proc-macro, binary, integration test, and `korsai.toml`).

## Quick Start (Bzlmod + `rules_rust`)

### 1. `MODULE.bazel`

Keep your normal stable `rules_rust` toolchain registered as usual, and add `korsai`:

```starlark
bazel_dep(name = "rules_rust", version = "0.76.1")
bazel_dep(name = "korsai", version = "0.25.0")
archive_override(
    module_name = "korsai",
    strip_prefix = "korsai-0.25.0",
    urls = ["https://github.com/PfauLabs/korsai/archive/refs/tags/v0.25.0.tar.gz"],
)

korsai = use_extension("@korsai//bazel:extensions.bzl", "korsai")
korsai.download(
    version = "0.25.0",
    # Optional: pin SHA-256 digests from GitHub Releases SHA256SUMS.txt
    # sha256s = {
    #     "x86_64-unknown-linux-gnu": "...",
    #     "aarch64-apple-darwin": "...",
    # },
)
use_repo(korsai, "korsai_toolchains")
register_toolchains("@korsai_toolchains//:all")
```

For air-gapped environments or local bundles built with `scripts/package-bundle.sh`, use `korsai.local_bundle(path = "/path/to/bundle")` (or `env_var = "KORSAI_LOCAL_BUNDLE"`), or pass `url_template` to `korsai.download(...)`.

### 2. `.bazelrc`

`korsai-driver` links against `korsai`'s pinned nightly `rustc_driver`, and `.rmeta` files are ABI-coupled to the exact `rustc` version. Add one config line so `--config=korsai` selects the `rustc` + `std` shipped inside the `korsai` bundle while normal builds stay on your stable Rust toolchain:

```text
common:korsai --extra_toolchains=@korsai_toolchains//rust:all
```

### 3. `BUILD.bazel`

Define a `korsai_test` (or `korsai_check` build target) listing the workspace targets you want analyzed together. Include unit-test targets (`rust_test(crate = ":...")`) so `korsai` can separate production reachability from `#[cfg(test)]`:

```starlark
load("@korsai//bazel:defs.bzl", "korsai_check", "korsai_test")

korsai_test(
    name = "korsai_lint",
    config = "//:korsai.toml",  # optional
    profile = "slop",           # optional: "slop", "architecture", or "all"
    tags = ["manual"],          # keeps normal `bazel test //...` on stable Rust
    deps = [
        "//crates/core_lib",
        "//crates/core_lib:core_lib_test",
        "//crates/app",
    ],
)
```

### 4. Run

```bash
# Whole-workspace check (extracts facts per crate in parallel, caches in RBE)
bazel test --config=korsai //:korsai_lint

# Or extract facts directly with the aspect
bazel build --config=korsai \
    --aspects=@korsai//bazel:defs.bzl%korsai_aspect \
    --output_groups=+korsai_facts \
    //crates/app:app
```

Normal builds and tests (`bazel test //...`) continue using your stable Rust toolchain untouched. If someone runs `bazel test //:korsai_lint` without `--config=korsai`, `korsai_aspect` fails at analysis time with a message pointing to `--config=korsai`.

## Rule Reference (`@korsai//bazel:defs.bzl`)

- `korsai_aspect`: attaches to `rust_library`, `rust_binary`, `rust_proc_macro`, `rust_cdylib_library`, `rust_dylib_library`, `rust_static_library`, and `rust_test` targets in the main repo (skipping external repos and targets tagged `no_korsai`, `no_lint`, or `nolint`). Outputs `KorsaiInfo` and the `korsai_facts` output group.
- `korsai_test`: Bazel test rule that collects all `*.korsai.json` files and workspace sources from `deps`, writes a facts manifest, and runs `korsai check`.
- `korsai_check`: Bazel build rule (defaults `testonly = True`) that runs `korsai check` as a build action and writes a `.korsai.ok` marker when clean.

Common attributes on `korsai_test` and `korsai_check`:

| Attribute | Purpose |
|---|---|
| `deps` | Workspace Rust targets (libs, bins, tests, proc-macros) analyzed as one program. |
| `config` | Optional root `korsai.toml` label (`//:korsai.toml`). |
| `baseline` | Optional baseline JSON label passed to `--baseline`. |
| `profile` | `"slop"`, `"architecture"`, or `"all"`. |
| `only` / `ignore` | Rule ID lists forwarded to `--only` / `--ignore`. |
| `format` | `"text"` (default), `"json"`, or `"sarif"`. |
| `extra_args` | Extra CLI flags forwarded to `korsai check`. |
| `publishable_packages`, `registry_packages`, `dev_only_packages`, `build_only_packages`, `uncompiled_bin_packages`, `dev_only_features` | Optional workspace metadata forwarded into `korsai-manifest.json`. |

## Low-Level Contracts (Custom Build Systems)

If you integrate `korsai` into another non-Cargo build system (custom Bazel rules, Make, Ninja; Buck2 has [its own rules](buck2.md)), use the Phase 1 and Phase 2 contracts directly.

### Phase 1: `korsai-driver`

Invoke `korsai-driver` directly with standard `rustc` arguments (including `@argfile` response files) from the workspace root or execroot:

```bash
KORSAI_PLAN=bazel-out/.../app.plan.json \
KORSAI_FACTS_OUT=bazel-out/.../app.korsai.json \
korsai-driver \
  --crate-name app \
  --crate-type bin \
  --edition 2024 \
  --emit=metadata \
  -o bazel-out/.../app.rmeta \
  --extern core_lib=bazel-out/.../libcore_lib.rmeta \
  -L dependency=bazel-out/... \
  crates/app/src/main.rs
```

| Variable | Required | Purpose |
|---|---|---|
| `KORSAI_PLAN` | Yes | JSON `WorkspacePlan` describing the current target and its transitive workspace library dependencies. |
| `KORSAI_FACTS_OUT` | Recommended | Exact output path for the `*.korsai.json` file (overrides Cargo's `--out-dir` + `-C extra-filename` layout). |
| `KORSAI_MODELS` | No | Optional path to a serialized `ActiveModels` JSON file for third-party crate models. |
| `KORSAI_SYSROOT` / `--sysroot` | If non-bundled | Sysroot directory; `--sysroot` takes precedence when passed. |

`KORSAI_PLAN` can be scoped per target (only this target plus its transitive workspace library deps) so editing an unrelated crate never invalidates this target's cache key:

```json
{
  "packages": [
    { "package": "core_lib", "manifest_dir": "crates/core_lib", "lib_crate": "core_lib" },
    { "package": "app", "manifest_dir": "crates/app" }
  ],
  "targets": [
    {
      "src_path": "crates/app/src/main.rs",
      "package": "app",
      "crate_name": "app",
      "role": "Normal",
      "target_kind": "bin"
    }
  ]
}
```

- `target_kind`: `"lib"`, `"bin"`, `"build-script"`, `"example"`, `"test"`, `"bench"`, or `"other"` (defaults to `"lib"`).
- `role`: `"Normal"`, `"Test"`, or `"Bench"` (defaults to `"Normal"`).
- For unit-test harnesses (`rust_test(crate = ":core_lib")`), pass `--test` (or `--cfg test`) with `target_kind: "lib"` and `role: "Normal"`.
- `korsai-driver` automatically adds `--cap-lints=allow` when `KORSAI_PLAN` is set and `--cap-lints` is absent, and keeps symlinked sandbox paths workspace-relative lexically.

### Phase 2: `korsai check --facts-manifest <file>`

Write a versioned manifest JSON listing all `*.korsai.json` files and optional workspace metadata:

```json
{
  "version": 1,
  "facts": [
    "bazel-out/k8-fastbuild/bin/crates/core_lib/core_lib.korsai.json",
    "bazel-out/k8-fastbuild/bin/crates/core_lib/core_lib_test.korsai.json",
    "bazel-out/k8-fastbuild/bin/crates/app/app.korsai.json"
  ],
  "workspace": {
    "publishable_packages": [],
    "registry_packages": [],
    "dev_only_packages": [],
    "build_only_packages": [],
    "workspace_deps": {
      "app": ["core_lib"]
    }
  }
}
```

Then run:

```bash
korsai check . --facts-manifest bazel-out/.../korsai-manifest.json
```

An entry of `facts` can also be an object:

- `path`: the facts file.
- `test`: `true` for a unit of a test target. korsai then matches a `--test` build to the crate with the same root file, and treats any other as an integration test. Units extracted with a `KORSAI_PLAN` do not need it.
- `compiler_output`: a text file with the compiler's messages, printed when the facts file is empty because the crate did not compile.

All reporting and filtering flags (`--profile`, `--only`, `--ignore`, `--baseline`, `--write-baseline`, `--format text|json|sarif`, `--color`) work identically. `--since` does not work here, because korsai would need Cargo to check the older state; use `--baseline`.
