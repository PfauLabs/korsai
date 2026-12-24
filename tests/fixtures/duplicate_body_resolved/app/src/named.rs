//! What a name stands for.

use std::marker::PhantomData;

struct Config<T>(PhantomData<T>);

impl<T> Config<T> {
    fn tag() -> usize {
        size_of::<T>()
    }
}

pub fn small_tag(x: usize) -> usize {
    let n = Config::<u8>::tag();
    if n + x > 10 { (n + x) * 2 } else { n + x + 1 }
}

pub fn large_tag(x: usize) -> usize {
    let n = Config::<u64>::tag();
    if n + x > 10 { (n + x) * 2 } else { n + x + 1 }
}

fn pick<A, B>(b: B) -> usize {
    size_of::<A>() + size_of_val(&b)
}

pub fn small_pick(x: u32) -> usize {
    let n = pick::<u8, _>(x);
    if n > 10 { n * 2 + 1 } else { n + 3 }
}

pub fn large_pick(x: u32) -> usize {
    let n = pick::<u64, _>(x);
    if n > 10 { n * 2 + 1 } else { n + 3 }
}

pub trait Convert<T> {
    fn size(&self) -> usize;
}

pub struct Foo;

impl Convert<u8> for Foo {
    fn size(&self) -> usize {
        1
    }
}

impl Convert<u64> for Foo {
    fn size(&self) -> usize {
        8
    }
}

pub fn small_size(foo: &Foo, x: usize) -> usize {
    let n = <Foo as Convert<u8>>::size(foo);
    if n + x > 10 { (n + x) * 3 } else { n + x + 2 }
}

pub fn large_size(foo: &Foo, x: usize) -> usize {
    let n = <Foo as Convert<u64>>::size(foo);
    if n + x > 10 { (n + x) * 3 } else { n + x + 2 }
}

trait Tag {
    const ID: u32;
}

struct Alpha;
struct Beta;

impl Tag for Alpha {
    const ID: u32 = 1;
}

impl Tag for Beta {
    const ID: u32 = 2;
}

pub fn match_alpha(x: u32) -> u32 {
    match x {
        Alpha::ID => x.wrapping_add(10) * 2,
        other => other.wrapping_add(1) * 3,
    }
}

pub fn match_beta(x: u32) -> u32 {
    match x {
        Beta::ID => x.wrapping_add(10) * 2,
        other => other.wrapping_add(1) * 3,
    }
}

mod low {
    pub const X: u32 = 1;
}

mod high {
    pub const X: u32 = 999;
}

pub fn low_inside(v: u32) -> u32 {
    use low::X;
    const C: u32 = X + 1;
    let y = v.wrapping_add(C);
    if y > 10 { y * 2 } else { y * 3 }
}

pub fn high_inside(v: u32) -> u32 {
    use high::X;
    const C: u32 = X + 1;
    let y = v.wrapping_add(C);
    if y > 10 { y * 2 } else { y * 3 }
}
