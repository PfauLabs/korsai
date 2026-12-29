# `unwired-code`

**Profile:** slop · **Severity:** error · **Category:** Dead & hollow layers

Catches production functions, types, and constants that no production code uses. Surfaces subsystems that compile and pass isolated tests—or hide behind a bare `#[allow(dead_code)]`—without ever being wired into the program.

## What it catches

- Items referenced only from tests.
- Items kept alive by a bare `#[allow(dead_code)]` without a `reason`.
- Unused `pub` items in binaries and workspace-internal libraries (`publish = false`, or libraries alongside a binary that lack crates.io `description` and `license` metadata).

## Example

```text
error[unwired-code]: `mixed::reported` is unused in production and suppressed with `#[allow(dead_code)]`
  --> src/main.rs:13:4
   |
13 | fn reported() -> u32 {
   |    ^^^^^^^^
   = evidence: the `#[allow(dead_code)]` gives no `reason`, so it reads as hiding dead code
   = fix: delete `mixed::reported`, or call it from production code and drop the allow
   = legit if: `mixed::reported` is used where korsai cannot see, such as by symbol name, through FFI, or by a build configuration not checked here; then add `#[allow(dead_code, reason = "<reason>")]`
```

## How to fix

- Wire the item into production code, or delete it together with its tests.
- For deliberately unused items (FFI entry points, feature-gated platform helpers), document why with `#[allow(dead_code, reason = "...")]` or a korsai suppression.
- **Autofix:** `korsai fix` deletes items referenced by nothing (not even tests) along with their doc comments, attributes, and `impl` blocks, rolling back if the workspace stops compiling. Test-only items are left for a human so their tests can be handled intentionally.

## Exemptions & limitations

- **Publishable libraries:** Reachable public API of publishable library crates (crates with registry metadata `description` + `license` / `publish = [...]`, or any non-`publish = false` crate in a library-only workspace with no binaries) is exempt because external callers are invisible. Also exempt are exported items of packages that declare a feature-gated `[[bin]]` (`required-features`) not compiled in the current build.
- **Projects next to the workspace:** A library that another Cargo project of the same repository builds by path, such as a tool with its own workspace or a fuzz target, is treated like a publishable one: korsai doesn't compile that project and can't see what it uses. The library's public API is then not reported, even the part that the other project doesn't use either.
- **Macro-written items:** Items a macro writes are not reported, including those a proc macro gives the span of a token of its input (`quote_spanned!`), recognized by a name that is not written where its span points or by a `pub` that is not written where its span points. What they use counts as used; items passed through the macro keep their names and are judged.
- **Unlocated definitions:** Items without a source location (e.g., `include!` from `OUT_DIR`) are reported without a span and cannot be suppressed inline; use `exclude_paths`, `--ignore`, or a baseline.
- **Code of other builds:** An item that is named in code this build leaves out counts as used: code under an inactive `#[cfg(..)]`, the other branches of `cfg_if!` and `cfg_select!`, and the files of modules only another platform or feature has. Rustc never sees that code, so korsai goes by its text: the name has to fit the item (`.slept()` for a method, `Clock::new` for an associated function), and the code has to be in the same package or in one that depends on it. A method named like one of the standard library, such as `is_empty`, counts only when the package's left-out code names its type too. A different item with the same name can therefore hide an unused one, and a use that only a macro writes is not seen.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[unwired-code]: <reason>` for the whole file):

```rust
// korsai-ignore[unwired-code]: <reason>
```

`#[allow(dead_code, reason = "...")]` on the item also suppresses this rule; a bare `#[allow(dead_code)]` does not.
