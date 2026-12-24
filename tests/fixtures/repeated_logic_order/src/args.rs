// What a call would pass, and whether it is one value.
mod low {
    pub const LIMIT: u32 = 3;
}
mod high {
    pub const LIMIT: u32 = 30;
}

fn emit(text: &str) -> u32 {
    println!("{text}");
    1
}

fn show(text: &str, n: u32) -> u32 {
    let mut left = emit(text) + n % 5;
    while left > 9 {
        left = left / 2 + 1 + emit(text);
    }
    left * 3
}

// white space in a string stays
fn show_wide(n: u32) -> u32 {
    println!("wide");
    let mut left = emit("a  b") + n % 5;
    while left > 9 {
        left = left / 2 + 1 + emit("a  b");
    }
    left * 3
}

fn cut(n: u32, top: u32) -> u32 {
    let cut = if n > top { top * 2 } else { n + 1 };
    println!("{cut}");
    let mut left = cut * 5 + 3;
    while left > 9 {
        left = left / 2 + 1;
    }
    left ^ (n << 2)
}

// too much for a call, and its parentheses stay
fn cut_product(a: u32, b: u32) -> u32 {
    println!("product");
    let cut = if a > (a + b) * a { (a + b) * a * 2 } else { a + 1 };
    println!("{cut}");
    let mut left = cut * 5 + 3;
    while left > 9 {
        left = left / 2 + 1;
    }
    left ^ (a << 2)
}

// two constants of one name
fn cut_mixed(n: u32) -> u32 {
    println!("mixed");
    let cut = if n > low::LIMIT { high::LIMIT * 2 } else { n + 1 };
    println!("{cut}");
    let mut left = cut * 5 + 3;
    while left > 9 {
        left = left / 2 + 1;
    }
    left ^ (n << 2)
}

// two long values that start alike
fn cut_long(n: u32, first_long_name: u32, second_long_name: u32) -> u32 {
    println!("long");
    let cut = if n > first_long_name * second_long_name + first_long_name + second_long_name + 1 {
        (first_long_name * second_long_name + first_long_name + second_long_name + 2) * 2
    } else {
        n + 1
    };
    println!("{cut}");
    let mut left = cut * 5 + 3;
    while left > 9 {
        left = left / 2 + 1;
    }
    left ^ (n << 2)
}

fn mark_all(list: &[u8], mark: u8) -> u32 {
    let mut all = 1;
    for item in list {
        if *item == mark {
            all += 3;
        } else {
            all ^= 5;
        }
        println!("{all}");
    }
    all * 2
}

// a byte is written as one
fn mark_quotes(list: &[u8]) -> u32 {
    println!("quotes");
    let mut all = 1;
    for item in list {
        if *item == b'\'' {
            all += 3;
        } else {
            all ^= 5;
        }
        println!("{all}");
    }
    all * 2
}

fn add_up(list: Vec<u32>, by: u32) -> u32 {
    let mut all = by;
    for item in list {
        if item % 3 > 1 {
            all += item * by;
        }
        println!("{all}");
    }
    all * 2
}

// the type of `collect` is not in the finding, so there is no whole call to print
fn add_up_copied(list: &[u32], by: u32) -> u32 {
    println!("copied");
    let mut all = by;
    for item in list.iter().copied().collect::<Vec<u32>>() {
        if item % 3 > 1 {
            all += item * by;
        }
        println!("{all}");
    }
    all * 2
}

// two functions that differ from two others, not one that differs twice
mod a {
    pub fn f(x: u32) -> u32 {
        x * 2 + 1
    }
    pub fn g(x: u32) -> u32 {
        x * 5 + 2
    }
}
mod b {
    pub fn f(x: u32) -> u32 {
        x / 2 + 9
    }
    pub fn g(x: u32) -> u32 {
        x % 5 + 7
    }
}

fn steps_f(list: &[u32], n: u32) -> u32 {
    let mut total = a::f(n * 2 + 1);
    for item in list {
        if item % 3 == 0 {
            total += b::f(item + 4);
        } else {
            total ^= item >> 1;
        }
        println!("{item} {total}");
        println!("{} of {}", total * 2, item * 3);
        println!("{} left", total / 5 + item % 9);
    }
    total * 2 + n
}

fn steps_g(list: &[u32], n: u32) -> u32 {
    let mut total = a::g(n * 2 + 1);
    for item in list {
        if item % 3 == 0 {
            total += b::g(item + 4);
        } else {
            total ^= item >> 1;
        }
        println!("{item} {total}");
        println!("{} of {}", total * 2, item * 3);
        println!("{} left", total / 5 + item % 9);
    }
    total * 2 + n
}

// one closure over what the loop gives it, used at two places
fn both_doubled(list: &[(u32, u32)]) -> u32 {
    let mut total = 0;
    for &(x, y) in list {
        let left = if x > 9 { (x * 2).pow(2) } else { 1 };
        println!("{left}");
        let right = if y > 9 { (y * 2).pow(2) } else { 1 };
        println!("{right}");
        total += left % 7 + right / 3;
        if total % 11 == 4 {
            println!("{x} and {y} make {total}");
            total ^= left << 2;
        }
    }
    total
}

fn both_moved(list: &[(u32, u32)]) -> u32 {
    let mut total = 0;
    for &(x, y) in list {
        let left = if x > 9 { x.rotate_left(3) } else { 1 };
        println!("{left}");
        let right = if y > 9 { y.rotate_left(3) } else { 1 };
        println!("{right}");
        total += left % 7 + right / 3;
        if total % 11 == 4 {
            println!("{x} and {y} make {total}");
            total ^= left << 2;
        }
    }
    total
}

fn apply(n: u32, f: impl Fn(u32, u32, u32) -> u32) -> u32 {
    f(n, 2, 3)
}

fn add(a: u32, b: u32, c: u32) -> u32 {
    a + b + c
}

fn weigh_named(n: u32) -> u32 {
    let cut = if n > 4 { apply(n * 3, add) } else { n * 2 };
    println!("{cut}");
    cut % 7 + n / 3
}

fn weigh_written(n: u32) -> u32 {
    let cut = if n > 4 { apply(n * 3, |a, b, c| (a + b) * c) } else { n * 2 };
    println!("{cut}");
    cut % 7 + n / 3
}

// `LIMIT` alone would be another constant here.
fn over(list: &[u32], limit: u32) -> usize {
    let mut found = 0;
    for item in list {
        if *item > limit {
            found += 1;
            println!("over {item}");
        }
    }
    found * 2 + 1
}
fn over_low(list: &[u32]) -> usize {
    use high::LIMIT;
    let mut found = 0;
    for item in list {
        if *item > low::LIMIT {
            found += 1;
            println!("over {item}");
        }
    }
    let score = found * 2 + 1;
    score + LIMIT as usize
}
