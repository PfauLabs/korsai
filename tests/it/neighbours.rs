//! Cargo projects next to the checked workspace that build its packages by path.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use korsai::{Configuration, Report, Request, check, fix, parse};

/// Writes a repository; `git` also makes it one for git.
fn repository(name: &str, git: bool, files: &[(&str, &str)]) -> PathBuf {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    if git {
        let status = Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&root)
            .status()
            .unwrap();
        assert!(status.success());
    }
    root
}

fn package(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}\n")
}

fn checked(root: &Path) -> Report {
    check(&Configuration {
        root: root.to_path_buf(),
        ..Configuration::default()
    })
    .unwrap()
}

fn found(report: &Report) -> BTreeSet<String> {
    report
        .diagnostics
        .iter()
        .map(|found| format!("{} {}", found.lint.name(), found.key))
        .collect()
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|&key| key.to_owned()).collect()
}

const COMMON: &str = "pub struct Conf {
    pub width: u32,
}

impl Conf {
    pub fn width(&self) -> u32 {
        self.width
    }
}

pub fn toggle_pin(name: &str) -> usize {
    name.len() + helper()
}

pub fn helper() -> usize {
    7
}

fn forgotten() {}

pub fn shared() -> Conf {
    Conf { width: 3 }
}
";

/// `common` is used by the application and by a project the workspace excludes, `solo` by the
/// application only.
fn excluded(name: &str) -> PathBuf {
    let app = package(
        "app",
        "[dependencies]\ncommon = { path = \"../common\" }\nsolo = { path = \"../solo\" }",
    );
    let search = package(
        "search",
        "[workspace]\n[dependencies]\ncommon = { path = \"../../common\" }",
    );
    repository(
        name,
        false,
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"app\", \"common\", \"solo\"]\nexclude = [\"tools/search\"]\nresolver = \"3\"\n",
            ),
            ("app/Cargo.toml", &app),
            (
                "app/src/main.rs",
                "fn main() {\n    println!(\"{} {}\", common::shared().width, solo::used());\n}\n",
            ),
            ("common/Cargo.toml", &package("common", "")),
            ("common/src/lib.rs", COMMON),
            ("solo/Cargo.toml", &package("solo", "")),
            (
                "solo/src/lib.rs",
                "pub fn used() -> u32 {\n    inner()\n}\n\npub fn inner() -> u32 {\n    4\n}\n\npub fn unused() {}\n",
            ),
            ("tools/search/Cargo.toml", &search),
            (
                "tools/search/src/main.rs",
                "fn main() {\n    println!(\"{} {}\", common::toggle_pin(\"a\"), common::shared().width());\n}\n",
            ),
        ],
    )
}

#[test]
fn an_excluded_project_may_use_the_public_api_of_a_member() {
    let root = excluded("neighbour-excluded");
    let solo = [
        "pub-without-workspace-user solo::inner",
        "unwired-code solo::unused",
    ];
    let mut expected = set(&solo);
    expected.extend(set(&[
        "accessor-beside-pub-field common::Conf::width",
        "unwired-code common::forgotten",
    ]));
    assert_eq!(found(&checked(&root)), expected);

    // Nothing is compiled again when the neighbour goes, and still its use no longer counts.
    fs::remove_dir_all(root.join("tools")).unwrap();
    let mut alone = set(&solo);
    alone.extend(set(&[
        "accessor-beside-pub-field common::Conf::width",
        "unwired-code common::forgotten",
        "unwired-code common::toggle_pin",
        "unwired-code common::Conf::width",
        "pub-without-workspace-user common::helper",
    ]));
    assert_eq!(found(&checked(&root)), alone);
}

#[test]
fn fix_leaves_what_an_excluded_project_mentions() {
    let root = excluded("neighbour-fix");
    // Two links back to the directory they are in: following them never ends.
    #[cfg(unix)]
    for link in ["a", "b"] {
        std::os::unix::fs::symlink(".", root.join("tools/search").join(link)).unwrap();
    }
    let arguments = ["fix", &root.display().to_string(), "--allow-dirty"].map(str::to_owned);
    let (Request::Fix(fixing), configuration) = parse(arguments).unwrap() else {
        panic!("not a fix request");
    };
    let fixed = fix(&configuration, fixing).unwrap();
    let keys = |found: &[korsai::Diagnostic]| -> BTreeSet<String> {
        found.iter().map(|found| found.key.clone()).collect()
    };
    assert_eq!(
        keys(&fixed.applied),
        set(&["common::forgotten", "solo::inner", "solo::unused"])
    );
    assert_eq!(keys(&fixed.gated), set(&["common::Conf::width"]));
    let common = fs::read_to_string(root.join("common/src/lib.rs")).unwrap();
    assert_eq!(common, COMMON.replace("fn forgotten() {}\n\n", ""));
}

/// One library per way to name it, each with a function that nothing in the workspace calls.
#[test]
fn neighbours_are_found_by_every_kind_of_path_dependency() {
    const LIBS: [&str; 10] = [
        "plain",
        "renamed",
        "dev",
        "build",
        "windows",
        "inherited",
        "patched",
        "ignored",
        "lonely",
        "asset",
    ];
    let mut files: Vec<(String, String)> = LIBS
        .iter()
        .flat_map(|name| {
            [
                (format!("ws/{name}/Cargo.toml"), package(name, "")),
                (
                    format!("ws/{name}/src/lib.rs"),
                    "pub fn only_outside() {}\n".to_owned(),
                ),
            ]
        })
        .collect();
    let mut add = |path: &str, text: String| files.push((path.to_owned(), text));
    add(
        "ws/Cargo.toml",
        // The table of the checked workspace itself is no use of `lonely`.
        "[workspace]\nmembers = [\"*\"]\nexclude = [\"target\"]\nresolver = \"3\"\n[workspace.dependencies]\nlonely = { path = \"lonely\" }\n"
            .to_owned(),
    );
    add("ws/app/Cargo.toml", package("app", ""));
    add("ws/app/src/main.rs", "fn main() {}\n".to_owned());
    add(
        "sibling/Cargo.toml",
        package(
            "sibling",
            "[dependencies]\nplain = { path = \"../ws/plain\" }\nother = { package = \"renamed\", path = \"../ws/renamed\" }\n\
             [dev-dependencies]\ndev = { path = \"../ws/dev\" }\n\
             [build-dependencies]\nbuild = { path = \"../ws/build\" }\n\
             [target.'cfg(windows)'.dependencies.windows]\npath = \"../ws/windows\"\n\
             [package.metadata.bundle]\npath = \"../ws/asset\"",
        ),
    );
    add(
        "other/Cargo.toml",
        "[workspace]\nmembers = [\"tool\"]\n[workspace.dependencies]\ninherited = { path = \"../ws/inherited\" }\n[patch.crates-io]\npatched = { path = \"../ws/patched\" }\n"
            .to_owned(),
    );
    add(
        "other/tool/Cargo.toml",
        package("tool", "[dependencies]\ninherited.workspace = true"),
    );
    add("broken/Cargo.toml", "[package\n".to_owned());
    add(".gitignore", "/scratch\ntarget\n".to_owned());
    add(
        "scratch/Cargo.toml",
        package(
            "scratch",
            "[dependencies]\nignored = { path = \"../ws/ignored\" }",
        ),
    );
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let root = repository("neighbour-kinds", true, &files);

    let report = checked(&root.join("ws"));
    assert_eq!(
        found(&report),
        set(&[
            "unwired-code asset::only_outside",
            "unwired-code ignored::only_outside",
            "unwired-code lonely::only_outside",
        ])
    );
    let neighbours: Vec<_> = report
        .neighbours
        .iter()
        .filter_map(|dir| dir.file_name()?.to_str())
        .collect();
    assert_eq!(neighbours, ["other", "tool", "sibling"]);
}
