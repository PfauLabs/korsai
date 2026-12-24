// Every pair here does two different things: the order counts.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
static HITS: AtomicU32 = AtomicU32::new(0);
static LOCK: Mutex<Vec<u32>> = Mutex::new(Vec::new());
fn tick() -> u32 {
    HITS.fetch_add(1, Ordering::SeqCst)
}
fn work(n: u32) -> u32 {
    (0..n).map(|x| x ^ 3).sum()
}
fn heavy(xs: &[u32]) -> u32 {
    xs.iter().map(|x| x.pow(2)).sum()
}
struct Cur {
    data: Vec<u8>,
    at: usize,
    line: u32,
}
impl Cur {
    fn byte(&mut self) -> u8 {
        self.at += 1;
        self.data[self.at - 1]
    }
    fn word(&mut self) -> u32 {
        u32::from(self.byte()) * 256 + u32::from(self.byte())
    }
}
fn skip(c: &mut Cur, n: usize) {
    c.at += n;
    c.line += 1;
}
fn note(c: &Cur) {
    println!("{}", c.at);
}

// 01 position read before or after a helper that takes the `&mut` itself
fn n01_x(c: &mut Cur, by: usize) -> usize {
    let from = c.at;
    skip(c, by * 2 + 1);
    if c.line > 9 {
        println!("far {}", c.line);
    }
    from + by * 3
}
fn n01_y(c: &mut Cur, by: usize) -> usize {
    skip(c, by * 2 + 1);
    if c.line > 9 {
        println!("far {}", c.line);
    }
    c.at + by * 3
}
// 02 two reads from a stream in a struct literal, fields in another order
struct Head {
    kind: u8,
    size: u8,
}
fn n02_x(c: &mut Cur) -> Option<Head> {
    let head = Head {
        kind: c.byte(),
        size: c.byte(),
    };
    if head.size > 30 || head.kind == 7 {
        return None;
    }
    println!("{}", head.kind ^ head.size);
    Some(head)
}
fn n02_y(c: &mut Cur) -> Option<Head> {
    let head = Head {
        size: c.byte(),
        kind: c.byte(),
    };
    if head.size > 30 || head.kind == 7 {
        return None;
    }
    println!("{}", head.kind ^ head.size);
    Some(head)
}
// 03 arguments evaluated in another order through a name
fn n03_x(c: &mut Cur) -> u32 {
    let low = c.word();
    let sum = mix(c.word(), low);
    if sum > 77 {
        println!("big {sum}");
        sum / 3
    } else {
        sum * 5 + 1
    }
}
fn n03_y(c: &mut Cur) -> u32 {
    let sum = mix(c.word(), c.word());
    if sum > 77 {
        println!("big {sum}");
        sum / 3
    } else {
        sum * 5 + 1
    }
}
fn mix(a: u32, b: u32) -> u32 {
    a.rotate_left(3) ^ b
}
// 04 a field and a call that changes it, on two sides of `+`
fn n04_x(c: &mut Cur) -> usize {
    let sum = c.at + usize::from(c.byte());
    if sum > 77 {
        println!("big {sum}");
        sum / 3
    } else {
        sum * 5 + 1
    }
}
fn n04_y(c: &mut Cur) -> usize {
    let sum = usize::from(c.byte()) + c.at;
    if sum > 77 {
        println!("big {sum}");
        sum / 3
    } else {
        sum * 5 + 1
    }
}
// 05 the clock around work that shares no local with it
fn n05_x(n: u32) -> u128 {
    let start = Instant::now();
    let sum = work(n);
    println!("{} {}", sum, n * 3 + 1);
    if sum > 5 {
        println!("much");
    }
    start.elapsed().as_millis()
}
fn n05_y(n: u32) -> u128 {
    let sum = work(n);
    let start = Instant::now();
    println!("{} {}", sum, n * 3 + 1);
    if sum > 5 {
        println!("much");
    }
    start.elapsed().as_millis()
}
// 06 an atomic read before or after the work that bumps it
fn n06_x(n: u32) -> u32 {
    let seen = HITS.load(Ordering::SeqCst);
    let id = tick();
    println!("{} {}", id, n * 3 + 1);
    if id > 5 {
        println!("much");
    }
    seen + n
}
fn n06_y(n: u32) -> u32 {
    let id = tick();
    let seen = HITS.load(Ordering::SeqCst);
    println!("{} {}", id, n * 3 + 1);
    if id > 5 {
        println!("much");
    }
    seen + n
}
// 07 a cell read through another name
fn n07_x(a: &Cell<u32>, b: &Rc<Cell<u32>>, n: u32) -> u32 {
    let old = a.get();
    b.set(n * 7 + 1);
    if n > 50 {
        println!("n {n}");
    }
    old * 2 + n
}
fn n07_y(a: &Cell<u32>, b: &Rc<Cell<u32>>, n: u32) -> u32 {
    b.set(n * 7 + 1);
    if n > 50 {
        println!("n {n}");
    }
    a.get() * 2 + n
}
// 08 `?` before or after an effect
fn n08_x(text: &str, out: &mut Vec<String>) -> Result<u32, std::num::ParseIntError> {
    let n: u32 = text.trim().parse()?;
    out.push(text.to_uppercase());
    out.retain(|x| x.len() > 1);
    println!("{}", out.len());
    Ok(n * 2 + 1)
}
fn n08_y(text: &str, out: &mut Vec<String>) -> Result<u32, std::num::ParseIntError> {
    out.push(text.to_uppercase());
    out.retain(|x| x.len() > 1);
    println!("{}", out.len());
    let n: u32 = text.trim().parse()?;
    Ok(n * 2 + 1)
}
// 09 `?` on the value where it is used
fn n09_x(text: &str, out: &mut Vec<u32>) -> Result<(), std::num::ParseIntError> {
    let n: u32 = text.trim().parse()?;
    out.clear();
    out.extend([1, 2, 3].map(|x| x * 2));
    out.push(n * 2 + 1);
    out.dedup();
    Ok(())
}
fn n09_y(text: &str, out: &mut Vec<u32>) -> Result<(), std::num::ParseIntError> {
    out.clear();
    out.extend([1, 2, 3].map(|x| x * 2));
    out.push(text.trim().parse::<u32>()? * 2 + 1);
    out.dedup();
    Ok(())
}
// 10 an early return before or after a counter goes up
fn n10_x(xs: &[u32]) -> u32 {
    let id = tick();
    if xs.is_empty() || xs.len() > 40 {
        return 0;
    }
    let sum: u32 = xs.iter().map(|x| x * 3).sum();
    println!("{sum}");
    id + sum
}
fn n10_y(xs: &[u32]) -> u32 {
    if xs.is_empty() || xs.len() > 40 {
        return 0;
    }
    let sum: u32 = xs.iter().map(|x| x * 3).sum();
    println!("{sum}");
    tick() + sum
}
// 11 a lock held over the work, or taken twice
fn n11_x(xs: &[u32]) -> u32 {
    let list = LOCK.lock().unwrap();
    let n = list.len() as u32;
    let more = heavy(xs) * 3;
    println!("{more}");
    if more > 9 {
        println!("x");
    }
    n + more
}
fn n11_y(xs: &[u32]) -> u32 {
    let more = heavy(xs) * 3;
    println!("{more}");
    if more > 9 {
        println!("x");
    }
    LOCK.lock().unwrap().len() as u32 + more
}
// 12 a line read before or after the prompt
fn n12_x(r: &mut impl BufRead, w: &mut impl Write) -> std::io::Result<String> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    w.write_all(b"name? ")?;
    w.flush()?;
    Ok(line.trim().to_lowercase().replace(' ', "_"))
}
fn n12_y(r: &mut impl BufRead, w: &mut impl Write) -> std::io::Result<String> {
    let mut line = String::new();
    w.write_all(b"name? ")?;
    w.flush()?;
    r.read_line(&mut line)?;
    Ok(line.trim().to_lowercase().replace(' ', "_"))
}
// 13 a lazy iterator that reads, collected before or after the prompt
fn n13_x(lines: impl Iterator<Item = String>, n: usize) -> usize {
    let all = lines.count();
    println!("ready? {}", n * 2 + 1);
    if n > 40 {
        println!("many");
    }
    all * 3 + n
}
fn n13_y(lines: impl Iterator<Item = String>, n: usize) -> usize {
    println!("ready? {}", n * 2 + 1);
    if n > 40 {
        println!("many");
    }
    lines.count() * 3 + n
}
// 14 a loop reads the value again in each round
fn n14_x(items: &mut Vec<u32>, by: u32) -> usize {
    let end = items.len();
    let mut n = 0;
    while n < end {
        items.push(by * 3 + 1);
        n += 2;
        if items.len() > 500 {
            break;
        }
    }
    items.dedup();
    n
}
fn n14_y(items: &mut Vec<u32>, by: u32) -> usize {
    let mut n = 0;
    while n < items.len() {
        items.push(by * 3 + 1);
        n += 2;
        if items.len() > 500 {
            break;
        }
    }
    items.dedup();
    n
}
// 15 a snapshot of a field that the loop changes
struct Queue {
    items: Vec<u32>,
    limit: usize,
    seen: u32,
}
impl Queue {
    fn grow(&mut self) {
        self.limit += 1;
        self.seen ^= 5;
    }
    fn n15_x(&mut self, by: u32) -> usize {
        let limit = self.limit;
        for x in 0..by {
            self.grow();
            println!("{}", x * 2 + 1);
        }
        if self.seen > 3 {
            println!("seen");
        }
        limit * 2
    }
    fn n15_y(&mut self, by: u32) -> usize {
        for x in 0..by {
            self.grow();
            println!("{}", x * 2 + 1);
        }
        if self.seen > 3 {
            println!("seen");
        }
        self.limit * 2
    }
    // 16 a value that differs, which the code before it changes
    fn n16_x(&mut self, by: u32) -> usize {
        self.limit += by as usize * 2;
        self.seen = self.seen.wrapping_mul(by) ^ 9;
        if by > 3 {
            println!("{}", self.seen);
        }
        self.items.push(by);
        self.limit * 2
    }
    fn n16_y(&mut self, by: u32) -> usize {
        self.limit += by as usize * 2;
        self.seen = self.seen.wrapping_mul(by) ^ 9;
        if by > 3 {
            println!("{}", self.seen);
        }
        self.items.push(by);
        self.items.len() * 2
    }
    // 17 the old and the new value in the return
    fn n17_x(&mut self, by: u32) -> usize {
        let old = std::mem::replace(&mut self.limit, by as usize * 2);
        self.seen = self.seen.wrapping_mul(by) ^ 9;
        if by > 3 {
            println!("{}", self.seen);
        }
        old + 1
    }
    fn n17_y(&mut self, by: u32) -> usize {
        self.seen = self.seen.wrapping_mul(by) ^ 9;
        if by > 3 {
            println!("{}", self.seen);
        }
        std::mem::replace(&mut self.limit, by as usize * 2) + 1
    }
}
// 18 a value dropped at the end of the statement, or of the function
struct Span(&'static str);
impl Drop for Span {
    fn drop(&mut self) {
        println!("end {}", self.0);
    }
}
impl Span {
    fn id(&self) -> u32 {
        self.0.len() as u32
    }
}
fn n18_x(xs: &[u32]) -> u32 {
    let span = Span("sum");
    let id = span.id();
    let sum: u32 = xs.iter().map(|x| x * 3).sum();
    println!("{sum}");
    if sum > 9 {
        println!("big");
    }
    id + sum
}
fn n18_y(xs: &[u32]) -> u32 {
    let id = Span("sum").id();
    let sum: u32 = xs.iter().map(|x| x * 3).sum();
    println!("{sum}");
    if sum > 9 {
        println!("big");
    }
    id + sum
}
// 19 removal before or after the size is taken, over a map entry
fn n19_x(m: &mut HashMap<u32, String>, k: u32) -> usize {
    let n = m.len();
    if let Some(v) = m.remove(&k) {
        println!("{} {}", v.trim(), k * 3);
    }
    m.retain(|x, _| *x > 2);
    n * 2 + 1
}
fn n19_y(m: &mut HashMap<u32, String>, k: u32) -> usize {
    if let Some(v) = m.remove(&k) {
        println!("{} {}", v.trim(), k * 3);
    }
    m.retain(|x, _| *x > 2);
    m.len() * 2 + 1
}
// 20 an index that is out of range before or after the message
fn n20_x(xs: &[u32], at: usize) -> u32 {
    let x = xs[at];
    println!("at {}", at * 2 + 1);
    if at > 40 {
        println!("far");
    }
    heavy(xs) + x * 2
}
fn n20_y(xs: &[u32], at: usize) -> u32 {
    println!("at {}", at * 2 + 1);
    if at > 40 {
        println!("far");
    }
    heavy(xs) + xs[at] * 2
}
// 21 an assignment evaluates its right side first
fn n21_x(c: &mut Cur, xs: &mut Vec<u32>) -> usize {
    let at = usize::from(c.byte());
    xs[at] = c.word() * 2 + 1;
    if xs.len() > 40 {
        println!("far {}", c.line);
    }
    xs.len() * 3
}
fn n21_y(c: &mut Cur, xs: &mut Vec<u32>) -> usize {
    xs[usize::from(c.byte())] = c.word() * 2 + 1;
    if xs.len() > 40 {
        println!("far {}", c.line);
    }
    xs.len() * 3
}
// 22 a branch that may not run
fn n22_x(xs: &[u32], on: bool) -> u32 {
    let id = tick();
    let sum: u32 = xs.iter().map(|x| x * 3).sum();
    println!("{sum}");
    if on { sum + id } else { sum * 2 }
}
fn n22_y(xs: &[u32], on: bool) -> u32 {
    let sum: u32 = xs.iter().map(|x| x * 3).sum();
    println!("{sum}");
    if on { sum + tick() } else { sum * 2 }
}
// 23 `RefCell` borrowed for the statement or for the block
fn n23_x(a: &RefCell<Vec<u32>>, n: u32) -> u32 {
    let len = a.borrow().len() as u32;
    a.borrow_mut().push(n * 3 + 1);
    if n > 40 {
        println!("n {n}");
    }
    len * 2 + n
}
fn n23_y(a: &RefCell<Vec<u32>>, n: u32) -> u32 {
    a.borrow_mut().push(n * 3 + 1);
    if n > 40 {
        println!("n {n}");
    }
    a.borrow().len() as u32 * 2 + n
}
// 24 two `let`s that both read
fn n24_x(c: &mut Cur) -> u32 {
    let a = c.word();
    let b = c.word();
    let sum = a * 3 + b;
    if sum > 77 {
        println!("big {sum}");
    }
    println!("{}", c.line);
    sum / 3
}
fn n24_y(c: &mut Cur) -> u32 {
    let b = c.word();
    let a = c.word();
    let sum = a * 3 + b;
    if sum > 77 {
        println!("big {sum}");
    }
    println!("{}", c.line);
    sum / 3
}
// 25 user conversions and defaults may count
#[derive(Clone)]
struct Id(u32);
impl Default for Id {
    fn default() -> Self {
        Self(tick())
    }
}
fn n25_x(xs: &[u32]) -> u32 {
    let id = Id::default();
    let more = work(heavy(xs));
    println!("{more}");
    if more > 9 {
        println!("x");
    }
    more * 3 + id.0
}
fn n25_y(xs: &[u32]) -> u32 {
    let more = work(heavy(xs));
    println!("{more}");
    if more > 9 {
        println!("x");
    }
    more * 3 + Id::default().0
}
// 26 a moved `let` passes something that only one copy has
fn n26_x(q: &mut Queue, by: u32) -> usize {
    let n = q.items.len();
    let k = by * 3 + 1;
    println!("{k}");
    if k > 40 {
        println!("far");
    }
    n * 2 + k as usize
}
fn n26_y(q: &mut Queue, by: u32) -> usize {
    let k = by * 3 + 1;
    println!("{k}");
    q.items.clear();
    let n = q.items.len();
    if k > 40 {
        println!("far");
    }
    n * 2 + k as usize
}
// 27 the values that a change in between makes different
fn n27_x(items: &mut Vec<u32>, extra: &[u32]) -> usize {
    let count = items.len();
    items.extend(extra.iter().map(|x| x * 2 + 1));
    items.sort_unstable();
    items.dedup();
    count + extra.len() * 3
}
fn n27_y(items: &mut Vec<u32>, extra: &[u32]) -> usize {
    items.extend(extra.iter().map(|x| x * 2 + 1));
    items.sort_unstable();
    items.dedup();
    items.len() + extra.len() * 3
}
fn n28_x(items: &mut Vec<u64>) -> u128 {
    let start = Instant::now();
    items.sort_unstable();
    items.dedup();
    items.retain(|x| x % 3 != 1);
    items.push(items.len() as u64);
    start.elapsed().as_millis() * 2
}
fn n28_y(items: &mut Vec<u64>) -> u128 {
    items.sort_unstable();
    items.dedup();
    items.retain(|x| x % 3 != 1);
    items.push(items.len() as u64);
    let start = Instant::now();
    start.elapsed().as_millis() * 2
}

// 29 the clock behind a function
fn stamp() -> Instant {
    Instant::now()
}

fn n29_x(n: u32) -> u128 {
    let start = stamp();
    let sum = work(n);
    println!("{} {}", sum, n * 3 + 1);
    if sum > 5 {
        println!("much");
    }
    start.elapsed().as_millis()
}

fn n29_y(n: u32) -> u128 {
    let sum = work(n);
    let start = stamp();
    println!("{} {}", sum, n * 3 + 1);
    if sum > 5 {
        println!("much");
    }
    start.elapsed().as_millis()
}

// 30 which of the two messages comes counts
fn n30_x(a: Option<u32>, b: Option<u32>) -> u32 {
    println!("both");
    let x = a.expect("no width");
    let y = b.expect("no height") + 1;
    let all = x * 5 + y * 9;
    if all > 9 { all / 2 } else { all + x }
}
fn n30_y(a: Option<u32>, b: Option<u32>) -> u32 {
    println!("both");
    let y = b.expect("no height") + 1;
    let x = a.expect("no width");
    let all = x * 5 + y * 9;
    if all > 9 { all / 2 } else { all + x }
}
