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
- the content of each file that the dep-info lists. For a source, and for a file that `include!`, `include_str!` or `include_bytes!` names,
  and for a module that this build leaves out, this is what the compilation read, not what is on
  disk after it.
- the canonical path of each source, because the facts name a file by it: a link that goes elsewhere
  gives other facts also when the content is the same
- the hash of the crate after the expansion of its macros, when the unit calls a procedural macro
- the identity of each `--extern` file, of each compiled crate that the dep-info lists and of
  each procedural macro that the unit loads: its size, its time and its inode (on Windows, its
  volume and its file index). A dynamic library
  with another identity also holds when its content is the same.
- the paths at which the compilation looked for the file of a module and found none
- the part of the plan that the driver uses for the unit: its targets, its package and the
  packages of the crates that it loads

When the record holds, `korsai` puts the outputs back and does not start the driver. A new
package or target changes the plan, but it does not change the record of the other units.

### The two modes

`--reuse` chooses how much `korsai` trusts the unit cache. The default, `auto`, is `strict` when the
variable `CI` is set and `fast` when it is not. Any value counts, also `CI=false` and an empty one.

| | `strict` | `fast` |
|---|---|---|
| New metadata of a dependency | Compiles each dependent again | Does not compile a dependent again when the interface of the dependency is the same |
| Restores a unit that calls a procedural macro | When the record holds and the macros give the same code | The same |
| Restores a unit that calls no procedural macro | When the record holds | The same |
| What a correct result rests on | The inputs that rustc lists, and the freshness check of Cargo | Also the interface hash |

`strict` gives the findings and the errors of a new run, with the limits of Cargo itself (see
below). `fast` aims at the same result, but the list of what a body shows to a dependent is written
by hand. If the list misses a way, a run can report no finding or no error where a new run does.
Use `strict` for each check that a merge depends on.

The mode is a part of `KORSAI_DRIVER_STAMP`. After a change of the mode, Cargo compiles each member
unit again, so a strict run uses nothing that a fast run made.

### Procedural macros

A procedural macro can read a file, a variable or the clock and not tell rustc, so a record cannot
say that a unit is unchanged. For a unit that calls one, `korsai` starts the driver also when the
record holds. The driver parses the crate and runs its macros, and then compares a hash with the one
in the record. When the two are the same, it puts the kept outputs back and stops: no type check, no
borrow check and no extraction of facts. In helix, the part up to this point takes about a fifth of
the time of a unit.

`src/driver/keys/expansion.rs` makes the hash from the whole HIR with the position and the hygiene of
each token, the visibility of each item, and the files and variables that the macros declared. It
does not matter which macro it is, in which version, or where it comes from. A macro whose output
differs from run to run, because it uses the clock or the order of a `HashMap`, has its units
compiled each time that Cargo asks for them. Cargo does not ask when only an input changed that the
macro did not declare: the output of the last run then stays, as it does in `cargo check`.

A unit that only loads a macro, because a crate below calls it, is restored without the driver: each
call has an expansion in rustc, and the driver reads these.

### The interface

In the mode `fast`, the record of a library also has a hash of the interface. When the facts change and the
interface does not, the driver writes the new facts and puts the old metadata back. rustc then
stops before it writes metadata. The records of the dependents hold, because their `--extern`
file is still the same file.

The hash has the HIR of each item without positions, the attributes, the macros with their text
and position, and the hash of each loaded crate. It does not have the body of a plain function: a
function that is not `const`, not `async`, not a member of a `const` trait or `impl`, and that
defines no opaque type (`impl Trait`). The attributes inside such a body, for example the one that
`matches!` writes, are a part of the body. It does not have a plain function at all when the function
is outside an `impl`, is private to the crate, has no attribute, and no inferred type names it.

The body of a plain function can still change what rustc infers for another item. rustc writes
such a result into the metadata, and the hash has each one that rustc writes for a check
(`should_encode_mir` and `should_encode_type` of rustc):

| What a dependent can see of a body | How the hash has it |
|---|---|
| The type behind an `impl Trait`: its auto traits, its size, its drop glue | The inferred type of each opaque type, with the captured types of each closure in it |
| The signature of a private function that an inferred type names, as `Map<_, F>` and `F::Output` do | The function, without its body, for each function type in a hidden type or in the MIR below |
| What a coroutine holds across an `await` | The MIR of each coroutine outside the plain bodies, which has its layout |
| The value of a constant, a static or an array length; a `const fn` | The body in the HIR, and the MIR for compile time, which has the inferred types, with the promoted parts |
| The place in a value, by `Location::caller` | The position of each such call in the MIR for compile time and in its promoted parts, also of a call of a function that ends in a tail call (`become`) |
| The fields of a private type: its auto traits, its layout, its drop glue | The HIR of each type and of each `Drop` impl, private ones and those in a body too |
| A private `impl` that changes the choice of a trait | The HIR of each `impl`, also of one in a body |
| A default method, a conditionally `const` method | The signature; the body too when it is `const` |
| A generic, an `#[inline]` or a small function | Nothing: rustc writes no MIR for them when it only checks. With `-Zalways-encode-mir` there is no hash |
| The deduced attributes of parameters, the exported symbols | Nothing: rustc writes them only for code generation |
| Positions and private names, in an error message | Nothing, see below |

The driver reads the code that a dependent expands from the file of the macro, and rustc gives it the
text of a file only while the file is the one that the metadata was made from. So the hash has the
whole text of each file with a macro that other crates can call. An edit anywhere in such a file, also
in the body of a plain function, compiles the dependents again. A macro in a file of its own avoids
this.

An error in a dependent can name a position or a private item of a crate whose metadata is an old
one. When Cargo fails and such metadata exists, `korsai` removes it and runs Cargo again. The
first failure after an edit in a base crate is therefore slow.

`tests/it/incremental.rs` compares runs that use the kept outputs with new runs, after fixed and
after random edits, in both modes. Each part of the hash has a fixed edit that fails without it. When you change the hash or the record, run the long mode too:

```
KORSAI_SEEDS=0..200 cargo nextest run --locked --run-ignored only many_random_edits
```

### Limits

The driver does not see the read of some inputs: the files that a macro declares, and the compiled
crates outside the search path of the unit. A record does not restore the unit when such an input was
written, or put in its place, after the start of the compilation.

Windows gives `korsai` no time at which a file got its place: the standard library does not have
the change time, and a new file can get the creation time of the file that it replaces. Thus on
Windows a record with such an input never restores the unit. The other units are restored as on
Unix. When a file system gives no file index, `korsai` keeps no unit there.

An edit that keeps the time of a file is not seen, because Cargo does not ask for the unit. With
incremental compilation and `-Zcache-proc-macros`, rustc itself keeps the output of a derive macro.
The output of a macro that reads a file then stays old in both modes, as it does without the unit
cache. In CI, `korsai` turns incremental compilation off when `CARGO_INCREMENTAL` is not set.

The driver does not use the cache for `korsai fix` and for the older state of `--since`.

The outputs are hard links to the files of Cargo, so the cache needs almost no more space. Each
unit has one record, the last one. The record has the identity of the kept outputs, so a damaged
output is not used. Beside the units of the current run, `korsai` keeps at most as many others,
and those with old metadata: only the record tells that the metadata is old.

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
