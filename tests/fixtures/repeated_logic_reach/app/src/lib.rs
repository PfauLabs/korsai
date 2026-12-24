// a macro crate exports nothing else
pub fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

pub fn compute(x: i32) -> i32 {
    let a = x.wrapping_mul(3).wrapping_add(1);
    if a > 10 { a - 5 } else { a + 5 }
}

// a feature of `app` is not the one of `dep`
#[cfg(feature = "tls")]
pub fn starts(x: i32) -> i32 {
    println!("starts");
    let a = x.wrapping_mul(3).wrapping_add(1);
    let b = a.wrapping_mul(2).wrapping_sub(5);
    if b > 10 { b - 5 } else { b + 5 }
}

// nobody outside `dep` has a `Secret`, and a trait keeps its methods
pub struct Local;

impl Local {
    pub fn count(&self, x: usize) -> usize {
        let a = x.saturating_mul(3).saturating_add(1);
        if a > 10 { a - 5 } else { a + 5 }
    }
}

impl dep::Work for Local {
    fn run(&self, x: i32) -> i32 {
        let a = x.wrapping_mul(13).wrapping_add(1);
        let b = a.wrapping_mul(5).wrapping_sub(2);
        let c = b.wrapping_add(x).wrapping_mul(7);
        if c > 100 { c - a + b } else { c + a - b }
    }
}

pub fn calc(text: &str) -> usize {
    let words = text.split_whitespace().filter(|word| word.len() > 3).count();
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty()).count();
    words * 7 + lines * 30
}

pub fn split_lines(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in input.split('\n') {
        let trimmed = part.trim_end();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
    out
}

// the build script of each package sets this for itself
#[cfg(all(not(has_backend), not(target_backend)))]
pub fn pack(x: u32, y: u32) -> u32 {
    let a = x * 3 + y;
    if a > 9 {
        println!("big {a}");
    }
    a ^ (y << 2)
}
