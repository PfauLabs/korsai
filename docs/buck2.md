# Buck2

`korsai_test` checks your Rust targets, and the crates of yours they depend on, as one program. It needs no Cargo. Facts are extracted one crate at a time, so Buck2 caches them and reruns only the crates that changed.

It needs korsai 0.16.0 or newer. CI tests it on Linux; it also runs on macOS. Windows is untested.

[`examples/buck2/`](../examples/buck2/) is a complete project.

## Setup

### 1. `.buckconfig`

Add korsai as an external cell. The cell has to be named `korsai`:

```ini
[cells]
  korsai = korsai

[external_cells]
  korsai = git

[external_cell_korsai]
  git_origin = https://github.com/PfauLabs/korsai.git
  commit_hash = <commit of the release>
```

`git ls-remote https://github.com/PfauLabs/korsai 'v<version>*'` prints the commit. If it lists the tag twice, take the line that ends in `^{}`.

### 2. `toolchains/BUCK`

rustc only loads crates built by the same version of itself, and korsai is built on a pinned nightly. So the check needs a second Rust toolchain, which comes with the korsai bundle. Rename your toolchain, and make `rust` choose between the two:

```starlark
load("@korsai//buck2:toolchain.bzl", "korsai_bundle", "korsai_rust_toolchain")

toolchain_alias(
    name = "rust",
    actual = select({
        "DEFAULT": ":rust_stable",  # your existing toolchain, renamed
        "korsai//buck2:enabled": ":rust_korsai",
    }),
    visibility = ["PUBLIC"],
)

korsai_bundle(
    name = "korsai_bundle",
    version = "<version>",
    # From SHA256SUMS.txt of the release, for each platform that builds the project.
    sha256s = {
        "aarch64-apple-darwin": "<sha256>",
        "x86_64-unknown-linux-gnu": "<sha256>",
    },
)

korsai_rust_toolchain(
    name = "rust_korsai",
    bundle = ":korsai_bundle",
    default_edition = "2024",
    third_party = ["third-party"],
)
```

| `korsai_rust_toolchain` | Purpose |
|---|---|
| `bundle` | A `korsai_bundle`, or any target whose output is an unpacked bundle. |
| `third_party` | Directories, relative to the project root, whose crates are not yours. Defaults to `["third-party"]`. If other cells hold Rust crates, list their directories too. |
| `default_edition`, `rustc_flags` | The same values as on your normal toolchain. |

### 3. `BUCK`

```starlark
load("@korsai//buck2:defs.bzl", "korsai_test")

korsai_test(
    name = "korsai",
    config = "korsai.toml",  # optional
    profile = "slop",        # optional: "slop", "architecture" or "all"
    deps = [
        "//crates/app:app",
        "//crates/core_lib:core_lib-unittest",
    ],
)
```

List your binaries, your `rust_test` targets, and each library that none of them depends on. The rest of your libraries are found on their own.

A `rust_test` built from a library's sources does not depend on that library, so a project without binaries has to list the library next to its test. Without the tests, code that only tests use looks unused.

### 4. Run

```bash
buck2 test -c korsai.enabled=true //:korsai

# More flags for `korsai check`:
buck2 run -c korsai.enabled=true //:korsai -- --format sarif
```

Without `-c korsai.enabled=true` the target is incompatible, so `buck2 test //...` skips it and your normal builds stay on your own toolchain.

## `korsai_test` attributes

| Attribute | Purpose |
|---|---|
| `deps` | Rust targets to check. |
| `config` | The project's root `korsai.toml`. korsai reads that file even when it is not listed; listing it makes Buck2 rerun the test when it changes. |
| `baseline` | Baseline file for `--baseline`. |
| `profile` | `"slop"`, `"architecture"` or `"all"`. |
| `only` / `ignore` | Rules to run or to turn off. |
| `format` | `"text"` (default), `"json"` or `"sarif"`. |
| `extra_args` | More flags for `korsai check`. |
| `labels` | Test labels, as on other Buck2 tests. |
| `publishable_packages`, `registry_packages`, `dev_only_packages`, `build_only_packages`, `uncompiled_bin_packages`, `dev_only_features` | What Cargo metadata would tell korsai about the crates, by crate name. |

If your build generates Rust code, add `generated = ["buck-out/**"]` to `korsai.toml`.

## Limits

- `korsai_test` has to be in the root cell and checks only crates of that cell.
- Two crates with the same name in different packages cannot be checked together. Rename one with `crate = ...`, or use two `korsai_test` targets.
- The bundle has the standard library of its own platform only, so cross-compiled targets cannot be checked.
- `korsai fix` works with Cargo only.

## How it works

The prelude already builds a clippy command for every Rust target, with the right features, flags and dependencies. `korsai_rust_toolchain` puts `korsai-driver --korsai-discover` in clippy's place. The driver writes its facts where Buck2 expects the metadata of that command, and recognises your crates by the path of their sources. `korsai_test` collects those files from the providers of its `deps`, writes a [facts manifest](bazel.md#phase-2-korsai-check---facts-manifest-file) and runs `korsai check` on it.
