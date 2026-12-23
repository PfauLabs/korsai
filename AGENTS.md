# AGENTS.md

Guidance for coding agents working in `korsai` (`PfauLabs/korsai`).

## Architecture

`korsai` is a deterministic whole-workspace Rust linter built on a two-phase `rustc_driver` architecture:

1. **Phase 1 — Per-crate fact extraction (`src/driver/`, binary `korsai-driver`)**:
   - Uses `#![feature(rustc_private)]` and runs via `RUSTC_WORKSPACE_WRAPPER` during `cargo check --workspace --all-targets --keep-going --target-dir target/korsai`.
   - Extracts resolved `TyCtxt` / HIR facts into JSON files (`src/wire.rs`) next to the metadata of each unit (`lib<crate>-<hash>.korsai.json` in the unit's output directory).
2. **Phase 2 — Whole-workspace analysis (`src/facts/`, `src/lints/`, binary `korsai`)**:
   - Loads and merges all crate facts (including production vs `--test` diffs) into `Program` (`src/facts/program.rs`) and runs every rule in `src/lints/`.
   - Target workspaces never need nightly Rust; `korsai` uses its own pinned toolchain and isolated `target/korsai` cache.

## Toolchain & Distribution Invariants

- **Pinned nightly**: `rust-toolchain.toml` pins the exact nightly channel with `rustc-dev` and `llvm-tools-preview`. When bumping it, update `Cargo.lock` if needed and verify `scripts/package-bundle.sh` still passes an isolated smoke test.
- **Relocatable sysroot**: `build.rs` emits relative rpaths (`@executable_path/../lib` on macOS, `$ORIGIN/../lib` on Linux). With `KORSAI_PORTABLE_RPATH=1`, host build paths are omitted from both rpaths and `KORSAI_BUILD_SYSROOT`.
- **Runtime resolution order** (`src/facts/load.rs`): `KORSAI_SYSROOT` → bundled sysroot next to canonicalized binary (`../lib`, works through symlinks) → `KORSAI_BUILD_SYSROOT` → `rustup run <pinned-toolchain>-<host>`. All but the first must hold the exact `librustc_driver-<hash>` the driver was linked with. Only the last one needs `LD_LIBRARY_PATH` / `DYLD_FALLBACK_LIBRARY_PATH` (`library_path` in `src/facts/toolchain.rs`); Windows always gets a `PATH` entry.
- **Bundle contents** (`scripts/package-bundle.sh`): nightly `std` uses split metadata, so bundles **must** include each `std` `.rlib` alongside its paired `.rmeta` file while omitting compiler-internal `rustc-dev` `.rmeta` files.
- **`-binstall` archives**: `scripts/package-bundle.sh` also packs the three executables alone for `cargo binstall` (`[package.metadata.binstall]` in `Cargo.toml`). Keep the version before the suffix and a `.sha256` beside it, or `sync-release-meta.sh` drops it from `SHA256SUMS.txt`. `.github/scripts/smoke-binstall.sh` tests it.
- **Lockfile**: `Cargo.lock` is tracked; CI and release builds pass `--locked`.

## Coding Rules

- `unsafe_code = "forbid"`, the Clippy groups and lints of `Cargo.toml` (pedantic, nursery, cargo, parts of restriction), and no `unwrap`/`expect`/`panic` in non-test code. Silence a lint with `#[expect(.., reason = "..")]`, not `#[allow]`.
- **Byte-identical determinism**: sort outputs and use `BTreeMap`/`BTreeSet` (or explicit sorting) for anything serialized to `wire.rs` or emitted as diagnostics.
- **Signal over noise**: every new lint or heuristic change needs targeted positive and negative cases in `tests/it/main.rs` (fixtures under `tests/fixtures/`). When changing `wire.rs` or driver extraction in a way that makes old facts wrong, bump `WIRE_VERSION` in `src/wire.rs`; a rebuilt driver already re-runs workspace crates through Cargo's dep-info (`track_state` in `src/driver/main.rs`).
- Do not leave temporary `dist/` archives or fixture `target/` directories tracked in git.

## Verification

Run the checks (rustfmt, clippy, the tests, and korsai built from this checkout checking itself) before finishing any code change:

```bash
just check
```

`korsai` dogfoods itself — `./target/release/korsai check .` and `./target/release/korsai check . --profile all` must both print `korsai: no findings`.

If you change `build.rs`, sysroot/driver resolution, `install.sh`, or `scripts/package-bundle.sh`, also package a bundle into a temporary directory and verify it runs via a symlink with a stripped environment (`env -i PATH="/usr/bin:/bin" HOME="$(mktemp -d)"`).

## Changelog & Releases

- Record every user-facing change in `CHANGELOG.md` under `## [Unreleased]` following [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) (`Added`, `Changed`, `Fixed`, `Removed`).
- **Never** manually bump `Cargo.toml`/`Cargo.lock` versions, cut changelog headings, or push release tags. Releases are driven exclusively by dispatching `.github/workflows/release.yml` with `version` (without leading `v`), which runs `.github/scripts/{cut-changelog,set-version,release-notes}.sh`, verifies, builds and smoke-tests all platform bundles, and only then commits, tags, and publishes. The last job publishes to crates.io through trusted publishing (`release.yml` is the trusted workflow there); the crate's first version has to be published by hand with `cargo publish --locked` from the release tag.
