//! Counters of each function's own.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn count_requests(delta: usize) -> usize {
    static COUNTER: LazyLock<AtomicUsize> = LazyLock::new(|| AtomicUsize::new(0));
    let before = COUNTER.fetch_add(delta, Ordering::Relaxed);
    if before > 100 { before + delta } else { before * 2 + delta }
}

pub fn count_errors(delta: usize) -> usize {
    static COUNTER: LazyLock<AtomicUsize> = LazyLock::new(|| AtomicUsize::new(0));
    let before = COUNTER.fetch_add(delta, Ordering::Relaxed);
    if before > 100 { before + delta } else { before * 2 + delta }
}
