use std::fmt;
use std::io;
use std::sync::Arc;

#[derive(Debug)]
pub enum AppError {
    Timeout,
    Busy,
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("timeout"),
            Self::Busy => f.write_str("busy"),
        }
    }
}

impl std::error::Error for AppError {}

#[derive(Debug)]
pub struct BoxedErr;

impl fmt::Display for BoxedErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boxed")
    }
}

impl std::error::Error for BoxedErr {}

#[derive(Debug)]
pub struct SharedErr;

impl fmt::Display for SharedErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("shared")
    }
}

impl std::error::Error for SharedErr {}

pub fn fetch(ok: bool) -> Result<u32, AppError> {
    if ok { Ok(1) } else { Err(AppError::Busy) }
}

pub fn fetch_two(ok: bool) -> Result<u32, AppError> {
    if ok { Ok(2) } else { Err(AppError::Timeout) }
}

// ---- positive: workspace error params (&, Box, Arc) ----

pub fn inspect_ref(e: &AppError) -> bool {
    e.to_string().contains("timeout")
}

pub fn inspect_box(e: Box<BoxedErr>) -> bool {
    e.to_string().starts_with("boxed")
}

pub fn inspect_arc(e: Arc<SharedErr>) -> bool {
    e.to_string() == "shared"
}

// ---- positive: 1-hop caller -> callee &str helper ----

fn classify_error_kind(msg: &str) -> u8 {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("busy") { 1 } else { 0 }
}

pub fn handle_with_helper(ok: bool) -> u8 {
    match fetch(ok) {
        Ok(_) => 0,
        Err(e) => {
            let message = e.to_string();
            classify_error_kind(&message)
        }
    }
}

pub struct Classifier;

impl Classifier {
    fn classify(&self, msg: &str) -> bool {
        msg.ends_with("timeout")
    }

    pub fn handle_method(&self, ok: bool) -> bool {
        match fetch_two(ok) {
            Ok(_) => false,
            Err(e) => self.classify(&e.to_string()),
        }
    }
}

// ---- negative: external crate errors and unrelated &str helpers ----

pub fn inspect_external_io(e: &io::Error) -> bool {
    e.to_string().contains("broken pipe")
}

fn classify_external_text(msg: &str) -> bool {
    msg.starts_with("eof")
}

pub fn handle_external_io(e: &io::Error) -> bool {
    let text = e.to_string();
    classify_external_text(&text)
}

pub fn classify_unrelated(text: &str) -> bool {
    text.contains("hello")
}

fn classify_only_tested(msg: &str) -> bool {
    msg.contains("busy")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_helper() {
        let err = fetch(false).unwrap_err();
        assert!(classify_only_tested(&err.to_string()));
    }
}
