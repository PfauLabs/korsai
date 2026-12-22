# `bool-literal-argument`

**Profile:** architecture · **Severity:** warning · **Category:** Architecture & state

Flags `bool` parameters of workspace functions when production calls pass a hard-coded `true` or `false`. Bare booleans like `render(scene, true)` hide intent at the call site and let adjacent flags be silently swapped; an enum names the mode and lets the compiler check it.

## What it catches

- Workspace functions with a `bool` parameter whose production calls (from any workspace crate, via method or path call) pass `true`, `false`, an immutable local bound to one (`let flag = true`), or a constant of the calling crate set to one (`const YES: bool = true`).
- Emits one finding per parameter, pointing at the function definition and listing offending call sites as evidence.

```rust
pub fn render(scene: &Scene, fast: bool) -> u8 { .. }

pub fn frame(scene: &Scene) -> u8 {
    render(scene, true) // flagged
}
```

## Example

```text
warning[bool-literal-argument]: calls of `fx::scene::Scene::draw` pass `false`, `true` for the `bool` parameter `wireframe`, which the call does not name
  --> src/scene.rs:4:12
   |
 4 |     pub fn draw(&self, wireframe: bool) -> u8 {
   |            ^^^^
   = evidence: src/scene.rs:14:27: passes `false`
   = evidence: src/scene.rs:14:47: passes `true`
   = fix: replace `wireframe: bool` of `fx::scene::Scene::draw` with an enum whose variants name both cases, or split `fx::scene::Scene::draw` into two functions named after them
   = legit if: the code around every call already says what `wireframe` means; then add `// korsai-ignore[bool-literal-argument]: <reason>`
```

## How to fix

- Replace the `bool` parameter with a two-variant enum naming both modes (e.g., `enum Quality { Fast, Exact }`).
- If the two branches do distinct work, split the function into two clearly named functions.

## Exemptions & limitations

- **Self-describing names:** Skipped when the function name contains the parameter name (e.g., `set_visible(visible: bool)`).
- **Named values:** Skipped when the local passed has the name of the parameter (`let signed = false; to_ty(interner, signed)`): the call already says what the value means. A constant of that name is still reported.
- **Dynamic & generic values:** Values from parameters, fields, `let mut` locals, comparisons, `cfg!(..)`, non-literal constants (`const FAST: bool = !SLOW;`), and generic parameters instantiated with `bool` are skipped.
- **Cross-crate constants:** Constants defined in another crate (`other_crate::FAST`) are not followed.
- **Tests, macros & indirect calls:** Test calls, external-package macro expansions, closures, and function pointers are skipped; local macro literals are reported only when the call is in the same macro.
- **Trait methods:** Reported at the trait declaration regardless of which implementation the call resolves to.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[bool-literal-argument]: <reason>` for the whole file):

```rust
// korsai-ignore[bool-literal-argument]: <reason>
```
