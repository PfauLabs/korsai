use std::path::Path;

pub fn active_helper(path: &Path) -> usize {
    let _ = std::fs::read_to_string(path);
    path.as_os_str().len()
}

pub fn test_only_dead_helper(x: u32) -> u32 {
    x.wrapping_mul(3).wrapping_add(1)
}

#[cfg(test)]
mod tests {
    use super::test_only_dead_helper;

    #[test]
    fn covers_dead_helper() {
        assert_eq!(test_only_dead_helper(2), 7);
    }
}
