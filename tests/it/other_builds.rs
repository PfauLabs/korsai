//! `unwired-code` and items that only code left out of this build uses. No CI system runs
//! Solaris, so its code is left out everywhere.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use super::{reports, scratch, write_files};

fn unwired(root: PathBuf) -> BTreeSet<String> {
    reports(root, "unwired-code")
        .into_iter()
        .map(|report| report.key)
        .collect()
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|&key| key.to_owned()).collect()
}

const MAIN: &str = r#"
mod clock;
#[cfg(target_os = "solaris")]
mod sun;
#[cfg_attr(target_os = "solaris", path = "by_path.rs")]
mod here;

use clock::Clock;

macro_rules! cfg_if {
    (if #[cfg($yes:meta)] { $($a:tt)* } else { $($b:tt)* }) => {
        #[cfg($yes)]
        const _: () = { $($a)* };
        #[cfg(not($yes))]
        const _: () = { $($b)* };
    };
}

cfg_if! {
    if #[cfg(not(target_os = "solaris"))] {
        const _HERE: u8 = 1;
    } else {
        const _THERE: u8 = in_the_else_branch();
    }
}

const fn in_the_else_branch() -> u8 {
    helper_of_the_else_branch()
}

const fn helper_of_the_else_branch() -> u8 {
    2
}

#[cfg(target_os = "solaris")]
mod outer {
    mod inner;

    #[cfg(test)]
    mod tests {
        #[test]
        fn beside_production_code() {}
    }

    #[cfg(test)]
    mod checks;

    fn run() {
        crate::beside_a_test();
    }
}
#[cfg(target_os = "solaris")]
#[path = "deep/imp.rs"]
mod imp;
mod gated_inside {
    #![cfg(target_os = "solaris")]
}

fn in_an_inline_module() {}

fn beside_a_test() {}

fn below_a_path() {}

/// Only the dead function next to a gated module calls it.
fn dead_beside_an_inner_attribute() {}
fn dead_caller() {
    dead_beside_an_inner_attribute();
}

fn in_a_module() {}

fn in_a_file_by_path() {}

fn with_a_feature() {}

/// Also defined for Solaris, but nothing calls either.
#[cfg(not(target_os = "solaris"))]
fn dead_twin() {}
#[cfg(target_os = "solaris")]
fn dead_twin() {}

/// Solaris calls `Other::new` and `std::fs::rename`.
fn dead_new() {}
fn rename() {}

/// Only a test for Solaris calls it.
fn dead_outside_tests() {}

#[cfg(feature = "extra")]
fn extra() {
    with_a_feature();
}

fn main() {
    here::run();
    let clock = Clock::new(7);
    #[cfg(target_os = "solaris")]
    println!("{} {} {:?}", clock.slept(), "".is_empty(), std::fs::rename("a", "b"));
    #[cfg(not(target_os = "solaris"))]
    println!("{}", clock.0);
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "solaris")]
    #[test]
    fn on_solaris() {
        super::dead_outside_tests();
    }
}
"#;

const CLOCK: &str = "
pub struct Clock(pub u64);

impl Clock {
    pub fn new(at: u64) -> Self {
        Self(at)
    }

    pub fn slept(&self) -> bool {
        self.0 > 5
    }

    /// Solaris calls the `is_empty` of a string.
    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub fn dead_method(&self) -> bool {
        self.0 > 6
    }
}

pub struct Alarm(pub u64);

impl Alarm {
    pub fn new(at: u64) -> Self {
        Self(at)
    }
}
";

#[test]
fn an_item_that_another_build_uses_is_not_unwired() {
    let root = scratch("other-builds");
    write_files(
        &root,
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"clocks\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nextra = []\n\n[workspace]\n",
            ),
            ("src/main.rs", MAIN),
            ("src/clock.rs", CLOCK),
            (
                "src/sun.rs",
                "#[cfg(test)]\nmod tests;\n\npub fn sun() {\n    super::in_a_module();\n    let _ = Sundial::new(1);\n}\n",
            ),
            (
                "src/sun/tests.rs",
                "#[test]\nfn t() {}\n\nfn helper() {\n    crate::dead_outside_tests();\n}\n",
            ),
            (
                "src/outer/inner.rs",
                "fn run() {\n    crate::in_an_inline_module();\n}\n",
            ),
            (
                "src/outer/checks.rs",
                "fn helper() {\n    crate::dead_outside_tests();\n}\n",
            ),
            ("src/deep/imp.rs", "mod below;\n"),
            (
                "src/deep/below.rs",
                "fn run() {\n    crate::below_a_path();\n}\n",
            ),
            ("src/here.rs", "pub fn run() {}\n"),
            (
                "src/by_path.rs",
                "pub fn run() {\n    crate::in_a_file_by_path();\n}\n",
            ),
        ],
    );
    let dead = [
        "clocks::clock::Alarm",
        "clocks::clock::Clock::dead_method",
        "clocks::clock::Clock::is_empty",
        "clocks::dead_caller",
        "clocks::dead_new",
        "clocks::dead_outside_tests",
        "clocks::dead_twin",
        "clocks::rename",
    ];
    assert_eq!(unwired(root.clone()), set(&dead));

    // Cargo runs the driver again when a file that no build here compiles changes.
    fs::write(root.join("src/sun.rs"), "pub fn sun() {}\n").unwrap();
    let mut changed = set(&dead);
    changed.insert("clocks::in_a_module".to_owned());
    assert_eq!(unwired(root), changed);
}

#[test]
fn another_package_reaches_only_what_is_public_and_depended_on() {
    let root = scratch("other-builds-packages");
    let package = |name: &str, rest: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\npublish = false\n{rest}"
        )
    };
    write_files(
        &root,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"base\", \"other\", \"app\"]\nresolver = \"2\"\n",
            ),
            ("base/Cargo.toml", &package("base", "")),
            (
                "base/src/lib.rs",
                "pub fn sync_all() {}\nfn flush_all() {}\n",
            ),
            ("other/Cargo.toml", &package("other", "")),
            ("other/src/lib.rs", "pub fn sync_all() {}\n"),
            (
                "app/Cargo.toml",
                &package("app", "\n[dependencies]\nbase = { path = \"../base\" }\n"),
            ),
            (
                "app/src/main.rs",
                "fn main() {\n    #[cfg(target_os = \"solaris\")]\n    {\n        base::sync_all();\n        flush_all();\n    }\n}\n",
            ),
        ],
    );
    assert_eq!(unwired(root), set(&["base::flush_all", "other::sync_all"]));
}
