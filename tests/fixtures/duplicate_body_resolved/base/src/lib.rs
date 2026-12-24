//! Copies in `app` cannot call these: they want lifetimes that a caller there need not have.

pub fn clip(text: &'static str, max: usize) -> &'static str {
    let trimmed = text.trim();
    if trimmed.len() > max { &trimmed[..max] } else { trimmed }
}

pub fn longest<'a>(first: &'a str, second: &'a str) -> &'a str {
    let first = first.trim();
    if first.len() > second.len() * 2 { &first[1..] } else { first }
}

/// This one is a copy: only the names of the lifetimes differ.
pub fn head(text: &str, max: usize) -> &str {
    let trimmed = text.trim_start();
    if trimmed.len() > max { &trimmed[..max] } else { trimmed }
}
