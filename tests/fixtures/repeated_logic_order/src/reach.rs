// Calls whose arguments, receivers or types would not do.
use std::fmt::{Debug, Display};
use std::hash::Hash;
use std::ops::Deref;
pub trait Area {
    fn side(&self) -> f64;
    fn area(&self) -> f64 {
        let s = self.side();
        let t = if s > 3.0 { s * s } else { s * 2.0 + 1.0 };
        println!("{t}");
        t.max(1.0)
    }
}
// a blanket impl: every `T: Debug`
pub struct Raw(f64);
impl Area for Raw {
    fn side(&self) -> f64 {
        self.0
    }
}
pub trait Loud {
    fn area(&self) -> f64;
}
impl Loud for Raw {
    fn area(&self) -> f64 {
        2.0
    }
}
impl Raw {
    pub fn twice(&self) -> f64 {
        println!("twice");
        let s = self.side();
        let t = if s > 3.0 { s * s } else { s * 2.0 + 1.0 };
        println!("{t}");
        t.max(1.0)
    }
}
// `self` of a type that derefs to one with the method
pub struct Wrap(Raw);
impl Deref for Wrap {
    type Target = Raw;
    fn deref(&self) -> &Raw {
        &self.0
    }
}
impl Wrap {
    pub fn again(&self) -> f64 {
        println!("again");
        let s = self.side();
        let t = if s > 3.0 { s * s } else { s * 2.0 + 1.0 };
        println!("{t}");
        t.max(1.0)
    }
}
// the helper asks for more than the caller's type gives
fn widest<T: Display + Hash + Ord>(items: &[T]) -> usize {
    let mut best = 0;
    for item in items {
        let text = item.to_string();
        if text.len() > best {
            best = text.len() * 2 + 1;
        }
    }
    best
}
fn report(items: &[f64]) -> usize {
    println!("report");
    let mut best = 0;
    for item in items {
        let text = item.to_string();
        if text.len() > best {
            best = text.len() * 2 + 1;
        }
    }
    best
}
fn shown<T: Display>(items: &[T]) -> usize {
    println!("shown");
    let mut best = 0;
    for item in items {
        let text = item.to_string();
        if text.len() > best {
            best = text.len() * 2 + 1;
        }
    }
    best
}
// the caller goes on with the value that the helper would change in a copy
fn halve(mut n: u32) -> u32 {
    while n > 9 {
        n /= 2;
        println!("{n}");
        if n % 7 == 3 {
            n -= 1;
        }
    }
    n * 3
}
fn goes_on(mut m: u32) -> u32 {
    println!("on");
    while m > 9 {
        m /= 2;
        println!("{m}");
        if m % 7 == 3 {
            m -= 1;
        }
    }
    let r = m * 3;
    r + m
}
fn lets_go(mut m: u32) -> u32 {
    println!("go");
    while m > 9 {
        m /= 2;
        println!("{m}");
        if m % 7 == 3 {
            m -= 1;
        }
    }
    let r = m * 3;
    r + 1
}

// `ready` does not use its `self`, but `Second` has none to call it on.
pub trait Goal {
    fn ready(&mut self, items: &[u32]) -> bool;
    fn goes_on(&mut self, items: &[u32]) -> bool;
}

pub struct First(u32);

impl Goal for First {
    fn ready(&mut self, items: &[u32]) -> bool {
        items
            .iter()
            .copied()
            .filter(|item| item % 7 > 2)
            .max()
            .is_some_and(|most| most * 2 > 9)
    }
    fn goes_on(&mut self, items: &[u32]) -> bool {
        self.0 += 1;
        println!("{}", self.0);
        items
            .iter()
            .copied()
            .filter(|item| item % 7 > 2)
            .max()
            .is_some_and(|most| most * 2 > 9)
    }
}

pub struct Second(u32);

impl Goal for Second {
    fn ready(&mut self, items: &[u32]) -> bool {
        self.0 > items.len() as u32
    }
    fn goes_on(&mut self, items: &[u32]) -> bool {
        println!("second {}", self.0);
        items
            .iter()
            .copied()
            .filter(|item| item % 7 > 2)
            .max()
            .is_some_and(|most| most * 2 > 9)
    }
}

// Two fields of one value do not meet.
struct Mail {
    waiting: Vec<u32>,
    is_new: bool,
    sent: u32,
}

impl Mail {
    fn send(&mut self, by: u32) -> usize {
        let list = self.waiting.clone();
        self.is_new = false;
        self.sent += by * 2 + 1;
        println!("{} {}", self.sent, by * 3);
        list.len() * 2
    }
    fn send_again(&mut self, by: u32) -> usize {
        self.is_new = false;
        self.sent += by * 2 + 1;
        println!("{} {}", self.sent, by * 3);
        let list = self.waiting.clone();
        list.len() * 2
    }
}
