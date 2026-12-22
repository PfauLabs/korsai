# `forwarding-wrapper`

**Profile:** architecture · **Severity:** warning · **Category:** Dead & hollow layers

Catches one-field tuple structs whose visible methods only forward to the inner field and that enforce no invariant. Removes hollow newtypes that pile up boilerplate forwarding methods without constraining values.

## What it catches

```rust
pub struct Ids(Vec<u32>);

impl Ids {
    pub fn len(&self) -> usize { self.0.len() }
    pub fn push(&mut self, id: u32) { self.0.push(id) }
}

impl From<Vec<u32>> for Ids {
    fn from(ids: Vec<u32>) -> Self { Ids(ids) }
}
```

Reports one finding per type when all of these hold:

- **At least one visible forwarder:** A `pub`/`pub(crate)`/`pub(super)` method whose body is one call on `self.0` (or its field) forwarding parameters unchanged—including std/external functions like `Vec::len`. `.clone()`, same-type `as`, and `+ 0` do not hide forwarding.
- **No other visible method does real work:** Every non-constructor visible method is a single expression over `self.0` (literals, constants, operators, casts, `Self` constructors, or field/method chains from `self.0`). Multi-statement bodies, control flow (`if`, `match`, loops, `?`), closures, calls not on `self.0` or `Self` constructors (`norm(&self.0)`, `self.bits() & 3`), or combining with parameters/`self`/locals/statics count as work.
- **Unchecked construction & no validation:** Constructible from any value via a visible field, unchecked visible constructor, or unchecked `impl From<_>` (anywhere in the workspace), and no function on the type checks input (branches `if`/`match`/`assert!`, returning `None`/`Err`, `Option<Self>`/`Result<Self, _>` constructor, `TryFrom`, `FromStr`, or checked `From::from`; `?`, `.await`, and `for` loops do not count).

## Example

```text
warning[forwarding-wrapper]: `fx::ids::Ids` only forwards to its field and holds no invariant
  --> src/ids.rs:1:12
   |
 1 | pub struct Ids(Vec<u32>);
   |            ^^^
   = evidence: forwards `Ids::len` → `alloc::vec::Vec::len`, `Ids::push` → `alloc::vec::Vec::push`
   = evidence: built without a check by `From`
   = evidence: no function of it branches on or rejects its input
   = fix: delete `fx::ids::Ids` and use the type of its field directly, or make `fx::ids::Ids` hold an invariant: a private field and a constructor that rejects bad input
   = legit if: `fx::ids::Ids` keeps apart values that mean different things, such as a unit or an id, or exists to implement a trait of another crate for its field; then add `// korsai-ignore[forwarding-wrapper]: <reason>`
```

## How to fix

- Delete the wrapper and use the field's type directly.
- Or enforce an invariant: make the field private and add a validating constructor (e.g., `Port::try_new` rejecting `0`).

## Exemptions & limitations

- **Relation to [`pass-through-layer`](pass-through-layer.md):** Newtypes reported here are omitted from `pass-through-layer` so each type gets one finding; other newtypes (e.g., checked wrappers forwarding a full workspace API) remain under `pass-through-layer`.
- **Tuple structs only:** Single-named-field structs (`struct Ids { ids: Vec<u32> }`) are not checked.
- **Semantic newtypes & trait impls:** Unchecked unit/id wrappers (`Meters(f64)`, `UserId(u64)`) and newtypes written to implement an external trait while also forwarding are reported—suppress with a reason.
- **Constructors that change their input:** A constructor or `From` that changes its parameter (`ids.sort()`, `limit += 1`) or builds from a changed copy (`trim`, `to_lowercase`, `clamp`, `max` and the like) makes the wrapper hold values of one form, so it is not reported. A changed copy that is not stored (`log(name.trim()); Self(name)`) does not count. Changes made by other functions (`Self(normalize(name))`) are not seen.
- **Local analysis limits:** Calling another method on `self` counts as work even if trivial (`(self.bits() & 3) as u8`); checks inside helper functions, free-function constructors, and module-local struct literals are not seen.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[forwarding-wrapper]: <reason>` for the whole file):

```rust
// korsai-ignore[forwarding-wrapper]: <reason>
```
