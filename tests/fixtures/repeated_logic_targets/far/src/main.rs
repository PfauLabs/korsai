// `far` only has `util` through `middle`
fn shown(items: &[u64]) -> u64 {
    println!("shown");
    let mut total = 0;
    for item in items {
        if item % 2 == 0 {
            total += item * 3 + 1;
        }
    }
    total
}

fn main() {
    println!("{} {}", shown(&[1]), middle::both(&[2]));
}
