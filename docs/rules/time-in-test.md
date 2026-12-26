# `time-in-test`

**Profile:** slop · **Severity:** error · **Category:** Tests

Catches tests that sleep on the real clock or assert on elapsed wall-clock time without a paused or fake clock. Real-time waits slow down test suites and flake on loaded CI machines.

## What it catches

- Tests calling wall-clock sleeps (`std::thread::sleep`, `tokio::time::sleep`, etc.) or measuring elapsed real time (`Instant::now().elapsed()`) without pausing or mocking the clock.

```rust
#[tokio::test]
async fn retries() {
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(start.elapsed() < Duration::from_secs(2));
}
```

## Example

```text
error[time-in-test]: `clock::waits` uses the real clock: `std::thread::sleep`, `std::time::Instant::now`
  --> tests/waits.rs:6:17
   |
 6 |     let start = Instant::now();
   |                 ^^^^^^^^^^^^^^
   = evidence: `std::time::Instant::now` reads the system clock, so what the test sees depends on how fast it runs
   = evidence: tests/waits.rs:7:5: `std::thread::sleep`
   = evidence: tests/waits.rs:8:5: `std::thread::sleep`
   = fix: in `clock::waits`, wait for the event the test needs (a channel, `tokio::sync::Notify`) instead of sleeping, or pause Tokio's clock with `#[tokio::test(start_paused = true)]`; give the code under test a clock the test controls instead of reading the system clock
   = legit if: the test measures real time on purpose, such as a timeout guard, and its margin is wide enough that a slow machine cannot fail it; then add `// korsai-ignore[time-in-test]: <reason>`
```

## How to fix

- Pause Tokio's clock with `#[tokio::test(start_paused = true)]` or `tokio::time::pause()` so timers advance instantly.
- Synchronize on the actual event (a channel, `tokio::sync::Notify`, or barrier) instead of sleeping, or inject a controllable clock into the code under test.
- When real I/O or system wall clocks are involved (where `start_paused = true` does not apply), use event synchronization, a bounded polling loop, `tokio::time::timeout`, or an injectable clock.

## Exemptions & limitations

- **Allowed idioms:** Zero-duration yields, paused Tokio clocks and deterministic simulators such as `madsim` / `madsim-tokio` (including test helpers whose only callers use a paused or simulated clock, and custom macros declared via `models.time_in_test.paused_test_macros`), `#[ignore]` tests, env-var-gated tests (early return when `std::env::var`/`var_os` or a workspace helper reading one is missing), bounded polling loops (a conditional early exit, or a conditional `continue` before the exit, with a deadline check, `tokio::time::timeout`, or `for` bound), single `Instant::now()` anchors without sleeps/elapsed checks, and one-off `SystemTime::now()` nonces.
- **Real I/O & wall clocks:** Tests with bare sleeps or elapsed-time assertions that reach real I/O (sockets, HTTP/DB clients, subprocesses, `tokio::fs`, OS threads) or production wall-clock reads (`Instant::now`, `SystemTime::now`, `chrono::*::now`) stay reported, with fixes pointing away from `start_paused = true`.
- **Limitations:** Tests that intentionally measure real time outside a bounded polling loop (e.g. a timeout guard or latency check) are reported; suppress inline with a reason.

## When the finding is wrong

If the finding's `legit if:` holds, suppress inline with a reason (or `// korsai-ignore-file[time-in-test]: <reason>` for the whole file):

```rust
// korsai-ignore[time-in-test]: <reason>
```
