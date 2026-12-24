//! No binary can call another one, so each has a `score` of its own.

fn score(items: &[i32]) -> i32 {
    let mut sum = 0;
    for item in items {
        if *item > 0 && item % 7 != 3 {
            sum += item * 5;
        }
    }
    sum.max(1) + 8
}

fn main() {
    println!("{}", score(&[1]));
}
