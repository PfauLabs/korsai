# `pub-without-workspace-user`

**Profile:** architecture · **Severity:** warning · **Category:** Architecture & state

Flags `pub` items in an unpublished or workspace-internal library that only the library's own production code uses. Marking internal items `pub` misrepresents them as crate API and hides them from `rustc`'s dead-code analysis; `pub(crate)` states their real scope.

## What it catches

- A crate-root-reachable `pub` function, method, type, or constant in a library package that is workspace-internal (`publish = false`, or in a workspace with a binary target, lacking crates.io `description` and `license` metadata) when only that library's production code uses it—no other workspace crate, and no binary, test, example, or bench target of the same package.
- Unlike `rustc`'s single-crate `unreachable_pub`, this rule checks visibility across the whole workspace.
- **External uses counted:** using a member of an item, a `pub use` in another workspace crate, a type in the signature of an externally used function or trait member, a supertrait of an externally used trait, and what an externally used type alias, `pub const`, `pub static` or `pub` field names.

```rust
// crate `core-lib`, publish = false
impl Engine {
    pub fn run(&mut self, steps: u32) -> u32 {
        for _ in 0..steps { self.advance(); }
        scale(self.ticks)
    }
    pub fn advance(&mut self) { self.ticks += 1; } // flagged
}

pub fn scale(ticks: u32) -> u32 { ticks * 2 } // flagged

// crate `app`
let mut engine = core_lib::Engine::new();
engine.run(3); // `Engine::run` is not flagged
```

## Example

```text
warning[pub-without-workspace-user]: `core_lib::Engine::advance` is `pub`, but only its own library uses it
  --> core/src/lib.rs:17:12
   |
17 |     pub fn advance(&mut self) {
   |            ^^^^^^^
   = evidence: `core_lib` sets `publish = false`, so no crate outside the workspace can use `Engine::advance`
   = evidence: first used at core/src/lib.rs:12:18
   = evidence: no other workspace crate and no binary, test or example target uses `Engine::advance` or its members
   = fix: change `pub` to `pub(crate)` on `Engine::advance`, and widen it again when another crate needs it
```

## How to fix

- Change `pub` to `pub(crate)` and widen visibility again only when another crate needs the item.
- **Autofix:** `korsai fix` rewrites `pub` to `pub(crate)`, reverts any change that breaks the workspace build, and leaves alone items referenced inside inactive `#[cfg]` code.

## Exemptions & limitations

- **Publishable packages:** Registry-publishable library packages (with `description` and `license` / `license-file` or an explicit `publish` registry list, or any library without `publish = false` in a library-only workspace) are skipped because external consumers are invisible.
- **Projects next to the workspace:** So are libraries that another Cargo project of the same repository builds by path, such as a tool with its own workspace or a fuzz target. korsai doesn't compile that project and can't see what it uses.
- **Private modules:** Un-re-exported `pub` items inside private modules are skipped (`rustc`'s `dead_code` already covers them).
- **Unused or test-only items:** Items used only by tests or not used at all are left to `unwired-code`.
- **Macro-written items:** Items a macro writes are not reported, including those a proc macro gives the span of a token of its input (`quote_spanned!`), recognized by a name that is not written where its span points or by a `pub` that is not written where its span points; their uses of other items count.
- **Unchecked items:** Trait members, trait impls, struct fields, and enum variants are not checked.
- **Signature tracking:** An associated constant of an inherent `impl` and an associated type of a trait `impl` do not count; a type named only there is still reported.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[pub-without-workspace-user]: <reason>` for the whole file):

```rust
// korsai-ignore[pub-without-workspace-user]: <reason>
```
