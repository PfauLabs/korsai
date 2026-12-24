fn compute(value: i64) -> i64 {
    value - 90
}

pub trait Shape {
    fn edge(&self) -> u8;
}

pub struct Kind(pub String);

struct Ed;

impl Shape for Ed {
    fn edge(&self) -> u8 {
        1
    }
}

fn wrapped_too(v: i64) -> i64 {
    let x = compute(v);
    (x + 1) * 3 ^ (x >> 2)
}

fn counted_too(list: &[Box<dyn Shape>], by: usize) -> usize {
    let all = list.len() * by;
    if all > 7 { all / 2 + 1 } else { all * 3 }
}

fn held_too(list: &[Kind], by: usize) -> usize {
    let all = list.len() * by;
    if all > 9 { all / 2 + 5 } else { all * 11 }
}

fn same_too(v: i64) -> i64 {
    (v + 4) * 9 ^ (v >> 5)
}

fn only_here(items: &[u64]) -> u64 {
    let mut total = 0;
    for item in items {
        if item % 3 == 1 {
            total += item * 2 + 1;
        }
    }
    total
}

fn halved_here(items: &[u64]) -> u64 {
    println!("halved");
    let mut total = 0;
    for item in items {
        if item % 7 == 1 {
            total += item / 2 + 1;
        }
    }
    total
}

fn main() {
    println!("{} {}", wrapped_too(1), tool::wrapped(1));
    println!("{} {}", Ed.edge(), Kind("a".to_owned()).0);
    println!("{} {}", counted_too(&[], 1), tool::counted(&[], 1));
    println!("{} {}", held_too(&[], 1), tool::held(&[tool::Kind(1)], 1));
    println!("{} {}", same_too(1), tool::same(1));
    println!("{} {}", only_here(&[1]), tool::reported(&[2]));
    println!("{} {}", halved_here(&[1]), tool::halved(&[2]));
    println!("{}", tool::always(&[2]));
}
