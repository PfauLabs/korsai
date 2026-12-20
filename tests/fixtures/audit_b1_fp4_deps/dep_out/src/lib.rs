const PRIVATE_BASE: u32 = 7;

pub fn entry(x: u32) -> u32 {
    x + PRIVATE_BASE
}

pub fn unrelated() -> u32 {
    99
}
