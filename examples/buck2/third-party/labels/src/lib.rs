pub fn label(value: u32) -> String {
    let _ = std::fs::metadata("labels.txt");
    format!("value {value}")
}

pub fn unused_here() -> u32 {
    0
}
