// Two different things again.
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, RwLock};
pub struct Node {
    left: u32,
    hits: Cell<u32>,
    tail: Rc<RefCell<Vec<u32>>>,
}
impl Node {
    fn touch(&self) {
        self.hits.set(self.hits.get() + 1);
    }
    fn hits(&self) -> u32 {
        self.hits.get()
    }
    fn left(&self) -> u32 {
        self.left
    }
    fn len(&self) -> usize {
        self.tail.borrow().len()
    }
    // 01 a getter that reads a cell, before or after the method that sets it
    fn d01_x(&self, n: u32) -> u32 {
        let seen = self.hits();
        self.touch();
        println!("{}", n * 3 + 1);
        if n > 9 {
            println!("big");
        }
        seen * 2 + n
    }
    fn d01_y(&self, n: u32) -> u32 {
        self.touch();
        println!("{}", n * 3 + 1);
        if n > 9 {
            println!("big");
        }
        self.hits() * 2 + n
    }
    // 02 the plain field: this one is the same
    fn s02_x(&self, n: u32) -> u32 {
        let left = self.left();
        self.touch();
        println!("{}", n * 3 + 1);
        if n > 9 {
            println!("big");
        }
        left * 2 + n
    }
    fn s02_y(&self, n: u32) -> u32 {
        self.touch();
        println!("{}", n * 3 + 1);
        if n > 9 {
            println!("big");
        }
        self.left() * 2 + n
    }
    // 03 a list behind an Rc that someone else grows
    fn d03_x(&self, all: &Rc<RefCell<Vec<u32>>>, n: u32) -> usize {
        let len = self.len();
        all.borrow_mut().push(n * 3 + 1);
        if n > 9 {
            println!("big");
        }
        len * 2 + 1
    }
    fn d03_y(&self, all: &Rc<RefCell<Vec<u32>>>, n: u32) -> usize {
        all.borrow_mut().push(n * 3 + 1);
        if n > 9 {
            println!("big");
        }
        self.len() * 2 + 1
    }
}
// 04 a channel
fn d04_x(rx: &Receiver<u32>, out: &mut Vec<u32>) -> u32 {
    let first = rx.recv().unwrap_or(0);
    out.push(rx.recv().unwrap_or(1) * 3);
    out.sort_unstable();
    if out.len() > 9 {
        out.clear();
    }
    first * 2 + 1
}
fn d04_y(rx: &Receiver<u32>, out: &mut Vec<u32>) -> u32 {
    out.push(rx.recv().unwrap_or(1) * 3);
    out.sort_unstable();
    if out.len() > 9 {
        out.clear();
    }
    rx.recv().unwrap_or(0) * 2 + 1
}
// 05 method arguments with effects in the other order
fn d05_x(q: &mut VecDeque<u32>, out: &mut Vec<(u32, u32)>) {
    let b = q.pop_front().unwrap_or(0);
    let a = q.pop_front().unwrap_or(0);
    out.push((a, b));
    out.sort_unstable();
    if out.len() > 9 {
        out.truncate(4);
    }
    println!("{}", out.len() * 2);
}
fn d05_y(q: &mut VecDeque<u32>, out: &mut Vec<(u32, u32)>) {
    out.push((q.pop_front().unwrap_or(0), q.pop_front().unwrap_or(0)));
    out.sort_unstable();
    if out.len() > 9 {
        out.truncate(4);
    }
    println!("{}", out.len() * 2);
}
// 06 `?` out of the second place, after the first was written
fn d06_x(a: &str, b: &str, out: &mut [u32; 2]) -> Option<u32> {
    let x: u32 = a.trim().parse().ok()?;
    let y: u32 = b.trim().parse().ok()?;
    out[0] = x * 2;
    out[1] = y * 3;
    if x > y {
        println!("x");
    }
    Some(x + y)
}
fn d06_y(a: &str, b: &str, out: &mut [u32; 2]) -> Option<u32> {
    let x: u32 = a.trim().parse().ok()?;
    out[0] = x * 2;
    let y: u32 = b.trim().parse().ok()?;
    out[1] = y * 3;
    if x > y {
        println!("x");
    }
    Some(x + y)
}
// 07 a lock taken twice, or once
fn d07_x(m: &Mutex<Vec<u32>>, n: u32) -> usize {
    let mut list = m.lock().unwrap();
    list.push(n * 3 + 1);
    list.sort_unstable();
    if n > 9 {
        println!("big");
    }
    list.len() * 2
}
fn d07_y(m: &Mutex<Vec<u32>>, n: u32) -> usize {
    m.lock().unwrap().push(n * 3 + 1);
    m.lock().unwrap().sort_unstable();
    if n > 9 {
        println!("big");
    }
    m.lock().unwrap().len() * 2
}
// 08 read lock before or after the write
fn d08_x(m: &RwLock<u32>, n: u32) -> u32 {
    let old = *m.read().unwrap();
    *m.write().unwrap() += n * 3;
    if n > 9 {
        println!("big");
    }
    println!("{}", n * 2 + 1);
    old * 2 + n
}
fn d08_y(m: &RwLock<u32>, n: u32) -> u32 {
    *m.write().unwrap() += n * 3;
    if n > 9 {
        println!("big");
    }
    println!("{}", n * 2 + 1);
    let old = *m.read().unwrap();
    old * 2 + n
}
// 09 a compound assignment and the value before it
fn d09_x(mut a: u32, by: u32) -> u32 {
    let was = a;
    a *= by + 3;
    if a > 90 {
        println!("{a}");
        a %= 7;
    }
    println!("{}", by * 2 + 1);
    was + by * 2
}
fn d09_y(mut a: u32, by: u32) -> u32 {
    a *= by + 3;
    if a > 90 {
        println!("{a}");
        a %= 7;
    }
    println!("{}", by * 2 + 1);
    a + by * 2
}
// 10 through a `&mut` that is itself a local
fn d10_x(v: &mut Vec<u32>, by: u32) -> usize {
    let w = &mut *v;
    let n = w.len();
    w.push(by * 3 + 1);
    w.dedup();
    if by > 9 {
        println!("big");
    }
    n * 2 + 1
}
fn d10_y(v: &mut Vec<u32>, by: u32) -> usize {
    let w = &mut *v;
    w.push(by * 3 + 1);
    w.dedup();
    if by > 9 {
        println!("big");
    }
    w.len() * 2 + 1
}
// 11 a short circuit
fn d11_x(q: &mut VecDeque<u32>, on: bool) -> bool {
    let any = q.pop_front().is_some();
    println!("{}", q.len() * 2 + 1);
    q.push_back(3);
    if q.len() > 9 {
        q.clear();
    }
    on && any
}
fn d11_y(q: &mut VecDeque<u32>, on: bool) -> bool {
    println!("{}", q.len() * 2 + 1);
    q.push_back(3);
    if q.len() > 9 {
        q.clear();
    }
    on && q.pop_front().is_some()
}
// 12 matched arms in another order that overlap
fn d12_x(n: u32) -> u32 {
    let k = n * 3 + 1;
    match k {
        0..=9 => k / 2,
        5..=20 => k + 7,
        _ => k ^ 9,
    }
}
fn d12_y(n: u32) -> u32 {
    let k = n * 3 + 1;
    match k {
        5..=20 => k + 7,
        0..=9 => k / 2,
        _ => k ^ 9,
    }
}
// 13 `len` of an iterator handed in, and a take from it
fn d13_x(it: &mut std::vec::IntoIter<u32>, n: usize) -> usize {
    let left = it.len();
    it.next();
    println!("{}", n * 2 + 1);
    if n > 9 {
        println!("big");
    }
    left * 2 + n
}
fn d13_y(it: &mut std::vec::IntoIter<u32>, n: usize) -> usize {
    it.next();
    println!("{}", n * 2 + 1);
    if n > 9 {
        println!("big");
    }
    it.len() * 2 + n
}
// 14 a shadowing `let` with the old value
fn d14_x(xs: &[u32], by: u32) -> u32 {
    let t: u32 = xs.iter().map(|x| x * by).sum();
    let by = by + 1;
    let u = t * by;
    if u > 99 {
        println!("{u}");
    }
    u ^ 3
}
fn d14_y(xs: &[u32], by: u32) -> u32 {
    let by = by + 1;
    let t: u32 = xs.iter().map(|x| x * by).sum();
    let u = t * by;
    if u > 99 {
        println!("{u}");
    }
    u ^ 3
}
// 15 the block sets a local that has no value before it, and lends it to its result
fn d15_x(raw: &Raw, limit: usize) -> Option<String> {
    println!("{limit}");
    let parsed;
    let list = if let Raw::Text(text) = raw {
        let text = text.trim().to_owned();
        let (value, end) = split(&text)?;
        if !text[end..].trim().is_empty() || value.len() > 40 {
            return None;
        }
        parsed = Raw::List(value);
        &parsed
    } else {
        raw
    };
    Some(format!("{}", list.count() + limit))
}
fn d15_y(raws: &[Raw]) -> Option<usize> {
    let mut sum = 0;
    for raw in raws {
        let parsed;
        let found = if let Raw::Text(text) = raw {
            let text = text.trim().to_owned();
            let (value, end) = split(&text)?;
            if !text[end..].trim().is_empty() || value.len() > 40 {
                return None;
            }
            parsed = Raw::List(value);
            &parsed
        } else {
            raw
        };
        sum += found.count() * 3;
    }
    Some(sum)
}
enum Raw {
    Text(String),
    List(Vec<u32>),
}
impl Raw {
    fn count(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::List(list) => list.len() + 1,
        }
    }
}
fn split(text: &str) -> Option<(Vec<u32>, usize)> {
    let end = text.find(';')?;
    let list = text[..end].split(',').map(str::parse).collect::<Result<_, _>>();
    Some((list.ok()?, end + 1))
}
