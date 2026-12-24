struct Down;

impl Down {
    fn step(x: u32) -> u32 {
        x * 100
    }
}

fn from_bin(x: u32) -> u32 {
    let a = Down::step(x);
    let b = Down::step(a);
    if b > 10 { b * 2 } else { b + 3 }
}

fn main() {
    println!("{} {}", app::from_lib(1), from_bin(1));
}
