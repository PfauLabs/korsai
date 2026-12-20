pub fn shared(x: u32) -> u32 {
    x + 1
}

pub fn other_consumer(x: u32) -> u32 {
    shared(x) * 2
}
