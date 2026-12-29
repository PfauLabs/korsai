# `wide-directory`

**Profile:** architecture · **Severity:** warning · **Category:** Layout

**Off by default.** Turn it on with `enabled = true` or by setting `max_entries`.

Flags source directories holding more than 15 files and subdirectories, or the limit you set. Flat directories with dozens of entries hide module boundaries and make it hard for readers and agents to tell which files belong together.

## What it catches

- Any source directory with more than `max_entries` source files and subdirectories (15 by default).
- Pure test/bench files and the directory's own module root (`mod.rs`, `lib.rs`, `main.rs`) are excluded from the count.

## Example

```text
warning[wide-directory]: `src/` is wide: it holds 16 files and directories, more than 15
  --> src/lib.rs:1:1
   |
 1 | pub mod m00;
   | ^^^
   = evidence: 16 files: m00.rs, m01.rs, m02.rs, m03.rs, m04.rs, m05.rs, m06.rs, +9 more
   = fix: group related files in `src/` into submodules, or split it by responsibility
   = legit if: the entries are parallel and independent, such as one file per command or per format; then add `// korsai-ignore-file[wide-directory]: <reason>` at the top of the file that declares them
```

## How to fix

- Group related files into submodules, or split the directory by responsibility.

## Options

```toml
[workspace.metadata.korsai.rules.wide-directory]
# The most files and subdirectories a directory can hold without a finding (default: 15).
max_entries = 30
```

## Exemptions & limitations

- **Workspace crate folders:** A `crates/` directory in a large workspace can trip this rule; use `exclude_paths` or a file suppression in the directory's module root.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[wide-directory]: <reason>` for the whole file):

```rust
// korsai-ignore[wide-directory]: <reason>
```

Because the finding sits at the top of the file declaring the directory's modules (`mod.rs`, `lib.rs`, `main.rs`, or `<dir>.rs`), place `// korsai-ignore-file[wide-directory]: <reason>` in that file.
