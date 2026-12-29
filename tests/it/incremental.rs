//! Edits after which a run that uses what the last one kept must tell what a new one tells: the
//! same findings, the same facts and the same errors.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use korsai::{Configuration, check};

use super::{copy, facts_files, scratch, write_files};

type Files = &'static [(&'static str, &'static str)];

/// A workspace and the edits that follow each other in it; an empty text removes the file.
struct Sequence {
    name: &'static str,
    files: Files,
    edits: &'static [Files],
}

const SEND: &str = "fn send<T: Send>(_: T) {}\npub fn go() { send(base::hidden()); }\n";

const SEQUENCES: &[Sequence] = &[
    Sequence {
        name: "the type of a private function behind an opaque type",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\npub fn hidden() -> impl Sized { secret() }\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[
            &[(
                "base/src/lib.rs",
                "fn secret() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\npub fn hidden() -> impl Sized { secret() }\n",
            )],
            &[(
                "base/src/lib.rs",
                "fn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(2) }\npub fn hidden() -> impl Sized { secret() }\n",
            )],
        ],
    },
    Sequence {
        name: "a local that a coroutine holds",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\nasync fn tick() {}\npub async fn hidden() -> u8 {\n    let held = secret();\n    tick().await;\n    *held\n}\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "fn secret() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\nasync fn tick() {}\npub async fn hidden() -> u8 {\n    let held = secret();\n    tick().await;\n    *held\n}\n",
        )]],
    },
    Sequence {
        name: "an opaque type inside another one and a closure that captures",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\nfn inner() -> impl Fn() -> u8 {\n    let held = secret();\n    move || *held\n}\npub fn hidden() -> impl Sized { [1u8].into_iter().map(|x| (x, inner())) }\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "fn secret() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\nfn inner() -> impl Fn() -> u8 {\n    let held = secret();\n    move || *held\n}\npub fn hidden() -> impl Sized { [1u8].into_iter().map(|x| (x, inner())) }\n",
        )]],
    },
    Sequence {
        name: "an opaque type of a trait method",
        files: &[
            (
                "base/src/lib.rs",
                "mod inner {\n    pub(crate) fn build() -> Vec<u8> { vec![1] }\n}\npub trait Makes { fn make(&self) -> impl Sized; }\npub struct Maker;\nimpl Makes for Maker {\n    fn make(&self) -> impl Sized + use<> { inner::build() }\n}\npub fn hidden() -> impl Sized { Maker.make() }\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "mod inner {\n    pub(crate) fn build() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\n}\npub trait Makes { fn make(&self) -> impl Sized; }\npub struct Maker;\nimpl Makes for Maker {\n    fn make(&self) -> impl Sized + use<> { inner::build() }\n}\npub fn hidden() -> impl Sized { Maker.make() }\n",
        )]],
    },
    Sequence {
        name: "the size of what a private function returns in a constant",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret() -> [u8; 4] { [0; 4] }\nconst fn size<T>(_: fn() -> T) -> usize { size_of::<T>() }\npub const SIZE: usize = size(secret);\npub fn uses() -> [u8; 4] { secret() }\n",
            ),
            (
                "user/src/lib.rs",
                "pub fn go(list: [u8; base::SIZE]) -> u8 { list[3] }\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "fn secret() -> [u8; 2] { [0; 2] }\nconst fn size<T>(_: fn() -> T) -> usize { size_of::<T>() }\npub const SIZE: usize = size(secret);\npub fn uses() -> [u8; 2] { secret() }\n",
        )]],
    },
    Sequence {
        name: "a constant that knows its place",
        files: &[
            (
                "base/src/lib.rs",
                "pub const LINE: u32 = std::panic::Location::caller().line();\n",
            ),
            (
                "user/src/lib.rs",
                "pub fn go(list: [u8; base::LINE as usize]) -> u8 { list[0] }\nconst _: () = assert!(base::LINE == 1);\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "\n\npub const LINE: u32 = std::panic::Location::caller().line();\n",
        )]],
    },
    Sequence {
        name: "private fields, a private impl and drop glue",
        files: &[
            (
                "base/src/lib.rs",
                "struct Inner(u8);\npub struct Outer(Inner);\npub const fn hidden() -> Outer { Outer(Inner(1)) }\nimpl Outer { pub fn get(&self) -> u8 { self.0.0 } }\n",
            ),
            (
                "user/src/lib.rs",
                "fn send<T: Send>(_: T) {}\npub fn go() { send(base::hidden()); }\npub const fn drops(_: base::Outer) {}\n",
            ),
        ],
        edits: &[
            &[(
                "base/src/lib.rs",
                "struct Inner(u8);\nimpl Drop for Inner { fn drop(&mut self) {} }\npub struct Outer(Inner);\npub const fn hidden() -> Outer { Outer(Inner(1)) }\nimpl Outer { pub fn get(&self) -> u8 { self.0.0 } }\n",
            )],
            &[(
                "base/src/lib.rs",
                "struct Inner(u8, std::marker::PhantomData<*const u8>);\npub struct Outer(Inner);\npub const fn hidden() -> Outer { Outer(Inner(1, std::marker::PhantomData)) }\nimpl Outer { pub fn get(&self) -> u8 { self.0.0 } }\n",
            )],
        ],
    },
    Sequence {
        name: "an error about an item that moved and about a new private one",
        files: &[
            (
                "base/src/lib.rs",
                "pub fn plain(x: u8) -> u8 { x }\npub fn other() -> u8 { 1 }\n",
            ),
            ("user/src/lib.rs", "pub fn go() -> u8 { base::plain(1) }\n"),
        ],
        edits: &[
            &[(
                "base/src/lib.rs",
                "// moved\n\npub fn plain(x: u8) -> u8 { x }\npub fn other() -> u8 { fresh() }\nfn fresh() -> u8 { 1 }\n",
            )],
            &[("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n")],
            &[("user/src/lib.rs", "pub fn go() -> u8 { base::fresh() }\n")],
            &[("user/src/lib.rs", "pub fn go() -> u8 { base::plain(1) }\n")],
        ],
    },
    Sequence {
        name: "a second file for a module",
        files: &[
            ("base/src/lib.rs", "mod k;\npub use k::plain;\n"),
            ("base/src/k.rs", "pub fn plain() -> u8 { 1 }\n"),
            ("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n"),
        ],
        edits: &[
            &[("base/src/k/mod.rs", "pub fn plain() -> u8 { 1 }\n")],
            &[("base/src/k.rs", "")],
            &[("base/src/k.rs", "pub fn plain() -> u8 { 1 }\n")],
            &[("base/src/k/mod.rs", "")],
        ],
    },
];

fn outcome(root: &Path) -> String {
    let report = check(&Configuration {
        root: root.to_path_buf(),
        ..Configuration::default()
    });
    let text = match report {
        Ok(report) => {
            let errors = report
                .partial
                .map_or_else(String::new, |partial| partial.errors);
            format!("{:#?}\n{errors}", report.diagnostics)
        }
        Err(error) => format!("error: {error}"),
    };
    // Cargo ends with a line for each target that failed, in the order in which they did.
    let (mut ends, mut lines): (Vec<&str>, Vec<&str>) = text
        .lines()
        .partition(|line| line.starts_with("error: could not compile"));
    ends.sort_unstable();
    lines.append(&mut ends);
    let text = lines.join("\n");
    let real = fs::canonicalize(root).unwrap();
    text.replace(real.to_str().unwrap(), "ROOT")
        .replace(root.to_str().unwrap(), "ROOT")
}

fn facts(root: &Path) -> BTreeMap<String, String> {
    facts_files(root)
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, fs::read_to_string(path).unwrap())
        })
        .collect()
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        if text.is_empty() {
            fs::remove_file(root.join(path)).unwrap();
        } else {
            write_files(root, &[(path, text)]);
        }
    }
}

fn workspace(files: &[(&str, &str)]) -> std::path::PathBuf {
    let root = scratch("incremental");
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
        ],
    );
    write(&root, files);
    root
}

/// Checks `root` and a copy without anything kept. Returns whether it compiles.
fn compare(root: &Path, edit: &str) -> bool {
    let new = scratch("incremental-new");
    copy(root, &new);
    let found = outcome(root);
    assert_eq!(found, outcome(&new), "{edit}");
    // A crate that did not compile leaves the facts of its last version.
    let compiles = !found.contains("could not compile");
    if compiles {
        assert_eq!(facts(root), facts(&new), "{edit}");
    }
    compiles
}

#[test]
fn edits_that_leak_through_an_interface_are_seen() {
    std::thread::scope(|scope| {
        for sequence in SEQUENCES {
            scope.spawn(move || {
                let root = workspace(sequence.files);
                outcome(&root);
                for (at, edit) in sequence.edits.iter().enumerate() {
                    write(&root, edit);
                    compare(&root, &format!("{}, edit {at}", sequence.name));
                }
            });
        }
    });
}

#[test]
fn a_macro_that_reads_on_its_own_is_asked_again() {
    let embed = |body: &str| {
        format!(
            "use proc_macro::TokenStream;\n\n#[proc_macro]\npub fn data(_: TokenStream) -> TokenStream {{\n    {body}\n}}\n"
        )
    };
    let root = workspace(&[
        ("base/src/lib.rs", "embed::data!();\n"),
        ("base/data.txt", "pub fn one() -> u8 { 1 }"),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::one() }\n"),
    ]);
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
                &embed(
                    "std::fs::read_to_string(std::env::var(\"CARGO_MANIFEST_DIR\").unwrap() + \"/data.txt\").unwrap().parse().unwrap()",
                ),
            ),
            (
                "base/Cargo.toml",
                "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nembed = { path = \"../embed\" }\n",
            ),
        ],
    );
    let touch = || write_files(&root, &[("base/src/lib.rs", "embed::data!();\n")]);
    outcome(&root);
    for data in ["pub fn two() -> u8 { 1 }", "pub fn one() -> u8 { 2 }"] {
        write_files(&root, &[("base/data.txt", data)]);
        // Cargo does not know the file, so nothing else would have the unit compiled.
        touch();
        compare(&root, data);
    }
    let pure = embed("\"pub fn one() -> u8 { 3 }\".parse().unwrap()");
    write_files(&root, &[("embed/src/lib.rs", pure.as_str())]);
    compare(&root, "a pure macro");
    touch();
    compare(&root, "a unit with a pure macro");
}

#[test]
fn a_damaged_unit_is_not_used() {
    let base = "pub fn first(list: &[u8]) -> u8 { *list.first().unwrap() }\n";
    let user = "pub fn go() -> u8 { base::first(&[1]) }\n";
    let root = workspace(&[("base/src/lib.rs", base), ("user/src/lib.rs", user)]);
    outcome(&root);
    for (at, name) in ["record", "metadata", "facts", "dep-info"]
        .iter()
        .enumerate()
    {
        for unit in fs::read_dir(root.join("target/korsai/units")).unwrap() {
            let file = unit.unwrap().path().join(name);
            let bytes = fs::read(&file).unwrap();
            // Another file in its place: the kept one is also an output of Cargo.
            fs::remove_file(&file).unwrap();
            fs::write(&file, &bytes[..bytes.len() / 2 * (at % 2)]).unwrap();
        }
        write_files(
            &root,
            &[("base/src/lib.rs", base), ("user/src/lib.rs", user)],
        );
        compare(&root, name);
    }
}

#[test]
fn old_units_do_not_pile_up() {
    let root = workspace(&[
        ("base/src/lib.rs", "pub fn plain() -> u8 { 1 }\n"),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n"),
    ]);
    outcome(&root);
    let units = root.join("target/korsai/units");
    let count = || fs::read_dir(&units).unwrap().count();
    let current = count();
    for old in 0..3 * current {
        fs::create_dir(units.join(format!("libold-{old}"))).unwrap();
    }
    outcome(&root);
    assert_eq!(count(), 2 * current);
}

/// The texts that one place in the sources can have. Each crate is made of its places, and an
/// edit changes one of them.
type Place = &'static [&'static str];

const BASE: &[Place] = &[
    &["", "// a comment\n\n", "\n\n\n"],
    &[
        "fn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\n",
        "fn secret() -> std::sync::Arc<u8> {\n    let value = 2;\n    std::sync::Arc::new(value)\n}\n",
        "fn secret() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\n",
        "fn secret() -> Box<[u8; 3]> { Box::new([1; 3]) }\n",
        "fn secret() -> impl Sized { std::rc::Rc::new(1) }\n",
        "async fn secret() -> u8 { 1 }\n",
    ],
    &[
        "pub fn hidden() -> impl Sized { secret() }\n",
        "pub fn hidden() -> impl Sized {\n    let held = secret();\n    move || size_of_val(&held)\n}\n",
        "pub fn hidden() -> impl Sized {\n    let held = secret();\n    async move {\n        std::future::ready(1).await;\n        size_of_val(&held)\n    }\n}\n",
        "pub fn hidden() -> impl Sized { [1].into_iter().map(|_: i32| secret()) }\n",
        "pub fn hidden() -> u8 {\n    drop(secret());\n    1\n}\n",
    ],
    &[
        "const fn size<T>(_: &fn() -> T) -> usize { size_of::<T>() }\n",
        "const fn size<T>(_: &fn() -> T) -> usize { align_of::<T>() }\n",
    ],
    &[
        "fn sized() -> [u8; 4] { [0; 4] }\n",
        "fn sized() -> [u8; 4] {\n    let list = [1; 4];\n    list\n}\n",
        "fn sized() -> [u8; 2] { [0; 2] }\n",
        "fn sized() -> [u16; 4] { [0; 4] }\n",
    ],
    &[
        "pub const SIZE: usize = size(&(sized as _));\n",
        "pub const SIZE: usize = 4;\n",
        "pub static SIZES: [usize; 1] = [size(&(sized as _))];\npub const SIZE: usize = SIZES.len() + 3;\n",
        "pub const SIZE: usize = std::panic::Location::caller().line() as usize % 4 + 1;\n",
    ],
    &[
        "pub fn first(list: &[u8]) -> u8 { list[0] }\n",
        "pub fn first(list: &[u8]) -> u8 { *list.first().unwrap() }\n",
        "#[inline]\npub fn first<T: AsRef<[u8]> + ?Sized>(list: &T) -> u8 { list.as_ref()[0] }\n",
        "pub fn first(list: &[u8]) -> u8 {\n    fn inner(list: &[u8]) -> u8 { list[1] }\n    inner(list)\n}\n",
    ],
    &[
        "struct Inner(u8);\n",
        "struct Inner(std::cell::Cell<u8>);\n",
        "struct Inner(*const u8);\n",
        "struct Inner(u8);\nimpl Drop for Inner {\n    fn drop(&mut self) {}\n}\n",
    ],
    &[
        "pub struct Outer(Option<Inner>);\nimpl Outer {\n    pub const NONE: Self = Self(None);\n    pub fn is_some(&self) -> bool { self.0.as_ref().is_some_and(|inner| size_of_val(&inner.0) > 0) }\n}\n",
    ],
    &[
        "pub trait Shape {\n    fn sides(&self) -> usize { 4 }\n}\nimpl Shape for Outer {}\n",
        "pub trait Shape {\n    fn sides(&self) -> usize { [4][0] }\n}\nimpl Shape for Outer {}\n",
        "pub trait Shape {\n    fn sides(&self) -> usize { 4 }\n}\nimpl<T: Sync> Shape for T {}\n",
        "pub trait Shape {\n    fn sides(&self) -> usize;\n}\nimpl Shape for Outer {\n    fn sides(&self) -> usize { 3 }\n}\n",
    ],
    &[
        "#[macro_export]\nmacro_rules! take {\n    ($list:expr) => { $list.first().unwrap() };\n}\n",
        "#[macro_export]\nmacro_rules! take {\n    ($list:expr) => { $list.iter().next().unwrap_or(&0) };\n}\n",
    ],
    &[
        "",
        "fn alone() -> u8 { 1 }\n",
        "#[must_use]\npub fn alone() -> u8 { 1 }\n",
    ],
];

/// The places in `BASE` whose bodies the other crate can see something of.
const LEAKS: std::ops::Range<usize> = 1..6;

const USER: &[Place] = &[
    &["", "// a comment\n\n"],
    &["use base::Shape;\n"],
    &[
        "fn send<T: Send>(_: T) {}\npub fn any() { send(base::hidden()); }\n",
        "pub fn any() { drop(base::hidden()); }\n",
        "pub fn any() -> impl Sized { base::hidden() }\npub fn sent() -> Box<dyn std::any::Any> { Box::new(any()) }\n",
    ],
    &[
        "pub fn sized(list: [u8; base::SIZE]) -> u8 { list[0] }\n",
        "pub fn sized(list: [u8; base::SIZE]) -> u8 { list[3] }\n",
        "const _: () = assert!(base::SIZE == 4);\n",
    ],
    &[
        "pub fn head() -> u8 { base::first(&[1]) + *base::take!([1u8]) }\n",
        "pub fn head() -> u8 { *base::take!([1u8]) }\n",
        "pub fn head() -> u8 { base::alone() }\n",
    ],
    &[
        "pub fn sides() -> usize { base::Outer::NONE.sides() }\n",
        "fn sync<T: Sync>(_: &T) {}\npub fn sides() -> usize {\n    sync(&base::Outer::NONE);\n    usize::from(base::Outer::NONE.is_some())\n}\n",
        "pub const fn sides(_: base::Outer) {}\n",
    ],
];

/// Makes the same choices for the same seed (xorshift).
struct Choices(u64);

impl Choices {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(end).unwrap()).unwrap()
    }
}

fn text(places: &[Place], chosen: &[usize]) -> String {
    places
        .iter()
        .zip(chosen)
        .map(|(place, &at)| place[at])
        .collect()
}

fn random_edits(seed: u64, edits: usize) {
    let mut choices = Choices(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut crates = [
        ("base/src/lib.rs", BASE, vec![0; BASE.len()]),
        ("user/src/lib.rs", USER, vec![0; USER.len()]),
    ];
    let root = workspace(&[
        ("base/src/lib.rs", &text(BASE, &crates[0].2)),
        ("user/src/lib.rs", &text(USER, &crates[1].2)),
    ]);
    outcome(&root);
    // Most edits of code that does not compile show nothing new, so such an edit is taken back.
    let mut broken = None;
    for edit in 0..edits {
        let (from, at, to) = broken.take().unwrap_or_else(|| {
            let from = usize::from(choices.below(4) == 0);
            let at = if from == 0 && choices.below(2) == 0 {
                choices.below(LEAKS.len()) + LEAKS.start
            } else {
                choices.below(crates[from].1.len())
            };
            (from, at, choices.below(crates[from].1[at].len()))
        });
        let (path, places, chosen) = &mut crates[from];
        let before = std::mem::replace(&mut chosen[at], to);
        let source = text(places, chosen);
        write_files(&root, &[(path, source.as_str())]);
        if !compare(&root, &format!("seed {seed}, edit {edit}:\n{source}")) {
            broken = Some((from, at, before));
        }
    }
}

#[test]
fn random_edits_are_seen() {
    std::thread::scope(|scope| {
        for seed in 1..=4 {
            scope.spawn(move || random_edits(seed, 8));
        }
    });
}

/// `KORSAI_SEEDS=0..200 cargo nextest run --locked --run-ignored only many_random_edits`
#[test]
#[ignore = "takes minutes"]
fn many_random_edits_are_seen() {
    let seeds = std::env::var("KORSAI_SEEDS").unwrap_or_else(|_| "100..140".to_owned());
    let (start, end) = seeds.split_once("..").unwrap();
    let seeds: Vec<u64> = (start.parse().unwrap()..end.parse().unwrap()).collect();
    for seeds in seeds.chunks(8) {
        std::thread::scope(|scope| {
            for &seed in seeds {
                scope.spawn(move || random_edits(seed, 25));
            }
        });
    }
}
