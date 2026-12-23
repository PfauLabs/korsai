//! Code outside this build: what `#[cfg]` leaves out, and Cargo projects next to the workspace
//! that use its packages. rustc never sees it, so the analysis cannot tell what it uses; a fix
//! that removes or narrows a name it mentions could break another platform's, feature's or
//! project's build, which the check here cannot run.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use serde::Deserialize;

use crate::diagnostic::Error;
use crate::scan::{Piece, Scanner, code_chars, string_literal_len};
use crate::wire::canonicalize;

#[derive(Deserialize, Default)]
struct CargoManifest {
    package: Option<ManifestPackage>,
    #[serde(flatten)]
    deps: DepTables,
    #[serde(default)]
    target: BTreeMap<String, DepTables>,
}

#[derive(Deserialize)]
struct ManifestPackage {
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct DepTables {
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "dev-dependencies")]
    dev_dependencies: BTreeMap<String, toml::Value>,
    #[serde(default, rename = "build-dependencies")]
    build_dependencies: BTreeMap<String, toml::Value>,
}

impl DepTables {
    fn collect(&self, out: &mut BTreeSet<String>) {
        for table in [
            &self.dependencies,
            &self.dev_dependencies,
            &self.build_dependencies,
        ] {
            for (key, value) in table {
                out.insert(key.clone());
                if let Some(pkg) = value.get("package").and_then(toml::Value::as_str) {
                    out.insert(pkg.to_owned());
                }
            }
        }
    }
}

#[derive(Default)]
pub struct PackageManifest {
    pub name: Option<String>,
    deps: BTreeSet<String>,
}

impl PackageManifest {
    fn parse(text: &str) -> Self {
        // Ignore malformed manifests; fall back to an empty manifest.
        let Ok(manifest) = toml::from_str::<CargoManifest>(text) else {
            return Self::default();
        };
        let mut deps = BTreeSet::new();
        manifest.deps.collect(&mut deps);
        for target in manifest.target.values() {
            target.collect(&mut deps);
        }
        Self {
            name: manifest.package.and_then(|pkg| pkg.name),
            deps,
        }
    }
}

/// Caches package-root discovery and parsed `Cargo.toml` manifests across `hidden::scan`
/// and `fix::mentioned_elsewhere`.
#[derive(Default)]
pub struct Packages {
    dir_to_package: BTreeMap<PathBuf, Option<PathBuf>>,
    manifests: BTreeMap<PathBuf, Rc<PackageManifest>>,
}

impl Packages {
    pub fn owner(&mut self, file: &Path) -> (Option<PathBuf>, Option<Rc<PackageManifest>>) {
        let dir = self.package(file);
        let manifest = dir.as_ref().map(|root| self.manifest(root));
        (dir, manifest)
    }

    fn package(&mut self, file: &Path) -> Option<PathBuf> {
        let parent = file.parent()?;
        if let Some(cached) = self.dir_to_package.get(parent) {
            return cached.clone();
        }
        let found = parent
            .ancestors()
            .find(|dir| dir.join("Cargo.toml").is_file())
            .map(Path::to_path_buf);
        self.dir_to_package
            .insert(parent.to_path_buf(), found.clone());
        found
    }

    fn manifest(&mut self, package_dir: &Path) -> Rc<PackageManifest> {
        if let Some(cached) = self.manifests.get(package_dir) {
            return Rc::clone(cached);
        }
        let parsed = fs::read_to_string(package_dir.join("Cargo.toml"))
            .ok()
            .map_or_else(PackageManifest::default, |text| {
                PackageManifest::parse(&text)
            });
        let manifest = Rc::new(parsed);
        self.manifests
            .insert(package_dir.to_path_buf(), Rc::clone(&manifest));
        manifest
    }
}

/// A stretch of a file under a `#[cfg(..)]` that the checked build leaves out, a whole file
/// such a `mod` loads, or a file of a project next to the workspace.
pub struct Hidden {
    pub file: PathBuf,
    pub from: usize,
    pub to: usize,
    /// The directory of the package the file belongs to.
    pub package: Option<PathBuf>,
    text: String,
    /// That package's parsed `Cargo.toml`; `None` for a project next to the workspace.
    manifest: Option<Rc<PackageManifest>>,
}

impl Hidden {
    /// Whether the stretch mentions `name` as a whole identifier.
    pub fn mentions(&self, name: &str) -> bool {
        mentions(&self.text, name)
    }

    /// Whether its package's manifest names the package `name`, as a dependency would. A
    /// project next to the workspace may also reach it through another project.
    pub fn may_depend_on(&self, name: &str) -> bool {
        self.manifest
            .as_ref()
            .is_none_or(|manifest| manifest.deps.contains(name))
    }

    /// Whether the stretch is in the library crate of its package, which a `pub(crate)` item
    /// of that library stays visible to: under `src`, but not `src/bin` nor beside a
    /// `src/main.rs` that could own it.
    pub fn in_library(&self) -> bool {
        let Some(dir) = &self.package else {
            return false;
        };
        let src = dir.join("src");
        self.file.starts_with(&src)
            && !self.file.starts_with(src.join("bin"))
            && !src.join("main.rs").is_file()
    }
}

/// What rustc's `cfg` holds for the build korsai checks: the `rustc --print cfg` lines of
/// its target, and whether every feature is on.
pub struct Active {
    set: BTreeSet<String>,
    all_features: bool,
}

impl Active {
    /// # Errors
    ///
    /// Returns an error when rustc does not tell its `cfg`: without it, code that this
    /// build leaves out would pass for compiled.
    pub fn of(root: &Path, target: Option<&str>, all_features: bool) -> Result<Self, Error> {
        let mut rustc = Command::new(crate::facts::rustc_path()?);
        rustc.current_dir(root).args(["--print", "cfg"]);
        if let Some(target) = target {
            rustc.args(["--target", target]);
        }
        let output = rustc
            .output()
            .map_err(|e| Error::io("failed to run rustc --print cfg", e))?;
        if !output.status.success() {
            return Err(Error::toolchain(format!(
                "rustc --print cfg failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let set = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        Ok(Self { set, all_features })
    }

    /// Whether the build leaves out code under `#[cfg(predicate)]`: the predicate is not
    /// surely true either with tests or without them, which korsai both checks.
    fn leaves_out(&self, predicate: &str) -> bool {
        let tokens = tokens(predicate);
        [true, false].into_iter().all(|test| {
            let mut at = 0;
            self.holds(&tokens, &mut at, test) != Some(true)
        })
    }

    /// The value of the predicate at `tokens[*at]`, or `None` when it cannot be told, such as
    /// a feature without `--all-features`.
    fn holds(&self, tokens: &[&str], at: &mut usize, test: bool) -> Option<bool> {
        let &name = tokens.get(*at)?;
        *at += 1;
        match tokens.get(*at).copied() {
            Some("(") => {
                *at += 1;
                let mut values = Vec::new();
                while tokens.get(*at).is_some_and(|&token| token != ")") {
                    values.push(self.holds(tokens, at, test));
                    if tokens.get(*at).is_some_and(|&token| token == ",") {
                        *at += 1;
                    }
                }
                *at += 1;
                match name {
                    "all" if values.contains(&Some(false)) => Some(false),
                    "all" => values.iter().all(|&v| v == Some(true)).then_some(true),
                    "any" if values.contains(&Some(true)) => Some(true),
                    "any" => values.iter().all(|&v| v == Some(false)).then_some(false),
                    "not" => values.first().copied().flatten().map(|v| !v),
                    _ => None,
                }
            }
            Some("=") => {
                let &value = tokens.get(*at + 1)?;
                *at += 2;
                if name == "feature" {
                    return self.all_features.then_some(true);
                }
                Some(self.set.contains(&format!("{name}={value}")))
            }
            _ if name == "test" => Some(test),
            _ => Some(self.set.contains(name)),
        }
    }
}

/// The words, string literals (with their quotes) and punctuation of a `cfg` predicate.
fn tokens(predicate: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = predicate;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = rest.get(c.len_utf8()..).unwrap_or("");
            continue;
        }
        let len = if c == '"' {
            string_literal_len(rest)
        } else if c.is_alphanumeric() || c == '_' {
            rest.char_indices()
                .find(|&(_, ch)| !(ch.is_alphanumeric() || ch == '_'))
                .map_or(rest.len(), |(idx, _)| idx)
        } else {
            c.len_utf8()
        };
        if let Some(token) = rest.get(..len) {
            out.push(token);
        }
        rest = rest.get(len..).unwrap_or("");
    }
    out
}

/// The code under `root` (outside `target` and hidden directories) that the build `active`
/// describes leaves out.
///
/// # Errors
///
/// Returns an error when a Rust file there cannot be read.
pub fn scan(root: &Path, active: &Active, packages: &mut Packages) -> Result<Vec<Hidden>, Error> {
    let mut files = Vec::new();
    rust_files(root, &mut files);
    files.sort();
    let mut hidden = Vec::new();
    for file in files {
        let text = read(&file)?;
        for (from, to, module) in gated(&text, active) {
            for path in module.iter().flat_map(|module| module_files(&file, module)) {
                let whole = read(&path)?;
                let (package, manifest) = packages.owner(&path);
                hidden.push(Hidden {
                    file: path,
                    from: 0,
                    to: whole.len(),
                    package,
                    text: whole,
                    manifest,
                });
            }
            if let Some(part) = text.get(from..to) {
                let (package, manifest) = packages.owner(&file);
                hidden.push(Hidden {
                    file: file.clone(),
                    from,
                    to,
                    package,
                    text: part.to_owned(),
                    manifest,
                });
            }
        }
    }
    Ok(hidden)
}

/// The Rust files of the Cargo projects in `projects`, without those of packages below them.
///
/// # Errors
///
/// Returns an error when one of them cannot be read.
pub fn neighbours(projects: &[PathBuf], packages: &mut Packages) -> Result<Vec<Hidden>, Error> {
    let mut found = Vec::new();
    for project in projects {
        let mut files = Vec::new();
        rust_files(project, &mut files);
        files.sort();
        for file in files {
            let package = packages.package(&file);
            if package.as_ref() != Some(project) {
                continue;
            }
            let text = read(&file)?;
            found.push(Hidden {
                file,
                from: 0,
                to: text.len(),
                package,
                text,
                manifest: None,
            });
        }
    }
    Ok(found)
}

fn read(path: &Path) -> Result<String, Error> {
    fs::read_to_string(path).map_err(|e| Error::io(format!("cannot read {}", path.display()), e))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    rust_files_below(dir, &mut Vec::new(), out);
}

/// `above` holds the real paths of the directories on the way to `dir`: a symlink back to one
/// of them would never end.
fn rust_files_below(dir: &Path, above: &mut Vec<PathBuf>, out: &mut Vec<PathBuf>) {
    let (Ok(real), Ok(entries)) = (canonicalize(dir), fs::read_dir(dir)) else {
        return;
    };
    if above.contains(&real) {
        return;
    }
    above.push(real);
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if path.is_dir() {
            rust_files_below(&path, above, out);
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
    above.pop();
}

/// The byte ranges of the gated items in `text`, each with the name of the module it
/// declares when it is `mod name;`.
fn gated(text: &str, active: &Active) -> Vec<(usize, usize, Option<String>)> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for span in Scanner::new(text) {
        if span.kind != Piece::Code || span.end <= cursor {
            continue;
        }
        let mut at = span.start.max(cursor);
        while let Some(found) = text.get(at..span.end).and_then(|rest| rest.find('#')) {
            let start = at + found;
            at = start + 1;
            let rest = text.get(start..).unwrap_or_default();
            let inner = rest.starts_with("#![cfg(");
            if !inner && !rest.starts_with("#[cfg(") {
                continue;
            }
            let open = start + if inner { 7 } else { 6 };
            let Some(close) = matching(text, open - 1) else {
                continue;
            };
            if !active.leaves_out(text.get(open..close).unwrap_or_default()) {
                continue;
            }
            if inner {
                // The whole file is gated.
                out.push((0, text.len(), None));
                return out;
            }
            let Some((attribute_end, _)) = code_chars(text, close).find(|&(_, ch)| ch == ']')
            else {
                continue;
            };
            let item = attribute_end + 1;
            let end = item_end(text, item);
            let module = declared_module(text.get(item..end).unwrap_or_default());
            out.push((start, end, module));
            cursor = end.max(at);
            at = cursor;
            if at >= span.end {
                break;
            }
        }
    }
    out
}

/// The `)`, `]` or `}` that closes the bracket at `open`.
fn matching(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0_i32;
    for (at, c) in code_chars(text, open) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// Where the item, statement, field or arm that starts at `from` ends: after its first
/// top-level `{ .. }`, or at its `;` or `,`, or where its enclosing block closes. A comma
/// between generic arguments (`fn a<T, U>`, `Result<(), E>`) does not end it.
fn item_end(text: &str, from: usize) -> usize {
    let mut depth = 0_i32;
    let mut angles = 0_i32;
    let mut previous = ' ';
    for (at, c) in code_chars(text, from) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 || (depth == 0 && c == '}') {
                    return if depth < 0 { at } else { at + 1 };
                }
            }
            '<' if depth == 0 => angles += 1,
            // Not the arrow of `->` or `=>`.
            '>' if depth == 0 && !matches!(previous, '-' | '=') => angles = (angles - 1).max(0),
            ';' if depth == 0 => return at + 1,
            ',' if depth == 0 && angles == 0 => return at + 1,
            _ => {}
        }
        previous = c;
    }
    text.len()
}

/// `name` for an item `[pub] mod name;` whose body is in another file.
fn declared_module(item: &str) -> Option<String> {
    let words = identifiers(item);
    let at = words.iter().position(|word| word == "mod")?;
    let name = words.get(at + 1)?;
    item.trim_end().ends_with(';').then(|| name.clone())
}

/// The files of the module `name` that `file` declares, with its submodules.
fn module_files(file: &Path, name: &str) -> Vec<PathBuf> {
    let Some(dir) = file.parent() else {
        return Vec::new();
    };
    let stem = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let dir = if matches!(stem, "mod" | "lib" | "main") {
        dir.to_path_buf()
    } else {
        dir.join(stem)
    };
    let mut files = vec![dir.join(format!("{name}.rs"))];
    rust_files(&dir.join(name), &mut files);
    files.retain(|path| path.is_file());
    files
}

/// The byte offset of the first whole identifier `name` in `text`.
pub fn whole_word(text: &str, name: &str) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name)
        .find(|&(at, _)| {
            let before = text.get(..at).and_then(|b| b.chars().next_back());
            let after = text.get(at + name.len()..).and_then(|a| a.chars().next());
            !before.is_some_and(word) && !after.is_some_and(word)
        })
        .map(|(at, _)| at)
}

/// Whether `text` holds `name` as a whole identifier.
pub fn mentions(text: &str, name: &str) -> bool {
    whole_word(text, name).is_some()
}

/// `text` without string and character literals and comments, each replaced by a space.
pub fn code_only(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut expected = 0;
    for (at, c) in code_chars(text, 0) {
        if at != expected {
            clean.push(' ');
        }
        clean.push(c);
        expected = at + c.len_utf8();
    }
    clean
}

/// The identifiers of `text` in order, without string literals and comments.
pub fn identifiers(text: &str) -> Vec<String> {
    code_only(text)
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| word.chars().next().is_some_and(|c| !c.is_ascii_digit()))
        .map(str::to_owned)
        .collect()
}

/// The names that the definitions in `text` introduce: the word after `fn`, `struct`,
/// `enum`, `trait`, `type`, `const`, `static`, `mod`, `union` or `macro_rules!`, past
/// qualifiers such as `const fn`. Not the `u8` of a pointer type `fn(u8)`.
pub fn defined(text: &str) -> Vec<String> {
    const INTRODUCE: [&str; 10] = [
        "fn",
        "struct",
        "enum",
        "trait",
        "type",
        "const",
        "static",
        "mod",
        "union",
        "macro_rules!",
    ];
    const QUALIFIERS: [&str; 5] = ["fn", "unsafe", "async", "extern", "const"];
    let clean = code_only(text);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = Vec::new();
    for keyword in INTRODUCE {
        for (at, _) in clean.match_indices(keyword) {
            let before = clean.get(..at).and_then(|b| b.chars().next_back());
            let rest = clean.get(at + keyword.len()..).unwrap_or_default();
            let gap = rest.len() - rest.trim_start().len();
            // Not a raw pointer `*const T`.
            let pointer = clean
                .get(..at)
                .unwrap_or_default()
                .trim_end()
                .ends_with('*');
            if before.is_some_and(word) || gap == 0 || pointer {
                continue;
            }
            let name: String = rest.trim_start().chars().take_while(|&c| word(c)).collect();
            if !name.is_empty() && !QUALIFIERS.contains(&name.as_str()) && name != "mut" {
                out.push((at, name));
            }
        }
    }
    out.sort();
    out.into_iter().map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Active, PackageManifest, defined, gated, identifiers, mentions};

    fn mac() -> Active {
        Active {
            set: ["unix", "target_os=\"macos\"", "debug_assertions"]
                .into_iter()
                .map(str::to_owned)
                .collect::<BTreeSet<_>>(),
            all_features: false,
        }
    }

    #[test]
    fn predicates_are_told_against_the_build() {
        let active = mac();
        for (predicate, out) in [
            ("unix", false),
            ("windows", true),
            ("target_os = \"macos\"", false),
            ("any(target_os = \"linux\", target_os = \"android\")", true),
            ("all(unix, not(target_os = \"macos\"))", true),
            ("test", false),
            ("not(test)", false),
            ("all(test, windows)", true),
            ("feature = \"gui\"", true),
            ("not(feature = \"gui\")", true),
            ("any(unix, feature = \"gui\")", false),
        ] {
            assert_eq!(active.leaves_out(predicate), out, "{predicate}");
        }
    }

    #[test]
    fn left_out_code_is_found_and_built_code_is_not() {
        let text = "fn a() {}\n#[cfg(target_os = \"linux\")]\nfn b() { c(\"}\") }\n#[cfg(test)]\nmod tests {}\n#[cfg(unix)]\nfn u() {}\n#[cfg(windows)]\nmod win;\n";
        let found: Vec<&str> = gated(text, &mac())
            .iter()
            .map(|&(from, to, _)| text.get(from..to).unwrap_or_default())
            .collect();
        assert_eq!(
            found,
            [
                "#[cfg(target_os = \"linux\")]\nfn b() { c(\"}\") }",
                "#[cfg(windows)]\nmod win;"
            ]
        );
        assert_eq!(
            gated(text, &mac()).get(1).and_then(|g| g.2.clone()),
            Some("win".to_owned())
        );
    }

    #[test]
    fn ignores_cfg_inside_comments_and_raw_strings_and_handles_nested_block_comments() {
        let text = concat!(
            "// #![cfg(windows)]\n",
            "/* outer /* #[cfg(windows)] */ #![cfg(windows)] */\n",
            "const DOC: &str = r#\"#![cfg(windows)]\n#[cfg(windows)]\nfn fake() {}\"#;\n",
            "#[cfg(windows)]\n",
            "fn real() { let s = r#\"}\"#; /* /* } */ */ }\n",
        );
        let found: Vec<&str> = gated(text, &mac())
            .iter()
            .map(|&(from, to, _)| text.get(from..to).unwrap_or_default())
            .collect();
        assert_eq!(
            found,
            ["#[cfg(windows)]\nfn real() { let s = r#\"}\"#; /* /* } */ */ }"]
        );
    }

    #[test]
    fn a_gated_statement_ends_at_its_semicolon() {
        let text = "fn a() {\n    #[cfg(windows)]\n    set(PROBE);\n    other();\n}\n";
        let found: Vec<&str> = gated(text, &mac())
            .iter()
            .map(|&(from, to, _)| text.get(from..to).unwrap_or_default())
            .collect();
        assert_eq!(found, ["#[cfg(windows)]\n    set(PROBE);"]);
    }

    #[test]
    fn commas_of_generic_arguments_do_not_end_a_gated_item() {
        let text = concat!(
            "#[cfg(windows)]\n",
            "fn a<T, U>() -> Result<(), E> where T: Fn(U) -> U { helper() }\n",
            "struct S {\n",
            "    #[cfg(windows)]\n",
            "    map: HashMap<K, V>,\n",
            "    other: u8,\n",
            "}\n",
            "fn b(x: u8) -> u8 { match x {\n",
            "    #[cfg(windows)]\n",
            "    0 => 1,\n",
            "    _ => 2,\n",
            "} }\n",
        );
        let found: Vec<&str> = gated(text, &mac())
            .iter()
            .map(|&(from, to, _)| text.get(from..to).unwrap_or_default())
            .collect();
        assert_eq!(
            found,
            [
                "#[cfg(windows)]\nfn a<T, U>() -> Result<(), E> where T: Fn(U) -> U { helper() }",
                "#[cfg(windows)]\n    map: HashMap<K, V>,",
                "#[cfg(windows)]\n    0 => 1,",
            ]
        );
    }

    #[test]
    fn names_are_whole_identifiers_outside_literals() {
        assert!(mentions("set(PROBE_AFTER)", "PROBE_AFTER"));
        assert!(!mentions("set(PROBE_AFTER_X)", "PROBE_AFTER"));
        assert_eq!(identifiers("a(\"b c\", 'd', 'e) // f"), ["a", "e"]);
        assert_eq!(
            defined(
                "pub const fn a(f: fn(u8), p: *const i8) {}\nconst B: u8 = 1;\nextern \"C\" fn c() {}\nstruct D;"
            ),
            ["a", "B", "c", "D"]
        );
    }

    #[test]
    fn manifest_parses_package_name_and_dependencies_with_toml() {
        let manifest = PackageManifest::parse(
            r#"
[package]
name = "app"
description = "mentions unrelated-crate in description"

[dependencies]
core-lib = { path = "../core" }
alias = { package = "real-dep", version = "1" }

[target.'cfg(windows)'.dependencies]
win-only = "0.1"
"#,
        );
        assert_eq!(manifest.name.as_deref(), Some("app"));
        assert!(manifest.deps.contains("core-lib"));
        assert!(manifest.deps.contains("alias"));
        assert!(manifest.deps.contains("real-dep"));
        assert!(manifest.deps.contains("win-only"));
        assert!(!manifest.deps.contains("unrelated-crate"));
    }
}
