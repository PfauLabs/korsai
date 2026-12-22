use std::io;
use std::path::Path;

#[cfg(feature = "fast")]
pub fn compute(value: u32) -> u32 {
    value.saturating_mul(2)
}

#[cfg(not(feature = "fast"))]
pub fn compute(value: u32) -> u32 {
    value + value
}

pub fn cleanup_hint(path: &Path) -> io::Result<()> {
    // korsai-ignore[silent-error]: best-effort probe in example workspace
    let _ = std::fs::metadata(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::compute;

    #[test]
    fn doubles_value() {
        assert_eq!(compute(21), 42);
    }
}
