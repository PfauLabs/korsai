// `dep` and `other` know nothing of each other, `app` has both
pub fn calc(text: &str) -> usize {
    let words = text.split_whitespace().filter(|word| word.len() > 3).count();
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty()).count();
    words * 7 + lines * 20
}

// far too little to report in one package, whatever `main`s look like
pub fn first() {
    let x = (1_i32, 2_i32, 3_i32, 4_i32, 5_i32);
    let _ = x.0;
}

pub fn second() {
    let x = (1_i32, 2_i32, 3_i32, 4_i32, 5_i32);
    let _ = x.0;
}
