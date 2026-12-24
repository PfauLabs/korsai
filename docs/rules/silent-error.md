# `silent-error`

**Profile:** slop · **Severity:** error · **Category:** Error discipline

Catches production code that throws away a `Result` error without propagating, handling, or explaining it. Silenced errors let the happy path compile and pass tests while real failures vanish without a trace.

## What it catches

- `let _ = <expr returning Result>;` and `.ok();` used as a statement.
- A dropped `PoisonError`: `if let Ok(g) = m.lock()` or `if let Some(g) = m.lock().ok()` without `else`, `let _ = m.lock();`, and the same for `RwLock::read` and `RwLock::write`.
- `.unwrap_or(..)`, `.unwrap_or_default()`, and `.unwrap_or_else(|_| ..)` on a `Result` (except when returning `Err(..)`).
- `Err(_) => {}` (or default/constant) match arms, and `if let Ok(..)` without an `else` for I/O, network, database, and parse errors.

```rust
pub fn save(config: &Config) {
    let _ = fs::write("config.toml", config.to_string()); // the write may fail unnoticed
}
```

## Example

```text
error[silent-error]: `col_locations::arm_dropped` silently discards errors: `Err(_) => return Default::default()`
  --> src/lib.rs:28:9
   |
28 |         Err(_) => return Default::default(),
   |         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
   = evidence: `Err(_) => return Default::default()` drops a `FetchError` without returning, logging or explaining it
   = fix: in `col_locations::arm_dropped`, replace `Err(_) => return Default::default()` with `?` or real handling; where dropping an error is right, say why in a comment on that line
   = legit if: every error dropped here cannot happen or does not matter, such as best-effort cleanup; then add `// korsai-ignore[silent-error]: <reason>`
```

## How to fix

- A `PoisonError` means another holder panicked under the lock and the data it guards may be half updated. Do not drop it: make the code under the lock unable to panic, then propagate the error or stop.
- Propagate the error with `?` and let the caller decide.
- Handle it: retry, turn it into a domain error, or fall back with logging.
- If discarding is genuinely right (best-effort cleanup, closed shutdown channel), document why inline.

## Exemptions & limitations

- **Benign idioms:** `Drop` impls and functions that production code calls only from them (directly or through other such functions, unless code outside the workspace can call them), tests (including dev-only test-support crates and dev-only features), `Infallible` and other error types without values (an empty enum), `fmt::Error`, `TryFromIntError`, `SystemTimeError`, `chrono::OutOfRangeError`, `VarError`, `AccessError` (`std`/`tokio`), `OnceLock::set` / `OnceCell::set` / `SetOnce::set`, `rustls::crypto::CryptoProvider::install_default`, `EnvFilter::try_from_default_env` / `try_from_env`, `Vec::remove` / `swap_remove` of a stored `Result`, `handle.abort()` followed by `let _ = handle.await`, `tokio::time::timeout` around `Notify::notified` or `CancellationToken::cancelled`, `SendError`/`TrySendError`, `flush()`, `stdout`/`stderr` writes, fallbacks directly inside `log::*`/`tracing::*` macros, `.unwrap_or(Err(..))`/`.unwrap_or_else(|_| Err(..))`, and `r.as_ref().map(..).unwrap_or*` (including field projections like `p.read.as_ref()...`) when the same place is handled later in the block.
- **Crate Models:** Built-in models in `models/` classify additional benign and strict error types; extend them under `[workspace.metadata.korsai.models.silent_error]` with `normal_err_types` and `strict_errors`.
- **Logged discards & non-strict `if let Ok`:** Discards that log first at any level (`.map_err(|e| warn!(..)).unwrap_or_default()`, `.inspect_err(..).ok();`, `.unwrap_or_else(|_| { warn!(..); x })`) are delegated to [`log-and-swallow`](log-and-swallow.md); `if let Ok(..)` without `else` is skipped for non-I/O/network/DB/parse errors, except `PoisonError`. `try_lock`, `try_read` and `try_write` report `TryLockError`, where `WouldBlock` is a normal outcome, and stay exempt.
- **Failures dealt with elsewhere:** a function of the same crate that returns `Result<_, ()>` and reports every failure itself before it returns, and `if let Ok(..) = .. { return .. }` followed by more statements, which run for the failure only. A bare fallback value after it is still reported.
- **Failures that show anyway:** `fs::create_dir_all(..)` before the same function creates a file and handles that error, `child.kill()` and the `child.wait()` after it, `ErrorGuaranteed` (rustc's token for an error it already reported), `salsa::Cancelled`, and an `unwrap_or*` fallback that holds a variant named `Err` or `Error`.
- **Limitations:** Side effects written by a closure or callee (recording failure in captured state, `&mut self` diagnostic buffers, or marker errors like `NothingFound`) are not tracked and require suppression.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[silent-error]: <reason>` for the whole file):

```rust
// korsai-ignore[silent-error]: <reason>
```

An intent comment on the same line, anywhere in the block of `//` lines directly above (up to a blank line, code or a doc comment), or inside the `Err` arm (e.g. `// ignore`, `// discard`, `// best effort`, `// broken pipe`, `// harmless`, `// don't really care`) also marks the discard as deliberate.
