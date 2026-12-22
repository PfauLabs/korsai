# `field-leak`

**Profile:** architecture · **Severity:** warning · **Category:** Architecture & state

Flags struct fields that code outside the owning type mutates or receives mutable access to. Letting callers edit fields directly breaks encapsulation, prevents the struct from enforcing invariants, and couples callers to its internal layout.

## What it catches

- Struct fields mutated from outside the owning type—either directly on `pub` fields or through `&mut` accessors.
- A setter that only stores its argument (`fn rewind(&mut self, at: usize) { self.offset = at }`) while other code reads the field: callers then decide its value. The message says that the field "is set from outside" and names the setter.
- Reports external access sites alongside other leaked and encapsulated fields on the same struct.

## Example

```text
warning[field-leak]: `RunQueue::items` is known outside `RunQueue`: 2 places in 1 module
  --> src/sched/policy.rs:7:11
   |
 7 |     queue.items.push(task);
   |           ^^^^^
   = evidence: used here by `runqueue::sched::policy::admit`
   = evidence: src/sched/policy.rs:12:22: used by `runqueue::sched::policy::next`
   = evidence: also known outside: head
   = evidence: kept: limit
   = fix: make `RunQueue::items` private and move the code in `runqueue::sched::policy::admit`, `runqueue::sched::policy::next` that uses it into methods of `RunQueue`
   = legit if: `RunQueue` is plain data with no invariant tying `RunQueue::items` to its other fields; then add `// korsai-ignore[field-leak]: <reason>` to the field at src/queue/ring.rs:2:16
```

## How to fix

- Make the field private and move the mutation logic into a method on the owning type.
- Use consuming builders (`mut self -> Self`) or read-only accessors when callers need controlled construction or inspection.

## Exemptions & limitations

- **Skipped automatically:** CLI argument structs (`clap` derives), scalar enums, `Option<scalar>` fields, derived impls, and standard adapters (`get_mut`, `into_inner`).
- **Generated files:** uses in them do not count; uses in handwritten code of the same field still do.
- **Plain data:** a struct is reported only when a method of its own works with its fields and at least one field stays inside: it has no `pub` of any kind (or `pub(self)`), and nothing outside changes it through a method either. One without methods, or with every field open, is data to korsai.
- **Visibility:** `pub`, `pub(crate)` and `pub(super)` make no difference, only the uses do. A private field used in its own module is not a leak.

## When the finding is wrong

If the finding's `legit if:` holds, suppress it with a reason on the field, which covers every use of it (a comment on the use that the finding points at works too, and `// korsai-ignore-file[field-leak]: <reason>` covers the whole file):

```rust
pub struct Input {
    // korsai-ignore[field-leak]: <reason>
    offset: usize,
}
```
