# `module-cycle`

**Profile:** architecture · **Severity:** warning · **Category:** Architecture & state

Flags sibling modules within a package that depend on each other in a cycle. Cyclic modules cannot be understood, tested, or moved independently, and accumulate silently when features reach across boundaries.

## What it catches

- Sibling modules of the same package forming a dependency circle through behavior or values (function calls, constants, constructors).
- Reports the cycle members, each edge's item count, and the thinnest edge to cut.

## Example

```text
warning[module-cycle]: 2 modules in `net` use each other in a circle
  --> src/kinds.rs:10:21
   |
10 |         (backlog <= BACKLOG_MOST).then_some(Stream {
   |                     ^^^^^^^^^^^^
   = evidence: members: kinds, socket
   = evidence: `kinds` uses `socket` by 1 item: BACKLOG_MOST
   = evidence: src/socket.rs:6:5: `socket` uses `kinds` by 1 item: Stream::new
   = evidence: circle: kinds -> socket, socket -> kinds
   = fix: cut the circle where it is thinnest: `kinds` uses `socket` only through `BACKLOG_MOST`, so move that into a module both can use, or merge the modules
   = legit if: the modules are one unit split into files and none is used on its own, such as a recursive grammar or a walk over a syntax tree; then add `// korsai-ignore[module-cycle]: <reason>` to the `mod` item of one of them, such as src/lib.rs:1:1
```

## How to fix

- Move the shared items into a lower module that both modules depend on.
- Merge the modules if they form a single cohesive unit.
- Invert one dependency by passing a value or callback in instead of reaching out.

## Exemptions & limitations

- **Type-only mentions:** Pure type mentions in signatures do not create a cycle edge.
- **Intentional cycles:** Emitted as a warning because well-designed crates sometimes use intentional cycles (e.g., `serde_json`'s `Value`/`Map`/`de`/`ser`, `jiff`'s civil date/time types, or the `grammar` modules of rust-analyzer's parser). korsai reports them all: from the code alone, a recursive grammar looks the same as modules that grew into each other.
- **Split with `impl-away-from-type`:** Calls from a type's module into a method written in a sibling module are not counted here; `impl-away-from-type` flags that `impl` and names any cycle moving it would close.
- **Disabled `cfg`:** Cycles involving only items compiled under inactive `cfg` flags are not seen.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason. The comment works at the reported use and on the `mod` item of any module in the cycle; one is enough. `// korsai-ignore-file[module-cycle]: <reason>` works too, in the file of the reported use or in one with such a `mod` item:

```rust
// korsai-ignore[module-cycle]: the grammar is recursive
mod expressions;
mod patterns;
mod types;
```
