use std::fmt::Debug;

// FP-15b: multi-bound trait object behind `&mut` must be parenthesized in diagnostics.
trait Stream {
    fn next_byte(&mut self) -> u8;
}

struct MemStream(u8);
struct NullStream;

impl Stream for MemStream {
    fn next_byte(&mut self) -> u8 {
        self.0
    }
}

impl Stream for NullStream {
    fn next_byte(&mut self) -> u8 {
        0
    }
}

fn take_stream<R>(reader: R) -> Option<R> {
    Some(reader)
}

// Negative: APIT `impl Trait` (`synthetic: true`) must stay skipped.
fn accept_apit(mut s: impl Stream) -> u8 {
    s.next_byte()
}

// FN-10a positive: private struct with manual `Clone` & `Default` impls instantiated with one
// `(K, V)` pair only -> both `K` and `V` must be reported.
struct LayeredMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> LayeredMap<K, V> {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn insert(&mut self, key: K, value: V) {
        self.entries.push((key, value));
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

impl<K: Clone, V: Clone> Clone for LayeredMap<K, V> {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
        }
    }
}

impl<K, V> Default for LayeredMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

// FN-10a mixed positive/negative: `K` takes two types (`String` and `u64`), `V` takes only `u32`.
struct MultiMap<K, V> {
    entries: Vec<(K, V)>,
}

impl<K, V> MultiMap<K, V> {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn push(&mut self, key: K, value: V) {
        self.entries.push((key, value));
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

impl<K: Clone, V: Clone> Clone for MultiMap<K, V> {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
        }
    }
}

impl<K, V> Default for MultiMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

// Negative: trait method's own generic parameter flowing into a free helper must keep it open.
fn format_val<T: Debug>(value: T) -> String {
    format!("{value:?}")
}

trait Visit {
    fn visit<T: Debug>(&self, value: T) -> String;
}

struct Printer;
struct Quoter;

impl Visit for Printer {
    fn visit<T: Debug>(&self, value: T) -> String {
        format_val(value)
    }
}

impl Visit for Quoter {
    fn visit<T: Debug>(&self, value: T) -> String {
        format!("'{}'", format_val(value))
    }
}

fn main() {
    let mut mem = MemStream(7);
    let dyn_stream: &mut (dyn Stream + Unpin) = &mut mem;
    let byte = take_stream(dyn_stream).map_or(0, Stream::next_byte);

    let mut layered: LayeredMap<String, u32> = LayeredMap::default();
    layered.insert("k".to_owned(), 1);
    let layered_copy = layered.clone();

    let mut m1: MultiMap<String, u32> = MultiMap::default();
    m1.push("a".to_owned(), 1);
    let mut m2: MultiMap<u64, u32> = MultiMap::default();
    m2.push(2, 3);
    let m1_copy = m1.clone();

    println!(
        "{byte} {} {} {} {} {} {} {}",
        accept_apit(NullStream),
        layered_copy.len(),
        m1_copy.len(),
        m2.len(),
        Printer.visit(1u16),
        Quoter.visit(2u32),
        format_val(3u8),
    );
}
