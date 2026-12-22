# `unwrap-on-lookup`

**Profile:** architecture · **Severity:** warning · **Category:** Error discipline

Flags `unwrap` and `expect` on what a lookup in a collection returns: `map.get(&key)`, `list.last()`, `iter.find(..)`, `iter.position(..)`, `iter.max()`. The `Option` is there because the item can be missing, and the `expect` message says why the author thinks it is not. Almost always a shape of the code lets the compiler hold that instead: a type that is never empty, the `&mut` that `entry` returns, a `match` over an enum instead of a table. Where no such shape exists, because other code puts the key in, the finding points at a real crash path: a key that is not there yet, or no longer.

## What it catches

- `Option::unwrap` and `Option::expect` on a lookup, directly or through `as_ref`, `copied`, `cloned`, `map` or an immutable local: `first`, `last`, `pop`, `front`, `back`, `pop_front`, `first_key_value`, `max`, `min`, `max_by_key`, `reduce`, `iter().next()`; `find`, `find_map`, `position`, `rposition`, `str::find`; `get`, `get_mut`, `get_key_value` and `remove` of `HashMap` and `BTreeMap`. `get` of a slice or a `VecDeque` is an index, not a key: it stays with `panic-reachable-from-pub`, whose fix for indexing fits it.
- All production code: libraries and binaries, whether the public API reaches the code or not. One finding per function, with every lookup in it as evidence. When a public function of a library reaches it, the evidence has the call path.

```rust
fn container(&self, id: &str) -> &Panes {
    self.generated_panes.get(id).expect("a container is laid out before use") // flagged
}
```

## Example

```text
warning[unwrap-on-lookup]: `app::Panes::container` unwraps what a lookup returns (`HashMap::get`): the item is there only because the code says so
  --> src/panes.rs:12:9
   |
12 |         self.generated_panes.get(id).expect("a container is laid out before use")
   |         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   = evidence: `Option::expect` panics when `HashMap::get` finds nothing for the key
   = fix: in `app::Panes::container`, other code puts this key in, and nothing ties the two together: handle a missing key here (`let Some(value) = .. else { return .. }`, or show nothing the way the caller expects), or keep the value with what holds the key (in one struct, or pass the value instead of the key) so the two cannot drift apart
   = legit if: the item is there by a contract of another crate that no type of this code can carry (a framework that registers the key before it calls this code); a check elsewhere in this code is a reason to restructure, not to suppress; then add `// korsai-ignore[unwrap-on-lookup]: <reason>`
```

## How to fix

The fix follows the shape of the lookup:

| The lookup | The fix |
|---|---|
| `first`, `last`, `pop`, `front`, `max`, `min`, `reduce`, `iter().next()` | the collection is never empty: keep that item outside the list (`struct NonEmpty<T> { first: T, rest: Vec<T> }`), or take the list apart where the code knows it is not empty (`split_first`, `[first, ..]`, a `fold` from the first item) |
| `find` or `position` over a range without an end (`(1..).map(..).find(..)`) | a `loop` that counts and `break`s with the value |
| `find` or `position` in a `const` or `static` table | make the key an enum and the table a `match` over it |
| the same, for a row that constants alone pick (`TABLE.iter().find(\|row\| row.id == "features")`) | give the row its own `const`, or find it in a `const` with a `const fn`: a missing row stops the build |
| `find`, `position`, `find_map`, or an end after `filter` | carry the item or the index found the first time instead of searching again |
| `get`, `get_mut` or `remove` of a key that the function put in or looked up before | the `&mut` from `entry(key).or_insert(..)`, or `if let Some(..) = map.get_mut(&key)` instead of a check and a second lookup |
| `get`, `get_mut` or `remove` of a key that other code put in | handle a missing key here, or keep the value with what holds the key |

## Exemptions & limitations

- **Not lookups:** `next` on an iterator that the code keeps (`let mut it = v.iter(); .. it.next().unwrap()`) is a step of a walk, which `zip` or the value of a `peek` replaces; it stays with `panic-reachable-from-pub`, like every other `unwrap`. `text.split(..).next()` is not reported at all: a text without the separator is its own first item.
- **Constant input** (`TABLE.first().unwrap()` where only `const fn`s compute the input) and lookups that a workspace `macro_rules!` writes stay with `panic-reachable-from-pub`.
- **Seen before:** a key counts as put in or looked up by the same function when a call of `insert`, `entry`, `contains_key`, `get`, `iter`, `keys`, `push` and the like on the same place (`self.items`, a local) comes before the lookup in its body. A check in a caller does not count: the fix is then the one for a key that other code puts in.
- **Allowed `expect`:** `allow = ["expect"]` under `[rules.panic-reachable-from-pub]` accepts an `expect` with a non-empty reason here too; `unwrap` and `expect("")` are still reported.
- **Tests and generated files** are skipped.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[unwrap-on-lookup]: <reason>` for the whole file):

```rust
// korsai-ignore[unwrap-on-lookup]: <reason>
```

A panic in the `index` or `index_mut` of an `impl Index` can also be suppressed once, on the `impl Index` block: the comment covers `index` and the `index_mut` of `impl IndexMut` for the same type and index. Code that indexes the type (`defs[id]`) needs no comment of its own.

```rust
// korsai-ignore[unwrap-on-lookup]: <reason>
impl Index<LocalId> for LocalDefs { .. }
```
