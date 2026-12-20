# Build cache of `korsai check`

This note gives the measured cost of a cold `korsai check`. It also states what korsai
changes so that a compile cache can serve that cost, and what it does not change.

## Measured split

The measurement is one cold run of `korsai check . --all-features` on a 1,600-unit
workspace (mcrs). The host is an Apple M4 Max with 16 cores. `target/korsai` was empty.
A timing shim recorded each rustc call.

| Part | Units | Wall | Sum of rustc time |
|---|---|---|---|
| Plan, metadata and models, before the first rustc call | — | 2.1 s | — |
| `cargo check` | 1,705 | 116.7 s | 1,496 s |
| — dependencies (libraries, proc macros, build scripts) | 642 | ends at 109.8 s | 764 s |
| — workspace members through `korsai-driver` | 1,063 | — | 732 s |
| Merge of the facts and the rules, after the last rustc call | — | 2.8 s | — |
| Total | | 121.7 s | |

`cargo check` takes 96 % of the time. The dependencies and the members take about one half
each. The phases of korsai itself take 5 s. `target/korsai` holds 891 MB after the run.

## The toolchain stays the pinned toolchain

`korsai-driver` links `rustc_driver` and uses the internal API of rustc. The source
compiles only against the nightly of `rust-toolchain.toml`. For example, the driver of
`nightly-2026-12-12` gives 102 errors against `nightly-2026-09-02`. A driver for the
toolchain of each project is therefore not possible. korsai keeps its own toolchain.

A dependency unit of korsai is the same compile as in a normal `cargo check` only when
the project uses the same nightly as korsai. In all other cases a cache can share the
units of korsai only between runs of korsai, for example between two worktrees.

The profile settings that `korsai check` forces stay. The sysroot of korsai has only the
LLVM backend. When the toolchains differ, a Cranelift setting of the project cannot work.

## The caller's wrapper reaches Cargo

`korsai check` sets no `RUSTC_WRAPPER`. Cargo uses the wrapper of the caller, from the
environment or from the Cargo configuration. Thus a compile cache gets the dependency
units. The cache must key each unit on the compiler that it runs, because `RUSTC` names
the rustc of korsai. sccache and kiln do this.

An earlier version set `RUSTC_WRAPPER` to the empty string. The commit that added this
gives no reason. Cargo starts the wrapper with the full path of the rustc of korsai, so a
wrapper that keys on its compiler stays correct.

`RUSTC_WORKSPACE_WRAPPER` stays `korsai-driver`. A wrapper above it sees the call
`<wrapper> korsai-driver rustc ...` for a workspace member. A cache that does not know
the driver must pass this call through uncached.

## Not changed

- The target directory stays `target/korsai`. With another toolchain, no unit of a normal
  check can serve korsai, so a shared directory gives no gain.
- The plan and the facts file names hold absolute paths. A cache that wants to share the
  member units between worktrees must handle these paths. This is outside korsai.
