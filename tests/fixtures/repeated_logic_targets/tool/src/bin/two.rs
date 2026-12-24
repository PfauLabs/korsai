//! `score_low` is a changed copy, which `one` does not have.

fn score(items: &[i32]) -> i32 {
    let mut sum = 0;
    for item in items {
        if *item > 0 && item % 7 != 3 {
            sum += item * 5;
        }
    }
    sum.max(1) + 8
}

fn score_low(items: &[i32]) -> i32 {
    let mut sum = 0;
    for item in items {
        if *item > 0 && item % 5 != 3 {
            sum += item * 5;
        }
    }
    sum.max(1) + 8
}

fn main() {
    println!("{} {}", score(&[1]), score_low(&[2]));
}
