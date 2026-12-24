# `needless-owned-param`

**Profile:** slop · **Severity:** error · **Category:** Ownership

Catches parameters that a function takes by value but only reads, when callers copy heap data to fill them. The `.clone()` at the call looks necessary there, because the signature asks for it; the signature is what needs to change.

## What it catches

A parameter whose type owns heap memory (`String`, `Vec`, `PathBuf`, maps, structs that hold them) in a function that never keeps, returns, changes or passes it on, if at least one production call makes a copy (`clone`, `to_owned`, `to_string`, `to_vec`) only to fill it, and a reference to the original would do there.

```rust
fn is_known(name: String, names: &[String]) -> bool { // reported
    names.iter().any(|known| *known == name)
}

fn check(user: &User, names: &[String]) -> bool {
    is_known(user.name.clone(), names)
}
```

## Example

```text
error[needless-owned-param]: `needless_owned_param::found_text` takes `name: String` but only reads it, and 2 calls copy a value for it
  --> src/main.rs:13:4
   |
13 | fn found_text(count: usize, name: String) -> usize {
   |    ^^^^^^^^^^
   = evidence: src/main.rs:94:35: copies `first` for this call
   = evidence: src/main.rs:94:66: copies `"b"` for this call
   = fix: take `name: &str` and drop the copies at the calls
   = legit if: the function must own the value, such as to wipe a secret when it is done; then add `// korsai-ignore[needless-owned-param]: <reason>`
```

## How to fix

- Take the reference that the finding names and delete the copies at the calls. Calls that give away a value of their own pass `&value`.
- For `Option<String>` take `Option<&str>` and call with `name.as_deref()`.

## Exemptions & limitations

- **Fixed signatures:** methods of traits, functions used as values (`map(parse)`), `extern` functions, and the exported API of libraries that code outside the workspace can use.
- **`impl Trait` results:** skipped, because the iterator or closure would hold the reference.
- **`async fn`:** reported only if every call is awaited on the spot. If one call hands the future to `tokio::spawn`, `join!` or a variable, the function keeps its parameter, because that future may have to own its values.
- **Calls that need the copy:** those that change the copy first, those that change or give away the original in the same call, and copies that serve as a snapshot, as in [`needless-clone`](needless-clone.md).
- **Limitations:** a parameter that is only passed on to another by-value parameter is not reported until that one takes a reference.

## When the finding is wrong

If the finding's `legit if:` holds, suppress above the function with a reason (or `// korsai-ignore-file[needless-owned-param]: <reason>` for the whole file):

```rust
// korsai-ignore[needless-owned-param]: <reason>
```
