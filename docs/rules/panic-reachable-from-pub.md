# `panic-reachable-from-pub`

**Profile:** architecture · **Severity:** warning · **Category:** Error discipline

Catches panics in production code reachable from a library crate's public API through workspace calls. A finding says that nothing the compiler checks rules the panic out: a check elsewhere in the code may keep it from happening today, and the fix moves that knowledge into a type or a shape the compiler holds. A library cannot know what its caller can tolerate; returning `Option` or `Result` lets callers handle failures instead of crashing.

## What it catches

- **Unwraps & panic macros:** `unwrap`, `expect`, `unwrap_err`, `expect_err` on `Option`/`Result` (including `Mutex::lock` / `RwLock::read`/`write` poisoning); `panic!`, `unreachable!`, `todo!`, `unimplemented!`, `assert!`, `assert_eq!`, `assert_ne!` (including macro expansions).
- **Indexing & panicking std APIs:** `v[i]`, `map[&key]`, `&s[a..b]` (except `[..]` and proven-safe bounds), `split_at`, `copy_from_slice`, `swap`, `chunks`/`windows`/`step_by`, `Vec`/`String`/`VecDeque` `insert`/`remove`/`split_off`/`drain` (except `drain(..)`), `RefCell::borrow`, `Duration::from_secs_f32`/`f64`, and foreign `Index` impls (except `serde_json::Value` reads and safe local `json!({..})`/`Object`/`Null` writes; `Map` indexing still counts).
- **Reachability & grouping:** Roots are exported functions of library targets (excluding dev-only crates), traced through workspace calls, resolved trait impls, and workspace `Index` impls. Reports one finding per `(function, file)`, except workspace `macro_rules!` bodies, which get one finding at the macro body (caller arguments like `must!(value.unwrap())` stay on the caller), and code that a workspace proc macro writes, which gets one finding at the macro's definition. A call that a proc macro writes with the span of a token of its input (`quote_spanned!`) counts as the macro's code when the called name is not written where its span points, and so does indexing whose span does not end with the `]` of an index. A place that a macro compiles into many functions (one impl per tuple arity) is one finding, in the function closest to the public API.

```rust
pub fn parse(text: &str) -> u32 {
    digits(text)
}

fn digits(text: &str) -> u32 {
    text.parse().unwrap()
}
```

## Example

```text
warning[panic-reachable-from-pub]: `app::digits` has a panic the compiler does not rule out (`Result::unwrap`), and the public `app::parse` reaches it
  --> app/src/lib.rs:14:5
   |
14 |     text.parse().unwrap()
   |     ^^^^^^^^^^^^^^^^^^^^^
   = evidence: call path: app::parse -> app::digits
   = evidence: `Result::unwrap` panics on `None` or `Err`
   = fix: in `app::digits`, let a type carry what the code knows: `match` or `let else` on the value instead of unwrapping it, an enum whose variants hold only what each state has instead of an `Option` that one state always fills, a type with only the reachable cases instead of an `unreachable!` arm; where real input can fail it, return the failure as an `Option` or a `Result` and pass it up to `app::parse` (`get`, `checked_*`, `?`)
```

## How to fix

Reshape invariants into types and iterators first so the compiler enforces them—do not replace an index that cannot miss with `.get()` that silently skips or defaults:

| The code knows | The shape the compiler checks |
|---|---|
| two lists have one length (`for i in 0..n { a[i] .. b[i] }`) | `for (x, y) in a.iter().zip(&b)` |
| a position found earlier still points at the item | carry the item (`&T`, `&mut T`) instead of its position, and return it from the function that finds it |
| the slice is not empty (`v[0]`, `&v[1..]` after a check) | `let Some((first, rest)) = v.split_first() else { .. }`, `first()`, or `if let [first, rest @ ..] = v` |
| counts add up to the length (`&v[at..at + n]` in a loop) | take runs off the front with `split_at_checked(n)`, and fail once if the counts do not add up |
| neighbours with one key form a group | `chunk_by` |
| the item to take out is the one that matched (`v.remove(i)`) | `v.extract_if(.., \|x\| ..)` |
| `names[i]` and `prices[i]` describe one thing | one `Vec` of a struct |
| an index into a list the code owns and only grows | an index type that only the `push` adding the item constructs |
| an `Option` is always `Some` in one state | an enum whose variant for that state holds the value |
| a `match` arm is `unreachable!` | a type with only the reachable cases |

An `unwrap` or `expect` on a lookup in a collection (`get`, `last`, `find`, ...) is [`unwrap-on-lookup`](unwrap-on-lookup.md), with a fix for the shape of the lookup; this rule leaves it to that one, and reports it as before (with the same fix) only when `unwrap-on-lookup` does not run.

- Where external input can fail, return `Option`/`Result` and propagate with `?` (`get`, `checked_*`).
- For `Mutex::lock` / `RwLock::read`/`write` poisoning, make the code that runs under the lock unable to panic: check the input before you take the lock, let that code return an error instead of panicking, and send or notify after the guard drops. `expect` on the lock result can stay. Keep `unwrap` only if a holder of the lock panics on purpose and stopping is safer than a read of the broken data.
- Where only `const fn`s compute a constant input (`NonZeroU32::new(LIMIT).unwrap()`), compute it where the compiler checks it: in a named `const` item, which `cargo check` evaluates, or in `const { .. }`, which the build evaluates. `Option::unwrap` and `Option::expect` run in a constant since Rust 1.83 (`const { NonZeroUsize::new(20).unwrap() }`), and `NonZeroU32::MIN` is the one.
- Suppress only for contracts outside the workspace or constants that a function korsai does not know parses at run time (or list that function under `pure` in a crate model), not for checks elsewhere in the code.

### Poisoned locks: the fix follows the code under the guard

A poisoned lock means that an earlier holder panicked while it held the lock. For each `lock()`, `read()` and `write()` call, korsai reads the code that runs while the guard lives, and gathers the sections of one lock from all crates. If nothing in them can panic, the lock is never poisoned and its `unwrap` is not reported, unless an atomic can replace the lock. Otherwise the fix depends on what korsai found:

| What korsai finds in all sections of the lock | The fix |
|---|---|
| A section has a panic the compiler does not rule out: a panic site is inside it, or a workspace function that it calls reaches one | Make the critical section unable to panic: check the input before you take the lock, let that code return an error instead of panicking, and send or notify after the guard drops; `expect` on the lock result can stay. The fix names the holder and the place. |
| No section can panic, and the guarded data is only integers, `bool` and fieldless enums of at most 64 bits in total | The lock is not necessary: pack the fields into one atomic word and change it with `fetch_update`. |
| No section can panic, the guarded data is anything else, and a section has arithmetic that can overflow, which panics in a debug build | Say what an overflow does with a `checked_*`, `saturating_*` or `wrapping_*` method. The finding is then gone. |
| korsai cannot see all the code under the lock | The fix names the reason and the place, then gives the general advice for a poisoned lock. |

The lock is the field of a workspace struct that is not generic and not `pub`, of type `Mutex<T>` or `RwLock<T>` by value. A private function that takes the lock as a `&Mutex<T>` or `&RwLock<T>` parameter counts as a section of the field when it only takes the guard and all of its callers pass that one field. Any other lock behind a reference, an `Arc` or a `static`, a lock that the code passes on, and a lock that is taken in another way than `unwrap`, `expect` or `unwrap_or_else(PoisonError::into_inner)` give the last row.

A section is clean only when every expression is of a kind that cannot panic: reads and writes of `Copy` data, comparisons and arithmetic on primitive types, `if`, `match`, loops that are not `for`, enum constructors, a short list of integer methods, `take`, `replace`, `as_ref` and `as_mut` of an `Option`, `mem::take` of a type of the standard library that is not a hash map or set, `mem::replace`, `mem::swap`, and calls of workspace functions that are clean in the same way. Any other call, a closure, `?`, `.await`, indexing, a value whose drop can run a `Drop` outside the standard library (a `String` or a `Vec<u32>` is fine), an overloaded operator or a guard that is moved, returned or stored gives the last row. The evidence of the finding has one `lock analysis` line with the number of sections and the outcome.

## Exemptions & limitations

- **Out of scope:** Tests, `proc-macro` crates (their panics are build errors of the crate that uses the macro), `#[cfg(debug_assertions)]`, `debug_assert!`, `if cfg!(debug_assertions)`, branches of a literal `if false` (such as the compile-time type check that sqlx's `query!` emits for each bind argument; `if !true`, `const` conditions and `cfg!(..)` conditions other than `debug_assertions` are still analyzed), `const` contexts, disabled `#[cfg]` branches, match arms whose pattern needs a value of an uninhabited type (`__Ignore(_, Never) => unreachable!()`), `static` initializer closures (`LazyLock::new(|| ..)`), and bodies/macros of external crates (user arguments passed into external macros and `core`/`std`/`alloc` macros still count).
- **Functions that never return:** the panicking macro that ends a public function declared to return `!` (`pub fn exists(&self) -> ! { unimplemented!() }`) is not reported unless another function that the public API reaches calls it. A `-> !` function that only forwards to it does not count as such a call. Other panics in such a function are.
- **Constant input:** an `unwrap`/`expect` or a panicking library call whose input is the same on every run is not reported when a function that is not a `const fn` computes it: it fails on the first run or never, and a test that runs the code once shows which. Constant input is built from literals, `const` items and immutable locals bound to constant input (without interior mutability), through built-in operators, struct and tuple literals, `vec!`, stable `const fn`s, `str::parse`, `FromStr`, `From`/`Into`, `TryFrom`/`TryInto`, `ToString`, `ToOwned`, `String::from_utf8`, `CString::new`, and the calls that crate models list under `[panics] pure` (`regex::Regex::new`, `url::Url::parse`, `serde_json::from_str`, `toml::from_str`, `serde_yaml::from_str`). The message of an `expect` does not count. When only `const fn`s compute the input, the finding stays, with the fix to compute it in a constant. Statics, parameters, `mut` locals, closures and other calls (`std::env::var`, `fs::read_to_string`) are input that can differ between runs. A `const` that is itself an `Option` or a `Result` (`WASM_BINARY.expect(..)`, absent when a build leaves the binary out) is reported as before, without the constant fix: a check at compile time would refuse the build that leaves it out.
- **Proven-safe operations:** Many searches, non-empty/length guards, non-zero chunk/window sizes, fixed-size array/newtype indices, equal-length `copy_from_slice` calls, valid `String::truncate` / `str` slice boundaries, finite `Duration` literals, and guarded `unwrap`/`expect` calls are proven safe automatically.

<details>
<summary><b>Proven-safe bounds &amp; checks</b></summary>

- **Searches on the same receiver:** `Ok` of `binary_search` and `Some` of `iter().position`/`rposition` prove `< len` (safe for indexing, `remove`, `swap_remove`, `insert`, `split_at`, `split_off`). `partition_point`, `Err` of `binary_search`, `len - len % n`, `iter()` filtered by `take_while`/`skip_while`/`take`/`skip`/`filter`/`step_by` + `.count()`, and `iter().rposition(..).map_or(v.len(), |i| i + 1)` prove `<= len` (safe for `insert`, `split_at`, `split_off`). Follows immutable bindings, tuple `match` patterns, and one-hop inherent/free search wrappers in the same loop/closure when the receiver is not mutated in between (`VecDeque` `get_mut`/`iter_mut`/`front_mut`/`back_mut`/`swap` and slice methods keep length).
- **Arithmetic on the length:** a bound made of the length of the same place is in bounds: `&s[..s.len()]`, `&s[s.len()..]`, `&s[..s.len().min(n)]`, `&s[..n.min(s.len())]`, `&s[s.len().saturating_sub(n)..]`, `&s[..s.len() / n]`, `&s[s.len() / n..]` and `&x[x.len() % n..]` for a constant `n >= 1`. An index `v[v.len() / 2]` is not (it panics on an empty `v`), nor is `v[i % v.len()]`: the remainder panics on an empty `v`, and korsai does not count a division by zero, so the index stays reported. A `str` is cut this way only at `0` or its length, since another cut can fall inside a character.
- **Non-empty & length guards:** `v[0]`, `&v[1..]`, `&v[..1]`, `v[v.len() - 1]`, and indexed/range/mutating slice/`Vec` calls are safe after `is_empty()`, `len()` comparisons (`==`, `!=`, `<`, `<=`, `>`, `>=`, `match` on `len()`, `len() - k`, `saturating_sub(k)`), `first()`/`last()`/`get(i)` (`Some`/`is_some`/`is_some_and`/`is_none` through `map`/`and_then`/`filter`), early-exiting `if`/`match` guards, `0`, `min`/`clamp`, `for i in 0..v.len()`, `(0..v.len()).filter/map/any/all/find/position/for_each`, `enumerate()` over `iter`/`iter_mut`/`into_iter`, ASCII-byte probes (`bytes[i] == b')'`), and monotonic counters (`i += 1` from a literal). Covers same-length views (`as_bytes`, `as_slice`, single-field `Deref` wrappers, `vec![x; n]`, length-preserving `collect()`), closures capturing immutable bindings, and self-reassignments (`v = &v[1..]`).
- **Fixed-size arrays & windows:** Indices/ranges proven within `[T; N]` (and newtypes forwarding `Index` to an array, e.g. `FixedBytes<32>`, `B256`, `Address`, plus `for` items of constant-`n` `windows(n)`/`chunks_exact(n)` and ratatui `Layout::split` over constant constraint arrays) via literals, evaluated constants, constant arithmetic, fieldless enums, `bool`/`u8`/`u16` widening, `x & MASK`, `x % N`, `x >> k`, `0..b`/`a..=b`, and `enumerate()`.
- **Equal-length `copy_from_slice` & sub-slices:** Safe between matching fixed-size arrays/constant ranges, `get`/`get_mut` sub-slices with matching constant or `start..start + n` / `checked_add(n)?` lengths (including behind `?`/`ok_or`/`ok_or_else`, tuple `if let (Some(..), Some(..))`, and `split_at` halves), or a sub-slice of length `place.len()`.
- **Non-zero sizes & finite durations:** `chunks`/`chunks_exact`/`windows`/`step_by` with non-zero constants, `NonZero::get()`, `max` with a non-zero/positive operand (including widened signed `width.max(1) as usize`), or `Option::filter` (`|&n| n > 0`, `!= 0`, `>= 1`) through `?`/`ok_or`/`ok_or_else`. `Duration::from_secs_f32`/`f64` with non-negative finite float literals/constants `< 1.8e19`, optionally divided by a non-zero unsigned `n`.
- **Strings & `unwrap`/`expect`:** `&s[a..b]` safe when in bounds and on character boundaries (start/end, ASCII byte checks, ASCII `starts_with`/`ends_with`, or `find`/`rfind` matches plus optional `unwrap_or(s.len())` and ASCII pattern length). `String::truncate` safe with `trim_end`/`trim_end_matches`/`trim_ascii_end` length or `s.len()` without intervening mutation. `unwrap`/`expect` safe after `is_some`/`is_some_and`/`is_ok`/`is_ok_and` (or early exit on `is_none`/`is_err`, including `as_ref`/`as_mut`/`take`), on non-empty `first`/`last`/`get(i)`/`iter().max`/`min`/`next`, on `write!` into `String`, or on a `Result` whose error type is uninhabited (`Infallible`, `!`, an empty enum).

</details>

- **Limitations:** No monomorphization (calls via generic bounds, `dyn Trait`, or fn pointers are missed, except functions and closures held in a `const` table, which every function that reads the table reaches); operators, `Deref`, `Drop`, arithmetic overflow, and division by zero are not tracked; trait methods only called externally are not roots unless exported; `#[allow(clippy::..)]`/`#[expect(clippy::..)]` do not silence findings; unmodeled foreign `Index` types (`Vec3`, `Rgba`), multi-hop search wrappers, `rev`/`zip`/`find_map` adapter chains, and loop invariants are not proven safe; `&mut` receiver uses (other than indexing or slice/array methods) invalidate bounds while raw-pointer aliasing is unseen.

## Options

Under `[workspace.metadata.korsai.rules.panic-reachable-from-pub]` (or `korsai.toml`):

- `allow` — opt out of specific panic constructs by project policy:
  - `"expect"` — `.expect("...")` / `.expect_err("...")` with a non-empty reason (`.unwrap()` and empty `.expect("")` are still reported). It also covers the lookups that `unwrap-on-lookup` reports;
  - `"poisoned"` — `Mutex::lock` / `RwLock::read` / `RwLock::write` poisoning unwraps;
  - `"assert"` — `assert!`, `assert_eq!`, `assert_ne!`;
  - `"unreachable"` — `unreachable!` (`todo!`, `unimplemented!`, and `panic!` remain reported);
  - `"panic"` — explicit `panic!` (`todo!` and `unimplemented!` remain reported);
  - `"indexing"` — slice/map indexing (`a[i]`).
- `ignore_error_types` — skip `Result::unwrap` / `Result::expect` sites whose `Err` type matches one of the given paths (supports re-exports, `std`/`core`/`alloc` aliases, and `::*` wildcards).

```toml
[workspace.metadata.korsai.rules.panic-reachable-from-pub]
allow = ["expect", "assert"]
ignore_error_types = ["std::sync::PoisonError"]
```

A crate model (`[workspace.metadata.korsai.models.panics]` or a model file) lists under `pure` the functions whose result depends only on their arguments, so that their `unwrap` on constant input is not reported:

```toml
[workspace.metadata.korsai.models.panics]
pure = ["my_crate::parse_layout"]
```

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[panic-reachable-from-pub]: <reason>` for the whole file):

```rust
// korsai-ignore[panic-reachable-from-pub]: <reason>
```

A panic in the `index` or `index_mut` of an `impl Index` can also be suppressed once, on the `impl Index` block: the comment covers `index` and the `index_mut` of `impl IndexMut` for the same type and index. Code that indexes the type (`defs[id]`) needs no comment of its own.

```rust
// korsai-ignore[panic-reachable-from-pub]: <reason>
impl Index<LocalId> for LocalDefs { .. }
```
