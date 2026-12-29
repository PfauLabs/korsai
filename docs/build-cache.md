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

`RUSTC_WORKSPACE_WRAPPER` is the `korsai` beside `korsai-driver`. It answers a unit from the
unit cache (see below), or it runs the driver that `KORSAI_UNIT_DRIVER` names. The start of the
driver loads the compiler, and the start of `korsai` does not. A wrapper above it sees the call
`<wrapper> korsai rustc ...` for a workspace member. A cache that does not know `korsai` must
pass this call through uncached. When no `korsai` is beside the driver, the driver is the wrapper.

## The member units are the same in each checkout

The plan names each package directory and each target source relative to the workspace
root. `korsai-driver` runs in the workspace root, because Cargo runs rustc for a workspace
member there. The driver resolves the paths of the plan against its working directory.

The driver writes the facts of a unit next to the metadata of the unit, in the output
directory that rustc gets. The name is the name of the metadata file with the extension
`korsai.json`: `libapp-1a2b3c4d5e6f7a8b.rmeta` gets `libapp-1a2b3c4d5e6f7a8b.korsai.json`.
The content of the facts holds only paths relative to the workspace root.

Thus two checkouts of one workspace give the same plan, the same `KORSAI_PLAN_HASH` and
the same facts for each member unit. A compile cache can share a member unit between
worktrees when it knows these facts:

- The driver reads the plan and the models from the files that `KORSAI_PLAN` and
  `KORSAI_MODELS` name. `KORSAI_PLAN_HASH` and `KORSAI_MODELS_HASH` identify their
  content. The paths in `KORSAI_PLAN` and `KORSAI_MODELS` change with the checkout and do
  not change the result.
- `KORSAI_DRIVER_STAMP` identifies the driver binary. The driver adds the sysroot of
  `KORSAI_RUNTIME_SYSROOT` to the arguments of rustc.
- While `korsai fix` tries its changes, `KORSAI_EDITS` names a file with text that the driver
  gives to rustc in place of files of the workspace. `KORSAI_EDIT_<hash of the path>`
  identifies the text for one file. The dep-info of a unit lists the variable of each
  workspace file that the unit reads. The variables are not set in a `korsai check`.
- The facts file is an output of the unit, next to its metadata.

## The unit cache

A member unit reads the metadata of each crate below it. rustc writes new metadata after each
edit, because the metadata holds the position of each item and a hash of the full HIR. Cargo
then compiles all dependents again. In mcrs, an edit in one function body of a base crate
compiled 871 units again, and the facts of 869 of them did not change.

`korsai-driver` keeps the last outputs of each checked unit in `target/korsai/units`. The
outputs are the metadata, the facts and the dep-info. A record beside them lists what the unit
was made from:

- the arguments of rustc, the working directory and the `CARGO_*`, `RUSTC_*` and `OUT_DIR`
  variables
- the variables that the dep-info lists, and `KORSAI_DRIVER_STAMP` and `KORSAI_MODELS_HASH`
- the content of each file that the dep-info lists, and of the manifests of the package and the
  workspace
- the identity of each `--extern` file, and of each compiled crate that the dep-info lists: its
  size, its time and its inode
- the part of the plan that the driver uses for the unit: its targets, its package and the
  packages of the crates that it loads
- the time of the last run of the build script, when the package has one

When the record holds, `korsai` puts the outputs back and does not start the driver. A new
package or target changes the plan, but it does not change the record of the other units.

For a library, the record also has a hash of the interface. The interface is all that a
dependent can see: the HIR of each item without positions, the attributes, the macros with their
text and position, and the loaded crates. It does not include the body of a function when these
conditions are true:

- the function is not `const`, not `async`, and not a member of a `const` trait or `impl`
- the function defines no opaque type (`impl Trait`)

It does not include such a function at all when the function is outside an `impl`, is private to
the crate and has no attribute.

When the facts change and the interface does not, the driver writes the new facts and puts the
old metadata back. rustc then stops before it writes metadata. The records of the dependents
hold, because their `--extern` file is still the same file.

The driver writes no record when an input is newer than the start of the compilation. It does
not use the cache for `korsai fix` and for the older state of `--since`.

The outputs are hard links to the files of Cargo, so the cache needs almost no more space. Each
unit has one record, the last one.

A cache above `korsai` that replays a unit does not run `korsai`, so the unit gets no new record.
The next edit then compiles the dependents of this unit again. Do not declare `korsai` to such a
cache when most runs are in the same checkout.

## The findings of the last run

The rules read only the facts, the settings and the data of `cargo metadata`. `korsai` keeps the
findings of the last full run in `target/korsai/findings.json`, with a hash of this input and of
the `korsai` executable. When the hash is the same, `korsai` does not parse the facts and does
not run the rules. It always applies the suppressions, the excluded paths and the baseline
again, because these read other files. A run in which a package did not compile keeps nothing.

## The older state of `--since`

`korsai check --since <revision>` checks a copy of an earlier commit in a temporary directory,
with a `target/korsai` of its own. korsai copies the compiled dependencies of the workspace
into it, with the times of the files, and Cargo finds them fresh. The run writes nothing into
the `target/korsai` of the workspace. It compiles the members of the workspace again, without
incremental state, and the dependencies that have another version in the older commit.

## Not changed

- The target directory stays `target/korsai`. With another toolchain, no unit of a normal
  check can serve korsai, so a shared directory gives no gain.
