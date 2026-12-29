/// Only this crate calls it: `pub(crate)` after the fix.
pub fn scale(x: u32) -> u32 {
    x * 2
}

pub struct Gauge {
    /// `level()` hands it out, but the app builds a `Gauge` field by field.
    pub level: u32,
}

impl Gauge {
    pub fn new() -> Gauge {
        Gauge { level: 1 }
    }

    pub fn level(&self) -> u32 {
        self.level
    }
}

pub struct Meter {
    count: u32,
}

impl Meter {
    pub fn new() -> Meter {
        Meter { count: 7 }
    }

    /// Named after its field: stays, and callers of `total` call it.
    pub fn count(&self) -> u32 {
        self.count
    }

    pub fn total(&self) -> u32 {
        self.count
    }
}

/// Nothing calls it: deleted with this comment.
#[inline]
fn unused() -> u32 {
    3
}

/// A test calls it: left for a person.
fn tested() -> u32 {
    4
}

/// Only code for another platform calls it: rustc never sees the call, but it is in use.
fn elsewhere() -> u32 {
    5
}

/// Code for another platform only gives a local its name: unused, but the fix is not sure enough.
fn shadowed() -> u32 {
    6
}

#[cfg(target_os = "redox")]
pub fn redox() -> u32 {
    let shadowed = elsewhere();
    shadowed + 1
}

/// Needs a person: the error goes nowhere.
pub fn clean() {
    let _ = std::fs::remove_file("scratch");
}

#[cfg(test)]
mod tests {
    #[test]
    fn four() {
        assert_eq!(super::tested(), 4);
    }
}
