//! `--since`: only the findings that a branch or a change adds.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

use serde_json::Value;

/// A git repository and an empty directory for temporary files.
struct Repository {
    root: PathBuf,
    temp: PathBuf,
}

impl Repository {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let repository = Self {
            root: super::scratch(name),
            temp: super::scratch("since-temp"),
        };
        repository.write(files);
        repository.git(&["init", "-qb", "main"]);
        repository.commit();
        repository
    }

    fn write(&self, files: &[(&str, &str)]) {
        super::write_files(&self.root, files);
    }

    fn git(&self, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(arguments)
            .output()
            .unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "x", "--allow-empty"]);
    }

    fn korsai(&self, project: &str, flags: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_korsai"));
        command
            .arg("check")
            .arg(self.root.join(project))
            .args(["--only", "unwired-code", "--color", "never"])
            .args(flags)
            .env("TMPDIR", &self.temp)
            .env("TMP", &self.temp);
        command
    }

    /// The names in the findings since `revision` and how many were hidden. Checks that nothing
    /// stays behind.
    fn since(&self, project: &str, revision: &str) -> (Vec<String>, u64) {
        found(self, self.korsai(project, &["--json", "--since", revision]))
    }

    fn error(&self, revision: &str) -> String {
        let output = self.korsai("", &["--since", revision]).output().unwrap();
        self.assert_temp_is_empty();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn assert_temp_is_empty(&self) {
        let left: Vec<_> = fs::read_dir(&self.temp).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

fn found(repository: &Repository, mut command: Command) -> (Vec<String>, u64) {
    let output = command.output().unwrap();
    repository.assert_temp_is_empty();
    assert!(output.stderr.is_empty(), "{output:?}");
    let report = json(&output);
    let names = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| {
            let message = finding["message"].as_str().unwrap();
            message.split('`').nth(1).unwrap().to_owned()
        })
        .collect();
    (names, report["preexisting"].as_u64().unwrap())
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

/// Every file below `dir` with its time.
fn files(dir: &Path) -> BTreeMap<PathBuf, SystemTime> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            let time = path.metadata().unwrap().modified().unwrap();
            all.insert(path, time);
        }
    }
    all
}

fn names(names: &[&str], hidden: u64) -> (Vec<String>, u64) {
    (names.iter().map(|&name| name.to_owned()).collect(), hidden)
}

fn manifest(rest: &str) -> String {
    format!(
        "[package]\nname = \"m\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n{rest}"
    )
}

const CALLS: &str = "mod other;\n\nfn main() {\n    other::used();\n}\n";
const OTHER: &str = "pub fn used() {}\n\nfn old() {}\n";

#[test]
fn since_reports_what_a_branch_adds() {
    let repository = Repository::new(
        "since",
        &[
            ("Cargo.toml", &manifest("")),
            (".gitignore", "target\n"),
            ("src/main.rs", CALLS),
            ("src/other.rs", OTHER),
            ("src/bin/another.rs", "fn main() {}\n"),
        ],
    );
    assert_eq!(repository.since("", "HEAD"), names(&[], 1));

    // The last call goes away in one file, which leaves the function in the other one unused.
    // Lines above the old finding move it.
    repository.git(&["switch", "-qc", "branch"]);
    repository.write(&[("src/main.rs", "mod other;\n\nfn main() {}\n")]);
    repository.commit();
    let moved = format!("// New lines.\n\n{OTHER}\nfn uncommitted() {{}}\n");
    repository.write(&[
        ("src/other.rs", moved.as_str()),
        ("src/bin/untracked.rs", "fn fresh() {}\n\nfn main() {}\n"),
    ]);
    let status = repository.git(&["status", "--porcelain"]);
    let git_files = files(&repository.root.join(".git"));
    assert_eq!(
        repository.since("", "main"),
        names(
            &[
                "m::bin:m::other::uncommitted",
                "m::bin:m::other::used",
                "m::bin:untracked::fresh"
            ],
            1
        )
    );
    assert_eq!(
        repository.since("", "HEAD"),
        names(
            &["m::bin:m::other::uncommitted", "m::bin:untracked::fresh"],
            2
        )
    );
    // A hook of git points these at its own index.
    let mut hook = repository.korsai("", &["--json", "--since", "main"]);
    hook.env("GIT_DIR", ".git")
        .env("GIT_WORK_TREE", "/none")
        .env("GIT_INDEX_FILE", repository.root.join(".git/none"))
        .env("GIT_PREFIX", "src/");
    assert_eq!(found(&repository, hook).1, 1);
    assert_eq!(files(&repository.root.join(".git")), git_files);
    assert_eq!(repository.git(&["status", "--porcelain"]), status);

    // What happens on main later does not count as a change of the branch.
    repository.git(&["stash", "-qu"]);
    repository.git(&["switch", "-q", "main"]);
    repository.write(&[("src/other.rs", "pub fn used() {}\n")]);
    repository.commit();
    repository.git(&["switch", "-q", "branch"]);
    repository.git(&["stash", "pop", "-q"]);
    assert_eq!(repository.since("", "main").1, 1);

    // The other formats, and a baseline beside it.
    let output = repository
        .korsai("", &["--since", "main"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("3 findings in 2 files (1 not new since main)\n"),
        "{text}"
    );
    let sarif = repository
        .korsai("", &["--since", "main", "--format", "sarif"])
        .output()
        .unwrap();
    let results = &json(&sarif)["runs"][0]["results"];
    assert_eq!(results.as_array().unwrap().len(), 3);
    let baseline = repository.root.join("target/baseline.json");
    let baseline = baseline.to_str().unwrap();
    let written = repository
        .korsai("", &["--write-baseline", baseline])
        .status();
    assert!(written.unwrap().success());
    repository.write(&[("src/bin/another.rs", "fn late() {}\n\nfn main() {}\n")]);
    let both = repository.korsai("", &["--json", "--baseline", baseline, "--since", "main"]);
    assert_eq!(found(&repository, both), names(&["m::late"], 0));
}

const BUILD: &str = r#"use std::process::Command;

fn main() {
    let git = Command::new("git").args(["rev-parse", "HEAD"]).status();
    assert!(git.unwrap().success());
    std::fs::write("src/made.rs", "pub fn made() {}\n").unwrap();
}
"#;

/// The workspace is below the top of the repository and compiles only with files that git
/// ignores.
#[test]
fn since_takes_ignored_files_as_they_are() {
    let library = "mod generated;\nmod made;\n\npub fn api() -> usize {\n    made::made();\n    generated::X + include_str!(\"../dist/page.css\").len()\n}\n\nfn old() {}\n";
    let repository = Repository::new(
        "since-below",
        &[
            (
                ".gitignore",
                "target\nCargo.lock\ngenerated.rs\nmade.rs\ndist\nnode_modules\n",
            ),
            ("app/Cargo.toml", &manifest("")),
            ("app/build.rs", BUILD),
            ("app/src/lib.rs", library),
            ("app/src/generated.rs", "pub const X: usize = 1;\n"),
            ("app/dist/page.css", "a {}\n"),
            ("app/node_modules/large/index.js", ""),
        ],
    );
    let with_fresh = format!("{library}\nfn fresh() {{}}\n");
    repository.write(&[("app/src/lib.rs", with_fresh.as_str())]);
    let dist = repository.root.join("app/dist");
    let before = files(&dist);
    assert_eq!(repository.since("app", "HEAD"), names(&["m::fresh"], 1));
    assert_eq!(files(&dist), before);
    assert_eq!(
        repository.git(&["status", "--porcelain"]),
        " M app/src/lib.rs\n"
    );
}

/// The older state has a link where a directory of ignored files is today.
#[cfg(unix)]
#[test]
fn since_writes_through_no_link() {
    let outside = super::scratch("since-linked");
    let repository = Repository::new(
        "since-link",
        &[
            (".gitignore", "target\nassets\n"),
            ("Cargo.toml", &manifest("")),
            ("src/main.rs", "fn main() {}\n\nfn old() {}\n"),
        ],
    );
    for name in ["assets", "target"] {
        std::os::unix::fs::symlink(&outside, repository.root.join(name)).unwrap();
    }
    repository.git(&["add", "-f", "assets", "target"]);
    repository.commit();
    repository.git(&["rm", "-q", "assets", "target"]);
    repository.write(&[("assets/page.css", "a {}\n")]);
    assert_eq!(repository.since("", "HEAD"), names(&[], 1));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

/// An ignored link to a file, the tags of the repository, and a directory for temporary files that
/// is an ignored one.
#[cfg(unix)]
#[test]
fn since_gives_a_build_what_it_asks_for() {
    let build = "fn main() {
    let tag = std::process::Command::new(\"git\").args([\"describe\", \"--tags\"]).output().unwrap();
    assert!(tag.status.success(), \"{tag:?}\");
}
";
    let mut repository = Repository::new(
        "since-asked",
        &[
            (".gitignore", "target\nsrc/linked.rs\ntmp\n"),
            ("Cargo.toml", &manifest("")),
            ("build.rs", build),
            ("made/code.rs", "pub fn made() {}\n"),
            (
                "src/main.rs",
                "mod linked;\n\nfn main() {\n    linked::made();\n}\n\nfn old() {}\n",
            ),
        ],
    );
    repository.git(&["tag", "v1"]);
    std::os::unix::fs::symlink("../made/code.rs", repository.root.join("src/linked.rs")).unwrap();
    repository.temp = repository.root.join("tmp");
    fs::create_dir(&repository.temp).unwrap();
    assert_eq!(repository.since("", "HEAD"), names(&[], 1));
}

/// The build script tells which ignored files it sees, and so which code there is.
#[test]
fn since_leaves_out_large_ignored_files() {
    let build = "fn main() {
    println!(\"cargo::rustc-check-cfg=cfg(at_limit, above_limit)\");
    for name in [\"at_limit\", \"above_limit\"] {
        if std::path::Path::new(\"data\").join(name).exists() {
            println!(\"cargo::rustc-cfg={name}\");
        }
    }
}
";
    let source = "fn main() {}\n\n#[cfg(at_limit)]\nfn at_limit() {}\n\n#[cfg(above_limit)]\nfn above_limit() {}\n";
    let repository = Repository::new(
        "since-large",
        &[
            (".gitignore", "target\ndata\n"),
            ("Cargo.toml", &manifest("")),
            ("build.rs", build),
            ("src/main.rs", source),
            ("data/at_limit", ""),
            ("data/above_limit", ""),
        ],
    );
    let limit = 64 * 1024 * 1024;
    for (name, size) in [("at_limit", limit), ("above_limit", limit + 1)] {
        let file = fs::File::create(repository.root.join("data").join(name)).unwrap();
        file.set_len(size).unwrap(); // sparse
    }
    assert_eq!(repository.since("", "HEAD"), names(&["m::above_limit"], 1));
}

/// A project above the workspace uses a function of it, until it goes away.
#[test]
fn since_knows_the_projects_next_to_the_workspace() {
    let package = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n")
    };
    let app = package("app") + "library = { path = \"../library\" }\n";
    let tool = package("tool") + "library = { path = \"../ws/library\" }\n\n[workspace]\n";
    let repository = Repository::new(
        "since-neighbour",
        &[
            (".gitignore", "target\nCargo.lock\n"),
            (
                "ws/Cargo.toml",
                "[workspace]\nmembers = [\"app\", \"library\"]\nresolver = \"3\"\n",
            ),
            ("ws/app/Cargo.toml", &app),
            ("ws/app/src/main.rs", "fn main() { library::here(); }\n"),
            ("ws/library/Cargo.toml", &package("library")),
            (
                "ws/library/src/lib.rs",
                "pub fn here() {}\n\npub fn next_door() {}\n\nfn old() {}\n",
            ),
            ("tool/Cargo.toml", &tool),
            ("tool/src/main.rs", "fn main() { library::next_door(); }\n"),
        ],
    );
    fs::remove_dir_all(repository.root.join("tool")).unwrap();
    assert_eq!(
        repository.since("ws", "HEAD"),
        names(&["library::next_door"], 1)
    );
}

/// The dependency counts how often its build script is compiled and run.
#[test]
fn since_compiles_dependencies_once() {
    let count = super::scratch("since-count").join("count");
    let dependency = Repository::new(
        "since-dependency",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"counted\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            (
                "src/lib.rs",
                "include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));\n",
            ),
            (
                "build.rs",
                &format!(
                    "use std::io::Write as _;\n\nfn main() {{\n    println!(\"cargo::rerun-if-changed=build.rs\");\n    std::fs::write(std::path::Path::new(&std::env::var(\"OUT_DIR\").unwrap()).join(\"x.rs\"), \"pub fn x() {{}}\").unwrap();\n    let file = std::fs::OpenOptions::new().append(true).create(true).open({count:?});\n    file.unwrap().write_all(b\"x\").unwrap();\n}}\n"
                ),
            ),
        ],
    );
    let url = format!(
        "[dependencies]\ncounted = {{ git = \"file:///{}\" }}\n",
        dependency
            .root
            .display()
            .to_string()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    let repository = Repository::new(
        "since-dependent",
        &[
            (".gitignore", "target\nCargo.lock\n"),
            ("Cargo.toml", &manifest(&url)),
            (
                "src/main.rs",
                "fn main() { counted::x(); }\n\nfn old() {}\n",
            ),
        ],
    );
    let home = super::scratch("since-cargo-home");
    for _ in 0..2 {
        let mut command = repository.korsai("", &["--json", "--since", "HEAD"]);
        command.env("CARGO_HOME", &home);
        assert_eq!(found(&repository, command), names(&[], 1));
        assert_eq!(fs::read_to_string(&count).unwrap(), "x");
    }
}

#[test]
fn since_uses_the_settings_of_today() {
    let off = "ignore = [\"unwired-code\"]\nprofile = \"slop\"\n";
    let repository = Repository::new(
        "since-settings",
        &[
            (".gitignore", "target\n"),
            ("Cargo.toml", &manifest("")),
            ("korsai.toml", off),
            ("src/main.rs", "fn main() {}\n\nfn old() {}\n"),
        ],
    );
    repository.write(&[
        ("korsai.toml", "models = [\"models.toml\"]\n"),
        ("models.toml", "[crate]\nname = \"libc\"\n"),
    ]);
    assert_eq!(repository.since("", "HEAD"), names(&[], 1));
}

#[test]
fn since_before_the_workspace_was_there() {
    let repository = Repository::new("since-new", &[(".gitignore", "target\n")]);
    repository.write(&[
        ("Cargo.toml", &manifest("")),
        ("src/main.rs", "fn main() {}\n\nfn fresh() {}\n"),
    ]);
    assert_eq!(repository.since("", "HEAD"), names(&["m::fresh"], 0));
}

#[test]
fn since_explains_what_it_cannot_check() {
    let good = "fn main() {}\n\nfn old() {}\n";
    let repository = Repository::new(
        "since-mistakes",
        &[
            (".gitignore", "target\n"),
            ("Cargo.toml", &manifest("")),
            ("src/main.rs", "fn main() { missing() }\n"),
        ],
    );
    for revision in ["gone", "--all", "-h"] {
        let error = repository.error(revision);
        assert!(
            error.starts_with(&format!(
                "korsai: --since: there is no commit `{revision}` here; a shallow clone"
            )) && error.contains("fetch-depth: 0"),
            "{error}"
        );
    }

    repository.write(&[("src/main.rs", good)]);
    let error = repository.error("HEAD");
    assert!(
        error.starts_with(
            "korsai: --since: the workspace cannot be checked as it was then: cargo check failed"
        ) && error.replace('\\', "/").contains("--> src/main.rs:1:13")
            && !error.contains("korsai-since"),
        "{error}"
    );

    // A path dependency next to the repository.
    let outside = super::scratch("since-outside");
    fs::create_dir_all(outside.join("src")).unwrap();
    fs::write(outside.join("src/lib.rs"), "").unwrap();
    fs::write(
        outside.join("Cargo.toml"),
        "[package]\nname = \"outside\"\nversion = \"0.1.0\"\n\n[workspace]\n",
    )
    .unwrap();
    let path = format!(
        "[dependencies]\noutside = {{ path = \"../{}\" }}\n",
        outside.file_name().unwrap().to_str().unwrap()
    );
    repository.write(&[("Cargo.toml", &manifest(&path))]);
    repository.commit();
    let error = repository.error("HEAD");
    assert!(
        error.contains("failed to read `../since-outside")
            && error.contains("outside of the repository leads nowhere"),
        "{error}"
    );

    repository.git(&["switch", "-q", "--orphan", "lonely"]);
    repository.write(&[("Cargo.toml", &manifest("")), ("src/main.rs", good)]);
    repository.commit();
    let error = repository.error("main");
    assert!(error.contains("no commit in common here"), "{error}");

    // Where no repository is above, unlike here.
    fs::remove_dir_all(repository.root.join(".git")).unwrap();
    let output = repository
        .korsai("", &["--since", "HEAD"])
        .env("GIT_CEILING_DIRECTORIES", repository.root.parent().unwrap())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("--since needs a git repository"), "{error}");
}

#[test]
fn since_goes_with_checks_that_report() {
    let error = |arguments: &[&str]| {
        korsai::parse(arguments.iter().map(|&argument| argument.to_owned()))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(error(&["--since="]), "--since needs a value");
    let only = "`--since` only works with `korsai check` that reports findings";
    assert_eq!(error(&["fix", "--since", "main"]), only);
    assert_eq!(
        error(&["--since", "main", "--write-baseline", "b.json"]),
        only
    );
    assert!(
        error(&["--since", "main", "--facts-manifest", "m.json"])
            .contains("cannot be used with `--facts-manifest`")
    );
}
