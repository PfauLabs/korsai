fn step(x: i32) -> i32 {
    x.wrapping_mul(99) - 7
}

fn run(x: i32) -> i32 {
    let a = step(x);
    let b = step(a + 1);
    if b > 10 { b * 2 } else { b + 3 }
}

fn main() {
    println!("{}", run(1));
}
