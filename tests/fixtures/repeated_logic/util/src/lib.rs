/// Known to every package that depends on this one.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// `app` has it with other literals.
pub fn weighted(values: &[f64], base: f64) -> f64 {
    let mut total = base;
    for (index, value) in values.iter().enumerate() {
        if *value > 0.5 {
            total += value * 1.5;
        } else {
            total -= index as f64;
        }
    }
    total / base
}

pub struct Reader {
    pub data: Vec<u8>,
    pub at: usize,
}

impl Reader {
    pub fn byte(&mut self) -> u8 {
        let byte = self.data[self.at];
        self.at += 1;
        byte
    }
}

/// Little endian here, big endian in `app`.
pub fn read_pair(reader: &mut Reader) -> u32 {
    let head = u32::from(reader.byte()) | u32::from(reader.byte()) << 8;
    let tail = u32::from(reader.byte()) | u32::from(reader.byte()) << 8;
    if head > tail {
        head - tail
    } else {
        tail - head + 7
    }
}

/// Every implementation gives a constant pair, equal ones too.
pub trait Redirect {
    fn pipes(&self) -> (Option<&'static str>, Option<&'static str>);
}

pub struct Ignore;

impl Redirect for Ignore {
    fn pipes(&self) -> (Option<&'static str>, Option<&'static str>) {
        (Some("null"), Some("pipe"))
    }
}

pub fn killed(hurt: bool, dying: bool, saved: bool) -> bool {
    hurt && dying && !saved
}

/// The line with `step` is all that `app::shared::walked` has in common with it.
pub fn stepped(from: [i64; 3], by: [i64; 3], names: &[&str]) -> i64 {
    let mut sum = 0_i64;
    for name in names {
        sum += match name.len() {
            0 => name.bytes().map(i64::from).sum::<i64>() - 11,
            1 => name.parse().unwrap_or(12) + sum.pow(2),
            2 => name.lines().count() as i64 ^ sum.abs(),
            3 => name.chars().rev().filter(|c| c.is_ascii_digit()).count() as i64 | 13,
            4 => name.split(',').map(str::len).max().unwrap_or(14) as i64 % 15,
            5 => name.char_indices().map(|(at, _)| at).min().unwrap_or(16) as i64,
            6 => name.trim_start().len() as i64 * name.trim_end().len() as i64,
            _ => name.find('x').map_or(17, |at| at as i64 / 18) - sum.signum(),
        };
        if name.starts_with('-') || name.ends_with('+') && !name.contains("19") {
            sum = sum.rem_euclid(20) & sum.wrapping_neg();
        }
    }
    let step = [from[0] + by[0], from[1] + by[1], from[2] + by[2]];
    step.iter().product::<i64>() + sum
}
