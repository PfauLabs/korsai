// Every pair here does the same thing: these are to be found, but for `p05`.
use std::collections::HashMap;
fn p01_x(xs: &[u32], by: u32) -> u32 {
    let n = xs.len() as u32;
    let sum: u32 = xs.iter().map(|x| x * by).sum();
    if sum > 77 {
        println!("big {sum}");
    }
    sum / 3 + n
}
fn p01_y(xs: &[u32], by: u32) -> u32 {
    let sum: u32 = xs.iter().map(|x| x * by).sum();
    let n = xs.len() as u32;
    if sum > 77 {
        println!("big {sum}");
    }
    sum / 3 + n
}
fn p02_x(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('v');
    let n: u32 = digits.parse().ok()?;
    if n > 77 {
        println!("big {n}");
        return None;
    }
    Some(n * 3 + 1)
}
fn p02_y(text: &str) -> Option<u32> {
    let n: u32 = text.trim().trim_start_matches('v').parse().ok()?;
    if n > 77 {
        println!("big {n}");
        return None;
    }
    Some(n * 3 + 1)
}
fn p03_x(m: &mut HashMap<String, u32>, key: &str, by: u32) -> u32 {
    let name = key.trim().to_lowercase();
    let slot = m.entry(name).or_insert(0);
    *slot += by * 2 + 1;
    if *slot > 77 {
        println!("big");
        *slot = 0;
    }
    *slot
}
fn p03_y(m: &mut HashMap<String, u32>, key: &str, by: u32) -> u32 {
    let slot = m.entry(key.trim().to_lowercase()).or_insert(0);
    *slot += by * 2 + 1;
    if *slot > 77 {
        println!("big");
        *slot = 0;
    }
    *slot
}
fn p04_x(xs: &mut Vec<u32>, w: usize, h: usize) -> usize {
    let area = w * h + 1;
    xs.push(3);
    xs.sort_unstable();
    if xs.len() > area {
        println!("full");
        xs.clear();
    }
    xs.len() * 2
}
fn p04_y(xs: &mut Vec<u32>, w: usize, h: usize) -> usize {
    xs.push(3);
    xs.sort_unstable();
    if xs.len() > w * h + 1 {
        println!("full");
        xs.clear();
    }
    xs.len() * 2
}
// Not found: two `let`s of one shape that changed places are paired in the order they stand.
fn p05_x(a: &str, b: &str) -> usize {
    let left = a.trim().len();
    let right = b.trim().len();
    println!("{left} {right}");
    if left > right * 2 {
        left - right
    } else {
        right * 3 + left
    }
}
fn p05_y(a: &str, b: &str) -> usize {
    let right = b.trim().len();
    let left = a.trim().len();
    println!("{left} {right}");
    if left > right * 2 {
        left - right
    } else {
        right * 3 + left
    }
}
fn p06_x(xs: &[u32], k: u32) -> u32 {
    let mut t = 0;
    for x in xs {
        t += x * k + 1;
        if t > 900 {
            t %= 7;
        }
    }
    println!("{t}");
    k + t
}
fn p06_y(xs: &[u32], k: u32) -> u32 {
    let mut t = 0;
    for x in xs {
        t += 1 + k * x;
        if t > 900 {
            t %= 7;
        }
    }
    println!("{t}");
    t + k
}

// either index can stop the function, whichever comes first
fn p07_x(a: &[u32], b: &[u32]) -> u32 {
    println!("sum");
    let x = a[0];
    let y = b[2] + 1;
    let all = x * 3 + y * 7;
    if all > 9 { all / 2 } else { all + x }
}
fn p07_y(a: &[u32], b: &[u32]) -> u32 {
    println!("sum");
    let y = b[2] + 1;
    let x = a[0];
    let all = x * 3 + y * 7;
    if all > 9 { all / 2 } else { all + x }
}
