# `blocking-in-async`

**Profile:** slop · **Severity:** error · **Category:** Async safety

Catches blocking calls reached from `async fn` or `async {}` code, stalling every task scheduled on that executor thread. These pass single-task tests and surface as latency spikes under load.

## What it catches

- Blocking stdlib and modeled crate calls (`std::fs::*`, `std::thread::sleep`, `Command::output`/`status`, `TcpStream::connect`, etc.) inside an `async fn` or `async {}` block.
- Reached directly or transitively through up to 4 levels of synchronous calls across workspace crates.

```rust
pub async fn load(path: &Path) -> io::Result<String> {
    std::fs::read_to_string(path) // blocks the executor thread
}
```

## Example

```text
error[blocking-in-async]: `prec_async::boxed_direct` runs on the async executor and calls blocking operations directly: `std::fs::read_to_string`
  --> src/main.rs:14:27
   |
14 |     Box::pin(async move { std::fs::read_to_string(&p).map(|s| s.len()).unwrap_or(0) })
   |                           ^^^^^^^^^^^^^^^^^^^^^^^^^^^
   = evidence: `std::fs::read_to_string` holds the executor thread until it returns, so other tasks on it wait
   = fix: in `prec_async::boxed_direct`, use the async versions (`std::fs::read_to_string` → `tokio::fs::read_to_string`) or move the blocking calls into `tokio::task::spawn_blocking`
   = legit if: the calls cannot block for long, such as reading a small local file, or this code runs on a thread set aside for blocking work; then add `// korsai-ignore[blocking-in-async]: <reason>`
```

## How to fix

- Use the async equivalent (`tokio::fs`, `tokio::time::sleep`, `tokio::process::Command`, `tokio::net`).
- Move blocking work off the executor with `tokio::task::spawn_blocking` (or `std::thread::spawn` for long-lived work).

## Exemptions & limitations

- **Recognized offloaders:** `std::thread::spawn` and the `offload` calls of the [Crate Models](../../models/), such as tokio's `spawn_blocking` and `block_in_place`, `async_std::task::spawn_blocking`, `rayon::spawn`, `actix_web::web::block` and `smol::unblock`.
- **Your own offloaders:** A workspace function that only hands a closure, function or future on to a recognized offloader, such as `fn run_on_thread(work: impl FnOnce() + Send + 'static) { thread::spawn(move || work()); }`, is one too, also through other workspace functions and crates. Work that it stores or sends through a channel is not followed; name such a function in `offload`.
- **Dedicated blocking pools:** Tasks spawned with `bevy_tasks::IoTaskPool::get().spawn(..)` (receiver typed `IoTaskPool`) may block; `ComputeTaskPool`, `AsyncComputeTaskPool`, and blocking `async fn`s awaited inside are still checked.
- **Crate Models:** Built-in models in `models/` define additional blocking calls and offloaders; extend them under `[workspace.metadata.korsai.models.blocking]` with `calls` and `offload`.
- **Dynamic dispatch:** Calls through trait objects, function pointers, and stored closures are not followed.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[blocking-in-async]: <reason>` for the whole file):

```rust
// korsai-ignore[blocking-in-async]: <reason>
```
