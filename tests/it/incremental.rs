//! Edits after which a run that uses what the last one kept must tell what a new one tells: the
//! same findings, the same facts and the same errors.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use korsai::{Configuration, Reuse, check};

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
    Sequence {
        name: "the result of a function that an iterator calls",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret(_: i32) -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\npub fn hidden() -> impl Sized { [1].into_iter().map(secret).peekable() }\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "fn secret(_: i32) -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\npub fn hidden() -> impl Sized { [1].into_iter().map(secret).peekable() }\n",
        )]],
    },
    Sequence {
        name: "the items of what a function that an iterator calls returns",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret(_: i32) -> Vec<std::sync::Arc<u8>> { vec![std::sync::Arc::new(1)] }\npub fn hidden() -> impl Sized { [1].into_iter().map(secret).flatten() }\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "fn secret(_: i32) -> Vec<std::rc::Rc<u8>> { vec![std::rc::Rc::new(1)] }\npub fn hidden() -> impl Sized { [1].into_iter().map(secret).flatten() }\n",
        )]],
    },
    Sequence {
        name: "an associated type of a function",
        files: &[
            (
                "base/src/lib.rs",
                "pub trait Makes { type O; }\nimpl<T, F: Fn() -> T> Makes for F { type O = T; }\npub struct Held<F: Makes>(Option<F::O>);\nimpl<F: Makes> Held<F> { pub fn is_some(&self) -> bool { self.0.is_some() } }\nfn hold<F: Makes>(_: F) -> Held<F> { Held(None) }\nfn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\npub fn hidden() -> impl Sized { hold(secret) }\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "pub trait Makes { type O; }\nimpl<T, F: Fn() -> T> Makes for F { type O = T; }\npub struct Held<F: Makes>(Option<F::O>);\nimpl<F: Makes> Held<F> { pub fn is_some(&self) -> bool { self.0.is_some() } }\nfn hold<F: Makes>(_: F) -> Held<F> { Held(None) }\nfn secret() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\npub fn hidden() -> impl Sized { hold(secret) }\n",
        )]],
    },
    Sequence {
        name: "a function inside the one with the opaque type",
        files: &[
            (
                "base/src/lib.rs",
                "pub fn hidden() -> impl Sized {\n    fn secret(_: i32) -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\n    [1].into_iter().map(secret).peekable()\n}\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "pub fn hidden() -> impl Sized {\n    fn secret(_: i32) -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\n    [1].into_iter().map(secret).peekable()\n}\n",
        )]],
    },
    Sequence {
        name: "an associated type of a function that a coroutine holds",
        files: &[
            (
                "base/src/lib.rs",
                "pub trait Makes { type O; }\nimpl<T, F: Fn() -> T> Makes for F { type O = T; }\npub struct Held<F: Makes>(Option<F::O>);\nimpl<F: Makes> Held<F> { pub fn is_some(&self) -> bool { self.0.is_some() } }\nfn hold<F: Makes>(_: F) -> Held<F> { Held(None) }\nfn secret() -> std::sync::Arc<u8> { std::sync::Arc::new(1) }\nasync fn tick() {}\npub async fn hidden() -> bool {\n    let held = hold(secret);\n    tick().await;\n    held.is_some()\n}\n",
            ),
            ("user/src/lib.rs", SEND),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "pub trait Makes { type O; }\nimpl<T, F: Fn() -> T> Makes for F { type O = T; }\npub struct Held<F: Makes>(Option<F::O>);\nimpl<F: Makes> Held<F> { pub fn is_some(&self) -> bool { self.0.is_some() } }\nfn hold<F: Makes>(_: F) -> Held<F> { Held(None) }\nfn secret() -> std::rc::Rc<u8> { std::rc::Rc::new(1) }\nasync fn tick() {}\npub async fn hidden() -> bool {\n    let held = hold(secret);\n    tick().await;\n    held.is_some()\n}\n",
        )]],
    },
    Sequence {
        name: "the size of what a closure in a constant returns",
        files: &[
            (
                "base/src/lib.rs",
                "fn secret() -> [u8; 4] { [0; 4] }\nconst fn size<T>(_: &impl Fn() -> T) -> usize { size_of::<T>() }\npub const SIZE: usize = size(&|| secret());\n",
            ),
            (
                "user/src/lib.rs",
                "pub fn go(list: [u8; base::SIZE]) -> u8 { list[3] }\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "fn secret() -> [u8; 2] { [0; 2] }\nconst fn size<T>(_: &impl Fn() -> T) -> usize { size_of::<T>() }\npub const SIZE: usize = size(&|| secret());\n",
        )]],
    },
    Sequence {
        name: "the size of an associated type of a function in a constant",
        files: &[
            (
                "base/src/lib.rs",
                "pub trait Makes { type O; }\nimpl<T, F: Fn() -> T> Makes for F { type O = T; }\nconst fn size<F: Makes>(_: &F) -> usize { size_of::<F::O>() }\nfn secret() -> u32 { 0 }\npub const SIZE: usize = size(&secret);\n",
            ),
            (
                "user/src/lib.rs",
                "pub fn go(list: [u8; base::SIZE]) -> u8 { list[3] }\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "pub trait Makes { type O; }\nimpl<T, F: Fn() -> T> Makes for F { type O = T; }\nconst fn size<F: Makes>(_: &F) -> usize { size_of::<F::O>() }\nfn secret() -> u16 { 0 }\npub const SIZE: usize = size(&secret);\n",
        )]],
    },
    Sequence {
        name: "a constant behind a reference that knows its place",
        files: &[
            (
                "base/src/lib.rs",
                "pub const LINE: &u32 = &std::panic::Location::caller().line();\n",
            ),
            (
                "user/src/lib.rs",
                "const _: () = assert!(*base::LINE == 1);\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "\n\npub const LINE: &u32 = &std::panic::Location::caller().line();\n",
        )]],
    },
    Sequence {
        name: "a constant that knows its place through a tail call",
        files: &[
            (
                "base/src/lib.rs",
                "#![feature(explicit_tail_calls)]\n#[track_caller]\nconst fn place() -> u32 { std::panic::Location::caller().line() }\npub const fn last() -> u32 { become place() }\npub const LINE: u32 = last();\n",
            ),
            (
                "user/src/lib.rs",
                "const _: () = assert!(base::LINE == 5);\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "#![feature(explicit_tail_calls)]\n#[track_caller]\nconst fn place() -> u32 { std::panic::Location::caller().line() }\npub const fn last() -> u32 { become place() }\n\n\npub const LINE: u32 = last();\n",
        )]],
    },
    Sequence {
        name: "a constant that knows its place through a tail call in another crate",
        files: &[
            (
                "base/src/lib.rs",
                "#![feature(explicit_tail_calls)]\n#[track_caller]\nconst fn place() -> u32 { std::panic::Location::caller().line() }\npub const fn last() -> u32 { become place() }\n",
            ),
            ("middle/src/lib.rs", "pub const LINE: u32 = base::last();\n"),
            (
                "last/src/lib.rs",
                "const _: () = assert!(middle::LINE == 1);\n",
            ),
        ],
        edits: &[&[(
            "middle/src/lib.rs",
            "\n\npub const LINE: u32 = base::last();\n",
        )]],
    },
    Sequence {
        name: "a constant that knows its place in a crate named like the standard library",
        files: &[
            (
                "base/Cargo.toml",
                "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nname = \"core\"\n",
            ),
            (
                "base/src/lib.rs",
                "#[track_caller]\npub const fn place() -> u32 { std::panic::Location::caller().line() }\npub const LINE: u32 = place();\n",
            ),
            (
                "user/src/lib.rs",
                "const _: () = assert!(core::LINE == 3);\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "#[track_caller]\npub const fn place() -> u32 { std::panic::Location::caller().line() }\n\npub const LINE: u32 = place();\n",
        )]],
    },
    Sequence {
        name: "a constant that knows its place from a crate named like the standard library",
        files: &[
            (
                "base/Cargo.toml",
                "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nname = \"core\"\n",
            ),
            (
                "base/src/lib.rs",
                "#[track_caller]\npub const fn place() -> u32 { std::panic::Location::caller().line() }\n",
            ),
            (
                "middle/src/lib.rs",
                "pub const LINE: u32 = core::place();\n",
            ),
            (
                "last/src/lib.rs",
                "const _: () = assert!(middle::LINE == 1);\n",
            ),
        ],
        edits: &[&[(
            "middle/src/lib.rs",
            "\npub const LINE: u32 = core::place();\n",
        )]],
    },
    Sequence {
        name: "an item that a macro with hygiene wrote and then a person",
        files: &[
            (
                "base/src/lib.rs",
                "#![feature(decl_macro)]\npub macro make() {\n    pub struct Made { pub x: u8 }\n}\npub struct Made { pub x: u8 }\n",
            ),
            (
                "user/src/lib.rs",
                "pub fn go(made: base::Made) -> u8 { made.x }\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "#![feature(decl_macro)]\npub macro make() {\n    pub struct Made { pub x: u8 }\n}\nmake!();\n",
        )]],
    },
    Sequence {
        name: "a type of a crate below the one that is used",
        files: &[
            (
                "base/src/lib.rs",
                "pub struct Inner(std::sync::Arc<u8>);\npub fn make() -> Inner { Inner(std::sync::Arc::new(1)) }\n",
            ),
            (
                "middle/src/lib.rs",
                "pub struct Outer(base::Inner);\npub fn hidden() -> Outer { Outer(base::make()) }\n",
            ),
            (
                "last/src/lib.rs",
                "fn send<T: Send>(_: T) {}\npub fn go() { send(middle::hidden()); }\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "pub struct Inner(std::rc::Rc<u8>);\npub fn make() -> Inner { Inner(std::rc::Rc::new(1)) }\n",
        )]],
    },
    Sequence {
        name: "the text of a macro beside a function",
        files: &[
            (
                "base/src/lib.rs",
                "pub fn plain() -> u8 { 1 }\n#[macro_export]\nmacro_rules! look {\n    ($map:expr, $key:expr) => {\n        if cfg!(debug_assertions) {\n            let _: &u8 = $map.get($key).unwrap();\n        }\n    };\n}\n#[macro_export]\nmacro_rules! item {\n    ($name:ident) => {\n        pub struct $name {\n            pub size: u8,\n        }\n    };\n}\n",
            ),
            (
                "user/src/lib.rs",
                "base::item!(Thing);\nimpl Thing {\n    pub fn size(&self) -> u8 { self.size }\n}\npub fn go(map: &std::collections::HashMap<u8, u8>, key: u8) -> usize {\n    base::look!(map, &key);\n    map.len()\n}\n",
            ),
        ],
        edits: &[&[(
            "base/src/lib.rs",
            "pub fn plain() -> u8 { 1 + 1 }\n#[macro_export]\nmacro_rules! look {\n    ($map:expr, $key:expr) => {\n        if cfg!(debug_assertions) {\n            let _: &u8 = $map.get($key).unwrap();\n        }\n    };\n}\n#[macro_export]\nmacro_rules! item {\n    ($name:ident) => {\n        pub struct $name {\n            pub size: u8,\n        }\n    };\n}\n",
        )]],
    },
    Sequence {
        name: "the text of a macro that another file wrote",
        files: &[
            (
                "base/src/lib.rs",
                "#[macro_use]\nmod outer;\nwrite_look!();\n",
            ),
            (
                "base/src/outer.rs",
                "pub fn plain() -> u8 { 1 }\nmacro_rules! write_look {\n    () => {\n        #[macro_export]\n        macro_rules! look {\n            () => { if cfg!(debug_assertions) { None::<u8>.unwrap(); } };\n        }\n    };\n}\n",
            ),
            ("user/src/lib.rs", "pub fn go() { base::look!(); }\n"),
        ],
        edits: &[&[(
            "base/src/outer.rs",
            "pub fn plain() -> u8 { 1 + 1 }\nmacro_rules! write_look {\n    () => {\n        #[macro_export]\n        macro_rules! look {\n            () => { if cfg!(debug_assertions) { None::<u8>.unwrap(); } };\n        }\n    };\n}\n",
        )]],
    },
    Sequence {
        name: "a module of another platform",
        files: &[
            (
                "base/src/lib.rs",
                "#[cfg(target_os = \"wasi\")]\nmod win;\nfn helper() -> u8 { 1 }\npub fn plain() -> u8 { 1 }\n",
            ),
            ("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n"),
        ],
        edits: &[
            &[("base/src/win.rs", "pub fn go() -> u8 { crate::helper() }\n")],
            &[("base/src/win.rs", "pub fn go() -> u8 { 1 }\n")],
            &[("base/src/win.rs", "")],
            &[(
                "base/src/win/mod.rs",
                "pub fn go() -> u8 { crate::helper() }\n",
            )],
            &[("base/src/win.rs", "pub fn go() -> u8 { 1 }\n")],
        ],
    },
];

const MODES: [Reuse; 2] = [Reuse::Fast, Reuse::Strict];

fn outcome(root: &Path, reuse: Reuse) -> String {
    run(root, reuse).0
}

/// What a run tells, and whether every crate compiled.
fn run(root: &Path, reuse: Reuse) -> (String, bool) {
    let report = check(&Configuration {
        root: root.to_path_buf(),
        reuse,
        ..Configuration::default()
    });
    let compiles = report.as_ref().is_ok_and(|report| report.partial.is_none());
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
        // The name of that file is different each time.
        .filter(|line| !line.contains("the full name for the type has been written to"))
        .partition(|line| line.starts_with("error: could not compile"));
    ends.sort_unstable();
    lines.append(&mut ends);
    let text = lines.join("\n");
    let real = fs::canonicalize(root).unwrap();
    let text = text
        .replace(real.to_str().unwrap(), "ROOT")
        .replace(root.to_str().unwrap(), "ROOT");
    (text, compiles)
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

/// The crates that a workspace can have, each with the one that it depends on.
const CRATES: [(&str, &str); 4] = [
    ("base", ""),
    ("user", "base"),
    ("middle", "base"),
    ("last", "middle"),
];

/// A workspace of the crates that `files` has a library for.
fn workspace(files: &[(&str, &str)]) -> PathBuf {
    let root = scratch("incremental");
    let mut members = Vec::new();
    for (name, below) in CRATES {
        if !files.iter().any(|(path, _)| path.starts_with(name)) {
            continue;
        }
        members.push(name);
        let dependency = if below.is_empty() {
            String::new()
        } else {
            format!("{below} = {{ path = \"../{below}\" }}\n")
        };
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n{dependency}"
        );
        write_files(&root, &[(&format!("{name}/Cargo.toml"), &manifest)]);
    }
    let manifest = format!("[workspace]\nmembers = {members:?}\nresolver = \"3\"\n");
    write_files(&root, &[("Cargo.toml", &manifest)]);
    write(&root, files);
    root
}

/// The first run in `root`, after which the units are kept.
fn warm(root: &Path, reuse: Reuse) -> String {
    let (found, compiles) = run(root, reuse);
    assert!(compiles, "{found}");
    assert_ne!(facts(root), BTreeMap::new());
    found
}

/// Checks `root` and a copy without anything kept. Returns whether it compiles.
fn compare(root: &Path, reuse: Reuse, edit: &str) -> bool {
    let new = scratch("incremental-new");
    copy(root, &new);
    let found = run(root, reuse);
    assert_eq!(found, run(&new, reuse), "{reuse:?}, {edit}");
    // A crate that did not compile leaves the facts of its last version.
    let compiles = found.1;
    if compiles {
        assert_eq!(facts(root), facts(&new), "{edit}");
    }
    compiles
}

#[test]
fn edits_that_leak_through_an_interface_are_seen() {
    std::thread::scope(|scope| {
        for part in SEQUENCES.chunks(SEQUENCES.len().div_ceil(6)) {
            scope.spawn(move || {
                for (sequence, reuse) in part.iter().flat_map(|part| MODES.map(|mode| (part, mode)))
                {
                    let root = workspace(sequence.files);
                    warm(&root, reuse);
                    for (at, edit) in sequence.edits.iter().enumerate() {
                        write(&root, edit);
                        compare(&root, reuse, &format!("{}, edit {at}", sequence.name));
                    }
                }
            });
        }
    });
}

/// A workspace in which `base` calls a macro that gives the text of `base/data.txt` and does not
/// tell rustc.
fn with_macro(data: &str) -> PathBuf {
    let root = workspace(&[
        ("base/src/lib.rs", CALL),
        ("base/data.txt", data),
        ("user/src/lib.rs", "pub use base::*;\n"),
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
                "use proc_macro::TokenStream;\n\n#[proc_macro]\npub fn data(_: TokenStream) -> TokenStream {\n    let dir = std::env::var(\"CARGO_MANIFEST_DIR\").unwrap();\n    std::fs::read_to_string(dir + \"/data.txt\").unwrap().parse().unwrap()\n}\n",
            ),
            (
                "base/Cargo.toml",
                "[package]\nname = \"base\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nembed = { path = \"../embed\" }\n",
            ),
        ],
    );
    root
}

const CALL: &str = "embed::data!();\n";

#[test]
fn a_macro_that_reads_on_its_own_is_asked_again() {
    for reuse in MODES {
        let root = with_macro("pub fn one() -> u8 { 1 }");
        warm(&root, reuse);
        for data in [
            "pub fn two() -> u8 { 1 }",
            // The HIR of the two differs only in the place of the `pub`, which is the call here.
            "pub(crate) fn two() -> u8 { 1 }",
            "#[must_use] pub fn two() -> u8 { 1 }",
            "pub fn two() -> u8 { missing }",
            "",
        ] {
            fs::write(root.join("base/data.txt"), data).unwrap();
            // Cargo does not know the file, so nothing else would have the unit compiled.
            write_files(&root, &[("base/src/lib.rs", CALL)]);
            compare(&root, reuse, data);
        }
    }
}

/// The file has no code at first, so nothing but its name tells that the crate has it.
#[test]
fn a_file_that_a_macro_includes_is_known() {
    for reuse in MODES {
        let root = with_macro("pub fn one() -> u8 { 1 }");
        write_files(&root, &[("base/src/more.rs", "// nothing yet\n")]);
        warm(&root, reuse);
        let data = "pub fn one() -> u8 { 1 } include!(\"more.rs\");";
        fs::write(root.join("base/data.txt"), data).unwrap();
        write_files(&root, &[("base/src/lib.rs", CALL)]);
        compare(&root, reuse, data);
        write_files(&root, &[("base/src/more.rs", "pub fn two() -> u8 { 2 }\n")]);
        compare(&root, reuse, "more.rs");
    }
}

/// Whatever the macro is, and wherever it comes from.
#[test]
fn a_macro_that_gives_the_same_leaves_the_unit_as_it_is() {
    for reuse in MODES {
        let root = with_macro("pub fn one() -> u8 { 1 }");
        let found = warm(&root, reuse);
        let before = written(&root);
        // The macro reads another text and gives the same code.
        fs::write(
            root.join("base/data.txt"),
            "pub  fn one() -> u8 { /* one */ 1 }",
        )
        .unwrap();
        write_files(&root, &[("base/src/lib.rs", CALL)]);
        assert_eq!(outcome(&root, reuse), found, "{reuse:?}");
        assert_eq!(written(&root), before, "{reuse:?}");
    }
}

/// When the facts of each unit were written.
fn written(root: &Path) -> Vec<std::time::SystemTime> {
    facts_files(root)
        .iter()
        .map(|path| fs::metadata(path).unwrap().modified().unwrap())
        .collect()
}

/// The facts name a file by its canonical path, and the settings go by that name.
#[test]
#[cfg(unix)]
fn a_link_that_goes_elsewhere_is_seen() {
    type Change = fn(&Path);
    fn link(to: &str, at: &Path) {
        std::os::unix::fs::symlink(to, at).unwrap();
    }
    let changes: [(&str, Change, Change); 3] = [
        (
            "another target",
            |src| link("../one", &src.join("k")),
            |src| {
                fs::remove_file(src.join("k")).unwrap();
                link("../two", &src.join("k"));
            },
        ),
        (
            "a directory for a link",
            |src| link("../one", &src.join("k")),
            |src| {
                fs::remove_file(src.join("k")).unwrap();
                fs::rename(src.join("../two"), src.join("k")).unwrap();
            },
        ),
        (
            "a link for a file",
            |src| fs::rename(src.join("../two/mod.rs"), src.join("k.rs")).unwrap(),
            |src| {
                fs::remove_file(src.join("k.rs")).unwrap();
                link("../one/mod.rs", &src.join("k.rs"));
            },
        ),
    ];
    let lib = "mod k;\npub use k::*;\n";
    let module = "pub fn a(l: &[u8]) -> u8 { l[0] }\n";
    for ((name, before, after), reuse) in changes
        .into_iter()
        .flat_map(|change| MODES.map(|reuse| (change, reuse)))
    {
        let root = workspace(&[
            ("base/src/lib.rs", lib),
            ("base/one/mod.rs", module),
            ("base/two/mod.rs", module),
        ]);
        let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        let settings = "[workspace.metadata.korsai]\nexclude_paths = [\"base/one/**\"]\n";
        write_files(&root, &[("Cargo.toml", &format!("{manifest}\n{settings}"))]);
        let src = root.join("base/src");
        before(&src);
        let first = warm(&root, reuse);
        after(&src);
        write_files(&root, &[("base/src/lib.rs", lib)]);
        let found = outcome(&root, reuse);
        assert_ne!(found, first, "{name}, {reuse:?}");
        fs::remove_dir_all(root.join("target")).unwrap();
        assert_eq!(found, outcome(&root, reuse), "{name}, {reuse:?}");
    }
}

#[test]
fn a_damaged_unit_is_not_used() {
    let base = "pub fn first(list: &[u8]) -> u8 { *list.first().unwrap() }\n";
    let user = "pub fn go() -> u8 { base::first(&[1]) }\n";
    let root = workspace(&[("base/src/lib.rs", base), ("user/src/lib.rs", user)]);
    warm(&root, Reuse::Fast);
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
        compare(&root, Reuse::Fast, name);
    }
}

/// Cargo takes the unit for current, so what korsai could not remove must not be forgotten.
#[test]
#[cfg(unix)]
fn a_unit_that_could_not_be_removed_is_removed_later() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = workspace(&[
        ("base/src/lib.rs", "mod k;\npub use k::plain;\n"),
        ("base/src/k.rs", "pub fn plain() -> u8 { 1 }\n"),
    ]);
    warm(&root, Reuse::Fast);
    let allow = |mode| {
        for facts in facts_files(&root) {
            let permissions = fs::Permissions::from_mode(mode);
            fs::set_permissions(facts.parent().unwrap(), permissions).unwrap();
        }
    };
    write_files(
        &root,
        &[("base/src/k/mod.rs", "pub fn plain() -> u8 { 1 }\n")],
    );
    allow(0o555);
    outcome(&root, Reuse::Fast);
    allow(0o755);
    assert!(!compare(&root, Reuse::Fast, "a second file for a module"));
}

/// An error in a dependent names places of the crate, so korsai must know when it put old metadata
/// back, or not do so.
#[test]
#[cfg(unix)]
fn old_metadata_is_not_put_back_without_a_record_of_it() {
    use std::os::unix::fs::PermissionsExt as _;

    let base = "pub fn plain(x: u8) -> u8 { x }\n";
    let root = workspace(&[
        ("base/src/lib.rs", base),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::plain(1) }\n"),
    ]);
    warm(&root, Reuse::Fast);
    let allow = |mode| {
        for unit in fs::read_dir(root.join("target/korsai/units")).unwrap() {
            let permissions = fs::Permissions::from_mode(mode);
            fs::set_permissions(unit.unwrap().path(), permissions).unwrap();
        }
    };
    let moved = format!("// moved\n\n{base}");
    write_files(&root, &[("base/src/lib.rs", moved.as_str())]);
    allow(0o555);
    outcome(&root, Reuse::Fast);
    allow(0o755);
    let user = "pub fn go() -> u8 { base::plain() }\n";
    write_files(&root, &[("user/src/lib.rs", user)]);
    assert!(!compare(
        &root,
        Reuse::Fast,
        "an error about an item that moved"
    ));
}

/// Runs with other options have other units, and push out the ones of this run.
#[test]
fn old_metadata_is_known_after_runs_with_other_options() {
    let base = "pub fn plain(x: u8) -> u8 { x }\n";
    let root = workspace(&[
        ("base/src/lib.rs", base),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::plain(1) }\n"),
    ]);
    for name in ["base", "user"] {
        let path = format!("{name}/Cargo.toml");
        let manifest = fs::read_to_string(root.join(&path)).unwrap();
        let manifest = format!("{manifest}\n[features]\nextra = []\n");
        write_files(&root, &[(path.as_str(), manifest.as_str())]);
    }
    warm(&root, Reuse::Fast);
    let moved = format!("// moved\n\n{base}");
    write_files(&root, &[("base/src/lib.rs", moved.as_str())]);
    outcome(&root, Reuse::Fast);
    let units = root.join("target/korsai/units");
    for new in 0..2 * fs::read_dir(&units).unwrap().count() {
        fs::create_dir(units.join(format!("libnew-{new}"))).unwrap();
    }
    let other = check(&Configuration {
        root: root.clone(),
        reuse: Reuse::Fast,
        all_features: true,
        ..Configuration::default()
    });
    assert!(other.unwrap().partial.is_none());
    let user = "pub fn go() -> u8 { base::plain() }\n";
    write_files(&root, &[("user/src/lib.rs", user)]);
    assert!(!compare(
        &root,
        Reuse::Fast,
        "an error about an item that moved"
    ));
}

/// rustc does not look at the module, so the directory in its place is no error.
#[test]
fn a_directory_with_the_name_of_a_module_left_out_is_not_its_file() {
    let root = workspace(&[
        (
            "base/src/lib.rs",
            "#[cfg(target_os = \"wasi\")]\nmod win;\nfn helper() -> u8 { 1 }\n",
        ),
        ("base/src/win.rs/notes", "\n"),
        (
            "base/src/win/mod.rs",
            "pub fn go() -> u8 { crate::helper() }\n",
        ),
    ]);
    let found = warm(&root, Reuse::Fast);
    assert!(!found.contains("helper"), "{found}");
    fs::write(
        root.join("base/src/win/mod.rs"),
        "pub fn go() -> u8 { 1 }\n",
    )
    .unwrap();
    assert!(outcome(&root, Reuse::Fast).contains("helper"));
}

#[test]
fn old_units_do_not_pile_up() {
    let root = workspace(&[
        ("base/src/lib.rs", "pub fn plain() -> u8 { 1 }\n"),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n"),
    ]);
    let found = warm(&root, Reuse::Fast);
    let units = root.join("target/korsai/units");
    let count = || fs::read_dir(&units).unwrap().count();
    let current = count();
    // As Finder does.
    fs::write(units.join(".DS_Store"), "").unwrap();
    for old in 0..3 * current {
        fs::create_dir(units.join(format!("libold-{old}"))).unwrap();
    }
    assert_eq!(outcome(&root, Reuse::Fast), found);
    assert_eq!(count(), 2 * current + 1);
}

#[test]
fn a_source_is_known_by_the_bytes_on_disk() {
    let base = "\u{feff}pub const RAW: &[u8] = include_bytes!(\"raw\");\r\npub const TEXT: &str = include_str!(\"text\");\r\n";
    let root = workspace(&[
        ("base/src/lib.rs", base),
        ("base/src/text", "\u{feff}a\r\n"),
        (
            "user/src/lib.rs",
            "const _: () = assert!(base::RAW[0] == 0xff && base::TEXT.len() == 6);\n",
        ),
    ]);
    let raw = root.join("base/src/raw");
    for reuse in MODES {
        fs::write(&raw, [0xff, 0]).unwrap();
        assert!(compare(&root, reuse, "as it was"));
        let before = written(&root);
        write_files(&root, &[("base/src/lib.rs", base)]);
        fs::write(&raw, [0xff, 0]).unwrap();
        outcome(&root, reuse);
        assert_eq!(written(&root), before, "{reuse:?}");
        fs::write(&raw, [0xfe, 0]).unwrap();
        assert!(!compare(&root, reuse, "other bytes"));
    }
}

/// The compiler waits for the end of a pipe that is in the module `k`, and in that time another
/// `k`, with files that are older than the run, takes the place of the first.
#[test]
#[cfg(unix)]
fn a_directory_that_is_replaced_during_a_compilation_is_seen() {
    const GATE: &str = "const _: &[u8] = include_bytes!(\"gate\");\n";
    let run = |program: &str, args: &[&Path]| {
        let status = std::process::Command::new(program).args(args).status();
        assert!(status.unwrap().success(), "{program}");
    };
    for (is_link, reuse) in [false, true]
        .into_iter()
        .flat_map(|is_link| MODES.map(|reuse| (is_link, reuse)))
    {
        // The test unit of the library runs beside it and must not find the module half replaced.
        let lib = "#[cfg(not(test))]\npub mod k;\n";
        let root = workspace(&[
            ("base/src/lib.rs", lib),
            (
                "base/old/mod.rs",
                &format!("{GATE}pub fn a() -> u8 {{ 1 }}\n"),
            ),
            (
                "base/new/mod.rs",
                &format!("{GATE}pub fn c() -> u8 {{ 1 }}\n"),
            ),
            ("user/src/lib.rs", "pub fn go() -> u8 { base::k::a() }\n"),
        ]);
        let [old, new, module] = ["base/old", "base/new", "base/src/k"].map(|path| root.join(path));
        fs::write(new.join("gate"), "").unwrap();
        run("mkfifo", &[&old.join("gate")]);
        if is_link {
            std::os::unix::fs::symlink(&old, &module).unwrap();
        } else {
            fs::rename(&old, &module).unwrap();
        }
        let gate = module.join("gate");
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let gate = fs::File::options().write(true).open(&gate);
                if is_link {
                    fs::remove_file(&module).unwrap();
                    std::os::unix::fs::symlink(&new, &module).unwrap();
                } else {
                    fs::rename(&module, &old).unwrap();
                    fs::rename(&new, &module).unwrap();
                }
                drop(gate.unwrap());
            });
            // A compilation that ends before it opens the pipe leaves the other thread waiting.
            let found = std::panic::catch_unwind(|| warm(&root, reuse));
            let pipe = fs::File::options().read(true).write(true).open(&gate);
            worker.join().unwrap();
            drop(pipe);
            found.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        });
        let name = if is_link { "a link" } else { "a directory" };
        fs::remove_dir_all(&old).unwrap();
        if is_link {
            // `copy` follows no link.
            fs::remove_file(&module).unwrap();
            fs::rename(&new, &module).unwrap();
        }
        for path in ["base/src/lib.rs", "base/src/k/mod.rs"] {
            let text = fs::read_to_string(root.join(path)).unwrap();
            write_files(&root, &[(path, &text)]);
        }
        assert!(!compare(&root, reuse, name), "{name}");
    }
}

#[test]
#[cfg(unix)]
fn a_copy_of_a_workspace_leaves_the_original_alone() {
    let root = workspace(&[
        ("base/src/lib.rs", "mod k;\npub use k::plain;\n"),
        ("base/src/k.rs", "pub fn plain() -> u8 { 1 }\n"),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n"),
    ]);
    warm(&root, Reuse::Fast);
    let copied = scratch("incremental-copy").join("workspace");
    let status = std::process::Command::new("cp")
        .arg("-Rp")
        .args([&root, &copied])
        .status()
        .unwrap();
    assert!(status.success());
    let metadata = |root: &Path| -> Vec<PathBuf> {
        facts_files(root)
            .iter()
            .map(|facts| PathBuf::from(facts.to_str().unwrap().replace(".korsai.json", ".rmeta")))
            .filter(|path| path.exists())
            .collect()
    };
    let before = metadata(&root);
    assert_ne!(before, Vec::<PathBuf>::new());
    write_files(
        &copied,
        &[("base/src/k/mod.rs", "pub fn plain() -> u8 { 1 }\n")],
    );
    assert!(!compare(&copied, Reuse::Fast, "a second file for a module"));
    assert_eq!(metadata(&root), before);
}

#[test]
fn a_strict_run_takes_nothing_from_a_fast_one() {
    let root = workspace(&[
        ("base/src/lib.rs", "pub fn plain() -> u8 { 1 }\n"),
        ("user/src/lib.rs", "pub fn go() -> u8 { base::plain() }\n"),
    ]);
    let written = |name: &str| {
        facts_files(&root)
            .into_iter()
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(name)
            })
            .map(|path| fs::metadata(path).unwrap().modified().unwrap())
            .collect::<Vec<_>>()
    };
    warm(&root, Reuse::Fast);
    let first = written("libuser");
    let edit = |text| write_files(&root, &[("base/src/lib.rs", text)]);
    edit("pub fn plain() -> u8 {\n    let one = 1;\n    one\n}\n");
    outcome(&root, Reuse::Fast);
    assert_eq!(written("libuser"), first);
    outcome(&root, Reuse::Strict);
    let strict = written("libuser");
    assert!(strict.iter().all(|time| !first.contains(time)));
    edit("pub fn plain() -> u8 {\n    let two = 2;\n    two\n}\n");
    outcome(&root, Reuse::Strict);
    let last = written("libuser");
    assert!(last.iter().all(|time| !strict.contains(time)));
}

/// The texts that one place in the sources can have. Each file is made of its places, and an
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
        "pub fn hidden() -> impl Sized { std::iter::repeat_with(secret).peekable() }\n",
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
    &["mod macros;\n"],
    &[
        "",
        "fn alone() -> u8 { 1 }\n",
        "#[must_use]\npub fn alone() -> u8 { 1 }\n",
    ],
];

/// Apart from `BASE`: an edit in the file of a macro has all dependents compiled.
const MACROS: &[Place] = &[
    &[
        "pub fn beside() -> u8 { 1 }\n",
        "pub fn beside() -> u8 { 1 + 1 }\n",
        "// a comment\n\npub fn beside() -> u8 { 1 }\n",
    ],
    &[
        "#[macro_export]\nmacro_rules! take {\n    ($list:expr) => { $list.first().unwrap() };\n}\n",
        "#[macro_export]\nmacro_rules! take {\n    ($list:expr) => { $list.iter().next().unwrap_or(&0) };\n}\n",
        "#[macro_export]\nmacro_rules! take {\n    ($list:expr) => {{\n        if cfg!(debug_assertions) { $list.last().unwrap(); }\n        $list.first().unwrap_or(&0)\n    }};\n}\n",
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

fn random_edits(seed: u64, edits: usize, reuse: Reuse) {
    let mut choices = Choices(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut files = [
        ("base/src/lib.rs", BASE, vec![0; BASE.len()]),
        ("user/src/lib.rs", USER, vec![0; USER.len()]),
        ("base/src/macros.rs", MACROS, vec![0; MACROS.len()]),
    ];
    let root = workspace(&[
        ("base/src/lib.rs", &text(BASE, &files[0].2)),
        ("user/src/lib.rs", &text(USER, &files[1].2)),
        ("base/src/macros.rs", &text(MACROS, &files[2].2)),
    ]);
    warm(&root, reuse);
    // Most edits of code that does not compile show nothing new, so such an edit is taken back.
    let mut broken = None;
    for edit in 0..edits {
        let (from, at, to) = broken.take().unwrap_or_else(|| {
            let from = [0, 0, 0, 0, 0, 1, 1, 2][choices.below(8)];
            let at = if from == 0 && choices.below(2) == 0 {
                choices.below(LEAKS.len()) + LEAKS.start
            } else {
                choices.below(files[from].1.len())
            };
            (from, at, choices.below(files[from].1[at].len()))
        });
        let (path, places, chosen) = &mut files[from];
        let before = std::mem::replace(&mut chosen[at], to);
        let source = text(places, chosen);
        write_files(&root, &[(path, source.as_str())]);
        if !compare(
            &root,
            reuse,
            &format!("seed {seed}, edit {edit}:\n{source}"),
        ) {
            broken = Some((from, at, before));
        }
    }
}

#[test]
fn random_edits_are_seen() {
    std::thread::scope(|scope| {
        for seed in 1..=4 {
            let reuse = MODES[usize::from(seed == 4)];
            scope.spawn(move || random_edits(seed, 8, reuse));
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
                let reuse = MODES[usize::from(seed % 5 == 0)];
                scope.spawn(move || random_edits(seed, 25, reuse));
            }
        });
    }
}
