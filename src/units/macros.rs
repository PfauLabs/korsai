//! Which procedural macros give the same output for the same call.
//!
//! A macro can read a file or a variable without telling rustc, and then no record can say what
//! a unit was made from. A macro counts as pure when nothing that it links names a way to reach
//! the world, by the words of the sources. A unit that loads another one is always compiled.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::source::scan::{Piece, Scanner};

/// The variable that names the file with the pure macros, for the driver.
pub const VARIABLE: &str = "KORSAI_PURE_MACROS";

/// The words that every way to a file, a variable, a process, the network or the clock needs.
const WORLD: &[&str] = &[
    "TcpListener",
    "TcpStream",
    "ToSocketAddrs",
    "UdpSocket",
    "asm",
    "canonicalize",
    "current_dir",
    "current_exe",
    "exists",
    "fs",
    "global_asm",
    "home_dir",
    "is_dir",
    "is_file",
    "is_symlink",
    "libc",
    "metadata",
    "naked_asm",
    "now",
    "process",
    "read_dir",
    "read_link",
    "stdin",
    "symlink_metadata",
    "temp_dir",
    "try_exists",
];

/// What a package was found to do with such words when somebody read its sources.
struct Reviewed {
    package: &'static str,
    /// Set when the package does reach the world: another version may read something else.
    version: Option<&'static str>,
    without_feature: Option<&'static str>,
    /// The words that are harmless there.
    words: &'static [&'static str],
}

const REVIEWED: &[Reviewed] = &[
    // Reads the manifest of the package that calls it, which each record has.
    Reviewed {
        package: "bevy_macro_utils",
        version: Some("0.20.1"),
        without_feature: None,
        words: &["env", "exists", "fs", "metadata"],
    },
    Reviewed {
        package: "bevy_reflect_derive",
        version: Some("0.20.1"),
        without_feature: Some("auto_register_static"),
        words: &["env", "extern", "fs", "process", "read_dir"],
    },
    // Reads the manifest too, and the one that Cargo keeps beside it in a published package.
    Reviewed {
        package: "document-features",
        version: Some("0.2.12"),
        without_feature: None,
        words: &["env", "fs"],
    },
    // A method of its own.
    any_version("derive_more-impl", &["process"]),
    // `Either` implements the traits of `std::io`; an example in it reads the input.
    any_version("either", &["stdin"]),
    // Its tests.
    any_version("hashbrown", &["libc"]),
    // `logos-cli` writes the generated code with it.
    any_version("logos-codegen", &["fs"]),
    // Methods of their own, on sets of characters and on automata.
    any_version("regex-automata", &["canonicalize"]),
    any_version("regex-syntax", &["canonicalize"]),
    // Its build script writes one private module.
    any_version("serde_core", &["include"]),
    // Prints a trace with the feature `debug`.
    any_version("winnow", &["current_dir", "env"]),
    // Its tests.
    any_version("zerocopy-derive", &["env", "fs"]),
    // The metadata of an unsized type.
    any_version("zerovec-derive", &["metadata"]),
];

const fn any_version(package: &'static str, words: &'static [&'static str]) -> Reviewed {
    Reviewed {
        package,
        version: None,
        without_feature: None,
        words,
    }
}

/// A package as Cargo resolved it for this workspace.
pub struct Package {
    pub name: String,
    pub version: String,
    pub features: BTreeSet<String>,
    /// The file and the name of its library or procedural macro.
    pub library: Option<(PathBuf, String)>,
    pub is_macro: bool,
    /// The packages that its library links.
    pub links: Vec<String>,
}

/// The crate names of the macros in `packages`, which are by id, that are pure in each version.
#[must_use]
pub fn pure(packages: &BTreeMap<String, Package>) -> BTreeSet<String> {
    let macros: Vec<&Package> = packages
        .values()
        .filter(|package| package.is_macro)
        .collect();
    let linked: Vec<BTreeMap<&str, &Package>> = macros
        .iter()
        .map(|package| linked(package, packages))
        .collect();
    let all: Vec<(&str, &Package)> = linked
        .iter()
        .flatten()
        .map(|(&id, &package)| (id, package))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .collect();
    let clean: BTreeSet<&str> = all
        .iter()
        .zip(crate::parallel_map(&all, |(_, package)| is_clean(package)))
        .filter_map(|((id, _), is_clean)| is_clean.then_some(*id))
        .collect();
    let mut names = BTreeSet::new();
    let mut impure = BTreeSet::new();
    for (package, linked) in macros.iter().zip(&linked) {
        let Some((_, name)) = &package.library else {
            continue;
        };
        names.insert(name.clone());
        if !is_clean(package) || !linked.keys().all(|id| clean.contains(id)) {
            impure.insert(name.clone());
        }
    }
    names.difference(&impure).cloned().collect()
}

/// What `package` links. Another macro that it calls ran when it was compiled.
fn linked<'a>(
    package: &'a Package,
    packages: &'a BTreeMap<String, Package>,
) -> BTreeMap<&'a str, &'a Package> {
    let mut found = BTreeMap::new();
    let mut open: Vec<&str> = package.links.iter().map(String::as_str).collect();
    while let Some(id) = open.pop() {
        if let Some(package) = packages.get(id)
            && !package.is_macro
            && found.insert(id, package).is_none()
        {
            open.extend(package.links.iter().map(String::as_str));
        }
    }
    found
}

fn is_clean(package: &Package) -> bool {
    let Some((library, _)) = &package.library else {
        return true;
    };
    let reviewed = REVIEWED.iter().find(|reviewed| {
        reviewed.package == package.name
            && reviewed
                .version
                .is_none_or(|version| version == package.version)
            && reviewed
                .without_feature
                .is_none_or(|feature| !package.features.contains(feature))
    });
    let words = reviewed.map_or(&[][..], |reviewed| reviewed.words);
    let Some(directory) = library.parent() else {
        return false;
    };
    sources(directory).is_some_and(|files| {
        files.iter().all(|file| {
            fs::read_to_string(file)
                .is_ok_and(|text| worldly(&text).iter().all(|word| words.contains(word)))
        })
    })
}

/// The Rust files below the directory of a library, where each of its modules is unless a
/// `path` attribute names it. `None` when they cannot all be told.
fn sources(directory: &Path) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut open = vec![directory.to_owned()];
    while let Some(directory) = open.pop() {
        for entry in fs::read_dir(directory).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            if kind.is_symlink() {
                return None;
            } else if kind.is_dir() {
                open.push(entry.path());
            } else if entry.path().extension().is_some_and(|kind| kind == "rs") {
                found.push(entry.path());
            }
        }
    }
    Some(found)
}

/// The words in the code of `text` that can reach the world or code outside the scanned files.
fn worldly(text: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    for piece in Scanner::new(text).filter(|span| span.kind == Piece::Code) {
        let mut at = piece.start;
        while let Some(rest) = text.get(at..piece.end).filter(|rest| !rest.is_empty()) {
            let length = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            let (word, after) = rest.split_at(length);
            if word.is_empty() {
                at += after.chars().next().map_or(1, char::len_utf8);
                continue;
            }
            at += length;
            let next = text.get(at..).unwrap_or_default().trim_start();
            let is_worldly = match word {
                // `env!` is read when the macro is compiled.
                "env" => !next.starts_with('!'),
                "extern" => !next.starts_with("crate") && !next.starts_with([']', ',', ')', ';']),
                "include" => true,
                "path" => next.strip_prefix('=').is_some_and(leads_out),
                word => WORLD.contains(&word),
            };
            if is_worldly {
                found.insert(word);
            }
        }
    }
    found
}

/// Whether the value of a `path` attribute may name a file that is not below its own directory.
/// Of `let path = value` the value is no literal.
fn leads_out(value: &str) -> bool {
    let value = value.trim_start();
    if value.starts_with("r\"") || value.starts_with("r#") {
        return true;
    }
    let Some((file, _)) = value
        .strip_prefix('"')
        .and_then(|value| value.split_once('"'))
    else {
        return false;
    };
    let is_rust = Path::new(file).extension().is_some_and(|kind| kind == "rs");
    !is_rust || file.starts_with('/') || file.contains(['\\', ':']) || file.contains("..")
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::worldly;

    #[test]
    fn worldly_finds_each_way_out_and_no_harmless_word() {
        for (text, expected) in [
            ("use std::{env, fmt};", &["env"][..]),
            ("const NAME: &str = env!(\"NAME\");", &[]),
            ("fn f() { std::fs::read(path) } // process", &["fs"]),
            ("unsafe extern \"C\" { fn getenv(); }", &["extern"]),
            ("extern crate proc_macro; type T = Token![extern];", &[]),
            ("include!(\"more.txt\");", &["include"]),
            (
                "#[path = \"gen/visit.rs\"] mod visit; let path = file;",
                &[],
            ),
            ("#[path = \"../../shared.rs\"] mod shared;", &["path"]),
            ("fn exists_elsewhere() -> &'static str { \"fs\" }", &[]),
        ] {
            assert_eq!(
                worldly(text).into_iter().collect::<Vec<_>>(),
                expected,
                "{text}"
            );
        }
    }
}
