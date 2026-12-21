# `fake-implementation`

**Profile:** slop · **Severity:** error · **Category:** Dead & hollow layers

Catches production-reachable functions that ignore their parameters, return a constant "success" value, and carry a placeholder comment. Unlike `todo!()`, these silent stubs compile and pass happy-path or mocked tests while the feature does not exist.

## What it catches

```rust
pub fn charge(&self, amount_cents: u64, card: &Card) -> Result<Receipt, PayError> {
    // In a real implementation, this would call the payment provider.
    Ok(Receipt::default())
}
```

- **Reachable with non-`self` parameters:** Uses `unwired-code` reachability (unreachable functions are left to that rule) and requires at least one parameter besides `self`.
- **Constant "success" body:** After ignoring comments, `let _ = param;` / `_ = param;`, and print/logging macros (`println!`, `eprintln!`, `dbg!`, `log`/`tracing` macros and spans, matched by macro origin), the body is `Ok(())`, bare `""`, or bare/`Ok(..)` of `Default::default()`/`T::default()`, `Vec::new()`, `vec![]`, `String::new()`, `HashMap::new()`, `BTreeMap::new()`, `HashSet::new()`, `BTreeSet::new()`, `Some(T::default())`, `None`, `true`, `false`, `0`, `0.0`, `serde_json::Value::Null`, a constant `json!({...})` / `json!([...])` expansion, or a pure constant struct literal (every field is a constant literal, empty constructor, `String::from("...")`, `"...".into()`, etc.). Parameters only logged count as ignored.
- **Placeholder marker required:** Either a comment inside or directly above the function (doc comments included) matches whole words (case-insensitive): `in a real ...`, `would normally`, `not (yet) implemented`, `placeholder(s)`, `simulated`, `simulate the/a/an`, `for now`, `stub(s)`, `stubbed`, `mock(ed)`, `dummy`, `fake(d)`; `in production` paired with `would`/`should`/`will`/`needs`; or uppercase `TODO`/`FIXME` or any-case `todo:`/`fixme:`; or a returned constant string contains an unambiguous placeholder phrase (`not implemented`, `not yet implemented`, `not wired`, or `unimplemented`). Substrings (`simulation`, `mockup`, `stubborn`), lowercase `todo`, and standalone `in production` do not match.

## Example

```text
error[fake-implementation]: `stub_fake::send_email` ignores `to`, `subject`, `body` and always returns `Ok(())`
  --> src/main.rs:55:8
   |
55 | pub fn send_email(to: &str, subject: &str, body: &str) -> Result<(), AppError> {
   |        ^^^^^^^^^^
   = evidence: its comment calls it a placeholder: "In a real implementation, this would talk to the SMTP relay."
   = fix: implement `stub_fake::send_email` so that it uses `to`, `subject` and `body`; until then, make the placeholder fail loudly with `todo!()` or an error
   = legit if: returning `Ok(())` is the intended behavior, such as a deliberate no-op; then reword the comment to say so instead of calling it a placeholder, or add `// korsai-ignore[fake-implementation]: <reason>`
```

## How to fix

- Implement the function so it uses its parameters.
- If deferred, fail loudly with `todo!()`, `unimplemented!()`, or a returned error.
- For deliberate no-ops, drop the placeholder wording (`// no-op: writes are unbuffered`) or name the type explicitly (`NoopNotifier`).

## Exemptions & limitations

- **Non-silent, default, and uncommented bodies:** `todo!()`/`unimplemented!()`, empty `()` bodies, trait default methods, trait impl methods overriding a default body, trait impls for non-struct/enum/union types (`()`, `!`, primitives), and constant bodies without a placeholder comment are not reported.
- **Named no-ops & doubles:** Functions, `impl` self types, or implemented traits containing whole words `noop`/`no_op`, `nop`, `null`, `dummy`, `mock`, `fake`, `stub`, `disabled`, or `void` are exempt.
- **Target & negated `cfg`s:** Items under target `cfg`s (`unix`, `windows`, `target_os`, `target_arch`, `target_family`, `target_env`—including positive gates, since the counterpart is compiled out) or `not(..)` other than `not(test)` are exempt; plain feature gates (`#[cfg(feature = "live")]`) are still checked. `#[cfg(test)]`, test/bench/example targets, and macro-generated functions (including `#[async_trait]`) are skipped.
- **Heuristic limits:** Non-constant fakes (calling helpers, sleeping, reading `self`) are not caught; deliberate comments using marker words like `"for now"` still trigger.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[fake-implementation]: <reason>` for the whole file):

```rust
// korsai-ignore[fake-implementation]: <reason>
```

Rewording the comment so it no longer calls the body a placeholder also silences this rule and is preferred for deliberate no-ops.
