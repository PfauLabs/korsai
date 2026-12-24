# `duplicate-body`

**Profile:** slop · **Severity:** error · **Category:** Architecture & state

Flags functions that share the same signature and body, in one package or in several. Copied helpers drift when a bug fix lands in only one copy, and readers cannot tell whether two implementations differ on purpose.

## What it catches

- **Copies in several packages (≥ 6 expressions):** Functions in different workspace packages with the same resolved signature and body: locals are compared by binding order, paths by resolved definition, and generics by position (so renames and different `use` imports still match). Names of lifetimes do not count, but `'static` for `'a`, or one lifetime for two, is another signature.
- **Copies within one package:** Functions of one package with the same code, when it does something: at least 8 expressions, three of which call, compute or branch. Copies that call copies of each other's helpers count too. For methods of trait impls the bar is 20 expressions, in several packages too. A function of fewer than 12 expressions that gives a `bool` and has a number in it, or calls nothing, needs a word in common in the names too: `has_extras` and `sorts_groups` may both be `version >= 2` today. This holds across packages as well.

Copies that were changed afterwards, in a literal or the order of operands too, are for [`repeated-logic`](repeated-logic.md), which says what differs.

```rust
// crate `math`
pub fn lerp(t: f32, a: f32, b: f32) -> f32 { a + t * (b - a) }

// crate `app` (depends on `math`) — flagged as duplicate of `math::lerp`
pub fn lerp(t: f32, a: f32, b: f32) -> f32 { a + t * (b - a) }
```

## Example

```text
error[duplicate-body]: `app::lerp`, `math::lerp` have the same signature and body
  --> app/src/lib.rs:1:8
   |
 1 | pub fn lerp(t: f32, a: f32, b: f32) -> f32 {
   |        ^^^^
   = evidence: here: `app::lerp`
   = evidence: math/src/lib.rs:1:8: `math::lerp`
   = fix: delete `app::lerp` and call `math::lerp` from the dependency instead
```

## How to fix

- When one copy lives in a dependency of the other packages, delete the duplicates and call the dependency's copy.
- In one package, keep one copy in the closest module or type that all callers can use; the fix names it.
- When the bounds of generic copies differ, keep the one that asks for the least. The fix names it, or says that the bounds have to be loosened when no copy takes every type.
- When neither package depends on the other, move one copy into a shared crate both can depend on.

## Exemptions & limitations

- **Excluded code:** macro-generated functions, tests, examples, entry points such as the `main` of build scripts, generated files, and external crates are not compared. A source file that several crates include with `#[path]` is written once.
- **Statement order:** Reordered statements are treated as different bodies even when independent; [`repeated-logic`](repeated-logic.md) reports functions whose independent `let`s changed places.
- **Code that a `cfg` switches off:** korsai compares it as text, with the names of locals by position.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[duplicate-body]: <reason>` for the whole file):

```rust
// korsai-ignore[duplicate-body]: <reason>
```
