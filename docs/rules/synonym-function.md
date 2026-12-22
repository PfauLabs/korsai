# `synonym-function`

**Profile:** architecture · **Severity:** warning · **Category:** Architecture & state

Catches duplicate inherent getters reading the same field the same way, and duplicate functions across the workspace forwarding identically to the same callee. Prevents split call sites and spares readers from verifying whether two names behave identically.

## What it catches

```rust
impl Q {
    pub fn bits(&self) -> u8 { self.bits }
    pub fn direct_bits(&self) -> u8 { self.bits }
}
// Or across crates:
// app:  pub fn direct_bits(q: &Q) -> u8 { q.bits() }
// tool: pub fn raw_bits(q: &model::Q) -> u8 { model::Q::bits(q) }
```

- **Synonym getters:** Two or more inherent `&self` getters on one type returning the same field in the same mode—copy (`self.bits`, `self.name.clone()`) vs borrow (`&self.name`, `self.name.as_str()`). `return`, `let` bindings, and `.clone()` do not change the mode.
- **Synonym forwarders:** Two or more free functions (or inherent methods on the same type) anywhere in the workspace whose body is one identical call (same target, generic arguments, parameter positions, receiver field path, and parameter types). `.clone()`, same-type `as`, and `+ 0` do not distinguish calls. Forwarders that are also getters are compared as getters only.

## Example

```text
warning[synonym-function]: `Q::bits`, `Q::direct_bits` all read the field `bits` the same way
  --> src/q.rs:11:12
   |
11 |     pub fn bits(&self) -> u8 {
   |            ^^^^
   = evidence: here: `Q::bits` reads `bits`
   = evidence: src/q.rs:15:12: `Q::direct_bits` reads `bits`
   = fix: keep one of `Q::bits`, `Q::direct_bits` on `fx::q::Q` and have callers use it; delete the others
```

Cross-crate forwarder synonyms:

```text
warning[synonym-function]: `direct_bits`, `raw_bits` all call `model::Q::bits` the same way
  --> app/src/lib.rs:3:8
   |
 3 | pub fn direct_bits(q: &Q) -> u8 {
   |        ^^^^^^^^^^^
   = evidence: here: `direct_bits` calls `model::Q::bits`
   = evidence: tool/src/lib.rs:1:8: `raw_bits` calls `model::Q::bits`
   = fix: keep one of `direct_bits`, `raw_bits`, or call `model::Q::bits` directly; change the callers of the others and delete them
```

## How to fix

- Keep one name, update callers of the duplicates (or call the underlying callee directly), and delete the rest.
- **Autofix:** For getters, `korsai fix` keeps an exported getter first, then one matching the field name, then the most called; it rewrites callers, deletes the duplicates, and rolls back if the workspace stops compiling. Forwarders are left for a human.

## Exemptions & limitations

- **Excluded items:** Trait impl methods, getters on different types, distinct access modes (`get`/`get_mut`/`into_inner`, copy vs borrow, or `self.limit` vs `self.limit.unwrap()`), forwarders passing literals or computed arguments (`self.get(0)`), entry points that go by their name (`#[proc_macro]`, `#[proc_macro_attribute]`, `#[proc_macro_derive]`, `#[no_mangle]`, `#[export_name]`), and stubs whose body only panics (`unimplemented!()`, `todo!()`).
- **Comparison scope:** Forwarders are compared only against other forwarders of the same kind (free vs same-type method), never against the callee itself (`self.bits()` beside getter `bits` is not reported).
- **Getter matching limits:** Trivial computation (`self.bits + 0`, `self.bits as u8`) escapes getter matching; conversely, return types are not compared, so non-computing adapters (`&self.hint` vs `self.hint.as_deref()`) can match even when returning different values.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[synonym-function]: <reason>` for the whole file):

```rust
// korsai-ignore[synonym-function]: <reason>
```
