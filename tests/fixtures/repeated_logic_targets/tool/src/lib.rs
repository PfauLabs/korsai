fn compute(value: i64) -> i64 {
    value * 7 + 1
}

pub trait Shape {
    fn side(&self) -> f64;
}

pub struct Kind(pub i64);

// the binary has a `compute`, a `Shape` and a `Kind` of its own
pub fn wrapped(v: i64) -> i64 {
    let x = compute(v);
    (x + 1) * 3 ^ (x >> 2)
}

pub fn counted(list: &[Box<dyn Shape>], by: usize) -> usize {
    let all = list.len() * by;
    if all > 7 { all / 2 + 1 } else { all * 3 }
}

pub fn held(list: &[Kind], by: usize) -> usize {
    let all = list.len() * by;
    if all > 9 { all / 2 + 5 } else { all * 11 }
}

pub fn same(v: i64) -> i64 {
    (v + 4) * 9 ^ (v >> 5)
}

// the library cannot call the binary, the other way round it can
pub fn reported(items: &[u64]) -> u64 {
    println!("reported");
    let mut total = 0;
    for item in items {
        if item % 3 == 1 {
            total += item * 2 + 1;
        }
    }
    total
}

pub fn halved(items: &[u64]) -> u64 {
    let mut total = 0;
    for item in items {
        if item % 7 == 1 {
            total += item / 2 + 1;
        }
    }
    total
}

// there is no `sum_odd` with the feature
#[cfg(not(feature = "fast"))]
pub fn sum_odd(items: &[u64]) -> u64 {
    let mut total = 0;
    for item in items {
        if item % 5 == 1 {
            total += item * 3 + 1;
        }
    }
    total
}

pub fn always(items: &[u64]) -> u64 {
    println!("always");
    let mut total = 0;
    for item in items {
        if item % 5 == 1 {
            total += item * 3 + 1;
        }
    }
    total
}

// what the feature switches on differs, whatever the attribute looks like
#[allow(unreachable_code, unused_variables)]
pub fn tight(x: u64, y: u64) -> u64 {
    #[ cfg(feature = "fast")]
    return x;
    (x + 1) * 3 ^ (y >> 2) + (x % 5)
}

#[allow(unreachable_code, unused_variables)]
pub fn loose(x: u64, y: u64) -> u64 {
    #[ cfg(feature = "fast")]
    return x * 100;
    (x + 1) * 3 ^ (y >> 2) + (x % 5)
}

// the locals in it do too
pub fn first(x: u64, y: u64) -> u64 {
    #[cfg(feature = "fast")]
    if x > 0 {
        return x;
    }
    (x + 1) * 7 ^ (y >> 3) + (x % 6)
}

pub fn second(x: u64, y: u64) -> u64 {
    #[cfg(feature = "fast")]
    if y > 0 {
        return y;
    }
    (x + 1) * 7 ^ (y >> 3) + (x % 6)
}

pub fn first_again(a: u64, b: u64) -> u64 {
    #[cfg(feature = "fast")]
    if a > 0 {
        return a;
    }
    (a + 1) * 7 ^ (b >> 3) + (a % 6)
}
