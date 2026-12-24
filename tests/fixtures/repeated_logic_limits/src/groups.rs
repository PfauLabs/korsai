/// `v1` and `v2` stay apart, also with `raw` between them.
pub mod versions {
    pub mod v1 {
        pub fn parse(input: &str) -> Option<u64> {
            let s = input.trim().strip_prefix("v1:")?;
            let n: u64 = s.parse().ok()?;
            Some(n.saturating_mul(2).saturating_add(1))
        }
    }
    pub mod raw {
        pub fn parse(input: &str) -> Option<u64> {
            let s = input.trim().strip_prefix("raw:")?;
            let n: u64 = s.parse().ok()?;
            Some(n.saturating_mul(2).saturating_add(1))
        }
    }
    pub mod v2 {
        pub fn parse(input: &str) -> Option<u64> {
            let s = input.trim().strip_prefix("v2:")?;
            let n: u64 = s.parse().ok()?;
            Some(n.saturating_mul(2).saturating_add(1))
        }
    }
}

/// Only async functions can share the `await`; `c_sync` has a part of its own with `a_async`.
pub mod one_async {
    async fn step(x: u32) -> u32 {
        x + 1
    }

    pub async fn a_async(x: u32, y: u32) -> u32 {
        let p = x.saturating_add(y).saturating_mul(2);
        let q = p.saturating_sub(x).saturating_add(3);
        let r = q.saturating_mul(y).saturating_add(p);
        let s = r.saturating_add(q).saturating_sub(1);
        let t = step(s).await;

        let mut v = Vec::new();
        v.push(t);
        v.push(x);
        v.sort();
        v.iter().sum()
    }

    pub async fn b_async(x: u32, y: u32) -> u32 {
        let p = x.saturating_add(y).saturating_mul(2);
        let q = p.saturating_sub(x).saturating_add(3);
        let r = q.saturating_mul(y).saturating_add(p);
        let s = r.saturating_add(q).saturating_sub(1);
        let t = step(s).await;

        let txt = format!("{t}-{y}");
        txt.len() as u32 + t
    }

    pub fn c_sync(x: u32, y: u32) -> u32 {
        let p = x.saturating_add(y).saturating_mul(2);
        let q = p.saturating_sub(x).saturating_add(3);
        let r = q.saturating_mul(y).saturating_add(p);
        let s = r.saturating_add(q).saturating_sub(1);

        let arr = [s, x, y, s ^ y];
        arr.into_iter().fold(1u32, |a, b| a.wrapping_mul(b | 1))
    }
}

/// Two pairs of copies, each under a `cfg`.
pub mod two_cfgs {
    #[cfg(feature = "a")]
    pub fn a1(x: i32) -> i32 {
        let y = x.wrapping_mul(3) + 1;
        if y > 10 { y - 5 } else { y + 5 }
    }
    #[cfg(feature = "a")]
    pub fn a2(x: i32) -> i32 {
        let y = x.wrapping_mul(3) + 1;
        if y > 10 { y - 5 } else { y + 5 }
    }

    #[cfg(feature = "b")]
    pub fn b1(x: i32) -> i32 {
        let y = x.wrapping_mul(3) + 1;
        if y > 10 { y - 5 } else { y + 5 }
    }
    #[cfg(feature = "b")]
    pub fn b2(x: i32) -> i32 {
        let y = x.wrapping_mul(3) + 1;
        if y > 10 { y - 5 } else { y + 5 }
    }
}

/// An expression against a block.
pub mod expression {
    fn helper_a(x: i32) -> i32 {
        x + 1
    }
    fn helper_b(x: i32) -> i32 {
        x * 3
    }
    fn combine(a: i32, b: i32) -> i32 {
        a ^ b
    }

    pub fn f1(cond: bool, x: i32) -> i32 {
        let a = x * 2 + 1;
        let b = a * 3 + x;
        let c = b * 5 + a;
        let d = if cond { helper_a(c) } else { c + 7 };
        d * 2 + a + b + c
    }

    pub fn f2(cond: bool, x: i32) -> i32 {
        let a = x * 2 + 1;
        let b = a * 3 + x;
        let c = b * 5 + a;
        let d = if cond {
            let tmp = helper_b(c);
            combine(tmp, tmp)
        } else {
            c + 7
        };
        d * 2 + a + b + c
    }
}

/// A name that one copy gives an argument.
pub mod name {
    fn make_arg(x: i32) -> i32 {
        x + 1
    }
    fn foo(a: i32, b: i32) -> i32 {
        a * b
    }
    fn bar(a: i32, b: i32) -> i32 {
        a + b
    }

    pub fn f1(x: i32) -> i32 {
        let a = x * 2 + 1;
        let b = a * 3 + x;
        let tmp = make_arg(b);
        let r = foo(tmp, 10);
        r * 2 + a + b + x
    }

    pub fn f2(x: i32) -> i32 {
        let a = x * 2 + 1;
        let b = a * 3 + x;
        let r = bar(b, 20);
        r * 2 + a + b + x
    }
}

/// A dereferenced receiver.
pub mod receiver {
    pub struct Post {
        pub body: String,
    }
    impl Post {
        pub fn first_long(&self, limit: usize) -> Option<&str> {
            self.body
                .split_whitespace()
                .find(|w| w.len() > limit && !w.starts_with('-'))
        }
    }
    pub fn shout(p: &Post, least: usize) -> String {
        let word = (*p)
            .body
            .split_whitespace()
            .find(|w| w.len() > least && !w.starts_with('-'));
        word.unwrap_or("nothing").to_uppercase()
    }
}

/// One local against two.
pub mod twice {
    pub fn block_a(x: usize, label: &str) -> usize {
        println!("{label}");
        let mut sum = 0;
        for i in 0..x {
            if i % 3 == 0 {
                sum += i * 2 + x;
            }
            println!("{i} {sum}");
        }
        sum * 3 + 1
    }
    pub fn block_b(limit: usize, bonus: usize, tag: &str) -> usize {
        println!("tag: {tag}");
        let mut sum = 0;
        for i in 0..limit {
            if i % 3 == 0 {
                sum += i * 2 + bonus;
            }
            println!("{i} {sum}");
        }
        sum * 3 + 1
    }

    pub fn fam1(x: u32) -> u32 {
        let a = x.wrapping_mul(10).wrapping_add(1);
        let b = a.wrapping_mul(20).wrapping_sub(2);
        let c = b.wrapping_add(x).wrapping_mul(3);
        if c > 100 { c - a } else { c + b }
    }
    pub fn fam2(x: u32) -> u32 {
        let a = x.wrapping_mul(11).wrapping_add(1);
        let b = a.wrapping_mul(20).wrapping_sub(2);
        let c = b.wrapping_add(x).wrapping_mul(3);
        if c > 100 { c - a } else { c + b }
    }
    pub fn fam3(x: u32) -> u32 {
        let a = x.wrapping_mul(10).wrapping_add(1);
        let b = a.wrapping_mul(21).wrapping_sub(2);
        let c = b.wrapping_add(x).wrapping_mul(3);
        if c > 100 { c - a } else { c + b }
    }
}

/// A range in a pattern.
pub mod range {
    pub fn classify_a(n: u32, extra: u32) -> u32 {
        let mut out = n.wrapping_mul(3).wrapping_add(extra);
        let base = out.wrapping_mul(5).wrapping_sub(extra);
        match n {
            0..=9 => out += 7,
            _ => out ^= 5,
        }
        if out + base > 100 {
            println!("{out} {base}");
            out / 2 + base
        } else {
            out + extra * 2 + base + 1
        }
    }
    pub fn classify_b(n: u32, extra: u32) -> u32 {
        let mut out = n.wrapping_mul(3).wrapping_add(extra);
        let base = out.wrapping_mul(5).wrapping_sub(extra);
        match n {
            _ => out ^= 5,
        }
        if out + base > 100 {
            println!("{out} {base}");
            out / 2 + base
        } else {
            out + extra * 2 + base + 1
        }
    }

    pub fn char_a(c: char, extra: u32) -> u32 {
        let mut out = extra.wrapping_mul(3).wrapping_add(1);
        let base = out.wrapping_mul(5).wrapping_sub(extra);
        match c {
            'a'..='z' => out += 7,
            _ => out ^= 5,
        }
        if out + base > 100 {
            println!("{out} {base}");
            out / 2 + base
        } else {
            out + extra * 2 + base + 1
        }
    }
    pub fn char_b(c: char, extra: u32) -> u32 {
        let mut out = extra.wrapping_mul(3).wrapping_add(1);
        let base = out.wrapping_mul(5).wrapping_sub(extra);
        match c {
            _ => out ^= 5,
        }
        if out + base > 100 {
            println!("{out} {base}");
            out / 2 + base
        } else {
            out + extra * 2 + base + 1
        }
    }

    pub fn ptr_a(x: usize) -> (*const u8, usize) {
        let a = x * 2 + 1;
        let b = a * 3 + x;
        let c = b * 5 + a;
        (std::ptr::null(), c + a + b)
    }
    pub fn ptr_b(x: usize) -> (*const u8, usize) {
        let a = x * 2 + 1;
        let b = a * 3 + x;
        let c = b * 5 + a;
        (std::ptr::dangling(), c + a + b)
    }
}

/// The parameters are in another order.
pub mod order_of_params {
    pub fn f1(x: i32, a: i64, b: i64) -> i64 {
        let base = i64::from(x) + a * 2 + b * 3;
        let extra = a * 5 + b * 7;
        base + extra + a - b
    }

    pub fn f2(a: i64, b: i64, x: i32) -> i64 {
        let base = i64::from(x) + a * 2 + b * 3;
        let extra = b * 5 + a * 7;
        base + extra + a - b
    }
}
