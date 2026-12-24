//! Pairs of functions that read alike and are not, one for each thing that only name
//! resolution, type inference or the build knows. The `same` module has pairs that are copies.

pub mod asked;
pub mod build;
pub mod drops;
pub mod named;
pub mod same;
pub mod state;

pub struct Up;

impl Up {
    pub fn step(x: u32) -> u32 {
        x + 1
    }
}

pub fn from_lib(x: u32) -> u32 {
    let a = Up::step(x);
    let b = Up::step(a);
    if b > 10 { b * 2 } else { b + 3 }
}

pub fn clip<'a>(text: &'a str, max: usize) -> &'a str {
    let trimmed = text.trim();
    if trimmed.len() > max { &trimmed[..max] } else { trimmed }
}

pub fn longest<'a>(first: &'a str, second: &str) -> &'a str {
    let first = first.trim();
    if first.len() > second.len() * 2 { &first[1..] } else { first }
}

pub fn head<'t>(text: &'t str, max: usize) -> &'t str {
    let trimmed = text.trim_start();
    if trimmed.len() > max { &trimmed[..max] } else { trimmed }
}
