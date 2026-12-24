# `repeated-logic`

**Profile:** architecture · **Severity:** warning · **Category:** Architecture & state

Finds code that was copied and then changed: functions that are the same but for a few places, code that writes out what an existing function already does, and blocks that several functions share. A bug fixed in one copy stays in the others, and a reader has to compare them line by line to learn what differs. Exact copies of whole functions are reported by [`duplicate-body`](duplicate-body.md).

## What it catches

- **Functions that differ in a few places.** korsai lines up the two bodies and looks at what is left over: a literal, a field, an operator, a type, the function that is called. It reports them only when one function with a few parameters could replace them, and names each difference. Three or more look-alikes are one finding.
- **Code that repeats an existing function.** The body of a function is written out inside another one that could call it. The fix names the call, or asks for a new function when the existing one takes something that the code has no use for.
- **Blocks that functions share.** The same statements in functions that otherwise do different things, a short part of two long functions included, when a function could hold them: it would take few inputs and give back at most one value, or return early with an error or `None`.

```rust
fn above(values: &[f64], limit: f64) -> Vec<usize> {
    let mut found = Vec::with_capacity(values.len() / 2);
    for (index, value) in values.iter().enumerate() {
        if value.abs() > limit { // `below` has `<` here, and the rest is the same
            found.push(index);
        }
    }
    if found.is_empty() {
        found.push(values.len());
    }
    found
}
```

Names of locals do not matter. Neither do the order of independent `let`s, a name for a value that is used once, `if let` against `match`, or the order of operands of `+`, `*`, `&`, `|`, `^`, `==` and `!=` on numbers. Functions are compared with every path and type resolved, so equal text that calls different functions is different code.

## Example

```text
warning[repeated-logic]: `app::shared::minutes`, `app::shared::hours`, `app::shared::days` are the same code but for 2 places
  --> app/src/shared.rs:53:4
   |
53 | fn minutes(text: &str) -> Option<u64> {
   |    ^^^^^^^
   = evidence: here: `app::shared::minutes`, 24 of its 26 expressions are in all of them
   = evidence: app/src/shared.rs:62:4: `app::shared::hours` has `'h'` for `'m'`, `3600` for `60`
   = evidence: app/src/shared.rs:71:4: `app::shared::days` has `'d'` for `'m'`, `86400` for `60`
   = fix: write the code once, as a function in `app::shared` with a `char` for `'m'` / `'h'` and a `u64` for `60` / `3600`, and call it from each
   = legit if: the functions are alike by chance and each will change for reasons of its own; then add `// korsai-ignore[repeated-logic]: <reason>`
```

## How to fix

- For functions that differ in a few places, write one function that takes what differs, and call it from the others or put it in their place.
- For code that repeats a function, call the function. If it is private in another module, make it visible there first. A function that asks for more than the code needs, such as a `reason` that it never reads or a `self` of another type, is not the one to call: move its code into a function that both call.
- For a shared block, extract it into a function in the place that the fix names, which is the closest one that all the functions can use.

## Exemptions & limitations

- **What costs more than it saves:** each difference has a price, a value the least and a step that only one copy has the most. The shared code has to be worth it, so short functions with several differences are left alone, and so are functions that would need more than seven parameters. Code that computes with two types of numbers has to be long, because one function has to settle on one type or take a trait. A line or two that two long functions of different packages have in common are left alone too.
- **Data and glue:** functions that only list values, build structs or hand their arguments on.
- **Order:** code that runs earlier in one copy than in the other counts as the same only when nothing in between can matter: a clock, a lock, a read from a stream, a `Cell`, a `?`, a panic or a change of what it reads keeps the two apart. Two panics do not count: arithmetic that may overflow, and two reads that may both panic and only one of which calls something like `expect`, since the function stops in either order. korsai follows the calls of the workspace's own functions for that and takes functions of other crates to have an effect.
- **Calls:** the fix names a function only when the caller can use it: one of the same library or binary, or of a library that its package depends on, and with no `cfg` that the caller does not have. It writes out arguments that are names, fields or literals, and gives only the name of the function otherwise.
- **Calls of trait methods:** the fix only names a default method when the call is sure to run that body, so not from generic code, for `dyn Trait`, or for a type with a method of its own in its place.
- **Copies that have to stay apart:** two implementations of a trait from outside the workspace, functions whose `cfg`s let a build have either one without the other, or with different code under a `cfg` inside, `#[deprecated]`, `#[target_feature]` and `#[track_caller]` functions, sync and async twins, functions with a `static` of their own that changes, `v1::parse` beside `v2::parse` or `v1_20_2::parse` beside `v1_20_3::parse`, and `&` against `&mut`.
- **No common place:** functions of packages where neither depends on the other and that have no workspace dependency in common.
- **Scope:** production code only; tests, examples, code that a macro wrote and generated files are skipped.
- **Limitations:** the rule compares code, not results: two different algorithms for one thing are not found. A block is not reported when a function could not hold it: it gives back two values or more, or one that borrows from the block, it would have to `break` a loop or return a value from the function around it, it changes a value while it holds a part of it, so that a caller could not lend both, or it has an `unsafe` block, whose safety the code around it has to show.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline at any of the functions with a reason (or `// korsai-ignore-file[repeated-logic]: <reason>` for the whole file):

```rust
// korsai-ignore[repeated-logic]: <reason>
```
