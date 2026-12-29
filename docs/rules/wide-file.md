# `wide-file`

**Profile:** architecture · **Severity:** warning · **Category:** Layout

**Off by default.** Turn it on with `enabled = true` or by setting `max_items`.

Flags files that define more than 15 items for the code outside them, or the limit you set. A `models.rs` or `util.rs` that takes in every new type or helper becomes a drawer for unrelated things, and it can do so while it is still too short for `long-file`.

## What it catches

- Non-generated production files with more than `max_items` visible items (15 by default): functions, types, traits, constants and statics with `pub`, `pub(crate)` or `pub(super)`.
- Private items, methods, `pub use`, `pub mod`, items inside an inline module, items that a macro writes, and test code are not counted.

## Example

```text
warning[wide-file]: `src/models.rs` is wide: it defines 16 items that code outside it can use, more than 15
  --> src/models.rs:1:1
   |
 1 | pub struct Cart {
   | ^^^
   = evidence: 14 types and traits: Cart, Coupon, Customer, Address, Payment, Invoice, Order, +7 more
   = evidence: 2 functions: total, discount
   = fix: move the items of `src/models.rs` that belong together into files of their own
   = legit if: the items are one family that reads best in one place, such as a table of constants or the messages of one protocol; then add `// korsai-ignore-file[wide-file]: <reason>` at its top
```

## How to fix

- Give each type a file of its own, or one it shares with the types that belong to it.
- Split a file of helpers by what they work on.

## Options

```toml
[workspace.metadata.korsai.rules.wide-file]
# The most visible items a file can define without a finding (default: 15).
max_items = 5
```

## Exemptions & limitations

- **Families of items:** The rule counts and does not judge whether the items belong together. In the projects used to choose the default, half of the files had at most 2 such items and 95% had at most 13. The types of a protocol or a table of constants can go over the limit for a good reason; suppress the finding in that file.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[wide-file]: <reason>` for the whole file):

```rust
// korsai-ignore[wide-file]: <reason>
```

Because the finding sits at the top of the file, `// korsai-ignore-file[wide-file]: <reason>` anywhere in the file is the usual suppression.
