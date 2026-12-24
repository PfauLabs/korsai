//! When a lock ends.

use std::sync::{Mutex, PoisonError};

pub fn unlocks_first(lock: &Mutex<u32>, k: u32) -> u32 {
    match { *lock.lock().unwrap_or_else(PoisonError::into_inner) } {
        0 => k * 2 + 1,
        v => v.wrapping_add(k) * 3,
    }
}

pub fn holds_the_lock(lock: &Mutex<u32>, k: u32) -> u32 {
    match *lock.lock().unwrap_or_else(PoisonError::into_inner) {
        0 => k * 2 + 1,
        v => v.wrapping_add(k) * 3,
    }
}
