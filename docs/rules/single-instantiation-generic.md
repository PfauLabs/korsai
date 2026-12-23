# `single-instantiation-generic`

**Profile:** architecture · **Severity:** warning · **Category:** Dead & hollow layers

Catches type parameters of workspace functions or types that production code fills with only one concrete type. Removes speculative generic complexity, trait bounds, and signature noise when no second type exists.

## What it catches

```rust
struct Node { id: u32 }
struct ListShape<N> { item: Box<N> }

fn run() -> u32 {
    let shape: ListShape<Node> = ListShape { item: Box::new(Node { id: 1 }) };
    shape.item.id
}
```

- **Whole-workspace type tracking:** Collects explicit and inferred type arguments across production code (including binaries and examples) from calls, expressions, struct literals, `let` annotations, signatures, fields, consts/statics, type aliases, and `impl` headers, following pass-through generic chains (`fn wrap<T>(x: T) { relay(x) }`).
- **Trivial & test arguments:** `PhantomData`, fieldless/variantless markers filling no other parameter (unless the parameter is bounded by a trait with associated types or constants, such as `R: Request` with `Request::METHOD`), and `()`/`!` on type parameters do not count beside a real type (on functions, `()` counts as real; parameters filled only by one of these are still reported). Concrete types supplied directly by tests, `#[cfg(test)]`, or `[dev-dependencies]`-only crates count as a second type, except fieldless test fakes (named in evidence).

## Example

```text
warning[single-instantiation-generic]: type parameter `N` of `fx::ListShape` takes one type only, `Node`
  --> src/main.rs:5:18
   |
 5 | struct ListShape<N> {
   |                  ^
   = evidence: production code gives `N` of `fx::ListShape` only `Node`: at src/main.rs:26:34
   = evidence: production code gives the parameter an argument directly in 1 place
   = fix: replace `N` with `Node` in `fx::ListShape` and delete the parameter
   = legit if: the parameter is an extension point that a second type fills soon, or that crates outside this workspace fill; then add `// korsai-ignore[single-instantiation-generic]: <reason>`
```

## How to fix

- Replace the type parameter with the single concrete type and delete the parameter and its bounds.
- If `tests also use` names test-only types, migrate those tests to the production type (or a fixture built from it); keep and suppress if the extra type is a legitimate empty host for a kernel trait or a real second type is planned.

## Exemptions & limitations

- **Publishable libraries:** A library that another Cargo project of the same repository, outside the workspace, builds by path counts as publishable.
- **Exempt parameters:** Parameters filled at least once by unnameable types (closures, `impl Trait`), exported publishable-library items (and parameters they forward), traits/trait methods/trait impls, argument-position `impl Trait`, `impl`-block parameters (reported on the type instead), lifetimes, and const parameters.
- **Skipped patterns:** Parameters naming only an `Fn*` bound's return type, parameters bounded by a workspace trait with 2+ production impls, and parameters with no bound beyond `Sized`/`Copy` used only as a type argument to an external type and never named in the body.
- **Analysis limits:** Wrapped generic arguments (`&T`, `Vec<T>`) are not followed and go unreported (only bare `relay::<T>` is followed); instantiations inside dependencies, items inside function bodies, and inactive `cfg`/feature/target builds are not seen. Split `impl` blocks of one type share parameters.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[single-instantiation-generic]: <reason>` for the whole file):

```rust
// korsai-ignore[single-instantiation-generic]: <reason>
```
