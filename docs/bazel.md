# Non-Cargo & Bazel (`rules_rust`) Integration

`korsai` splits cleanly into two Cargo-independent phases so build systems like Bazel (`rules_rust`) can extract per-crate facts in parallel, cache them in RBE, and run whole-workspace analysis without `cargo metadata` or `cargo check`:

1. **Phase 1 — Per-crate extraction (`korsai-driver`)**: runs directly as a drop-in `rustc` driver (just like `clippy-driver`) with `--emit=metadata` and writes one deterministic `*.korsai.json` facts file per unit.
2. **Phase 2 — Whole-workspace analysis (`korsai check --facts-manifest <file>`)**: reads the pre-extracted `*.korsai.json` files listed in a small JSON manifest and runs all lints, `korsai.toml` settings, inline `korsai-ignore` suppressions, baselines, and output formatters — with zero dependency on Cargo, `rustc`, `rustup`, or a sysroot.

## Toolchain ABI Requirement

`korsai-driver` links against the pinned nightly `rustc_driver` in `rust-toolchain.toml`, and `rustc` metadata (`.rmeta`/`.rlib`) is ABI-coupled to the exact compiler version.

In Bazel, register the `rustc`, `std`, and `korsai-driver` from a `korsai` release bundle as a dedicated `rust_toolchain` selected via a config flag (e.g. `--config=korsai`, analogous to how projects select a nightly toolchain for `--config=coverage`):

- All dependency `.rmeta`/`.rlib` artifacts are built by `korsai`'s bundled `rustc` and cached by Bazel / RBE.
- Each workspace crate runs `korsai-driver` against those same `.rmeta` inputs (no Cargo, no LLVM codegen).
- `korsai-driver` automatically adds `--cap-lints=allow` when `KORSAI_PLAN` is set and `--cap-lints` is absent, so nightly-only rustc warnings or `-D warnings` flags never break extraction on stable-Rust targets.

## Phase 1 Contract: `korsai-driver`

Invoke `korsai-driver` directly with standard `rustc` arguments (including `@argfile` response files used by `rules_rust`) from the workspace root / Bazel execroot:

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

### Environment variables

| Variable | Required | Purpose |
|---|---|---|
| `KORSAI_PLAN` | Yes | Path to a JSON `WorkspacePlan` describing this target and its transitive workspace library dependencies. |
| `KORSAI_FACTS_OUT` | Recommended | Exact output path for the extracted `*.korsai.json` file (overrides Cargo's `--out-dir` + `-C extra-filename` convention). |
| `KORSAI_MODELS` | No | Optional path to a serialized `ActiveModels` JSON file for third-party crate models. |
| `KORSAI_SYSROOT` / `--sysroot` | If non-bundled | Sysroot directory; `rules_rust` already passes `--sysroot` explicitly, which `korsai-driver` respects. |

### Per-target scoped `KORSAI_PLAN` (for RBE cacheability)

`korsai-driver` only needs the current target and its own transitive workspace library dependencies in `KORSAI_PLAN` — never unrelated crates in the monorepo. Scoping `plan.json` per target ensures adding or editing an unrelated crate never invalidates this target's cache key:

```json
{
  "packages": [
    {
      "package": "core_lib",
      "manifest_dir": "crates/core_lib",
      "lib_crate": "core_lib"
    },
    {
      "package": "app",
      "manifest_dir": "crates/app"
    }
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
- For unit-test harnesses (`rust_test(crate = ":core_lib")`), pass `--test` (or `--cfg test`) with the same `target_kind: "lib"` and `role: "Normal"`; `korsai-driver` records `is_test_harness: true` automatically so Phase 2 separates production code from `#[cfg(test)]` code.
- Symlinked source files inside Bazel's `execroot` stay workspace-relative automatically (no path escaping when `canonicalize` resolves symlinks outside the sandbox).

## Phase 2 Contract: `korsai check --facts-manifest <file>`

Write a versioned `FactsManifest` JSON listing all `*.korsai.json` files and optional workspace metadata:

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

Then run Phase 2 from the workspace root (with optional `korsai.toml` for rule settings, `generated = ["bazel-out/**"]`, and `exclude_paths`):

```bash
korsai check . --facts-manifest bazel-out/.../korsai-manifest.json
```

All reporting and filtering flags work identically (`--profile`, `--only`, `--ignore`, `--baseline`, `--write-baseline`, `--format text|json|sarif`, `--color`).

### Manifest fields

- `version` (required): must be `1`.
- `workspace_root` (optional): path to the workspace root (relative to the manifest's directory, or absolute). Omit in Bazel so manifests contain no machine-specific paths and pass `<workspace>` (`.`) on the CLI.
- `facts` (required, non-empty): paths to `*.korsai.json` files. Relative paths are resolved against the manifest's directory, falling back to `workspace_root` (so Bazel execroot-relative `File.path` strings work directly).
- `workspace` (optional):
  - `publishable_packages`: library packages whose `pub` API counts as external in library-only workspaces.
  - `registry_packages`: library packages published to a registry (counts as external API even when binaries exist; automatically implies `publishable_packages`).
  - `dev_only_packages` / `build_only_packages`: test-helper or build-time-only library packages.
  - `has_binary_target`: optional bool; inferred from loaded facts when omitted.
  - `uncompiled_bin_packages`: packages with binary targets not compiled in this run.
  - `workspace_deps`: normal workspace dependency edges (`package -> [dep_packages]`).
  - `dev_only_features`: features enabled only via dev-dependencies (`package -> [features]`).

## Sketch: Bazel `rules_rust` Aspect + Aggregator Rule

A `rules_rust` integration mirrors `rust_clippy_aspect` (`@rules_rust//rust/private:clippy.bzl`):

1. **Aspect (`korsai_aspect`)**: attaches to `rust_library`, `rust_binary`, `rust_test`, and `rust_proc_macro` targets via `rust_common.crate_info` and `rust_common.dep_info`.
   - Builds a per-target `plan.json` via `ctx.actions.write` containing the current target + transitive workspace `CrateInfo` deps (skipping external repos where `crate.owner.workspace_name != ""`).
   - Reuses `rules_rust`'s argument construction (`construct_arguments` with `emit = ["metadata"]`, or `rust_clippy_aspect`'s pattern) invoking `korsai-driver` with `KORSAI_PLAN` and `KORSAI_FACTS_OUT`.
   - Propagates a `KorsaiInfo(facts = depset([facts_file], transitive = ...), packages = depset(...), deps = depset(...))` provider up the graph.
2. **Aggregator rule (`korsai_check`)**: depends on the top-level targets with `aspects = [korsai_aspect]`.
   - Collects all `facts` files and `workspace_deps` from `KorsaiInfo`.
   - Emits `korsai-manifest.json` via `ctx.actions.write`.
   - Runs `korsai check . --facts-manifest <manifest>` (using only the `korsai` binary, source files for snippets/suppressions, `korsai.toml`, and the `.korsai.json` files).

```python
# Illustrative Starlark sketch (adapt imports to your rules_rust version).
load("@rules_rust//rust:rust_common.bzl", "rust_common")

KorsaiInfo = provider(fields = {
    "facts": "depset of .korsai.json files",
    "workspace_libs": "depset of (package, manifest_dir, lib_crate) structs for transitive workspace libs",
    "workspace_deps": "depset of (package, dep_package) edges",
})

def _is_workspace_target(label):
    # Main repository targets have empty repo/workspace name in Bzlmod & WORKSPACE.
    return label.repo_name == ""

def _target_kind(crate_info):
    if crate_info.is_test:
        return "lib" if crate_info.type in ("lib", "rlib") else "test"
    if crate_info.type == "bin":
        return "bin"
    if crate_info.type in ("lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"):
        return "lib"
    return "other"

def _korsai_aspect_impl(target, ctx):
    if rust_common.crate_info not in target or not _is_workspace_target(target.label):
        return [KorsaiInfo(facts = depset(), workspace_libs = depset(), workspace_deps = depset())]

    crate = target[rust_common.crate_info]
    dep_infos = [
        d[KorsaiInfo]
        for attr in ("deps", "proc_macro_deps")
        for d in getattr(ctx.rule.attr, attr, [])
        if KorsaiInfo in d
    ]

    pkg = crate.name
    manifest_dir = target.label.package
    own_lib = struct(package = pkg, manifest_dir = manifest_dir, lib_crate = crate.name)
    transitive_libs = depset(
        [own_lib] if _target_kind(crate) == "lib" and not crate.is_test else [],
        transitive = [d.workspace_libs for d in dep_infos],
    )

    plan_file = ctx.actions.declare_file(ctx.label.name + ".korsai.plan.json")
    facts_file = ctx.actions.declare_file(ctx.label.name + ".korsai.json")
    rmeta_file = ctx.actions.declare_file(ctx.label.name + ".korsai.rmeta")

    packages = [
        {"package": lib.package, "manifest_dir": lib.manifest_dir, "lib_crate": lib.lib_crate}
        for lib in transitive_libs.to_list()
    ]
    if _target_kind(crate) != "lib":
        packages.append({"package": pkg, "manifest_dir": manifest_dir})

    ctx.actions.write(
        output = plan_file,
        content = json.encode({
            "packages": packages,
            "targets": [{
                "src_path": crate.root.path,
                "package": pkg,
                "crate_name": crate.name,
                "role": "Test" if crate.is_test and _target_kind(crate) == "test" else "Normal",
                "target_kind": _target_kind(crate),
            }],
        }),
    )

    # Invoke korsai-driver using the same rustc flags as rules_rust's clippy aspect
    # (--emit=metadata, -o rmeta_file, --extern ..., -L ..., --test if crate.is_test).
    # env = {"KORSAI_PLAN": plan_file.path, "KORSAI_FACTS_OUT": facts_file.path}
    # ...

    direct_edges = [
        struct(pkg = pkg, dep = d[rust_common.crate_info].name)
        for d in getattr(ctx.rule.attr, "deps", [])
        if rust_common.crate_info in d and _is_workspace_target(d.label)
    ]
    return [KorsaiInfo(
        facts = depset([facts_file], transitive = [d.facts for d in dep_infos]),
        workspace_libs = transitive_libs,
        workspace_deps = depset(direct_edges, transitive = [d.workspace_deps for d in dep_infos]),
    )]
```

Pair this with `.bazelrc`:

```text
build:korsai --extra_toolchains=@korsai_bundle//:rust_toolchain
```

Then `bazel test --config=korsai //:korsai_check` extracts facts in parallel (cached in RBE per crate) and runs `korsai check . --facts-manifest ...` once over the whole workspace.
