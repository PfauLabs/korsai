/// `replace` and `take` write through the `&mut` that they get.
pub mod through_mut {
    pub fn f1(r: &mut i32, y: i32) -> i32 {
        let base = y * 2 + y * 3 + y * 4 + y * 5;
        let sum = core::mem::replace(r, 10) + *r + base;
        if sum > 50 { sum * 2 } else { sum + 1 }
    }

    pub fn f2(r: &mut i32, y: i32) -> i32 {
        let base = y * 2 + y * 3 + y * 4 + y * 5;
        let sum = *r + core::mem::replace(r, 10) + base;
        if sum > 50 { sum * 2 } else { sum + 1 }
    }

    pub fn take_then_len(v: &mut Vec<u32>, k: usize) -> (Vec<u32>, usize) {
        let taken = std::mem::take(v);
        let n = v.len() + k;
        let m = n * 2 + 1;
        if m > 10 {
            (taken, m - 3)
        } else {
            (taken, m + 3)
        }
    }
    pub fn len_then_take(v: &mut Vec<u32>, k: usize) -> (Vec<u32>, usize) {
        let n = v.len() + k;
        let taken = std::mem::take(v);
        let m = n * 2 + 1;
        if m > 10 {
            (taken, m - 3)
        } else {
            (taken, m + 3)
        }
    }
}

/// The `else` runs at times only.
pub mod let_else {
    use std::sync::atomic::{AtomicU32, Ordering};

    static HITS: AtomicU32 = AtomicU32::new(0);
    fn tick() -> u32 {
        HITS.fetch_add(1, Ordering::SeqCst)
    }

    pub fn f1(opt: Option<u32>, n: u32) -> u32 {
        let fallback = tick();
        let Some(v) = opt else {
            return fallback;
        };
        let sum = v * 3 + n * 5 + 1;
        if sum > 20 { sum / 2 } else { sum + v }
    }

    pub fn f2(opt: Option<u32>, n: u32) -> u32 {
        let Some(v) = opt else {
            return tick();
        };
        let sum = v * 3 + n * 5 + 1;
        if sum > 20 { sum / 2 } else { sum + v }
    }
}

/// `*` of matrices has an order.
pub mod commutes {
    #[derive(Clone, Copy)]
    pub struct Mat(pub [i32; 4]);
    impl core::ops::Mul for Mat {
        type Output = Self;
        fn mul(self, rhs: Self) -> Self {
            Self([
                self.0[0] * rhs.0[0] + self.0[1] * rhs.0[2],
                self.0[0] * rhs.0[1] + self.0[1] * rhs.0[3],
                self.0[2] * rhs.0[0] + self.0[3] * rhs.0[2],
                self.0[2] * rhs.0[1] + self.0[3] * rhs.0[3],
            ])
        }
    }

    pub fn f1(a: i32, b: i32, c: i32) -> (i32, i32, i32, i32) {
        let p = a * b;
        let q = p * c;
        let r = q * a;
        (p, q, r, a * c)
    }

    pub fn f2(a: Mat, b: Mat, c: Mat) -> (Mat, Mat, Mat, Mat) {
        let p = b * a;
        let q = p * c;
        let r = q * a;
        (p, q, r, a * c)
    }
}

/// The `break` leaves the loop around the block.
pub mod loop_source {
    pub fn f1(matrix: &[&[i32]], limit: i32) -> i32 {
        let mut total = 0;
        for row in matrix {
            let mut s = 0;
            for &n in if row.is_empty() { break } else { *row } {
                let v = n.wrapping_mul(3).wrapping_add(1);
                if v > limit {
                    s += v * 2;
                } else {
                    s += v + 1;
                }
            }
            total += s;

            let mut buf = String::new();
            buf.push_str(&total.to_string());
            if buf.len() > 5 {
                total += buf.len() as i32;
            }
        }
        total
    }

    pub fn f2(matrix: &[&[i32]], limit: i32) -> i32 {
        let mut total = 0;
        for row in matrix {
            let mut s = 0;
            for &n in if row.is_empty() { break } else { *row } {
                let v = n.wrapping_mul(3).wrapping_add(1);
                if v > limit {
                    s += v * 2;
                } else {
                    s += v + 1;
                }
            }
            total += s;

            let mut vec = Vec::new();
            vec.push(total);
            vec.push(limit);
            vec.sort();
            total ^= vec.into_iter().sum::<i32>();
        }
        total
    }
}

/// `tick` runs before the early return, or after it.
pub mod path_effect {
    use std::sync::atomic::{AtomicU32, Ordering};

    static HITS: AtomicU32 = AtomicU32::new(0);
    fn tick() -> u32 {
        HITS.fetch_add(1, Ordering::SeqCst)
    }

    pub fn f1(opt: Option<u32>, xs: &[u32]) -> u32 {
        let id = opt.unwrap_or_else(tick);
        if xs.is_empty() || xs.len() > 40 {
            return 0;
        }
        let sum: u32 = xs.iter().map(|x| x * 3).sum();
        println!("{sum}");
        id + sum
    }

    pub fn f2(opt: Option<u32>, xs: &[u32]) -> u32 {
        if xs.is_empty() || xs.len() > 40 {
            return 0;
        }
        let sum: u32 = xs.iter().map(|x| x * 3).sum();
        println!("{sum}");
        opt.unwrap_or_else(tick) + sum
    }
}

/// The right side of `&&` would run before the function.
pub mod short_circuit {
    pub fn check_and(v: &[i32], limit: i32) -> usize {
        let mut hits = 0;
        for chunk in v.chunks(2) {
            if !chunk.is_empty() && chunk[0] > limit {
                hits += chunk.len() + 1;
            }
        }
        hits.saturating_mul(2) + v.len()
    }

    pub fn check_or(v: &[i32], limit: i32) -> usize {
        let mut hits = 0;
        for chunk in v.chunks(2) {
            if !chunk.is_empty() || chunk[0] > limit {
                hits += chunk.len() + 1;
            }
        }
        hits.saturating_mul(2) + v.len()
    }
}

/// The lock is held while the flag is set.
pub mod guard {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    pub fn measure(m: &Mutex<Vec<u32>>) -> usize {
        let guard = m.lock().unwrap();
        let a = guard.len();
        let b = guard.capacity();
        let c = a.saturating_add(b);
        c.saturating_mul(2) + 1
    }

    pub fn measure_and_signal(m: &Mutex<Vec<u32>>, flag: &AtomicBool) -> usize {
        let guard = m.lock().unwrap();
        let a = guard.len();
        let b = guard.capacity();
        let c = a.saturating_add(b);
        let total = c.saturating_mul(2) + 1;
        flag.store(true, Ordering::SeqCst);
        total
    }
}

/// Each name needs the two before it: this has to end.
pub mod chain {
    fn foo(a: i32, b: i32) -> i32 {
        a.wrapping_add(b)
    }
    fn bar(a: i32, b: i32) -> i32 {
        a.wrapping_sub(b)
    }

    pub fn f1(p: i32) -> i32 {
        let x0 = p.wrapping_add(1);
        let x1 = x0.wrapping_add(p);
        let x2 = x1.wrapping_add(x0);
        let x3 = x2.wrapping_add(x1);
        let x4 = x3.wrapping_add(x2);
        let x5 = x4.wrapping_add(x3);
        let x6 = x5.wrapping_add(x4);
        let x7 = x6.wrapping_add(x5);
        let x8 = x7.wrapping_add(x6);
        let x9 = x8.wrapping_add(x7);
        let x10 = x9.wrapping_add(x8);
        let x11 = x10.wrapping_add(x9);
        let x12 = x11.wrapping_add(x10);
        let x13 = x12.wrapping_add(x11);
        let x14 = x13.wrapping_add(x12);
        let x15 = x14.wrapping_add(x13);
        let x16 = x15.wrapping_add(x14);
        let x17 = x16.wrapping_add(x15);
        let x18 = x17.wrapping_add(x16);
        let x19 = x18.wrapping_add(x17);
        let x20 = x19.wrapping_add(x18);
        let x21 = x20.wrapping_add(x19);
        let x22 = x21.wrapping_add(x20);
        let x23 = x22.wrapping_add(x21);
        let x24 = x23.wrapping_add(x22);
        let x25 = x24.wrapping_add(x23);
        let x26 = x25.wrapping_add(x24);
        let x27 = x26.wrapping_add(x25);
        let x28 = x27.wrapping_add(x26);
        let x29 = x28.wrapping_add(x27);
        let x30 = x29.wrapping_add(x28);
        let x31 = x30.wrapping_add(x29);
        let x32 = x31.wrapping_add(x30);
        let x33 = x32.wrapping_add(x31);
        let x34 = x33.wrapping_add(x32);
        let x35 = x34.wrapping_add(x33);
        foo(x35, x34)
    }

    pub fn f2(p: i32) -> i32 {
        let x0 = p.wrapping_add(1);
        let x1 = x0.wrapping_add(p);
        let x2 = x1.wrapping_add(x0);
        let x3 = x2.wrapping_add(x1);
        let x4 = x3.wrapping_add(x2);
        let x5 = x4.wrapping_add(x3);
        let x6 = x5.wrapping_add(x4);
        let x7 = x6.wrapping_add(x5);
        let x8 = x7.wrapping_add(x6);
        let x9 = x8.wrapping_add(x7);
        let x10 = x9.wrapping_add(x8);
        let x11 = x10.wrapping_add(x9);
        let x12 = x11.wrapping_add(x10);
        let x13 = x12.wrapping_add(x11);
        let x14 = x13.wrapping_add(x12);
        let x15 = x14.wrapping_add(x13);
        let x16 = x15.wrapping_add(x14);
        let x17 = x16.wrapping_add(x15);
        let x18 = x17.wrapping_add(x16);
        let x19 = x18.wrapping_add(x17);
        let x20 = x19.wrapping_add(x18);
        let x21 = x20.wrapping_add(x19);
        let x22 = x21.wrapping_add(x20);
        let x23 = x22.wrapping_add(x21);
        let x24 = x23.wrapping_add(x22);
        let x25 = x24.wrapping_add(x23);
        let x26 = x25.wrapping_add(x24);
        let x27 = x26.wrapping_add(x25);
        let x28 = x27.wrapping_add(x26);
        let x29 = x28.wrapping_add(x27);
        let x30 = x29.wrapping_add(x28);
        let x31 = x30.wrapping_add(x29);
        let x32 = x31.wrapping_add(x30);
        let x33 = x32.wrapping_add(x31);
        let x34 = x33.wrapping_add(x32);
        let x35 = x34.wrapping_add(x33);
        bar(x35, x34)
    }
}
