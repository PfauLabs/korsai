# `single-impl-trait`

**Profile:** slop · **Severity:** error · **Category:** Dead & hollow layers

Catches internal traits with zero or one effective production implementation and no test double. Removes pointless indirection, generics, and speculative "for testability" traits that no test implements.

## What it catches

Applies to internal traits (in binaries, `publish = false` crates, or traits unreachable from a publishable crate's API):

- **Zero or one implementation:** Traits with no production `impl`, or one production `impl` and no test double.
- **Monomorphic multi-impl traits:** Traits with multiple production `impl`s and no test double when production code reaches at most one `impl` (via trait-method calls, `Self`-typed calls, or bound sites) or every bound site (`T: Trait`, `impl Trait` argument, or `dyn Trait` coercion, including forwarded generics) receives the same `Self` type.
- **Meaningful bounds only:** A `T: Trait` bound counts only if `T` reaches a trait call (directly or through a forwarded generic) or a `dyn Trait` coercion; dummy bounds like `fn touch<T: Trait>(_: &T)` do not count.
- **Fieldless dummies excluded:** A fieldless type that fills only the trait's bound sites and whose methods only give a constant (dummy, no-op, or empty host) does not count beside a real type; one whose methods do work, such as a parser, does. With `count_test_impls = true`, types that test code passes to bound sites or coerces to `dyn Trait` count too, also when the type itself is declared in production code.

## Example

```text
error[single-impl-trait]: trait `shop::adapters::Directory` has only 1 implementation and no test doubles
   --> src/adapters.rs:113:11
    |
113 | pub trait Directory {
    |           ^^^^^^^^^
    = evidence: one production type implements `shop::adapters::Directory`, and no test implements it
    = fix: use the implementing type directly, move the methods of `shop::adapters::Directory` into its inherent `impl`, and delete the trait
    = legit if: a second implementation is planned soon, or the trait marks a boundary that other crates or a test double will fill; then add `// korsai-ignore[single-impl-trait]: <reason>`
```

Multi-impl trait whose bound sites receive only one type:

```text
error[single-impl-trait]: trait `fx::Shape` has 2 implementations, but every bound site gets only `Circle`
  --> src/main.rs:1:7
   |
 1 | trait Shape {
   |       ^^^^^
   = evidence: production code fills 2 bound sites that name `fx::Shape` with `Circle` only (the first at src/main.rs:25:13); the other implementations are called directly or not at all
   = fix: take `Circle` at those sites, move the methods of `fx::Shape` into inherent `impl`s of the types that implement it, and delete the trait
   = legit if: the other implementations fill these sites in code korsai does not see (tests, other features, crates outside the workspace, macro output), or the trait is a world view a kernel takes as `&W` and its other implementation is the crate's one empty host, a shape that a project rule can allow; then add `// korsai-ignore[single-impl-trait]: <reason>`
```

## How to fix

- Delete traits with no implementations.
- Replace single-implementation (or monomorphically used) traits with concrete types and inherent `impl`s; re-introduce the trait when a second implementation or test double exists.
- Suppress intentional extension points with a reason.

## Options

```toml
[workspace.metadata.korsai.rules.single-impl-trait]
# Count test doubles and test bound-site types as extra implementations (default: true).
count_test_impls = true
# Where `Self` must live to count: "trait-crate" (default; other-crate impls exempt as extension traits) or "workspace" (only external-crate impls exempt).
self_scope = "trait-crate"
```

## Exemptions & limitations

- **Publishable libraries:** Public traits of publishable library crates are exempt. A library that another Cargo project of the same repository, outside the workspace, builds by path counts as publishable.
- **Macro-written traits:** A trait that a macro writes, including one a proc macro gives the span of a token of its input, is exempt.
- **Framework `dyn` traits:** A trait that a framework takes as `dyn Trait` only is exempt, because its one implementing type cannot stand in for it. korsai knows the subtraits of `salsa::Database`; add others with `[workspace.metadata.korsai.models.single_impl] dyn_supertraits = ["my_crate::Host"]`.
- **Extension & generic impls:** Impls for another crate's type (including `()` and `std` types, governed by `self_scope`) and generic impls (`impl<V: Bound> Trait for Wrapper<V>`) exempt the trait; a generic trait (`Handler<M>`) implemented multiple times for one type counts each impl.
- **Unfollowable multi-impl sites:** Skipped when multi-impl traits use associated-type bounds, return-position `impl Trait`, non-parameter bounds, bounds on trait impls or exported publishable items, unnameable `dyn Trait` coercions, test doubles under `count_test_impls = true` (bound-site types track production only), or direct calls reaching 2+ impls with no bound sites.
- **No monomorphization:** Calls through `T: Trait` reach types filling `T`, not calls inside monomorphized bodies, and derive/macro-only callers look unreached; traits with associated types or constants treat all impls as reached.
- **Active `cfg` only:** Impls behind inactive `#[cfg]` flags (e.g., `wasm32`) are invisible; suppress with a reason.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[single-impl-trait]: <reason>` for the whole file):

```rust
// korsai-ignore[single-impl-trait]: <reason>
```
