//! Code that looks alike and has to stay apart.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub fn run() {
    let mut reader = util::Reader {
        data: vec![1; 8],
        at: 0,
    };
    println!("{}", read_pair(&mut reader));
    println!("{:?}", util::Redirect::pipes(&Save));
    println!("{}", is_curved(true, false, true));
    println!("{}", calls_one::total(&[1]) + calls_other::total(&[1]));
    println!("{}{}", next_order("a"), next_user("a"));
    let list = Mutex::new(vec![1]);
    println!("{}", held(&list, 1) + released(&list, 1));
    let mut grid = Grid {
        cells: vec![1],
        width: 1,
    };
    println!("{:?}", grid.cell_mut(0, 0).is_some());
    println!("{:?}", grid.cell(0, 0));
    println!("{:?}", (sum_of("a", 1), sum_or("a", "b")));
    println!("{}", hash_default(&[1]));
    println!("{}{}", open_one("a"), open_other("a"));
    println!("{:?}", (v1::encode(&[("a", 1)]), v2::encode(&[("a", 1)])));
    println!("{:?}", (spec_read(), spec_write()));
    println!("{:?}", load(&["a"]));
    drop(load_async(&["a"]));
    println!("{}", first_wins(&mut vec![1]) && last_wins(&mut vec![1]));
    println!("{} {}", mean_small(&[1]), mean_large(&[1]));
    println!("{} {}", shadowed(1, 2), renamed(1, 2));
    println!("{}{:?}", stats(&[1.0]), stats_of(&[1.0], "ms"));
    println!("{}", depth(&[], 0, 0) + depth_loud(&[], 0, 0));
    println!("{:?}", (Meters(1.0).to_string(), Feet(1.0).to_string()));
    #[allow(deprecated)]
    let old = parse_old("a");
    println!("{:?}", (old, parse_new("a")));
    println!("{:?}", (first_word("a b"), first_line("a b")));
    let format = Format { major: 1, minor: 2 };
    println!("{}{}", format.has_extras(), format.sorts_groups());
    println!("{:?}", (longest_field("a;b", 1), field_count("a;b", 1)));
    println!("{:?}", (sum_all(&[1], &["a"]), least_all(&[1], &["a"])));
    let mut index = Index {
        rows: vec!["a".to_owned()],
        sizes: HashMap::new(),
        starts: Vec::new(),
    };
    index.rebuild();
    println!("{}", index.push("b"));
    println!("{} {}", scaled_sum(&[1], 2), scaled_top(&[1], 2));
    index.count_all();
    index.count(1);
    println!("{:?}", (once(&[1], 2), each(&[1], 2)));
}

// The same text calls two different functions.
mod calls_one {
    fn weigh(x: u32) -> u32 {
        x.rotate_left(3) ^ 7
    }

    pub fn total(items: &[u32]) -> u32 {
        let mut sum = 0_u32;
        for item in items {
            if *item > 10 {
                sum = sum.wrapping_add(weigh(*item));
            } else {
                sum ^= item;
            }
        }
        sum
    }
}

mod calls_other {
    fn weigh(x: u32) -> u32 {
        x / 3 + 11
    }

    pub fn total(items: &[u32]) -> u32 {
        let mut sum = 0_u32;
        for item in items {
            if *item > 10 {
                sum = sum.wrapping_add(weigh(*item));
            } else {
                sum ^= item;
            }
        }
        sum
    }
}

// Each has a counter of its own.
fn next_order(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if prefix.is_empty() {
        format!("{id}")
    } else {
        format!("{prefix}-{id}-{}", prefix.len() + 1)
    }
}

fn next_user(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if prefix.is_empty() {
        format!("{id}")
    } else {
        format!("{prefix}-{id}-{}", prefix.len() + 1)
    }
}

// One computes under the lock, the other does not.
fn slow(count: usize, list: &Mutex<Vec<u32>>) -> usize {
    count + list.try_lock().map_or(1000, |list| list.len())
}

fn held(list: &Mutex<Vec<u32>>, extra: usize) -> usize {
    let guard = list.lock().unwrap();
    let count = guard.len() + extra * 2;
    let out = slow(count, list);
    drop(guard);
    out + extra
}

fn released(list: &Mutex<Vec<u32>>, extra: usize) -> usize {
    let guard = list.lock().unwrap();
    let count = guard.len() + extra * 2;
    drop(guard);
    let out = slow(count, list);
    out + extra
}

// Shared and mutable access.
struct Grid {
    cells: Vec<u32>,
    width: usize,
}

impl Grid {
    fn cell(&self, x: usize, y: usize) -> Option<&u32> {
        if x >= self.width {
            return None;
        }
        let index = y.checked_mul(self.width)?.checked_add(x)?;
        self.cells.get(index).filter(|_| index < 1000)
    }

    fn cell_mut(&mut self, x: usize, y: usize) -> Option<&mut u32> {
        if x >= self.width {
            return None;
        }
        let index = y.checked_mul(self.width)?.checked_add(x)?;
        self.cells.get_mut(index).filter(|_| index < 1000)
    }
}

// `?` turns the errors into different types.
#[derive(Debug)]
#[allow(dead_code)]
enum ErrorOfOne {
    Io(std::io::Error),
    Number(std::num::ParseIntError),
}

#[derive(Debug)]
#[allow(dead_code)]
enum ErrorOfOther {
    Io(std::io::Error),
    Number(std::num::ParseIntError),
}

impl From<std::io::Error> for ErrorOfOne {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<std::num::ParseIntError> for ErrorOfOne {
    fn from(error: std::num::ParseIntError) -> Self {
        Self::Number(error)
    }
}

impl From<std::io::Error> for ErrorOfOther {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<std::num::ParseIntError> for ErrorOfOther {
    fn from(error: std::num::ParseIntError) -> Self {
        Self::Number(error)
    }
}

fn sum_of(path: &str, bump: u32) -> Result<String, ErrorOfOne> {
    let text = std::fs::read_to_string(path)?;
    let mut total = 0;
    for line in text.lines() {
        let number: u32 = line.trim().parse()?;
        total += number * 2;
    }
    Ok(format!("a{}", total + bump))
}

fn sum_or(path: &str, name: &str) -> Result<u32, ErrorOfOther> {
    let text = std::fs::read_to_string(path)?;
    let mut total = 0;
    for line in text.lines() {
        let number: u32 = line.trim().parse()?;
        total += number * 2;
    }
    if name.is_empty() {
        return Ok(0);
    }
    Ok(total)
}

// A variant for each set of features: neither is there whenever the other is.
#[cfg(not(feature = "fast"))]
#[allow(dead_code)]
fn hash_fast(data: &[u8]) -> u64 {
    let mut hash = 14_695_981_039_346_656_037_u64;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    if hash == 0 { 1 } else { hash }
}

#[cfg(not(feature = "slow"))]
fn hash_default(data: &[u8]) -> u64 {
    let mut hash = 14_695_981_039_346_656_037_u64;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    if hash == 0 { 1 } else { hash }
}

// What the `cfg` inside switches off differs.
fn open_one(name: &str) -> String {
    let mut path = String::from("/tmp/");
    #[cfg(windows)]
    {
        path = path.replace('/', "\\");
    }
    for part in name.split('.') {
        path.push_str(part);
        path.push('_');
    }
    path.trim_end_matches('_').to_string()
}

fn open_other(name: &str) -> String {
    let mut path = String::from("/tmp/");
    #[cfg(windows)]
    {
        path.insert_str(0, "C:");
    }
    for part in name.split('.') {
        path.push_str(part);
        path.push('_');
    }
    path.trim_end_matches('_').to_string()
}

// Versions of a format, each of which has to stay as it is.
mod v1 {
    pub fn encode(fields: &[(&str, u32)]) -> Vec<u8> {
        let mut out = vec![1];
        for (name, value) in fields {
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }
}

mod v2 {
    pub fn encode(fields: &[(&str, u32)]) -> Vec<u8> {
        let mut out = vec![2];
        for (name, value) in fields {
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }
}

// Data in the shape of code.
#[derive(Debug)]
#[allow(dead_code)]
struct Spec {
    name: String,
    flags: Vec<String>,
    help: String,
    level: u8,
}

fn spec_read() -> Spec {
    Spec {
        name: "read".to_string(),
        flags: vec!["a".to_string(), "b".to_string(), "c".to_string()],
        help: "Reads a file from the disk".to_string(),
        level: 1,
    }
}

fn spec_write() -> Spec {
    Spec {
        name: "write".to_string(),
        flags: vec!["x".to_string(), "y".to_string(), "z".to_string()],
        help: "Writes a file to the disk".to_string(),
        level: 2,
    }
}

// Sync and async twins.
async fn fetch_async(key: &str) -> Option<String> {
    std::future::ready(Some(key.to_owned())).await
}

fn fetch(key: &str) -> Option<String> {
    Some(key.to_owned())
}

async fn load_async(keys: &[&str]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for key in keys {
        if let Some(value) = fetch_async(key).await {
            out.insert((*key).to_owned(), value.trim().to_uppercase());
        }
    }
    out
}

fn load(keys: &[&str]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for key in keys {
        if let Some(value) = fetch(key) {
            out.insert((*key).to_owned(), value.trim().to_uppercase());
        }
    }
    out
}

// The operands run in the other order.
fn first_wins(list: &mut Vec<u32>) -> bool {
    let limit = list.len() as u32 + 3;
    list.push(limit * 2);
    list.pop().unwrap_or(0) > list.pop().unwrap_or(limit) && list.iter().sum::<u32>() + limit > 9
}

fn last_wins(list: &mut Vec<u32>) -> bool {
    let limit = list.len() as u32 + 3;
    list.push(limit * 2);
    list.pop().unwrap_or(limit) < list.pop().unwrap_or(0) && list.iter().sum::<u32>() + limit > 9
}

// Generic code over two number types that computes with them needs a trait for that.
fn mean_small(values: &[u32]) -> u32 {
    let mut sum = 0;
    for value in values {
        sum += value * 2 + 1;
    }
    if values.is_empty() { 0 } else { sum / 3 - 1 }
}

fn mean_large(values: &[i64]) -> i64 {
    let mut sum = 0;
    for value in values {
        sum += value * 2 + 1;
    }
    if values.is_empty() { 0 } else { sum / 3 - 1 }
}

// Another local is used after the shadowing.
fn shadowed(x: u32, y: u32) -> u32 {
    let z = x * 3 + y;
    let x = z ^ 5;
    let w = x + z * 2;
    if w > 9 { w - x } else { x + z }
}

fn renamed(x: u32, y: u32) -> u32 {
    let z = x * 3 + y;
    let q = z ^ 5;
    let w = x + z * 2;
    if w > 9 { w - x } else { q + z }
}

// A block that gives five values.
fn stats(values: &[f64]) -> String {
    let count = values.len() as f64;
    let sum: f64 = values.iter().sum();
    let mean = sum / count;
    let spread = values.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / count;
    let most = values.iter().copied().fold(f64::MIN, f64::max);
    format!("{count} {sum} {mean} {spread} {most}")
}

fn stats_of(values: &[f64], unit: &str) -> Vec<f64> {
    let count = values.len() as f64;
    let sum: f64 = values.iter().sum();
    let mean = sum / count;
    let spread = values.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / count;
    let most = values.iter().copied().fold(f64::MIN, f64::max);
    if unit == "ms" {
        vec![count, sum]
    } else {
        vec![mean, spread, most]
    }
}

// Each calls itself.
fn depth(tree: &[Vec<usize>], at: usize, seen: usize) -> usize {
    if at >= tree.len() || seen > 9 {
        return seen;
    }
    let mut best = seen;
    for &kid in &tree[at] {
        best = best.max(depth(tree, kid, seen + 1));
    }
    best
}

fn depth_loud(tree: &[Vec<usize>], at: usize, seen: usize) -> usize {
    println!("{at}");
    if at >= tree.len() || seen > 9 {
        return seen;
    }
    let mut best = seen;
    for &kid in &tree[at] {
        best = best.max(depth_loud(tree, kid, seen + 1));
    }
    best
}

// Implementations of a trait of the standard library.
struct Meters(f64);
struct Feet(f64);

impl std::fmt::Display for Meters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let whole = self.0.trunc();
        let rest = (self.0 - whole).abs() * 100.0;
        if rest > 0.5 {
            write!(f, "{whole}.{rest}")
        } else {
            write!(f, "{whole}")
        }
    }
}

impl std::fmt::Display for Feet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let whole = self.0.trunc();
        let rest = (self.0 - whole).abs() * 100.0;
        if rest > 0.5 {
            write!(f, "{whole}.{rest}")
        } else {
            write!(f, "{whole}")
        }
    }
}

// The deprecated one stays as it was until it goes.
#[deprecated]
fn parse_old(text: &str) -> Option<(String, usize)> {
    let head = text.trim().split(',').next()?;
    let size = head.chars().filter(|c| c.is_alphanumeric()).count();
    (size > 2).then(|| (head.to_uppercase(), size * 2))
}

fn parse_new(text: &str) -> Option<(String, usize)> {
    let head = text.trim().split(';').next()?;
    let size = head.chars().filter(|c| c.is_alphanumeric()).count();
    (size > 2).then(|| (head.to_uppercase(), size * 2))
}

// Too little code for a function of its own.
fn first_word(text: &str) -> Option<&str> {
    text.split(' ').find(|part| !part.is_empty())
}

fn first_line(text: &str) -> Option<&str> {
    text.split('\n').find(|part| !part.is_empty())
}

// Two facts about a format that hold from the same version on today.
struct Format {
    major: u32,
    minor: u32,
}

impl Format {
    fn has_extras(&self) -> bool {
        self.major >= 2 && self.minor >= 1
    }

    fn sorts_groups(&self) -> bool {
        self.major >= 2 && self.minor >= 1
    }
}

// What the block gives borrows from what it makes.
fn longest_field(text: &str, extra: usize) -> usize {
    let folded = text.trim().replace(';', "\n").to_lowercase();
    let fields = folded.lines().filter(|line| !line.trim().is_empty());
    let longest = fields.map(|field| field.len()).max();
    longest.unwrap_or(0) + extra
}

fn field_count(text: &str, times: usize) -> usize {
    if times > 9 {
        return 0;
    }
    let folded = text.trim().replace(';', "\n").to_lowercase();
    let fields = folded.lines().filter(|line| !line.trim().is_empty());
    fields.count() * times
}

// The iterator that the block gives has a closure that borrows `scale`.
fn scaled_sum(values: &[usize], factor: usize) -> usize {
    let scale = factor * 3 + 1;
    let scaled = values
        .iter()
        .filter(|value| **value > 2)
        .map(|value| value * scale + value / 2);
    scaled.sum()
}

fn scaled_top(values: &[usize], factor: usize) -> usize {
    if factor == 0 {
        return 0;
    }
    let scale = factor * 3 + 1;
    let scaled = values
        .iter()
        .filter(|value| **value > 2)
        .map(|value| value * scale + value / 2);
    scaled.max().unwrap_or(0) * 2
}

// The function that differs is called with two types, which no closure can be.
fn sum_of_all<T: Copy>(items: &[T], size: impl Fn(T) -> usize) -> usize {
    items.iter().map(|&item| size(item)).sum()
}

fn least_of_all<T: Copy>(items: &[T], size: impl Fn(T) -> usize) -> usize {
    items.iter().map(|&item| size(item)).min().unwrap_or(0)
}

fn sum_all(numbers: &[usize], names: &[&str]) -> usize {
    let mut out = numbers.len() * 3;
    out += sum_of_all(numbers, |number| number + 1);
    out ^= sum_of_all(names, |name| name.len() + 2);
    if out > 100 {
        out / 2
    } else {
        out + names.len()
    }
}

fn least_all(numbers: &[usize], names: &[&str]) -> usize {
    let mut out = numbers.len() * 3;
    out += least_of_all(numbers, |number| number + 1);
    out ^= least_of_all(names, |name| name.len() + 2);
    if out > 100 {
        out / 2
    } else {
        out + names.len()
    }
}

// A function for the block would borrow `self` twice in `rebuild`.
struct Index {
    rows: Vec<String>,
    sizes: HashMap<usize, usize>,
    starts: Vec<String>,
}

impl Index {
    fn rebuild(&mut self) {
        self.sizes.clear();
        for row in &self.rows {
            *self.sizes.entry(row.len()).or_insert(0) += 1;
            let start: String = row.chars().take(3).collect();
            self.starts.push(start.to_lowercase());
        }
    }

    // The same for a call of `count`: the loop holds `self.rows`.
    fn count_all(&mut self) {
        for at in self.rows.iter().map(String::len) {
            let known = self.sizes.get(&at).copied().unwrap_or(0);
            if known > 3 {
                self.sizes.insert(at, known / 2 + 1);
            }
        }
    }

    fn count(&mut self, at: usize) {
        let known = self.sizes.get(&at).copied().unwrap_or(0);
        if known > 3 {
            self.sizes.insert(at, known / 2 + 1);
        }
    }

    fn push(&mut self, row: &str) -> usize {
        *self.sizes.entry(row.len()).or_insert(0) += 1;
        let start: String = row.chars().take(3).collect();
        self.starts.push(start.to_lowercase());
        self.rows.push(row.to_owned());
        self.rows.len()
    }
}

// One computes the value once, the other in each round.
fn costly(count: usize) -> usize {
    (0..count).map(|index| index * index % 7).sum()
}

fn once(values: &[usize], count: usize) -> usize {
    let extra = costly(count);
    let mut sum = 0;
    for value in values {
        if *value > 3 {
            sum += value * 2 + extra;
        } else {
            sum ^= value;
        }
    }
    sum + values.len()
}

fn each(values: &[usize], count: usize) -> usize {
    let mut sum = 0;
    for value in values {
        if *value > 3 {
            sum += value * 2 + costly(count);
        } else {
            sum ^= value;
        }
    }
    sum + values.len()
}

// The first byte is the high one here, and the low one in `util`.
fn read_pair(reader: &mut util::Reader) -> u32 {
    let head = u32::from(reader.byte()) << 8 | u32::from(reader.byte());
    let tail = u32::from(reader.byte()) << 8 | u32::from(reader.byte());
    if head > tail {
        head - tail
    } else {
        tail - head + 7
    }
}

struct Save;

impl util::Redirect for Save {
    fn pipes(&self) -> (Option<&'static str>, Option<&'static str>) {
        (Some("null"), Some("pipe"))
    }
}

// Three switches and three facts.
fn is_curved(layered: bool, world: bool, packed: bool) -> bool {
    layered && world && !packed
}
