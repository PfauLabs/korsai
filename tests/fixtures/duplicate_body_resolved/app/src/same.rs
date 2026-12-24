//! Copies whose locals, types, constants and lifetimes have other names.

pub fn sum<const N: usize>(items: [u32; N]) -> u32 {
    let mut sum = 0u32;
    for x in items {
        if x > 1 {
            sum = sum.wrapping_add(x * 2);
        }
    }
    sum + 1
}

pub fn total<const M: usize>(values: [u32; M]) -> u32 {
    let mut total = 0u32;
    for y in values {
        if y > 1 {
            total = total.wrapping_add(y * 2);
        }
    }
    total + 1
}

pub fn point<T>(p: *const T, call: fn(T) -> usize, n: usize) -> (*const T, fn(T) -> usize, usize) {
    let a = n.wrapping_mul(3).wrapping_add(size_of::<T>());
    if a > 10 { (p, call, a - 5) } else { (p, call, a + 5) }
}

pub fn aim<U>(q: *const U, run: fn(U) -> usize, m: usize) -> (*const U, fn(U) -> usize, usize) {
    let b = m.wrapping_mul(3).wrapping_add(size_of::<U>());
    if b > 10 { (q, run, b - 5) } else { (q, run, b + 5) }
}

macro_rules! width_of {
    ($ty:ty) => {
        std::mem::size_of::<$ty>()
    };
}

pub fn span<'a, T: Clone>(items: &'a [T], n: usize) -> Option<&'a T> {
    const STEP: usize = 3;
    let at = n.wrapping_mul(STEP).wrapping_add(width_of!(T));
    if at > 10 { items.get(at - 5) } else { items.first() }
}

pub fn reach<E: Clone>(all: &[E], k: usize) -> Option<&E> {
    const STEP: usize = 3;
    let to = k.wrapping_mul(STEP).wrapping_add(width_of!(E));
    if to > 10 { all.get(to - 5) } else { all.first() }
}

pub async fn fetch<'a>(name: &'a str, other: &str) -> Option<&'a str> {
    std::future::ready(()).await;
    let end = name.len().min(other.len() * 2);
    if end > 3 { name.get(..end) } else { None }
}

pub async fn load<'n>(path: &'n str, base: &'_ str) -> Option<&'n str> {
    std::future::ready(()).await;
    let stop = path.len().min(base.len() * 2);
    if stop > 3 { path.get(..stop) } else { None }
}
