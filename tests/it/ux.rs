//! Rule profiles, settings, suppressions, baselines and output formats.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use korsai::{Color, Configuration, Format, Report, check, parse, render};
use serde_json::Value;

use super::{scratch, workspace};

const UNWIRED: [&str; 3] = [
    "unwired-code mixed::missing_reason",
    "unwired-code mixed::reported",
    "unwired-code mixed::typo",
];
const CYCLE: &str = "module-cycle mixed::kinds,mixed::socket";

fn cli(root: &Path, flags: &[&str]) -> Result<(Configuration, Report), korsai::Error> {
    // Plain text even when the tests run on a terminal; a test's own `--color` comes later.
    let mut arguments = vec![root.display().to_string(), "--color=never".to_owned()];
    arguments.extend(flags.iter().map(|&flag| flag.to_owned()));
    let (_, configuration) = parse(arguments)?;
    let report = check(&configuration)?;
    Ok((configuration, report))
}

fn found(report: &Report) -> BTreeSet<String> {
    report
        .diagnostics
        .iter()
        .map(|diagnostic| format!("{} {}", diagnostic.lint.name(), diagnostic.key))
        .collect()
}

fn notes(report: &Report) -> Vec<String> {
    report
        .notes
        .iter()
        .map(|note| {
            let at = &note.location;
            format!("{}:{}:{}: {}", at.file, at.line, at.column, note.message)
        })
        .collect()
}

fn keys(root: &Path, flags: &[&str]) -> BTreeSet<String> {
    found(&cli(root, flags).unwrap().1)
}

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|&key| key.to_owned()).collect()
}

fn with_cycle() -> BTreeSet<String> {
    let mut all = set(&UNWIRED);
    all.insert(CYCLE.to_owned());
    all
}

#[test]
fn profiles_select_rules() {
    let root = workspace("ux_mixed", None);
    assert_eq!(keys(&root, &[]), with_cycle());
    assert_eq!(keys(&root, &["--profile", "slop"]), set(&UNWIRED));
    assert_eq!(keys(&root, &["--profile", "architecture"]), set(&[CYCLE]));
    assert_eq!(keys(&root, &["--profile", "all"]), with_cycle());
    assert_eq!(keys(&root, &["--profile=slop,architecture"]), with_cycle());
    assert_eq!(
        keys(&root, &["--profile", "slop", "--profile", "architecture"]),
        with_cycle()
    );
    assert_eq!(keys(&root, &["--only", "module-cycle"]), set(&[CYCLE]));
    assert_eq!(
        keys(&root, &["--profile", "all", "--ignore", "unwired-code"]),
        set(&[CYCLE])
    );
    let library = Configuration {
        root,
        ..Configuration::default()
    };
    assert_eq!(found(&check(&library).unwrap()), with_cycle());
}

#[test]
fn suppressions_need_a_reason_and_unused_ones_are_noted() {
    let root = workspace("ux_mixed", None);
    let (configuration, report) = cli(&root, &[]).unwrap();
    assert_eq!(found(&report), with_cycle());
    assert_eq!(report.suppressed, 4);
    assert_eq!(
        notes(&report),
        [
            "src/main.rs:5:1: unused korsai-ignore[silent-error]: nothing here is reported any more; remove it",
            "src/main.rs:28:1: korsai-ignore[unwired-code] has no reason and is ignored; write `: <reason>` after it",
            "src/main.rs:34:1: korsai-ignore[no-such-rule] names unknown rule `no-such-rule` and is ignored",
        ]
    );
    let text = render(&configuration, &report).unwrap();
    assert!(
        text.ends_with("4 findings in 2 files (4 suppressed)\n"),
        "{text}"
    );

    // Without the file-level allow, the legacy entry points are reported again. Its line stays,
    // with the line ending a Windows checkout gives it.
    let legacy = root.join("src/legacy.rs");
    let source = fs::read_to_string(&legacy).unwrap();
    let allow = "// korsai-ignore-file[unwired-code]: v1 clients link these by name";
    assert!(source.contains(allow));
    fs::write(&legacy, source.replace(allow, "")).unwrap();
    let (_, report) = cli(&root, &[]).unwrap();
    assert_eq!(report.suppressed, 2);
    assert!(found(&report).contains("unwired-code mixed::legacy::old_entry"));
    assert!(found(&report).contains("unwired-code mixed::legacy::older_entry"));
}

#[test]
fn text_output_shows_the_source_and_counts_grammatically() {
    let root = workspace("ux_mixed", None);
    let (configuration, report) = cli(&root, &["--profile", "all"]).unwrap();
    let text = render(&configuration, &report).unwrap();
    assert_eq!(
        text,
        render(
            &configuration,
            &cli(&root, &["--profile", "all"]).unwrap().1
        )
        .unwrap()
    );
    let places: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("  --> "))
        .collect();
    assert_eq!(
        places,
        [
            "src/kinds.rs:10:21",
            "src/main.rs:13:4",
            "src/main.rs:30:4",
            "src/main.rs:36:4",
            "src/main.rs:5:1",
            "src/main.rs:28:1",
            "src/main.rs:34:1",
        ]
    );
    assert!(text.starts_with(
        "warning[module-cycle]: 2 modules in `mixed` use each other in a circle\n  --> src/kinds.rs:10:21\n   |\n10 |         (backlog <= BACKLOG_MOST).then_some(Stream {\n   |                     ^^^^^^^^^^^^\n   = evidence: members: kinds, socket\n"
    ), "{text}");
    assert!(text.contains(
        "error[unwired-code]: `mixed::reported` is unused in production and suppressed with `#[allow(dead_code)]`\n  --> src/main.rs:13:4\n   |\n13 | fn reported() -> u32 {\n   |    ^^^^^^^^\n   = evidence: the `#[allow(dead_code)]` gives no `reason`, so it reads as hiding dead code\n   = fix: delete `mixed::reported`, or call it from production code and drop the allow\n   = legit if: `mixed::reported` is used where korsai cannot see"
    ), "{text}");
    assert!(text.contains(
        "\n\nnote: unused korsai-ignore[silent-error]: nothing here is reported any more; remove it\n  --> src/main.rs:5:1\nnote: korsai-ignore[unwired-code] has no reason"
    ), "{text}");
    assert!(
        text.ends_with("\n\n4 findings in 2 files (4 suppressed)\n"),
        "{text}"
    );

    let (configuration, report) = cli(&root, &["--only", "module-cycle"]).unwrap();
    assert!(
        render(&configuration, &report)
            .unwrap()
            .ends_with("\n\n1 finding in 1 file\n")
    );

    let (configuration, report) = cli(&root, &["--only", "silent-error"]).unwrap();
    let rendered = render(&configuration, &report).unwrap();
    assert!(
        rendered.ends_with("\n\nkorsai: no findings\n"),
        "{rendered}"
    );
}

fn write_toml(root: &Path, text: &str) {
    fs::write(root.join("korsai.toml"), text).unwrap();
}

#[test]
fn a_rule_that_is_off_by_default_runs_when_asked_for() {
    let root = workspace("ux_mixed", None);
    let directory = root.join("src/wide");
    fs::create_dir_all(&directory).unwrap();
    let declared = (0..16)
        .map(|at| format!("mod m{at};\n"))
        .collect::<Vec<_>>()
        .concat();
    fs::write(directory.join("mod.rs"), declared).unwrap();
    for at in 0..16 {
        fs::write(directory.join(format!("m{at}.rs")), "").unwrap();
    }
    let main = root.join("src/main.rs");
    let text = fs::read_to_string(&main).unwrap();
    fs::write(&main, format!("{text}\nmod wide;\n")).unwrap();
    let runs = |settings: &str, flags: &[&str]| {
        write_toml(&root, settings);
        keys(&root, flags).contains("wide-directory src/wide/")
    };
    let enabled = "[rules.wide-directory]\nenabled = true\n";
    let option = "[rules.wide-directory]\nmax_entries = 10\n";

    for flags in [
        &[][..],
        &["--profile", "all"],
        &["--profile", "architecture"],
    ] {
        assert!(!runs("", flags), "{flags:?}");
        assert!(runs(enabled, flags), "{flags:?}");
        assert!(runs(option, flags), "{flags:?}");
    }
    assert!(!runs("profile = \"all\"\n", &[]));
    assert!(runs("", &["--only", "wide-directory"]));
    assert!(runs("only = [\"wide-directory\"]\n", &[]));

    // An option turns on a rule of the chosen profiles and nothing beyond.
    assert!(!runs(option, &["--profile", "slop"]));
    assert!(!runs(&format!("only = [\"tangle\"]\n{option}"), &[]));
    assert!(!runs(&format!("{option}enabled = false\n"), &[]));
    assert!(!runs(option, &["--ignore", "wide-directory"]));
    // Where a rule applies does not say that it should run.
    let scope = "[rules.wide-directory]\nexclude_paths = [\"src/gen\"]\n";
    assert!(!runs(scope, &[]));
}

#[test]
fn korsai_toml_selects_rules_and_excludes_paths() {
    let root = workspace("ux_mixed", None);
    write_toml(&root, "profile = \"architecture\"\n");
    assert_eq!(keys(&root, &[]), set(&[CYCLE]));
    assert_eq!(keys(&root, &["--profile", "slop"]), set(&UNWIRED));

    write_toml(
        &root,
        "profile = [\"slop\", \"architecture\"]\n\n[rules.unwired-code]\nenabled = false\n",
    );
    assert_eq!(keys(&root, &[]), set(&[CYCLE]));
    assert_eq!(keys(&root, &["--only", "unwired-code"]), set(&UNWIRED));

    write_toml(
        &root,
        "only = [\"module-cycle\", \"unwired-code\"]\nignore = [\"unwired-code\"]\n",
    );
    assert_eq!(keys(&root, &[]), set(&[CYCLE]));

    write_toml(&root, "[rules.module-cycle]\nenabled = true\n");
    assert_eq!(keys(&root, &[]), with_cycle());

    write_toml(
        &root,
        "profile = \"all\"\nexclude_paths = [\"src/kinds.rs\"]\n",
    );
    assert_eq!(keys(&root, &[]), set(&UNWIRED));
    write_toml(&root, "profile = \"all\"\nexclude_paths = [\"src/*.rs\"]\n");
    assert_eq!(keys(&root, &[]), BTreeSet::new());
}

#[test]
fn cargo_toml_metadata_holds_the_settings() {
    let root = workspace("ux_mixed", None);
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let with = |table: &str, text: &str| {
        fs::write(
            root.join("Cargo.toml"),
            format!("{manifest}\n[{table}]\n{text}"),
        )
        .unwrap();
    };
    with("workspace.metadata.korsai", "profile = \"architecture\"\n");
    assert_eq!(keys(&root, &[]), set(&[CYCLE]));
    with("package.metadata.korsai", "profile = \"slop\"\n");
    assert_eq!(keys(&root, &[]), set(&UNWIRED));

    with("workspace.metadata.korsai", "profiles = \"slop\"\n");
    let message = cli(&root, &[]).unwrap_err().to_string();
    assert!(
        message.contains("[workspace.metadata.korsai]")
            && message.contains("unknown field `profiles`"),
        "{message}"
    );

    with("workspace.metadata.korsai", "profile = \"slop\"\n");
    write_toml(&root, "profile = \"architecture\"\n");
    let message = cli(&root, &[]).unwrap_err().to_string();
    assert!(
        message.contains("korsai.toml") && message.contains("keep one"),
        "{message}"
    );
}

#[test]
fn korsai_toml_mistakes_are_errors() {
    let root = workspace("ux_mixed", None);
    let error = |text: &str| {
        write_toml(&root, text);
        cli(&root, &[]).unwrap_err().to_string()
    };
    let message = error("profiles = \"slop\"\n");
    assert!(
        message.contains("korsai.toml") && message.contains("unknown field `profiles`"),
        "{message}"
    );
    let message = error("[rules.tangel]\nenabled = false\n");
    assert!(
        message.contains("unknown rule `tangel`") && message.contains("tangle"),
        "{message}"
    );
    let message = error("profile = \"strict\"\n");
    assert!(message.contains("unknown profile `strict`"), "{message}");
    let message = error("[rules.tangle]\nenable = false\n");
    assert!(message.contains("unknown field `enable`"), "{message}");
    let message = error("[rules.single-impl-trait]\ncount_test_impl = false\n");
    assert!(
        message.contains("[rules.single-impl-trait]")
            && message.contains("unknown field `count_test_impl`"),
        "{message}"
    );
    let message = error("profile = \"slop\"\nonly = [\"tangle\"]\n");
    assert!(message.contains("not both"), "{message}");
}

fn scratch_file(name: &str) -> PathBuf {
    scratch("file").join(name)
}

#[test]
fn baseline_round_trip_reports_only_new_findings() {
    let root = workspace("ux_mixed", None);
    let baseline = scratch_file("ux-baseline.json");
    let flag = baseline.display().to_string();
    let (_, report) = cli(&root, &["--write-baseline", &flag]).unwrap();
    assert_eq!(report.diagnostics, []);
    assert_eq!(report.baselined, 4);
    let written = fs::read_to_string(&baseline).unwrap();
    let parsed: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(parsed["version"], 1);
    let rules: Vec<&str> = parsed["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        rules,
        [
            "mixed::kinds,mixed::socket",
            "mixed::missing_reason",
            "mixed::reported",
            "mixed::typo"
        ]
    );
    assert!(!written.contains("main.rs"));

    // Moving code around keeps the baseline valid; a new finding is reported.
    let main = root.join("src/main.rs");
    let source = fs::read_to_string(&main).unwrap();
    fs::write(
        &main,
        format!("\n\n{source}\n#[allow(dead_code)]\nfn fresh() -> u32 {{\n    8\n}}\n"),
    )
    .unwrap();
    let (configuration, report) = cli(&root, &["--baseline", &flag]).unwrap();
    assert_eq!(found(&report), set(&["unwired-code mixed::fresh"]));
    assert_eq!(report.baselined, 4);
    assert!(
        render(&configuration, &report)
            .unwrap()
            .ends_with("\n1 finding in 1 file (4 suppressed, 4 baselined)\n")
    );

    cli(&root, &["--write-baseline", &flag]).unwrap();
    let again = fs::read_to_string(&baseline).unwrap();
    assert_eq!(
        again
            .lines()
            .filter(|line| line.contains("\"key\""))
            .count(),
        5
    );
    cli(&root, &["--write-baseline", &flag]).unwrap();
    assert_eq!(fs::read_to_string(&baseline).unwrap(), again);

    fs::write(&baseline, "{\"version\": 9, \"findings\": []}").unwrap();
    assert!(
        cli(&root, &["--baseline", &flag])
            .unwrap_err()
            .to_string()
            .contains("version 9")
    );
}

#[test]
fn json_follows_the_shared_contract() {
    let root = workspace("ux_mixed", None);
    let (configuration, report) = cli(&root, &["--json", "--profile", "all"]).unwrap();
    assert_eq!(configuration.format, Format::Json);
    let rendered = render(&configuration, &report).unwrap();
    let json: Value = serde_json::from_str(&rendered).unwrap();
    assert_eq!(json["schema_version"], 2);
    assert_eq!(json["tool"]["name"], "korsai");
    assert_eq!(json["tool"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json["count"], 4);
    assert_eq!(json["suppressed"], 4);
    assert_eq!(json["baselined"], 0);
    // Fields come in the documented order.
    let in_order = |indent: &str, fields: &[&str]| {
        let at: Vec<usize> = fields
            .iter()
            .map(|field| rendered.find(&format!("\n{indent}\"{field}\": ")).unwrap())
            .collect();
        assert!(at.is_sorted(), "{fields:?} out of order in {rendered}");
    };
    in_order(
        "  ",
        &[
            "schema_version",
            "tool",
            "count",
            "suppressed",
            "baselined",
            "findings",
            "notes",
        ],
    );
    in_order(
        "      ",
        &[
            "rule",
            "severity",
            "profile",
            "category",
            "fingerprint",
            "message",
            "location",
            "evidence",
            "fix",
            "legit_if",
            "suppress",
            "docs_url",
        ],
    );
    let first = &json["findings"][0];
    assert_eq!(first.as_object().unwrap().len(), 12);
    assert_eq!(first["rule"], "module-cycle");
    assert_eq!(first["profile"], "architecture");
    assert_eq!(first["severity"], "warning");
    assert_eq!(first["category"], "Architecture & state");
    assert_eq!(
        first["location"],
        serde_json::json!({ "file": "src/kinds.rs", "line": 10, "column": 21, "end_line": 10, "end_column": 33 })
    );
    let unwired = &json["findings"][1];
    assert_eq!(unwired["rule"], "unwired-code");
    assert_eq!(unwired["severity"], "error");
    assert_eq!(
        json["notes"][0],
        serde_json::json!({
            "message": "unused korsai-ignore[silent-error]: nothing here is reported any more; remove it",
            "location": { "file": "src/main.rs", "line": 5, "column": 1, "end_line": 5, "end_column": 58 },
        })
    );
    assert_eq!(
        first["suppress"],
        "// korsai-ignore[module-cycle]: <reason>"
    );
    assert_eq!(first["fingerprint"].as_str().unwrap().len(), 16);
}

#[test]
fn sarif_carries_levels_regions_and_categories() {
    let root = workspace("ux_mixed", None);
    let (configuration, report) = cli(&root, &["--format", "sarif", "--profile", "all"]).unwrap();
    let sarif: Value = serde_json::from_str(&render(&configuration, &report).unwrap()).unwrap();
    assert_eq!(sarif["version"], "2.1.0");
    assert!(sarif["$schema"].as_str().unwrap().contains("sarif-2.1.0"));
    let run = &sarif["runs"][0];
    assert_eq!(run["tool"]["driver"]["name"], "korsai");
    let rules = run["tool"]["driver"]["rules"].as_array().unwrap();
    // One rule per page under docs/rules.
    let documented = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/rules"))
        .unwrap()
        .count();
    assert_eq!(rules.len(), documented);
    assert!(rules.iter().all(|rule| rule["helpUri"]
        == format!(
            "https://github.com/PfauLabs/korsai/blob/main/docs/rules/{}.md",
            rule["id"].as_str().unwrap()
        )));
    let results = run["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    for result in results {
        let index = usize::try_from(result["ruleIndex"].as_u64().unwrap()).unwrap();
        assert_eq!(rules[index]["id"], result["ruleId"]);
        let location = &result["locations"][0]["physicalLocation"];
        assert!(location["artifactLocation"]["uri"].is_string());
        assert!(location["region"]["startLine"].is_u64());
        assert!(
            location["region"]["startColumn"]
                .as_u64()
                .is_some_and(|column| column >= 1)
        );
        assert!(result["partialFingerprints"]["korsai/v1"].is_string());
        let region = &location["region"];
        assert_eq!(region["endLine"], region["startLine"]);
        assert!(region["endColumn"].as_u64() > region["startColumn"].as_u64());
        let level = if rules[index]["properties"]["tags"][1] == "slop" {
            "error"
        } else {
            "warning"
        };
        assert_eq!(result["level"], level);
        assert_eq!(rules[index]["defaultConfiguration"]["level"], level);
        let text = result["message"]["text"].as_str().unwrap();
        assert!(
            text.contains("\nevidence: ")
                && text.contains("\nfix: ")
                && text.contains("\nlegit if: ")
        );
    }
    assert_eq!(run["columnKind"], "unicodeCodePoints");
    assert_eq!(rules[0]["properties"]["tags"][0], "Architecture & state");
}

#[test]
fn command_line_mistakes_are_explained() {
    let error = |arguments: &[&str]| {
        parse(arguments.iter().map(|&argument| argument.to_owned()))
            .unwrap_err()
            .to_string()
    };
    assert_eq!(error(&["chekc"]), "unknown command or path `chekc`");
    assert!(error(&["--profile", "strict"]).contains("known profiles: slop, architecture, all"));
    assert!(error(&["--only", "tangel"]).contains("unknown rule `tangel`"));
    assert!(error(&["--format", "xml"]).contains("unknown format `xml`"));
    assert!(error(&["--color", "yes"]).contains("unknown color mode `yes`"));
    let (_, configuration) = parse(["--format".to_owned(), "sarif".to_owned()]).unwrap();
    assert_eq!(configuration.format, Format::Sarif);
    assert_eq!(configuration.color, Color::Auto);
    let (_, configuration) = parse(["--color=always".to_owned()]).unwrap();
    assert_eq!(configuration.color, Color::Always);
    for flag in [
        "--profile",
        "--only",
        "--baseline",
        "--write-baseline",
        "--format",
        "--color",
        "architecture",
    ] {
        assert!(korsai::USAGE.contains(flag), "{flag}");
    }

    let output = Command::new(env!("CARGO_BIN_EXE_korsai"))
        .arg("chekc")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .starts_with("korsai: unknown command or path `chekc`")
    );
}

/// What one variant of the `suppress` fixture is expected to give.
struct Suppression<'a> {
    variant: Option<&'a str>,
    reported: bool,
    notes: &'a [&'a str],
}

const fn case<'a>(variant: &'a str, reported: bool, notes: &'a [&'a str]) -> Suppression<'a> {
    Suppression {
        variant: Some(variant),
        reported,
        notes,
    }
}

#[test]
fn suppression_comments_cover_lines_and_files_and_explain_mistakes() {
    let cases = [
        Suppression {
            variant: None,
            reported: true,
            notes: &[],
        },
        // Past blank lines, comments and attributes to the item.
        case("next_line", false, &[]),
        case("trailing", false, &[]),
        case("file_wide", false, &[]),
        case(
            "no_reason",
            true,
            &[
                "src/main.rs:9:1: korsai-ignore[unwired-code] has no reason and is ignored; write `: <reason>` after it",
            ],
        ),
        case(
            "unknown_rule",
            true,
            &[
                "src/main.rs:9:1: korsai-ignore[unwired-code, no-such-rule] names unknown rule `no-such-rule` and is ignored",
            ],
        ),
        case(
            "no_rule",
            true,
            &[
                "src/main.rs:9:1: korsai-ignore names no rule and is ignored; write `korsai-ignore[<rule>]: <reason>`",
            ],
        ),
        case(
            "unused",
            true,
            &[
                "src/main.rs:5:1: unused korsai-ignore[silent-error]: nothing here is reported any more; remove it",
            ],
        ),
        case(
            "legacy",
            false,
            &[
                "src/main.rs:9:1: `korsai: allow(unwired-code)` is the old form; write `// korsai-ignore[unwired-code]: <reason>`",
            ],
        ),
        case(
            "legacy_file",
            false,
            &[
                "src/main.rs:1:1: `korsai: allow(unwired-code)` is the old form; write `// korsai-ignore-file[unwired-code]: <reason>`",
            ],
        ),
    ];
    let mut failures = Vec::new();
    for case in cases {
        let (_, report) = cli(&workspace("suppress", case.variant), &[]).unwrap();
        let found = (found(&report), report.suppressed, notes(&report));
        let reported: &[&str] = if case.reported {
            &["unwired-code suppress::unused"]
        } else {
            &[]
        };
        let wanted = (
            set(reported),
            usize::from(!case.reported),
            case.notes.iter().map(|&note| note.to_owned()).collect(),
        );
        if found != wanted {
            failures.push(format!(
                "{:?}: expected {wanted:?}, found {found:?}",
                case.variant
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn generated_files_drop_findings_located_in_them_and_impls_on_their_types() {
    let root = workspace("impl_away_pos", None);
    let only = ["--only", "impl-away-from-type"];
    let both = set(&[
        "impl-away-from-type fx::consumer::impl State",
        "impl-away-from-type fx::glue::<State as Step>",
    ]);
    assert_eq!(keys(&root, &only), both);

    write_toml(&root, "generated = [\"src/consumer.rs\"]\n");
    assert_eq!(
        keys(&root, &only),
        set(&["impl-away-from-type fx::glue::<State as Step>"])
    );

    write_toml(&root, "generated = [\"src/state.rs\"]\n");
    assert_eq!(keys(&root, &only), BTreeSet::new());
}

fn fix_cli(root: &Path, flags: &[&str]) -> Result<korsai::Fixed, korsai::Error> {
    let mut arguments = vec!["fix".to_owned(), root.display().to_string()];
    arguments.extend(flags.iter().map(|&flag| flag.to_owned()));
    let (request, configuration) = parse(arguments)?;
    let korsai::Request::Fix(fixing) = request else {
        panic!("not a fix request: {request:?}");
    };
    korsai::fix(&configuration, fixing)
}

fn fix_keys(diagnostics: &[korsai::Diagnostic]) -> BTreeSet<String> {
    diagnostics
        .iter()
        .map(|diagnostic| format!("{} {}", diagnostic.lint.name(), diagnostic.key))
        .collect()
}

#[test]
fn fix_makes_the_mechanical_changes_and_counts_the_rest() {
    let root = workspace("fix_mixed", None);
    let engine = root.join("fixme/src/engine.rs");
    let before = fs::read_to_string(&engine).unwrap();
    let modified = || fs::metadata(&engine).unwrap().modified().unwrap();
    let written_at = modified();

    // Outside a git work tree the fixes could not be undone.
    let refused = fix_cli(&root, &[]).unwrap_err().to_string();
    assert!(refused.contains("--allow-dirty"), "{refused}");

    let fixable = set(&[
        "pub-without-workspace-user fixme::engine::Gauge::new",
        "synonym-function fixme::engine::Meter::count,total",
        "pub-without-workspace-user fixme::engine::scale",
        "unwired-code fixme::engine::unused",
    ]);
    let breaks = set(&["accessor-beside-pub-field fixme::engine::Gauge::level"]);
    let dry = fix_cli(&root, &["--allow-dirty", "--dry-run"]).unwrap();
    assert_eq!(fix_keys(&dry.applied), fixable);
    assert_eq!(fs::read_to_string(&engine).unwrap(), before);
    // Not written and put back either: a run that is killed halfway must leave no trace.
    assert_eq!(modified(), written_at);

    let fixed = fix_cli(&root, &["--allow-dirty"]).unwrap();
    // The facts of the tried edits do not stand in for the files afterwards.
    let again = korsai::run(&Configuration {
        root: root.clone(),
        ..Configuration::default()
    })
    .unwrap();
    assert_eq!(fix_keys(&again), fix_keys(&fixed.left.diagnostics));
    assert_eq!(fix_keys(&fixed.applied), fixable);
    assert_eq!(fix_keys(&fixed.undone), breaks);
    assert_eq!(fix_keys(&fixed.unmatched), BTreeSet::new());
    assert_eq!(
        fix_keys(&fixed.gated),
        set(&["unwired-code fixme::engine::shadowed"])
    );
    assert_eq!(
        fix_keys(&fixed.left.diagnostics),
        set(&[
            "accessor-beside-pub-field fixme::engine::Gauge::level",
            "silent-error fixme::engine::clean",
            "unwired-code fixme::engine::shadowed",
            "unwired-code fixme::engine::tested",
        ])
    );
    let after = fs::read_to_string(&engine).unwrap();
    assert!(after.contains("pub(crate) fn scale("), "{after}");
    assert!(after.contains("    pub level: u32,"), "{after}");
    assert!(after.contains("pub(crate) fn new()"), "{after}");
    assert!(!after.contains("fn total"), "{after}");
    let app = fs::read_to_string(root.join("app/src/main.rs")).unwrap();
    assert!(app.contains("meter.count(), meter.count()"), "{app}");
    assert!(
        !after.contains("fn unused") && !after.contains("#[inline]"),
        "{after}"
    );
    assert!(
        ["fn tested", "fn elsewhere", "fn shadowed"]
            .iter()
            .all(|kept| after.contains(kept)),
        "{after}"
    );

    let text = korsai::render_fixed(&fixed);
    assert!(
        text.contains("korsai: fixed 4 findings")
            && text
                .contains("korsai: left 1 fixable finding as they were: the fix broke the build")
            && text.contains("korsai: 4 findings left that korsai could not fix by itself"),
        "{text}"
    );
}

#[test]
fn fix_drops_a_shim_and_imports_the_item_from_its_crate() {
    let root = workspace("shim_reexport_pos", None);
    let fixed = fix_cli(&root, &["--allow-dirty", "--only", "shim-reexport"]).unwrap();
    assert_eq!(
        fix_keys(&fixed.applied),
        set(&["shim-reexport facade::Compression"])
    );
    assert_eq!(fix_keys(&fixed.left.diagnostics), BTreeSet::new());
    let facade = fs::read_to_string(root.join("facade/src/lib.rs")).unwrap();
    assert!(!facade.contains("pub use"), "{facade}");
    let app = fs::read_to_string(root.join("app/src/main.rs")).unwrap();
    assert!(
        app.contains("use core_lib::model::Compression;") && !app.contains("use facade::"),
        "{app}"
    );
}

fn write_package(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = workspace("suppress", None);
    fs::remove_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
        ),
    )
    .unwrap();
    for (path, text) in files {
        fs::write(root.join(path), text).unwrap();
    }
    root
}

const INDEXED: &str = r#"use std::collections::HashMap;
use std::ops::{Index, IndexMut};

#[derive(Clone, Copy)]
pub struct Id(usize);

pub struct Defs(Vec<u32>);

/*defs*/
#[allow(clippy::all)]
impl Index<Id> for Defs {
    type Output = u32;

    fn index(&self, id: Id) -> &u32 {
        &self.0[id.0]
    }
}

/*defs_mut*/
impl IndexMut<Id> for Defs {
    fn index_mut(&mut self, id: Id) -> &mut u32 {
        &mut self.0[id.0]
    }
}

impl Index<(usize, usize)> for Defs {
    type Output = [u32];

    fn index(&self, (from, to): (usize, usize)) -> &[u32] {
        &self.0[from..to]
    }
}

pub struct Named(HashMap<u32, String>);

/*named*/
impl Index<u32> for Named {
    type Output = str;

    fn index(&self, id: u32) -> &str {
        self.0.get(&id).expect("registered")
    }
}

impl Defs {
    pub fn raw(&self, at: usize) -> u32 {
        self.0[at]
    }
}

pub fn bump(defs: &mut Defs, id: Id) -> u32 {
    defs[id] += 1;
    defs[id]
}
"#;

#[test]
fn a_suppression_on_an_index_impl_covers_index_and_index_mut_of_that_index() {
    let ignore = "// korsai-ignore[panic-reachable-from-pub]: ids come from `push`";
    let run = |changes: &[(&str, &str)]| {
        let text = changes.iter().fold(INDEXED.to_owned(), |text, (from, to)| {
            text.replace(from, to)
        });
        let root = write_package("indexed", &[("src/lib.rs", &text)]);
        cli(&root, &["--profile=architecture"]).unwrap().1
    };
    let index = "panic-reachable-from-pub indexed::<Defs as Index<Id>>::index";
    let index_mut = "panic-reachable-from-pub indexed::<Defs as IndexMut<Id>>::index_mut";
    let named = "unwrap-on-lookup indexed::<Named as Index<u32>>::index";
    let others = [
        "panic-reachable-from-pub indexed::<Defs as Index<(usize, usize)>>::index",
        "panic-reachable-from-pub indexed::Defs::raw",
    ];
    let with = |more: &[&str]| set(&[&others, more].concat());

    // The uses (`bump`) are never findings: the panic is in the impl.
    let plain = run(&[]);
    assert_eq!(found(&plain), with(&[index, index_mut, named]));
    let legit_if = |key: &str| {
        let found = plain.diagnostics.iter().find(|found| found.key == key);
        found.unwrap().legit_if.clone()
    };
    for key in [
        "indexed::<Defs as Index<Id>>::index",
        "indexed::<Defs as IndexMut<Id>>::index_mut",
    ] {
        let text = legit_if(key);
        assert!(text.ends_with("`impl Index` at src/lib.rs:11:1"), "{text}");
    }
    assert!(legit_if("indexed::Defs::raw").ends_with("<reason>`"));

    let on_index = run(&[("/*defs*/", ignore)]);
    assert_eq!(found(&on_index), with(&[named]));
    assert_eq!((on_index.suppressed, notes(&on_index)), (2, Vec::new()));

    // The block of `index_mut` alone does not silence `index`.
    let on_index_mut = run(&[("/*defs_mut*/", ignore)]);
    assert_eq!(found(&on_index_mut), with(&[index, named]));
    // Both comments silence something, so neither is unused.
    let on_both = run(&[("/*defs*/", ignore), ("/*defs_mut*/", ignore)]);
    assert_eq!(found(&on_both), with(&[named]));
    assert_eq!(notes(&on_both), Vec::<String>::new());

    let lookup = "// korsai-ignore[unwrap-on-lookup]: every id is registered";
    let on_named = run(&[("/*named*/", lookup)]);
    assert_eq!(found(&on_named), with(&[index, index_mut]));
    // The comment has to name the rule of the finding.
    let wrong_rule = run(&[("/*named*/", ignore)]);
    assert_eq!(found(&wrong_rule), with(&[index, index_mut, named]));
    assert_eq!(notes(&wrong_rule).len(), 1);
}

const INPUT: &str = "pub struct Input {
    bytes: Vec<u8>,
    /*offset*/
    offset: usize,
    /*mark*/
    pub(crate) mark: Vec<usize>,
}

impl Input {
    pub fn new(bytes: Vec<u8>) -> Input {
        Input { bytes, offset: 0, mark: Vec::new() }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn rewind(&mut self, at: usize) {
        self.offset = at;
    }

    pub fn step(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.offset).copied();
        self.offset += 1;
        self.mark.clear();
        byte
    }
}
";

const READERS: &str = "use crate::input::Input;

pub fn peek(input: &mut Input) -> Option<u8> {
    let at = input.offset();
    let byte = input.step();
    input.rewind(at);
    byte
}

pub fn restart(input: &mut Input) {
    input.mark.push(1);
    input.rewind(0);
}
";

#[test]
fn a_suppression_on_a_field_covers_every_use_and_a_setter_is_named_as_one() {
    let run = |from: &str, to: &str| {
        let root = write_package(
            "fx",
            &[
                ("src/lib.rs", "pub mod input;\npub mod readers;\n"),
                ("src/input.rs", &INPUT.replace(from, to)),
                ("src/readers.rs", READERS),
            ],
        );
        cli(&root, &["--only=field-leak"]).unwrap().1
    };
    let offset = "field-leak fx::input::Input::offset";
    let mark = "field-leak fx::input::Input::mark";

    let plain = run("", "");
    assert_eq!(found(&plain), set(&[offset, mark]));
    let of = |key: &str| {
        let found = plain.diagnostics.iter().find(|found| found.key == key);
        found.unwrap().clone()
    };
    let set_only = of("fx::input::Input::offset");
    assert_eq!(
        set_only.message,
        "`Input::offset` is set from outside `Input` through `Input::rewind`: 2 places in 1 module"
    );
    assert_eq!(
        set_only.evidence[..2],
        [
            "set here by `fx::readers::peek`, through `Input::rewind`",
            "src/readers.rs:12:11: set by `fx::readers::restart`, through `Input::rewind`",
        ]
    );
    assert!(
        set_only.fix.contains("setter `Input::rewind`"),
        "{}",
        set_only.fix
    );
    assert!(
        set_only
            .legit_if
            .ends_with("to the field at src/input.rs:4:5"),
        "{}",
        set_only.legit_if
    );
    let direct = of("fx::input::Input::mark");
    assert!(
        direct.message.contains("is known outside `Input`"),
        "{}",
        direct.message
    );
    assert!(
        direct.evidence[0].starts_with("used here by"),
        "{:?}",
        direct.evidence
    );

    let ignore = "// korsai-ignore[field-leak]: a cursor, any offset is fine";
    let silenced = run("/*offset*/", ignore);
    assert_eq!(found(&silenced), set(&[mark]));
    assert_eq!((silenced.suppressed, notes(&silenced)), (1, Vec::new()));
    let trailing = run("offset: usize,", &format!("offset: usize, {ignore}"));
    assert_eq!(found(&trailing), set(&[mark]));
}

#[test]
fn module_cycle_is_silenced_at_the_declaration_of_a_member() {
    let run = |lib: &str| {
        let root = write_package(
            "fx",
            &[
                ("src/lib.rs", lib),
                (
                    "src/exprs.rs",
                    "pub fn expr(depth: u32) -> u32 {\n    if depth == 0 { 0 } else { crate::types::ty(depth - 1) }\n}\n",
                ),
                (
                    "src/types.rs",
                    "pub fn ty(depth: u32) -> u32 {\n    crate::exprs::expr(depth)\n}\n",
                ),
            ],
        );
        cli(&root, &["--only=module-cycle"]).unwrap().1
    };
    let ignore = "// korsai-ignore[module-cycle]: the grammar is recursive";

    let open = run("pub mod exprs;\npub mod types;\n");
    assert_eq!(open.diagnostics.len(), 1);
    assert!(
        open.diagnostics[0]
            .legit_if
            .ends_with("to the `mod` item of one of them, such as src/lib.rs:1:1"),
        "{}",
        open.diagnostics[0].legit_if
    );
    for lib in [
        format!("{ignore}\npub mod exprs;\npub mod types;\n"),
        format!("pub mod exprs;\npub mod types; {ignore}\n"),
        format!("pub mod exprs;\n{ignore}\n#[allow(dead_code)]\npub mod types;\n"),
    ] {
        let silenced = run(&lib);
        assert_eq!(found(&silenced), BTreeSet::new(), "{lib}");
        assert_eq!((silenced.suppressed, notes(&silenced)), (1, Vec::new()));
    }
    let both = write_package(
        "fx",
        &[
            ("src/lib.rs", "pub mod exprs;\npub mod types;\n"),
            (
                "src/main.rs",
                &format!("{ignore}\nmod exprs;\nmod types;\nfn main() {{ exprs::expr(1); }}\n"),
            ),
            (
                "src/exprs.rs",
                "pub fn expr(depth: u32) -> u32 {\n    if depth == 0 { 0 } else { crate::types::ty(depth - 1) }\n}\n",
            ),
            (
                "src/types.rs",
                "pub fn ty(depth: u32) -> u32 {\n    crate::exprs::expr(depth)\n}\n",
            ),
        ],
    );
    let both = cli(&both, &["--only=module-cycle"]).unwrap().1;
    assert_eq!(found(&both), BTreeSet::new());
    assert_eq!(both.suppressed, 1);
    let elsewhere = run(&format!(
        "pub mod exprs;\npub mod types;\n{ignore}\npub mod other {{}}\n"
    ));
    assert_eq!(elsewhere.diagnostics.len(), 1);
}

const DEALT_WITH: &str = r#"struct Checker {
    messages: Vec<String>,
}

impl Checker {
    fn report(&mut self, text: &str) {
        self.messages.push(text.to_owned());
    }

    fn after_is_err(&mut self, input: &str) -> Result<(), ()> {
        let result = input.parse::<u32>().map(drop);
        if result.is_err() {
            self.report("not a number");
        }
        result.map_err(drop)
    }

    fn before_err(&mut self, input: &str) -> Result<u32, ()> {
        let Ok(value) = input.parse::<u32>() else {
            self.report("not a number");
            return Err(());
        };
        Ok(value)
    }

    fn one_path_is_silent(&mut self, input: &str) -> Result<(), ()> {
        if input.is_empty() {
            return Err(());
        }
        if input.starts_with('-') {
            self.report("negative");
            return Err(());
        }
        Ok(())
    }

    fn never_reports(&self, input: &str) -> Result<(), ()> {
        input.parse::<u32>().map(drop).map_err(drop)
    }
}

fn reported_is_err(checker: &mut Checker) {
    let _ = checker.after_is_err("x");
}

fn reported_before(checker: &mut Checker) -> u32 {
    checker.before_err("x").unwrap_or(0)
}

fn silent_path(checker: &mut Checker) {
    let _ = checker.one_path_is_silent("x");
}

fn silent_callee(checker: &Checker) {
    let _ = checker.never_reports("x");
}

fn falls_through(line: &str, rest: &mut String) -> Option<u32> {
    if let Ok(value) = line.parse::<u32>() {
        return Some(value);
    }
    rest.push_str(line);
    None
}

fn falls_to_a_default(line: &str) -> u32 {
    if let Ok(value) = line.parse::<u32>() {
        return value;
    }
    0
}

fn goes_on_either_way(line: &str, sum: &mut u32) {
    if let Ok(value) = line.parse::<u32>() {
        *sum += value;
    }
    println!("{sum}");
}

fn takes_a_stored_result(results: &mut Vec<Result<u32, std::num::ParseIntError>>) {
    let _ = results.remove(0);
}

fn commented() {
    // discard the outcome, the caller polls the file anyway
    let _ = std::fs::remove_file("x");
}

fn main() {
    let mut checker = Checker { messages: Vec::new() };
    reported_is_err(&mut checker);
    reported_before(&mut checker);
    silent_path(&mut checker);
    silent_callee(&checker);
    let mut rest = String::new();
    falls_through("1", &mut rest);
    falls_to_a_default("1");
    goes_on_either_way("1", &mut 0);
    takes_a_stored_result(&mut vec!["1".parse()]);
    commented();
}
"#;

#[test]
fn silent_error_knows_failures_that_are_dealt_with() {
    let root = write_package("fx", &[("src/main.rs", DEALT_WITH)]);
    assert_eq!(
        found(&cli(&root, &["--only=silent-error"]).unwrap().1),
        set(&[
            "silent-error fx::falls_to_a_default",
            "silent-error fx::goes_on_either_way",
            "silent-error fx::silent_callee",
            "silent-error fx::silent_path",
        ])
    );
}

const SHOWN_ELSEWHERE: &str = r#"use std::fs;
use std::path::Path;
use std::process::Child;

struct ErrorGuaranteed;

fn emit() -> ErrorGuaranteed {
    ErrorGuaranteed
}

fn checked(input: &str) -> Result<u32, ErrorGuaranteed> {
    input.parse().map_err(|_| emit())
}

enum Token {
    Number(u32),
    Err(String),
}

fn makes_dir_for_a_file(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, "x")
}

fn makes_dir_for_a_file_nobody_checks(path: &Path) {
    let _ = fs::create_dir_all(path);
    let _ = fs::write(path.join("x"), "x");
}

fn makes_dir_after_the_file(path: &Path) -> std::io::Result<()> {
    fs::write(path, "x")?;
    let _ = fs::create_dir_all(path);
    Ok(())
}

fn makes_dir_only(path: &Path) {
    let _ = fs::create_dir_all(path);
}

fn cancels(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn waits_only(mut child: Child) {
    let _ = child.wait();
}

fn already_reported() {
    let _ = checked("x");
}

fn keeps_the_failure(input: &str) -> Token {
    input
        .parse()
        .map(Token::Number)
        .unwrap_or_else(|_: std::num::ParseIntError| Token::Err(input.to_owned()))
}

fn invents_a_number(input: &str) -> Token {
    input
        .parse()
        .map(Token::Number)
        .unwrap_or_else(|_: std::num::ParseIntError| Token::Number(0))
}

fn main() {
    let path = Path::new("x");
    println!("{:?}", makes_dir_for_a_file(path).is_ok());
    println!("{:?}", makes_dir_after_the_file(path).is_ok());
    makes_dir_for_a_file_nobody_checks(path);
    makes_dir_only(path);
    already_reported();
    for token in [keeps_the_failure("1"), invents_a_number("1")] {
        match token {
            Token::Number(number) => println!("{number}"),
            Token::Err(text) => println!("{text}"),
        }
    }
    for run in [cancels, waits_only] {
        run(std::process::Command::new("true").spawn().expect("starts"));
    }
}
"#;

#[test]
fn silent_error_knows_failures_that_show_elsewhere() {
    let root = write_package("fx", &[("src/main.rs", SHOWN_ELSEWHERE)]);
    assert_eq!(
        found(&cli(&root, &["--only=silent-error"]).unwrap().1),
        set(&[
            "silent-error fx::invents_a_number",
            "silent-error fx::makes_dir_after_the_file",
            "silent-error fx::makes_dir_for_a_file_nobody_checks",
            "silent-error fx::makes_dir_only",
            "silent-error fx::waits_only",
        ])
    );
}

const LOCAL_IMPLS: &str = r#"trait Visit {
    fn visit(&mut self, value: u32);
}

fn drive(visitor: &mut impl Visit) {
    visitor.visit(1);
}

fn sum() -> u32 {
    struct Sum(u32);
    impl Visit for Sum {
        fn visit(&mut self, value: u32) {
            self.0 += value;
        }
    }
    let mut sum = Sum(0);
    drive(&mut sum);
    sum.0
}

fn list() -> Vec<u32> {
    struct List(Vec<u32>);
    impl Visit for List {
        fn visit(&mut self, value: u32) {
            self.0.push(value);
        }
    }
    let mut list = List(Vec::new());
    drive(&mut list);
    list.0
}

trait Once {
    fn once(&self) -> u32;
}

fn only_local() -> u32 {
    struct Only(u32);
    impl Once for Only {
        fn once(&self) -> u32 {
            self.0
        }
    }
    Only(1).once()
}

trait Parse {
    fn parse(&self, line: &str) -> Option<u32>;
}

struct Offset(u32);
struct Hex;

impl Parse for Offset {
    fn parse(&self, line: &str) -> Option<u32> {
        line.parse::<u32>().ok().map(|value| value + self.0)
    }
}

impl Parse for Hex {
    fn parse(&self, line: &str) -> Option<u32> {
        u32::from_str_radix(line, 16).ok()
    }
}

fn read(parser: &impl Parse, line: &str) -> Option<u32> {
    parser.parse(line)
}

trait Lights {
    fn level(&self) -> Vec<u32>;
}

struct Grid(Vec<u32>);
struct Dark;

impl Lights for Grid {
    fn level(&self) -> Vec<u32> {
        self.0.clone()
    }
}

impl Lights for Dark {
    fn level(&self) -> Vec<u32> {
        Vec::new()
    }
}

fn shade(lights: &impl Lights) -> usize {
    lights.level().len()
}

fn main() {
    println!("{} {:?} {}", sum(), list(), only_local());
    println!("{:?} {:?}", read(&Offset(1), "1"), read(&Hex, "ff"));
    println!("{} {}", shade(&Grid(vec![1])), shade(&Dark));
}
"#;

#[test]
fn single_impl_trait_sees_local_impls_and_stateless_workers() {
    let root = write_package("fx", &[("src/main.rs", LOCAL_IMPLS)]);
    let report = cli(&root, &["--only=single-impl-trait"]).unwrap().1;
    assert_eq!(
        found(&report),
        set(&["single-impl-trait fx::Lights", "single-impl-trait fx::Once"])
    );
    let once = report
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.key == "fx::Once")
        .unwrap();
    assert!(
        once.message.contains("only 1 implementation"),
        "{}",
        once.message
    );
}

#[test]
fn field_leak_needs_a_field_that_stays_inside() {
    let run = |visibility: &str| {
        let root = write_package(
            "fx",
            &[
                (
                    "src/account.rs",
                    &format!(
                        "pub struct Account {{\n    pub balance: i64,\n    {visibility}limit: i64,\n}}\n\nimpl Account {{\n    pub fn new() -> Self {{\n        Self {{ balance: 0, limit: 5 }}\n    }}\n\n    pub fn left(&self) -> i64 {{\n        self.balance + self.limit\n    }}\n}}\n"
                    ),
                ),
                (
                    "src/main.rs",
                    "mod account;\n\nfn main() {\n    let mut account = account::Account::new();\n    account.balance -= 1;\n    println!(\"{}\", account.left());\n}\n",
                ),
            ],
        );
        found(&cli(&root, &["--only=field-leak"]).unwrap().1)
    };
    for closed in ["", "pub(self) ", "pub(in self) "] {
        assert_eq!(
            run(closed),
            set(&["field-leak fx::account::Account::balance"]),
            "{closed}"
        );
    }
    for open in ["pub ", "pub(crate) ", "pub(super) "] {
        assert_eq!(run(open), BTreeSet::new(), "{open}");
    }
}

#[test]
fn field_leak_counts_only_the_uses_in_handwritten_files() {
    let run = |readers: &str, header: &str, config: &str| {
        let root = write_package(
            "fx",
            &[
                (
                    "src/lib.rs",
                    "pub mod codec;\npub mod input;\npub mod readers;\n",
                ),
                ("src/input.rs", INPUT),
                (
                    "src/codec.rs",
                    &format!(
                        "{header}\nuse crate::input::Input;\n\npub fn retry(input: &mut Input) {{\n    input.rewind(1);\n}}\n"
                    ),
                ),
                ("src/readers.rs", readers),
            ],
        );
        write_toml(&root, config);
        cli(&root, &["--only=field-leak"]).unwrap().1.diagnostics
    };
    let header = "// This file is automatically generated from PDS descriptor";
    let by_config = "generated = [\"src/codec.rs\"]\n";
    let handwritten = "use crate::input::Input;\n\npub fn restart(input: &mut Input) {\n    input.rewind(0);\n}\n";

    let all = run(handwritten, "", "");
    assert!(all[0].message.ends_with("2 places in 2 modules"), "{all:?}");
    for (header, config) in [(header, ""), ("", by_config)] {
        let found = run(handwritten, header, config);
        assert_eq!(found.len(), 1);
        assert!(
            found[0].message.ends_with("1 place in 1 module"),
            "{found:?}"
        );
        assert_eq!(found[0].location.as_ref().unwrap().file, "src/readers.rs");
        assert_eq!(run("", header, config), []);
    }
}

const MARKERS: &str = r#"mod outside {
    pub use std::str::FromStr;
}

use outside::FromStr;

#[derive(Debug)]
struct Real(u32);

impl FromStr for Real {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

#[derive(Debug)]
enum Never {}

impl FromStr for Never {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Err(text.to_owned())
    }
}

#[derive(Debug)]
struct One;

#[derive(Debug)]
struct Two;

#[derive(Debug)]
struct Three;

fn dispatch<R: FromStr>(text: &str) -> bool {
    text.parse::<R>().is_ok()
}

fn show<T: std::fmt::Debug>(value: T) -> String {
    format!("{value:?}")
}

fn main() {
    println!("{} {}", dispatch::<Real>("1"), dispatch::<Never>("1"));
    println!("{}{}{}{}", show(Real(1)), show(One), show(Two), show(Three));
}

#[cfg(test)]
mod tests {
    #[derive(Debug)]
    struct Fake;

    #[test]
    fn shows_a_fake() {
        assert_eq!(super::show(Fake), "Fake");
    }
}
"#;

#[test]
fn single_instantiation_generic_counts_markers_that_pick_types() {
    let root = write_package("fx", &[("src/main.rs", MARKERS)]);
    let report = cli(&root, &["--only=single-instantiation-generic"])
        .unwrap()
        .1;
    assert_eq!(
        found(&report),
        set(&["single-instantiation-generic fx::show<T>"])
    );
    // The test build compiles `main` too, but only `Fake` is a type of the tests.
    let tests: Vec<&String> = report.diagnostics[0]
        .evidence
        .iter()
        .filter(|line| line.starts_with("tests also use"))
        .collect();
    assert_eq!(tests.len(), 1, "{tests:?}");
    assert!(
        tests[0].contains("`tests::Fake`") && !tests[0].contains("Three"),
        "{tests:?}"
    );
}

#[test]
fn panic_reachable_from_pub_reads_the_never_type() {
    let root = write_package(
        "fx",
        &[(
            "src/lib.rs",
            r#"pub struct Path;

impl Path {
    pub fn exists(&self) -> ! {
        unimplemented!()
    }

    pub fn display(&self, why: &str) -> ! {
        let why = why.trim();
        panic!("not for display: {why}")
    }

    pub fn canonicalize(&self) -> ! {
        panic!("use {}", "absolutize");
    }
}

pub struct Manifest(Path);

impl Manifest {
    pub fn canonicalize(&self) -> ! {
        self.0.canonicalize()
    }
}

pub fn fail(why: &str) -> ! {
    panic!("{why}")
}

pub fn calls_fail(ready: bool) {
    if !ready {
        fail("not ready");
    }
}

pub fn stop(code: u32) -> ! {
    panic!("{code}")
}

pub fn halt(code: u32) -> ! {
    stop(code)
}

pub fn calls_halt(code: u32) -> u32 {
    if code > 1 { halt(code) } else { code }
}

pub fn serve(queue: &[u32]) -> ! {
    let mut at = 0;
    loop {
        if queue[at] == 0 {
            panic!("empty job");
        }
        at += 1;
    }
}

pub fn first(queue: &[u32]) -> ! {
    let job = queue[0];
    panic!("{job}")
}

pub fn returns() -> u32 {
    todo!()
}

pub fn holds_a_fn(ready: bool) {
    fn stop() -> ! {
        unimplemented!()
    }
    if !ready {
        stop();
    }
}
"#,
        )],
    );
    let report = cli(&root, &["--only=panic-reachable-from-pub"]).unwrap().1;
    assert_eq!(
        found(&report),
        set(&[
            "panic-reachable-from-pub fx::fail",
            "panic-reachable-from-pub fx::first",
            "panic-reachable-from-pub fx::holds_a_fn",
            "panic-reachable-from-pub fx::returns",
            "panic-reachable-from-pub fx::serve",
            "panic-reachable-from-pub fx::stop",
        ])
    );
    let message = |key: &str| {
        let found = report.diagnostics.iter().find(|found| found.key == key);
        found.unwrap().message.clone()
    };
    assert!(
        message("fx::serve").contains("indexing") && message("fx::serve").contains("panic!"),
        "{}",
        message("fx::serve")
    );
    assert!(
        !message("fx::first").contains("panic!"),
        "{}",
        message("fx::first")
    );
}

#[test]
fn bool_literal_argument_reads_the_names_of_locals() {
    let root = write_package(
        "fx",
        &[(
            "src/main.rs",
            r#"fn width(value: u32, signed: bool) -> u32 {
    value + u32::from(signed)
}

fn skip(value: u32, _signed: bool) -> u32 {
    value
}

fn draw(size: u32, fast: bool) -> u32 {
    size + u32::from(fast)
}

fn main() {
    let signed = false;
    let _signed = false;
    println!("{} {}", width(1, signed), skip(1, _signed));
    let flag = true;
    let fast = true;
    println!("{} {}", draw(1, flag), draw(2, fast));
}
"#,
        )],
    );
    let report = cli(&root, &["--only=bool-literal-argument"]).unwrap().1;
    assert_eq!(
        found(&report),
        set(&["bool-literal-argument fx::draw(fast)"])
    );
    let evidence = report.diagnostics[0].evidence.join("\n");
    assert!(
        evidence.contains("passes `flag`") && !evidence.contains("passes `fast`"),
        "{evidence}"
    );
}

#[test]
fn forwarding_wrapper_sees_constructors_that_change_the_input() {
    let wrapper = |name: &str, field: &str, build: &str| {
        format!(
            "pub struct {name}({field});\n\nimpl {name} {{\n    {build}\n\n    pub fn len(&self) -> usize {{\n        self.0.len()\n    }}\n}}\n\n"
        )
    };
    let names = [
        wrapper(
            "Sorted",
            "Vec<u32>",
            "pub fn new(mut ids: Vec<u32>) -> Self {\n        ids.sort_unstable();\n        Self(ids)\n    }",
        ),
        wrapper(
            "Lower",
            "String",
            "pub fn new(name: &str) -> Self {\n        Self(name.trim().to_lowercase())\n    }",
        ),
        wrapper(
            "Kept",
            "Vec<u32>",
            "pub fn new(ids: &[u32]) -> Self {\n        Self(ids.to_vec())\n    }",
        ),
        wrapper(
            "Sized",
            "Vec<u32>",
            "pub fn new(size: usize) -> Self {\n        Self(Vec::with_capacity(size))\n    }",
        ),
        wrapper(
            "Logged",
            "String",
            "pub fn new(name: String) -> Self {\n        println!(\"{}\", name.trim());\n        Self(name)\n    }",
        ),
        wrapper(
            "Folded",
            "String",
            "fn raw(&self) -> &str {\n        &self.0\n    }",
        ),
    ]
    .concat()
        + "impl From<String> for Folded {\n    fn from(mut name: String) -> Self {\n        name.make_ascii_lowercase();\n        Self(name)\n    }\n}\n";
    let root = write_package(
        "fx",
        &[
            ("src/names.rs", &names),
            (
                "src/main.rs",
                "mod names;\n\nuse names::{Folded, Kept, Logged, Lower, Sized, Sorted};\n\nfn main() {\n    let folded = Folded::from(String::from(\"A\"));\n    println!(\"{} {} {} {} {} {}\", Logged::new(String::new()).len(), Sorted::new(vec![1]).len(), Lower::new(\"A\").len(), Kept::new(&[1]).len(), Sized::new(1).len(), folded.len());\n}\n",
            ),
        ],
    );
    assert_eq!(
        found(&cli(&root, &["--only=forwarding-wrapper"]).unwrap().1),
        set(&[
            "forwarding-wrapper fx::names::Kept",
            "forwarding-wrapper fx::names::Logged",
            "forwarding-wrapper fx::names::Sized",
        ])
    );
}

#[test]
fn synonym_function_tells_a_read_from_an_unwrap() {
    let root = write_package(
        "fx",
        &[
            (
                "src/store.rs",
                r#"pub struct Store {
    map: Option<Box<u32>>,
}

impl Store {
    pub fn new() -> Self {
        Self { map: Some(Box::new(1)) }
    }

    pub fn map(&self) -> Option<&u32> {
        self.map.as_deref()
    }

    pub fn map_or_none(&self) -> Option<&u32> {
        self.map.as_deref()
    }

    pub fn assert_map(&self) -> &u32 {
        self.map.as_ref().expect("the map is set")
    }

    pub fn must_map(&self) -> &u32 {
        Option::unwrap(self.map.as_deref())
    }
}
"#,
            ),
            (
                "src/main.rs",
                "mod store;\n\nfn main() {\n    let store = store::Store::new();\n    println!(\"{:?} {:?} {} {}\", store.map(), store.map_or_none(), store.assert_map(), store.must_map());\n}\n",
            ),
        ],
    );
    assert_eq!(
        found(&cli(&root, &["--only=synonym-function"]).unwrap().1),
        set(&[
            "synonym-function fx::store::Store::assert_map,must_map",
            "synonym-function fx::store::Store::map,map_or_none",
        ])
    );
}

/// What `#[salsa::tracked]` and `#[salsa::db]` leave behind, without the proc macros: a function
/// that a macro of another package writes under the given name, with the given body moved into
/// a `const _` beside it.
const FAKE_SALSA: &str = "pub trait Database {}

pub trait Query<Db: ?Sized, Input> {
    type Output;
    fn execute(db: &Db, input: Input) -> Self::Output;
}

#[macro_export]
macro_rules! tracked {
    ($vis:vis fn $name:ident($db:ident: &dyn $Db:ident, $input:ident: $ty:ty) -> $out:ty $body:block) => {
        $vis fn $name($db: &dyn $Db, $input: $ty) -> $out {
            <$name as $crate::Query<dyn $Db + '_, $ty>>::execute($db, $input)
        }

        #[allow(non_camel_case_types, dead_code)]
        $vis struct $name {
            _priv: std::convert::Infallible,
        }

        const _: () = {
            impl<'a> $crate::Query<dyn $Db + 'a, $ty> for $name {
                type Output = $out;

                fn execute(db: &(dyn $Db + 'a), input: $ty) -> $out {
                    fn inner($db: &dyn $Db, $input: $ty) -> $out $body
                    inner(db, input)
                }
            }
        };
    };
}
";

const QUERIES: &str = r#"mod account;

pub(crate) trait Db: salsa::Database {
    fn text(&self) -> String;
}

struct Store;

impl salsa::Database for Store {}

impl Db for Store {
    fn text(&self) -> String {
        "1".to_owned()
    }
}

pub(crate) trait Size {
    fn size(&self) -> u32;
}

impl Size for Store {
    fn size(&self) -> u32 {
        1
    }
}

struct Wide(u32);

struct Narrow(u32);

fn keep<T>(value: T) -> Option<T> {
    Some(value)
}

fn number(text: &str) -> u32 {
    text.parse::<u32>().expect("a number")
}

salsa::tracked! {
    fn parsed(db: &dyn Db, offset: u32) -> u32 {
        let _ = std::fs::remove_file("cache");
        let narrow = keep(Narrow(offset)).map_or(0, |narrow| narrow.0);
        let mut account = account::Account::new();
        account.balance += narrow;
        number(&db.text()) + account.left()
    }
}

salsa::tracked! {
    fn forgotten(db: &dyn Db, offset: u32) -> u32 {
        db.text().len() as u32 + offset
    }
}

pub fn run() -> u32 {
    let wide = keep(Wide(1)).map_or(0, |wide| wide.0);
    parsed(&Store, wide) + Store.size()
}
"#;

#[test]
fn bodies_that_a_macro_moved_belong_to_their_function() {
    let root = write_package("fx", &[]);
    fs::remove_dir_all(root.join("src")).unwrap();
    for (path, text) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"app\"]\nexclude = [\"vendor\"]\nresolver = \"3\"\n",
        ),
        (
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nsalsa = { path = \"../vendor/salsa\" }\n",
        ),
        ("app/src/lib.rs", QUERIES),
        (
            "app/src/account.rs",
            "pub struct Account {\n    pub balance: u32,\n    limit: u32,\n}\n\nimpl Account {\n    pub fn new() -> Self {\n        Self { balance: 0, limit: 5 }\n    }\n\n    pub fn left(&self) -> u32 {\n        self.balance + self.limit\n    }\n}\n",
        ),
        (
            "vendor/salsa/Cargo.toml",
            "[package]\nname = \"salsa\"\nversion = \"0.28.6\"\nedition = \"2024\"\n",
        ),
        ("vendor/salsa/src/lib.rs", FAKE_SALSA),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let report = cli(&root, &[]).unwrap().1;
    assert_eq!(
        found(&report),
        set(&[
            "field-leak app::account::Account::balance",
            "panic-reachable-from-pub app::number",
            "silent-error app::parsed",
            "single-impl-trait app::Size",
            "unwired-code app::forgotten",
        ])
    );
    let panic = report
        .diagnostics
        .iter()
        .find(|found| found.key == "app::number")
        .unwrap();
    assert!(
        panic.evidence[0].contains("app::run -> app::parsed -> app::number"),
        "{:?}",
        panic.evidence
    );
    let unwired = report
        .diagnostics
        .iter()
        .find(|found| found.key == "app::forgotten")
        .unwrap();
    assert!(unwired.edits.is_empty(), "{:?}", unwired.edits);
}
