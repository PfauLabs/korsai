// A call of the helper would compute its argument too early, once, or always.
use crate::order::*;
pub struct Log {
    lines: Vec<String>,
    at: usize,
}
fn next(log: &mut Log) -> usize {
    log.at += 1;
    log.at
}
fn add(log: &mut Log, n: usize) {
    let text = format!("{}", log.lines.len());
    log.lines.push(text.to_uppercase());
    log.at += 2;
    log.lines.push(format!("{}-{}", n, text.len()));
}
fn c01(log: &mut Log) {
    println!("c01");
    let text = format!("{}", log.lines.len());
    log.lines.push(text.to_uppercase());
    log.at += 2;
    log.lines.push(format!("{}-{}", log.at, text.len()));
}
fn times(xs: &mut Vec<usize>, by: usize) {
    xs.clear();
    for i in 0..9 {
        if i % 2 == 0 {
            xs.push(i * 3 + by);
        } else {
            xs.push(by * 7);
        }
    }
    xs.retain(|x| x % 5 != 4);
    xs.insert(0, xs.capacity() / 2 + 3);
    xs.dedup();
}
fn c02(xs: &mut Vec<usize>, log: &mut Log) {
    println!("c02");
    xs.clear();
    for i in 0..9 {
        if i % 2 == 0 {
            xs.push(i * 3 + next(log));
        } else {
            xs.push(next(log) * 7);
        }
    }
    xs.retain(|x| x % 5 != 4);
    xs.insert(0, xs.capacity() / 2 + 3);
    xs.dedup();
}
fn c03(xs: &mut Vec<usize>) {
    println!("c03");
    xs.clear();
    for i in 0..9 {
        if i % 2 == 0 {
            xs.push(i * 3 + xs.len());
        } else {
            xs.push(xs.len() * 7);
        }
    }
    xs.retain(|x| x % 5 != 4);
    xs.insert(0, xs.capacity() / 2 + 3);
    xs.dedup();
}
fn maybe(on: bool, n: usize, xs: &mut Vec<usize>) {
    xs.sort_unstable();
    xs.dedup();
    xs.retain(|x| x % 7 != 3);
    xs.insert(0, xs.capacity() / 4 + 5);
    if on {
        xs.push(n * 3 + 1);
    }
    println!("{}", xs.len() * 2);
}
fn c04(on: bool, log: &mut Log, xs: &mut Vec<usize>) {
    println!("c04");
    xs.sort_unstable();
    xs.dedup();
    xs.retain(|x| x % 7 != 3);
    xs.insert(0, xs.capacity() / 4 + 5);
    if on {
        xs.push(next(log) * 3 + 1);
    }
    println!("{}", xs.len() * 2);
}
// fine: the argument is the same at the start
fn c05(on: bool, xs: &mut Vec<usize>, w: usize) {
    println!("c05");
    xs.sort_unstable();
    xs.dedup();
    xs.retain(|x| x % 7 != 3);
    xs.insert(0, xs.capacity() / 4 + 5);
    if on {
        xs.push((w + 9) * 3 + 1);
    }
    println!("{}", xs.len() * 2);
}
fn two(a: usize, b: usize) -> usize {
    println!("two");
    let d = a.abs_diff(b);
    if d > 9 { d / 2 + a } else { d * 3 + b * 2 }
}
fn c06(log: &mut Log) -> usize {
    println!("c06");
    let b = next(log);
    let a = next(log);
    println!("two");
    let d = a.abs_diff(b);
    if d > 9 { d / 2 + a } else { d * 3 + b * 2 }
}
