//! What the driver keeps of a compiled unit: a run that uses it must find what a run without it
//! finds.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use korsai::{Configuration, Reuse};

use super::{copy, facts_files, scratch, write_files};

/// In a file of its own: an edit anywhere in the file of a macro is one that a dependent can see.
const MACROS: &str = "pub fn beside() -> u32 {
    1
}

#[macro_export]
macro_rules! first {
    ($list:expr) => {
        $list.first().unwrap()
    };
}
";

const BASE: &str = "use std::rc::Rc;

mod macros;
pub use macros::beside;

pub struct Plain {
    pub size: usize,
}

pub fn plain(x: u32) -> u32 {
    x + 1
}

pub fn boxed() -> Box<dyn Fn(u32) -> u32> {
    Box::new(|x| x + 1)
}

pub const fn length() -> usize {
    3
}

pub fn hidden() -> impl Fn() -> u32 {
    let shared = 1;
    move || shared
}

pub async fn waits(x: u32) -> u32 {
    x
}

pub trait Shape {
    fn sides(&self) -> u32 {
        4
    }
}

impl Shape for Plain {}

pub struct Spare;

pub use std::rc::Rc as Shared;

pub fn keeps(value: Rc<u32>) -> u32 {
    *value
}

pub fn small(x: u32) -> bool {
    #[cfg(not(windows))]
    {
        drop(x);
    }
    match x {
        #[cfg(not(windows))]
        5 => true,
        _ => matches!(x, 1 | 2),
    }
}
";

const USER: &str = "use base::Shape;

pub fn sizes() -> [u8; base::length()] {
    [base::plain(1) as u8; base::length()]
}

pub fn head(list: &[u32]) -> u32 {
    *base::first!(list)
}

pub fn calls() -> u32 {
    let shape = base::Plain { size: 1 };
    base::hidden()() + base::boxed()(1) + shape.sides() + base::keeps(std::rc::Rc::new(1))
}

pub async fn waits() -> u32 {
    base::waits(1).await
}
";

fn workspace() -> PathBuf {
    let root = scratch("units");
    write_files(
        &root,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"base\", \"user\"]\nresolver = \"3\"\n",
            ),
            (
                "base/Cargo.toml",
                "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "user/Cargo.toml",
                "[package]\nname = \"user\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
            ),
            ("base/src/lib.rs", BASE),
            ("base/src/macros.rs", MACROS),
            ("user/src/lib.rs", USER),
        ],
    );
    root
}

/// Also in CI, where korsai is strict by default.
fn diagnostics(root: PathBuf) -> Vec<korsai::Diagnostic> {
    korsai::run(&Configuration {
        root,
        reuse: Reuse::Fast,
        ..Configuration::default()
    })
    .unwrap()
}

/// The facts of every unit, by the name of its crate.
fn facts(root: &Path) -> BTreeMap<String, Vec<u8>> {
    facts_files(root)
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, fs::read(path).unwrap())
        })
        .collect()
}

/// The metadata of the library `base`, which `user` is compiled against.
fn metadata(root: &Path) -> Vec<Vec<u8>> {
    let mut found: Vec<Vec<u8>> = facts_files(root)
        .into_iter()
        .filter(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.starts_with("libbase-")
                && !String::from_utf8_lossy(&fs::read(path).unwrap())
                    .contains("\"is_test_harness\":true")
        })
        .map(|path| {
            let path = path.to_str().unwrap().replace(".korsai.json", ".rmeta");
            fs::read(path).unwrap()
        })
        .collect();
    found.sort();
    found
}

/// Checks `root` as it is and without anything kept, and compares the two.
fn check_as_if_new(root: &Path, edit: &str) {
    let found = diagnostics(root.to_path_buf());
    let new = scratch("units-new");
    copy(root, &new);
    assert_eq!(found, diagnostics(new.clone()), "{edit}");
    assert_eq!(facts(root), facts(&new), "{edit}");
}

#[test]
fn only_what_a_dependent_cannot_see_keeps_the_metadata() {
    let root = workspace();
    let edits = [
        ("x + 1\n", "let y = x;\n\n    y + 1\n", true),
        (
            "|x| x + 1",
            "|x| {\n        let y = x;\n        y + 2\n    }",
            true,
        ),
        (
            "    *value\n",
            "    let read = |rc: Rc<u32>| *rc;\n    read(value)\n",
            true,
        ),
        ("        4\n", "        let four = 4;\n        four\n", true),
        // The attributes in a body, of which `matches!` writes one, are a part of the body.
        ("-> bool {\n", "-> bool {\n    let x = x + 1;\n", true),
        (
            "pub fn small(x: u32)",
            "#[must_use]\npub fn small(x: u32)",
            false,
        ),
        (
            "pub fn small(x: u32)",
            "pub fn small(#[allow(unused)] x: u32)",
            false,
        ),
        (
            "pub trait Shape",
            "/// Adds.\nfn private(x: u32) -> u32 {\n    x + 1\n}\n\npub trait Shape",
            true,
        ),
        (
            "impl Shape for Plain {}",
            "impl Shape for Plain {}\n\nimpl Plain {\n    fn private() -> Self {\n        Self { size: 1 }\n    }\n}",
            false,
        ),
        ("    3\n", "    4\n", false),
        // Rust sees an `impl` everywhere, also one inside a function.
        (
            "    x + 1\n",
            "    impl From<usize> for Plain {\n        fn from(size: usize) -> Self {\n            Self { size }\n        }\n    }\n    x + 1\n",
            false,
        ),
        (
            "let shared = 1;\n    move || shared",
            "let shared = Rc::new(1);\n    move || *shared",
            false,
        ),
        ("    x\n}", "    let y = x;\n    y\n}", false),
        (
            "pub size: usize,",
            "pub size: usize,\n    pub(crate) more: u8,",
            false,
        ),
        (
            "(x: u32) -> u32 {\n    x + 1",
            "(y: u32) -> u32 {\n    y + 1",
            false,
        ),
        ("$list.first()", "$list.iter().next()", false),
        ("use std::rc::Rc;\n", "\n\nuse std::rc::Rc;\n", true),
        // The macro moves: a finding about its body has its place there.
        ("#[macro_export]\n", "\n\n#[macro_export]\n", false),
        // rustc gives a dependent the text of a file only while it is the one of the metadata.
        ("    1\n}\n\n#[macro", "    2\n}\n\n#[macro", false),
        ("pub struct Spare;", "struct Spare;", false),
        (
            "pub use std::rc::Rc as",
            "pub(crate) use std::rc::Rc as",
            false,
        ),
        ("pub struct Plain", "#[must_use]\npub struct Plain", false),
    ];
    for (from, to, keeps) in edits {
        write_files(
            &root,
            &[("base/src/lib.rs", BASE), ("base/src/macros.rs", MACROS)],
        );
        let _ = diagnostics(root.clone());
        let before = metadata(&root);
        assert_eq!(before.len(), 1);
        let macros = MACROS.replacen(from, to, 1);
        write_files(&root, &[("base/src/macros.rs", macros.as_str())]);
        let edited = BASE.replacen(from, to, 1);
        assert_ne!((edited.as_str(), macros.as_str()), (BASE, MACROS), "{from}");
        // `more` is read, and every version compiles.
        let edited = edited.replace(
            "impl Shape for Plain {}",
            if edited.contains("more: u8") {
                "impl Shape for Plain {}\n\nimpl Plain {\n    pub fn new() -> Self {\n        Self { size: 1, more: 2 }\n    }\n}"
            } else {
                "impl Shape for Plain {}"
            },
        );
        write_files(&root, &[("base/src/lib.rs", edited.as_str())]);
        if edited.contains("more: u8") {
            let user = USER.replace("base::Plain { size: 1 }", "base::Plain::new()");
            write_files(&root, &[("user/src/lib.rs", user.as_str())]);
        }
        check_as_if_new(&root, to);
        assert_eq!(metadata(&root) == before, keeps, "{to}");
        write_files(&root, &[("user/src/lib.rs", USER)]);
    }
}

#[test]
fn an_input_that_rustc_does_not_list_is_seen() {
    let root = workspace();
    write_files(
        &root,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"base\", \"user\", \"embed\"]\nresolver = \"3\"\n",
            ),
            (
                "embed/Cargo.toml",
                "[package]\nname = \"embed\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n",
            ),
            (
                "embed/src/lib.rs",
                "use proc_macro::TokenStream;\n\n#[proc_macro]\npub fn data(_: TokenStream) -> TokenStream {\n    let dir = std::env::var(\"CARGO_MANIFEST_DIR\").unwrap();\n    std::fs::read_to_string(dir + \"/data.txt\").unwrap().parse().unwrap()\n}\n",
            ),
            (
                "user/Cargo.toml",
                "[package]\nname = \"user\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nbase = { path = \"../base\" }\nembed = { path = \"../embed\" }\n",
            ),
            (
                "user/build.rs",
                "fn main() {\n    println!(\"cargo::rerun-if-changed=data.txt\");\n}\n",
            ),
            ("user/data.txt", "pub fn one() {}"),
            ("user/src/lib.rs", &format!("embed::data!();\n\n{USER}")),
        ],
    );
    let _ = diagnostics(root.clone());
    let before = facts(&root);
    write_files(&root, &[("user/data.txt", "pub fn two() {}")]);
    check_as_if_new(&root, "data.txt");
    assert_ne!(facts(&root), before);
}

#[test]
fn a_new_package_leaves_the_others_as_they_are() {
    let root = workspace();
    let _ = diagnostics(root.clone());
    let before = metadata(&root);
    write_files(
        &root,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"base\", \"user\", \"more\"]\nresolver = \"3\"\n",
            ),
            (
                "more/Cargo.toml",
                "[package]\nname = \"more\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nbase = { path = \"../base\" }\n",
            ),
            (
                "more/src/lib.rs",
                "pub fn more() -> u32 {\n    base::plain(2)\n}\n",
            ),
        ],
    );
    check_as_if_new(&root, "more");
    assert_eq!(metadata(&root), before);
}

#[test]
fn kept_findings_are_of_the_settings_of_the_run() {
    let root = workspace();
    let found = diagnostics(root.clone());
    assert_ne!(found, []);
    assert_eq!(diagnostics(root.clone()), found);
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    for settings in [
        "only = [\"panic-reachable-from-pub\"]",
        "generated = [\"base/**\"]",
    ] {
        let text = format!("{manifest}\n[workspace.metadata.korsai]\n{settings}\n");
        write_files(&root, &[("Cargo.toml", text.as_str())]);
        check_as_if_new(&root, settings);
    }
    write_files(&root, &[("Cargo.toml", manifest.as_str())]);
    assert_eq!(diagnostics(root), found);
}
