# `test-only-api`

**Profile:** slop · **Severity:** error · **Category:** Tests

Catches library items that exist only for tests—either gated by a dev-only feature or exported under `#[cfg(test)]` for other modules. Test-only backdoors widen production APIs, let tests exercise unreachable states, and multiply feature build configurations.

## What it catches

- **Dev-only feature items:** Non-private items gated by a feature that only `[dev-dependencies]` entries enable, so no production build compiles them.
- **Cross-module `#[cfg(test)]` exports:** Crate-exported `#[cfg(test)]` items used by tests outside their own module.

```toml
# crate `app`
[dependencies]
core-lib = { path = "../core" }
[dev-dependencies]
core-lib = { path = "../core", features = ["test-support"] }
```

```rust
// crate `core-lib`
impl Engine {
    #[cfg(feature = "test-support")]
    pub fn replace_state(&mut self, state: State) {
        self.state = state;
    }
}
```

## Example

```text
error[test-only-api]: `core_lib::engine::Engine::replace_state` exists only for tests: its feature `test-support` is switched on only by dev-dependencies
  --> core/src/engine.rs:19:12
   |
19 |     pub fn replace_state(&mut self, state: State) {
   |            ^^^^^^^^^^^^^
   = evidence: `Engine::replace_state` compiles only with the feature `test-support` of `core_lib`
   = evidence: only `[dev-dependencies]` entries switch `test-support` on; no production build has it
   = fix: test through the production API of `core_lib` and delete `Engine::replace_state`, or move it into a crate that only `[dev-dependencies]` name
```

## How to fix

- Test through the production API and delete the test-only helper.
- Move shared builders or fixtures into a dedicated crate named only by `[dev-dependencies]`, or into a crate-internal `#[cfg(test)]` module.

## Exemptions & limitations

- **Allowed test helpers:** Packages named only by `[dev-dependencies]`, features also enabled by at least one production dependency edge or named in the `required-features` of a `[[bin]]` target, and crate-internal `#[cfg(test)]` items (`pub` in a private module, `pub(crate)` items/methods/fields used for white-box unit tests).
- **Ungated test-only items:** Items without a feature or `#[cfg(test)]` gate that only tests use are reported by [`unwired-code`](unwired-code.md), not this rule (`#[doc(hidden)]` affects neither).
- **Limitations:** The feature graph is the union across the workspace (any production edge makes a feature non-dev-only everywhere); a feature requested only by an optional dependency counts as enabled.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[test-only-api]: <reason>` for the whole file):

```rust
// korsai-ignore[test-only-api]: <reason>
```
