// Calls whose arguments, receivers or types would not do.
use std::fmt::Display;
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

// The method belongs to another trait, whose name ends the same, so it cannot go.
pub trait LoudArea {
    fn area(&self) -> f64;
}
pub struct Rough(f64);
impl Area for Rough {
    fn side(&self) -> f64 {
        self.0
    }
}
impl LoudArea for Rough {
    fn area(&self) -> f64 {
        let s = self.side();
        let t = if s > 3.0 { s * s } else { s * 2.0 + 1.0 };
        println!("{t}");
        t.max(1.0)
    }
}

// `String` is not `Copy`, `char` is.
fn weigh<T: Copy + Display>(items: &[T]) -> usize {
    let mut sum = 0;
    for item in items {
        sum += item.to_string().len() * 3 + 1;
        if sum % 5 == 0 {
            println!("{sum}");
        }
    }
    sum ^ 9
}
fn weigh_names(items: &[String]) -> usize {
    println!("names");
    let mut sum = 0;
    for item in items {
        sum += item.to_string().len() * 3 + 1;
        if sum % 5 == 0 {
            println!("{sum}");
        }
    }
    sum ^ 9
}
fn weigh_chars(items: &[char]) -> usize {
    println!("chars");
    let mut sum = 0;
    for item in items {
        sum += item.to_string().len() * 3 + 1;
        if sum % 5 == 0 {
            println!("{sum}");
        }
    }
    sum ^ 9
}

// The value or the loop around the code borrows what the method would write to.
struct Log {
    items: Vec<u32>,
    count: u32,
    last: u32,
}
impl Log {
    fn step(&mut self, by: u32) {
        emit("start");
        self.count += by * 2 + 1;
        self.last = self.count % 7 + by;
        emit("end");
    }
    fn step_all(&mut self) {
        for &item in &self.items {
            println!("item {item}");
            emit("start");
            self.count += item * 2 + 1;
            self.last = self.count % 7 + item;
            emit("end");
        }
    }
    fn step_some(&mut self) {
        for item in 0..4 {
            println!("item {item}");
            emit("start");
            self.count += item * 2 + 1;
            self.last = self.count % 7 + item;
            emit("end");
        }
    }
    fn bump(&mut self, by: &u32) {
        emit("up");
        self.count += *by * 5 + 1;
        self.last = self.count % 9 + *by;
        emit("down");
    }
    fn bump_first(&mut self) {
        let first = &self.items[0];
        println!("first");
        emit("up");
        self.count += *first * 5 + 1;
        self.last = self.count % 9 + *first;
        emit("down");
    }
}
fn emit(text: &str) {
    println!("{text}");
}

// The second reads its `input` out of the value that the block writes to.
fn from_param(state: &mut Log, input: &Vec<u32>) -> u32 {
    println!("param {}", input.len());
    let mut most = 0;
    for item in input {
        if item % 7 > 3 {
            most += item * 2;
            state.count += 1;
        }
        println!("{item} {most}");
    }
    state.last = most;
    state.count += most * 3 + 1;
    println!("so");
    state.count
}
fn from_field(state: &mut Log) -> u32 {
    let input = &state.items;
    println!("field: {}", state.last * 3);
    let mut most = 0;
    for item in input {
        if item % 7 > 3 {
            most += item * 2;
            state.count += 1;
        }
        println!("{item} {most}");
    }
    state.last = most;
    state.count += most * 3 + 1;
    state.count * 2
}
// `tell` gets the values, and does not ask for `Copy`.
fn tell<T: Display>(item: T) {
    println!("{item}");
}
fn tell_all<T: Copy + Display>(items: &[T], by: usize) -> usize {
    let mut sum = 0;
    for item in items {
        tell(item);
        sum += by * 2 + 1;
        if sum > 50 {
            println!("many {sum}");
        }
    }
    sum * 3 + by
}
fn tell_names(items: &[String], by: usize) -> usize {
    let mut sum = 0;
    for item in items {
        tell(item);
        sum += by * 2 + 1;
        if sum > 50 {
            println!("many {sum}");
        }
    }
    let score = sum * 3 + by;
    score + items.len()
}
