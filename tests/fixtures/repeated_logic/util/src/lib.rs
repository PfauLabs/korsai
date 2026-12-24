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
