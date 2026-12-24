/// `view` borrows from `buf`, which the block owns.
pub mod dereferenced {
    pub fn f1(a: &str, b: &str) -> usize {
        let mut buf = String::with_capacity(a.len() + b.len() + 4);
        buf.push_str(a);
        buf.push(':');
        buf.push_str(b);
        let view: &str = &*buf;

        let mut counts = [0usize; 4];
        for ch in view.chars() {
            counts[(ch as usize) & 3] += 1;
        }
        counts.iter().copied().max().unwrap_or(0) + a.len()
    }

    pub fn f2(a: &str, b: &str) -> usize {
        let mut buf = String::with_capacity(a.len() + b.len() + 4);
        buf.push_str(a);
        buf.push(':');
        buf.push_str(b);
        let view: &str = &*buf;

        let words: Vec<&str> = view.split(':').filter(|w| !w.is_empty()).collect();
        words.join("-").len() * 3 + b.len()
    }
}

/// `refs` borrows from `own`: only a block without it can give `refs` back.
pub mod pushed {
    pub fn alpha(x: u32, y: u32) -> usize {
        let own = format!("item-{x}-{y}");
        let mut refs = Vec::new();
        if x > 0 {
            refs.push(own.as_str());
        }
        if y > 0 {
            refs.push(own.trim());
        }
        let extra = refs.len().saturating_mul(2) + 1;
        if extra > 1 {
            refs.push("tail");
        }

        let mut total = 0usize;
        for s in refs {
            total += s.bytes().filter(|b| b.is_ascii_digit()).count();
        }
        total * 7 + 10
    }

    pub fn beta(x: u32, y: u32) -> usize {
        let own = format!("item-{x}-{y}");
        let mut refs = Vec::new();
        if x > 0 {
            refs.push(own.as_str());
        }
        if y > 0 {
            refs.push(own.trim());
        }
        let extra = refs.len().saturating_mul(2) + 1;
        if extra > 1 {
            refs.push("tail");
        }

        let joined = refs.join("/");
        let lines = joined.split('-').count();
        lines.saturating_mul(5) + joined.capacity()
    }
}

/// The helper gives nothing, the host needs the value.
pub mod thrown_away {
    pub fn helper(v: &mut Vec<i32>, x: i32) {
        let a = x.saturating_add(1);
        let b = a.saturating_mul(2);
        let c = b.saturating_sub(3);
        v.push(c);
        v.pop();
    }

    pub fn host(v: &mut Vec<i32>, x: i32) -> Option<i32> {
        let a = x.saturating_add(1);
        let b = a.saturating_mul(2);
        let c = b.saturating_sub(3);
        v.push(c);
        let popped = v.pop();
        popped
    }
}

/// The helper would keep the `String`.
pub mod moved {
    pub fn helper(s: String) -> usize {
        let trimmed = s.trim();
        let lines = trimmed.lines().count();
        let bytes = trimmed.len();
        lines.saturating_mul(2) + bytes
    }

    pub fn host(s: String) -> (usize, String) {
        let trimmed = s.trim();
        let lines = trimmed.lines().count();
        let bytes = trimmed.len();
        let score = lines.saturating_mul(2) + bytes;
        (score, s)
    }
}

/// A `&str` is no `u32` and no `String`.
pub mod two_types {
    fn log<T: core::fmt::Display>(v: T) {
        println!("{v}");
    }

    pub fn lit_a(xs: &[u32]) -> u32 {
        let mut total = 0;
        for &x in xs {
            total += x * 3 + 1;
            if total > 50 {
                total /= 2;
            }
        }
        log(42_i32);
        total
    }

    pub fn lit_b(xs: &[u32]) -> u32 {
        let mut total = 0;
        for &x in xs {
            total += x * 3 + 1;
            if total > 50 {
                total /= 2;
            }
        }
        log("hello");
        total
    }

    pub fn helper_u32(x: u32) {
        let a = "header";
        let b = a.len().saturating_add(1);
        let c = b.saturating_mul(2);
        log(c);
        log(x);
    }

    pub fn host_str() {
        let a = "header";
        let b = a.len().saturating_add(1);
        let c = b.saturating_mul(2);
        log(c);
        log("not a u32");
    }

    pub fn slug_owned(title: String) -> String {
        let mut out = String::new();
        for c in title.chars() {
            if c.is_alphanumeric() {
                out.extend(c.to_lowercase());
            } else if !out.ends_with('-') {
                out.push('-');
            }
        }
        out.trim_matches('-').to_string()
    }
    pub struct View<'a> {
        pub title: &'a str,
    }
    pub fn publish(view: &View<'_>) -> String {
        println!("pub");
        let mut out = String::new();
        for c in view.title.chars() {
            if c.is_alphanumeric() {
                out.extend(c.to_lowercase());
            } else if !out.ends_with('-') {
                out.push('-');
            }
        }
        out.trim_matches('-').to_string()
    }
}

/// The host has no token to pass.
pub mod token {
    pub struct PrivateToken;

    pub fn helper(x: i32, _token: PrivateToken) -> i32 {
        let a = x.saturating_add(1);
        let b = a.saturating_mul(2);
        let c = b.saturating_sub(3);
        c.saturating_mul(4) + a
    }

    pub fn host(x: i32) -> i32 {
        println!("host");
        let a = x.saturating_add(1);
        let b = a.saturating_mul(2);
        let c = b.saturating_sub(3);
        c.saturating_mul(4) + a
    }
}

/// `self` is behind a `&`.
pub mod by_value {
    pub trait Metric {
        fn raw(&self) -> usize;
        fn consume_score(self) -> usize
        where
            Self: Sized,
        {
            let a = self.raw().saturating_add(1);
            let b = a.saturating_mul(2);
            b.saturating_sub(3) + a
        }
    }

    pub struct Foo(pub String, pub usize);

    impl Metric for Foo {
        fn raw(&self) -> usize {
            self.1
        }
    }

    impl Foo {
        pub fn peek_score(&self) -> usize {
            println!("{}", self.0);
            let a = self.raw().saturating_add(1);
            let b = a.saturating_mul(2);
            b.saturating_sub(3) + a
        }
    }
}

/// Only `Wrapper<u8>` has the trait.
pub mod other_wrapper {
    pub trait Base {
        fn raw(&self) -> usize;
    }
    pub trait Metric: Base {
        fn score(&self) -> usize {
            let n = self.raw();
            let a = n.saturating_add(1);
            let b = a.saturating_mul(2);
            b.saturating_sub(3) + a
        }
    }

    pub struct Wrapper<T>(pub T, pub usize);

    impl<T> Base for Wrapper<T> {
        fn raw(&self) -> usize {
            self.1
        }
    }

    impl Metric for Wrapper<u8> {}

    impl Wrapper<String> {
        pub fn compute(&self) -> usize {
            println!("{}", self.0);
            let n = self.raw();
            let a = n.saturating_add(1);
            let b = a.saturating_mul(2);
            b.saturating_sub(3) + a
        }
    }
}

/// Each round needs a token of its own.
pub mod each_round {
    pub struct Token(pub u32);
    impl From<u32> for Token {
        fn from(v: u32) -> Self {
            Self(v)
        }
    }

    pub fn fill_a(out: &mut Vec<Token>, n: usize) -> usize {
        let mut count: usize = 0;
        for i in 0..n {
            if i % 2 == 0 {
                out.push(Token(1));
                count += 1;
            }
        }
        count.saturating_mul(2) + out.len()
    }

    pub fn fill_b(out: &mut Vec<Token>, n: usize) -> usize {
        let mut count: usize = 0;
        for i in 0..n {
            if i % 2 == 0 {
                out.push(Token::from(2));
                count += 1;
            }
        }
        count.saturating_mul(2) + out.len()
    }
}

/// The second read comes after the write.
pub mod stale {
    pub struct Pair {
        pub a: i32,
        pub b: i32,
    }

    pub fn run_a(p: &mut Pair, n: i32) -> i32 {
        let start = p.a;
        if start > n {
            p.a = n;
            p.b = n;
        }
        let end = p.a;
        start.saturating_add(end).saturating_mul(2) + p.b
    }

    pub fn run_b(p: &mut Pair, n: i32) -> i32 {
        let start = p.b;
        if start > n {
            p.a = n;
            p.b = n;
        }
        let end = p.b;
        start.saturating_add(end).saturating_mul(2) + p.b
    }
}

/// One function would need a trait for the numbers.
pub mod numbers {
    pub fn mix_u32(a: u32, b: u32, c: u32) -> u32 {
        let x = (a ^ b) | (b & c);
        let y = !x ^ (a & c);
        let z = (x >> y) | (y << a);
        z ^ x ^ y
    }

    pub fn mix_u64(a: u64, b: u64, c: u64) -> u64 {
        let x = (a ^ b) | (b & c);
        let y = !x ^ (a & c);
        let z = (x >> y) | (y << a);
        z ^ x ^ y
    }
}

/// The closure cannot await.
pub mod in_closure {
    pub async fn helper(x: i32) -> i32 {
        let a = x.saturating_add(1);
        let b = a.saturating_mul(2);
        let c = b.saturating_sub(3);
        c.saturating_mul(4) + a
    }

    pub async fn host(items: Vec<i32>) -> Vec<i32> {
        items
            .into_iter()
            .map(|x| {
                let a = x.saturating_add(1);
                let b = a.saturating_mul(2);
                let c = b.saturating_sub(3);
                c.saturating_mul(4) + a
            })
            .collect()
    }
}

// `y` does not live as long as the call asks for
pub mod outlives {
    pub fn helper<'a, 'b: 'a>(x: &'a str, y: &'b str) -> &'a str {
        let n = x.len() * 2;
        println!("{n}");
        if n > y.len() + 3 {
            println!("long");
        }
        x
    }

    pub fn host<'a, 'b>(x: &'a str, y: &'b str) -> &'a str {
        println!("host");
        let n = x.len() * 2;
        println!("{n}");
        if n > y.len() + 3 {
            println!("long");
        }
        x
    }
}

// one list cannot be lent twice
pub mod lent_twice {
    pub fn helper(a: &mut Vec<u32>, b: &mut Vec<u32>, n: usize) {
        let k = a.len() * n;
        if k > 7 {
            println!("big {k}");
        }
        let m = b.len() + k * 2;
        println!("{m}");
    }

    pub fn host(a: &mut Vec<u32>, n: usize) -> usize {
        let k = a.len() * n;
        if k > 7 {
            println!("big {k}");
        }
        let m = a.len() + k * 2;
        println!("{m}");
        n + 1
    }
}

// `ref` does not show that a `String` is `Copy`
pub mod by_ref {
    pub fn peek(value: &String) -> usize {
        let ref borrowed = *value;
        borrowed.len()
    }

    pub fn helper(s: String) -> usize {
        let n = s.len() * 3;
        if n > 10 {
            println!("long {s}");
        }
        n + s.capacity()
    }

    pub fn host(s: String) -> (usize, String) {
        let n = s.len() * 3;
        if n > 10 {
            println!("long {s}");
        }
        let score = n + s.capacity();
        (score, s)
    }
}

pub mod awaited {
    async fn tick(n: u32) -> u32 {
        n
    }

    pub async fn helper(n: u32) -> u32 {
        let k = tick(n).await * 3;
        if k > 9 {
            println!("big {k}");
        }
        k + n * 2
    }

    pub async fn host(n: u32) -> u32 {
        println!("host");
        let k = tick(n).await * 3;
        if k > 9 {
            println!("big {k}");
        }
        let r = k + n * 2;
        r * r
    }
}
