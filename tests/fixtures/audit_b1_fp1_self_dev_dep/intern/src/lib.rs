pub fn prod_api() -> u32 {
    10
}

pub fn prod_api_two() -> u32 {
    20
}

#[cfg(feature = "test-hooks")]
pub fn reset_for_test() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn calls_hook() {
        assert_eq!(crate::reset_for_test(), 0);
    }
}
