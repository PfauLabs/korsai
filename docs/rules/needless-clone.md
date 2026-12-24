# `needless-clone`

**Profile:** slop · **Severity:** error · **Category:** Ownership

Catches copies of heap data that production code makes although a reference to the original would do. `clone()` is the usual way out when ownership gets in the way, and it compiles, so the extra allocations stay unnoticed: whole tables copied for one lookup, a `String` made to be compared once.

## What it catches

`clone()`, `to_owned()`, `to_string()` on text, `to_vec()`, `to_path_buf()` and `to_os_string()` when the result owns heap memory (`String`, `Vec`, maps, structs that hold them) and one of these holds:

- **The copy is only read.** Nothing keeps, returns or changes it, and the original is not changed, moved or dropped while the copy, or anything borrowed from it, is in use.
- **Only one field of a copied struct is used**, while other fields own heap memory too.

Whether a reference could stand in for the copy is decided on the facts of rustc's own borrow checker, for the function as it is written: two-phase borrows, loops, closures and `.await` included.

```rust
fn save(&mut self) {
    let tables = self.tables.clone(); // reported: `log` is another field
    self.log.save(&tables);
}
```

## Example

```text
error[needless-clone]: `needless_clone::Database::found_other_field_changes` copies `self.tables` only to read it
  --> src/lib.rs:55:22
   |
55 |         let tables = self.tables.clone();
   |                      ^^^^^^^^^^^^^^^^^^^
   = evidence: the copy is a `HashMap<String, Table>`, which owns heap memory
   = evidence: nothing changes, moves or drops `self.tables` while the copy is in use, so the borrow checker accepts a reference
   = fix: borrow it: `let tables = &self.tables;`
   = legit if: the original can change in a way that the borrow checker does not see, such as through FFI; then add `// korsai-ignore[needless-clone]: <reason>`
```

## How to fix

- Borrow the original: `let tables = &self.tables;`, or pass `&self.tables` where the copy went. Code that used the copy by value may need a `*`, such as `server.name == *name`.
- For a struct of which you need one field, copy that field: `self.schema.keys.clone()`.

## Exemptions & limitations

- **Cheap copies:** `Rc`, `Arc`, `Bytes`, channel senders and types without heap memory are never reported.
- **Snapshots:** a copy stays silent when the original, or anything inside it, has interior mutability (`Cell`, `RefCell`, locks, atomics), when it is read through a raw pointer, and when its type, or a type inside it, has a hand-written `Clone` in the workspace that does not hand every field on, such as one that starts with an empty cache.
- **Text and slices:** a `String` made from a `&str` is reported only if everything that takes it takes `&str` too; `names.contains(&name.to_string())` on a `Vec<String>` needs the `String`.
- **Locks:** a copy that lets a lock guard go early is needed, and is not reported.
- **Scope:** production code only; tests, examples, `const fn`, macro expansions and generated files are skipped.
- **Limitations:** copies that are stored, returned or moved into a function are not judged, nor are copies of generic `T: Clone` values. Clippy's `redundant_clone` covers a copy whose original is never used again.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[needless-clone]: <reason>` for the whole file):

```rust
// korsai-ignore[needless-clone]: <reason>
```
