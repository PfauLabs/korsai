//! What macros and `cfg`s leave out of the code.

#[repr(C)]
pub struct Header {
    pub magic: u32,
    pub version: u32,
    pub len: u64,
}

pub fn magic_at(base: usize) -> usize {
    let at = std::mem::offset_of!(Header, magic);
    if base + at > 16 { (base + at) * 2 } else { base + at + 1 }
}

pub fn len_at(base: usize) -> usize {
    let at = std::mem::offset_of!(Header, len);
    if base + at > 16 { (base + at) * 2 } else { base + at + 1 }
}

macro_rules! width_of {
    ($ty:ty) => {
        std::mem::size_of::<$ty>()
    };
}

pub fn small_width(x: usize) -> usize {
    let n = width_of!(u8);
    if n + x > 12 { (n + x) * 2 } else { n + x + 7 }
}

pub fn large_width(x: usize) -> usize {
    let n = width_of!(u64);
    if n + x > 12 { (n + x) * 2 } else { n + x + 7 }
}

macro_rules! tag {
    ($name:literal) => {
        concat!("v1:", $name)
    };
}

pub fn tag_alpha(n: usize) -> usize {
    let tag = tag!("alpha");
    if tag.len() + n > 10 { tag.len() * 2 + n } else { tag.len() + n + 1 }
}

pub fn tag_beta(n: usize) -> usize {
    let tag = tag!("beta");
    if tag.len() + n > 10 { tag.len() * 2 + n } else { tag.len() + n + 1 }
}

pub fn on_windows(n: usize) -> usize {
    let skipped = if cfg!(windows) { 3 } else { 4 };
    if skipped + n > 10 { skipped * 2 + n } else { skipped + n + 1 }
}

pub fn on_wasm(n: usize) -> usize {
    let skipped = if cfg!(target_family = "wasm") { 3 } else { 4 };
    if skipped + n > 10 { skipped * 2 + n } else { skipped + n + 1 }
}

pub fn small_off(x: u32) -> u32 {
    #[cfg(target_os = "none")]
    let _ = { x } + 100;
    let a = x.wrapping_add(1);
    if a > 10 { a * 2 + 3 } else { a * 3 + 1 }
}

pub fn large_off(x: u32) -> u32 {
    #[cfg(target_os = "none")]
    let _ = { x } + 200;
    let a = x.wrapping_add(1);
    if a > 10 { a * 2 + 3 } else { a * 3 + 1 }
}

pub fn pad(x: f64, prefix: &str) -> String {
    let shown = format!("{:4}", x);
    let n = shown.len().wrapping_add(prefix.len());
    if n > 10 { format!("{prefix}:{shown}:{n}") } else { format!("{shown}:{n}") }
}

pub fn round(x: f64, prefix: &str) -> String {
    let shown = format!("{:.4}", x);
    let n = shown.len().wrapping_add(prefix.len());
    if n > 10 { format!("{prefix}:{shown}:{n}") } else { format!("{shown}:{n}") }
}
