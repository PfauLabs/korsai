//! Which procedural macros give the same output for the same call.
//!
//! A macro can read a file, a variable or the clock without telling rustc, and then no record can
//! say what a unit was made from. A macro counts as pure only when somebody read the sources of
//! this version of it and of all that it links, and they come from crates.io. A unit that calls
//! another one is always compiled.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The variable that names the file with the pure macros, for the driver.
pub const VARIABLE: &str = "KORSAI_PURE_MACROS";

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// The packages whose code reads nothing that a record does not have when a macro calls it.
const REVIEWED: &[(&str, &str)] = &[
    ("aho-corasick", "1.1.4"),
    ("allocator-api2", "0.2.21"),
    ("asn1-rs-derive", "0.6.0"),
    ("asn1-rs-impl", "0.2.0"),
    ("assert_type_match", "0.1.1"),
    ("bevy_animation_macros", "0.20.1"),
    ("bevy_asset_macros", "0.20.1"),
    ("bevy_derive", "0.20.1"),
    ("bevy_ecs_macro_logic", "0.20.1"),
    ("bevy_ecs_macros", "0.20.1"),
    ("bevy_encase_derive", "0.20.1"),
    ("bevy_extract_macros", "0.20.1"),
    ("bevy_gizmos_macros", "0.20.1"),
    // Reads the manifest of the package that calls it, which each record has.
    ("bevy_macro_utils", "0.20.1"),
    ("bevy_material_macros", "0.20.1"),
    ("bevy_render_macros", "0.20.1"),
    ("bevy_scene_macros", "0.20.1"),
    ("bevy_state_macros", "0.20.1"),
    ("bitfield-struct", "0.12.1"),
    ("bytemuck_derive", "1.10.2"),
    ("convert_case", "0.10.0"),
    ("derive-where", "1.7.0"),
    ("derive_more-impl", "2.1.1"),
    ("displaydoc", "0.2.5"),
    // Reads the manifest too, and the one that Cargo keeps beside it in a published package.
    ("document-features", "0.2.12"),
    ("either", "1.15.0"),
    ("encase_derive", "0.12.1"),
    ("encase_derive_impl", "0.12.1"),
    ("equivalent", "1.0.2"),
    ("fnv", "1.0.7"),
    ("foldhash", "0.2.0"),
    ("foreign-types-macros", "0.2.4"),
    ("futures-macro", "0.3.31"),
    ("hashbrown", "0.16.1"),
    ("indexmap", "2.13.0"),
    ("itertools", "0.15.0"),
    ("litrs", "1.0.0"),
    ("logos-codegen", "0.16.1"),
    ("logos-derive", "0.16.1"),
    ("memchr", "2.8.0"),
    ("mutants", "0.0.3"),
    ("num-conv", "0.2.2"),
    ("proc-macro2", "1.0.106"),
    ("profiling-procmacros", "1.0.18"),
    ("quote", "1.0.44"),
    ("regex-automata", "0.4.14"),
    ("regex-syntax", "0.8.9"),
    ("rustc-hash", "2.1.1"),
    ("serde_core", "1.0.228"),
    ("serde_derive", "1.0.228"),
    ("syn", "3.0.3"),
    ("syn", "2.0.115"),
    ("synstructure", "0.13.2"),
    ("thiserror-impl", "2.0.18"),
    ("time-core", "0.1.9"),
    ("time-macros", "0.2.32"),
    ("tokio-macros", "2.6.0"),
    ("toml_datetime", "1.1.3+spec-1.1.0"),
    ("toml_edit", "0.25.12+spec-1.1.0"),
    ("toml_parser", "1.1.5+spec-1.1.0"),
    ("tracing-attributes", "0.1.31"),
    ("unicode-ident", "1.0.27"),
    ("unicode-segmentation", "1.12.0"),
    ("unicode-xid", "0.2.6"),
    ("unsynn", "0.3.0"),
    ("variadics_please", "2.0.0"),
    ("wesl-macros", "0.6.0"),
    ("winnow", "1.0.3"),
    ("yoke-derive", "0.8.1"),
    ("zerocopy-derive", "0.8.39"),
    ("zerofrom-derive", "0.1.6"),
    ("zerovec-derive", "0.11.2"),
];

/// A package that is reviewed without one of its features.
const REVIEWED_WITHOUT: &[(&str, &str, &str)] =
    &[("bevy_reflect_derive", "0.20.1", "auto_register_static")];

/// A package as Cargo resolved it for this workspace.
pub struct Package {
    pub name: String,
    pub version: String,
    /// Where Cargo got it from; `None` for a directory.
    pub source: Option<String>,
    pub manifest: PathBuf,
    pub features: BTreeSet<String>,
    /// The crate name of its library or procedural macro.
    pub library: Option<String>,
    pub is_macro: bool,
    /// The packages that its library links.
    pub links: Vec<String>,
}

/// The crate names of the macros in `packages`, which are by id, that are pure in each version.
#[must_use]
pub fn pure(packages: &BTreeMap<String, Package>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut impure = BTreeSet::new();
    for package in packages.values().filter(|package| package.is_macro) {
        let Some(name) = &package.library else {
            continue;
        };
        names.insert(name.clone());
        if !is_reviewed(package) || !linked(package, packages).values().all(|p| is_reviewed(p)) {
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

fn is_reviewed(package: &Package) -> bool {
    let (name, version) = (package.name.as_str(), package.version.as_str());
    package.source.as_deref() == Some(CRATES_IO)
        && is_unpacked_from_crates_io(&package.manifest)
        && (REVIEWED.contains(&(name, version))
            || REVIEWED_WITHOUT.iter().any(|&(reviewed, at, feature)| {
                (reviewed, at) == (name, version) && !package.features.contains(feature)
            }))
}

/// Whether the package is where Cargo unpacks what it downloads from crates.io, with the checksum of
/// the index. The source names crates.io also when a `[source]` of the configuration replaces it
/// with a directory or another registry, which can have other code.
fn is_unpacked_from_crates_io(manifest: &Path) -> bool {
    let mut above = manifest
        .ancestors()
        .skip(2)
        .map_while(|dir| dir.file_name()?.to_str());
    above
        .next()
        .is_some_and(|name| name.starts_with("index.crates.io-"))
        && above.next() == Some("src")
        && above.next() == Some("registry")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, version: &str, links: &[&str]) -> (String, Package) {
        let package = Package {
            name: name.to_owned(),
            version: version.to_owned(),
            source: Some(CRATES_IO.to_owned()),
            manifest: Path::new("/cargo/registry/src/index.crates.io-1949cf8c6b5b557f")
                .join(format!("{name}-{version}/Cargo.toml")),
            features: BTreeSet::new(),
            library: Some(name.replace('-', "_")),
            is_macro: links != ["none"],
            links: links.iter().map(|&link| link.to_owned()).collect(),
        };
        (name.to_owned(), package)
    }

    #[test]
    fn only_a_reviewed_version_from_the_registry_is_pure() {
        type Change = fn(&mut BTreeMap<String, Package>);
        let changes: [(&str, bool, Change); 6] = [
            ("as it was reviewed", true, |_| {}),
            ("another version", false, |packages| {
                packages.get_mut("zerocopy-derive").unwrap().version = "0.8.40".to_owned();
            }),
            ("a directory of that name", false, |packages| {
                packages.get_mut("zerocopy-derive").unwrap().source = None;
            }),
            ("a directory in the place of crates.io", false, |packages| {
                packages.get_mut("quote").unwrap().manifest = "/ws/vendor/quote/Cargo.toml".into();
            }),
            ("another version below", false, |packages| {
                packages.get_mut("quote").unwrap().version = "1.0.43".to_owned();
            }),
            ("a feature that was not reviewed", false, |packages| {
                let (id, mut below) = package("bevy_reflect_derive", "0.20.1", &["none"]);
                below.features.insert("auto_register_static".to_owned());
                packages.insert(id.clone(), below);
                packages.get_mut("quote").unwrap().links = vec![id];
            }),
        ];
        for (name, expected, change) in changes {
            let mut packages = BTreeMap::from([
                package("zerocopy-derive", "0.8.39", &["quote"]),
                package("quote", "1.0.44", &["none"]),
            ]);
            change(&mut packages);
            assert_eq!(!pure(&packages).is_empty(), expected, "{name}");
        }
    }
}
