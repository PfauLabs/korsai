//! Inline suppressions:
//! `// korsai-ignore[<rule>, ...]: <reason>` covers the next line of code, or its own line
//! when it follows code, and `// korsai-ignore-file[<rule>]: <reason>` covers the whole file.
//! A finding is silenced at its location or at one of its declarations (the field of a
//! `field-leak`, a `mod` item of a `module-cycle`, the `impl Index` of a panic in `index`).
//! The older `// korsai: allow(<rule>) — <reason>` and, in a file's header,
//! `//! korsai: allow(<rule>) — <reason>` still work, with a note naming the new form.
//! A comment without a rule, with an unknown rule or without a reason is ignored with a note.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::RangeInclusive;
use std::path::Path;

use crate::diagnostic::{Diagnostic, Lint, Location, Note};
use crate::source::scan::{Piece, Scanner};
use crate::wire::EditedSources;

const MARKER: &str = "korsai-ignore";
const LEGACY_MARKER: &str = "korsai:";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Ignore,
    IgnoreFile,
    LegacyAllow,
}

enum Scope {
    File,
    Lines(RangeInclusive<u32>),
}

enum Validity {
    /// Each rule paired with whether it suppressed at least one finding.
    Valid(Vec<(Lint, bool)>),
    /// Why the comment is ignored.
    Invalid(String),
}

struct Directive {
    /// Where the comment starts.
    at: Location,
    form: Form,
    scope: Scope,
    validity: Validity,
    legacy_note: Option<String>,
}

impl Directive {
    fn covers(&self, line: u32) -> bool {
        match &self.scope {
            Scope::File => true,
            Scope::Lines(range) => range.contains(&line),
        }
    }
}

fn label_of(form: Form, rules: &[&str]) -> String {
    let rules = rules.join(", ");
    match form {
        Form::Ignore => format!("{MARKER}[{rules}]"),
        Form::IgnoreFile => format!("{MARKER}-file[{rules}]"),
        Form::LegacyAllow => format!("`{LEGACY_MARKER} allow({rules})`"),
    }
}

fn validate(form: Form, rules: &[&str], has_reason: bool) -> Validity {
    if rules.is_empty() {
        let marker = if form == Form::IgnoreFile {
            "korsai-ignore-file"
        } else {
            MARKER
        };
        return Validity::Invalid(format!(
            "{marker} names no rule and is ignored; write `{marker}[<rule>]: <reason>`"
        ));
    }
    let mut parsed = Vec::with_capacity(rules.len());
    let mut unknown = Vec::new();
    for &name in rules {
        match Lint::parse(name) {
            Some(lint) => {
                if !parsed.contains(&lint) {
                    parsed.push(lint);
                }
            }
            None => unknown.push(format!("`{name}`")),
        }
    }
    if !unknown.is_empty() {
        let noun = if unknown.len() == 1 { "rule" } else { "rules" };
        return Validity::Invalid(format!(
            "{} names unknown {noun} {} and is ignored",
            label_of(form, rules),
            unknown.join(", ")
        ));
    }
    if !has_reason {
        return Validity::Invalid(format!(
            "{} has no reason and is ignored; write `: <reason>` after it",
            label_of(form, rules)
        ));
    }
    Validity::Valid(parsed.into_iter().map(|lint| (lint, false)).collect())
}

#[derive(Default)]
struct LineInfo<'a> {
    has_code: bool,
    starts_inner_attr: bool,
    /// The line's code is outer attributes only: not `#[derive(Debug)] struct A;`.
    only_outer_attrs: bool,
    bracket_delta: i32,
    comment: Option<LineComment<'a>>,
}

struct LineComment<'a> {
    /// The text after `//`, `///` or `//!` with leading whitespace trimmed.
    body: &'a str,
    /// 1-based character column of the comment opener.
    column: u32,
    /// `//!`, which can stand for the whole file when in the file header.
    inner: bool,
    after_code: bool,
}

fn scan_lines(text: &str) -> Vec<LineInfo<'_>> {
    let mut lines = vec![LineInfo::default()];
    let mut line_start = 0usize;
    for span in Scanner::new(text) {
        let Some(slice) = text.get(span.start..span.end) else {
            continue;
        };
        match span.kind {
            Piece::LineComment => {
                let Some(current) = lines.last_mut() else {
                    continue;
                };
                if let Some((opener, rest)) = ["//!", "///", "//"]
                    .into_iter()
                    .find_map(|opener| slice.strip_prefix(opener).map(|rest| (opener, rest)))
                {
                    let col = text
                        .get(line_start..span.start)
                        .map_or(0, |before| before.chars().count())
                        + 1;
                    current.comment = Some(LineComment {
                        body: rest.trim_start(),
                        column: u32::try_from(col).unwrap_or(u32::MAX),
                        inner: opener == "//!",
                        after_code: current.has_code,
                    });
                }
            }
            Piece::BlockComment => {
                for (offset, _) in slice.match_indices('\n') {
                    line_start = span.start + offset + 1;
                    lines.push(LineInfo::default());
                }
            }
            Piece::Literal => {
                if let Some(current) = lines.last_mut() {
                    current.has_code = true;
                }
                for (offset, _) in slice.match_indices('\n') {
                    line_start = span.start + offset + 1;
                    lines.push(LineInfo {
                        has_code: true,
                        ..LineInfo::default()
                    });
                }
            }
            Piece::Code => {
                let mut offset = 0usize;
                for segment in slice.split('\n') {
                    if offset > 0 {
                        line_start = span.start + offset;
                        lines.push(LineInfo::default());
                    }
                    if let Some(current) = lines.last_mut() {
                        let trimmed = segment.trim_start();
                        if !current.has_code && !trimmed.is_empty() {
                            current.has_code = true;
                            current.starts_inner_attr = trimmed.starts_with("#![");
                            current.only_outer_attrs = trimmed.starts_with("#[");
                        }
                        for ch in segment.chars() {
                            match ch {
                                '[' => current.bracket_delta += 1,
                                ']' => current.bracket_delta -= 1,
                                '#' => {}
                                _ if current.bracket_delta == 0 && !ch.is_whitespace() => {
                                    current.only_outer_attrs = false;
                                }
                                _ => {}
                            }
                        }
                    }
                    offset += segment.len() + 1;
                }
            }
        }
    }
    lines
}

/// The suppression comments of `file`, in source order.
fn directives(file: &str, text: &str) -> Vec<Directive> {
    if !text.contains(MARKER) && !text.contains(LEGACY_MARKER) {
        return Vec::new();
    }
    let lines = scan_lines(text);
    let mut in_header = true;
    let mut header_attr_depth = 0i32;
    let mut found = Vec::new();
    for (index, info) in lines.iter().enumerate() {
        if in_header && info.has_code {
            if header_attr_depth > 0 || info.starts_inner_attr {
                header_attr_depth = (header_attr_depth + info.bracket_delta).max(0);
            } else {
                in_header = false;
            }
        }
        let Some(comment) = &info.comment else {
            continue;
        };
        let Some((form, rules, has_reason)) = parse(comment.body) else {
            continue;
        };
        let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let file_wide =
            form == Form::IgnoreFile || (form == Form::LegacyAllow && comment.inner && in_header);
        let scope = if file_wide {
            Scope::File
        } else {
            Scope::Lines(covered_lines(&lines, comment.after_code, index, line))
        };
        let legacy_note = (form == Form::LegacyAllow).then(|| {
            let marker = if file_wide {
                "korsai-ignore-file"
            } else {
                MARKER
            };
            format!(
                "{} is the old form; write `// {marker}[{}]: <reason>`",
                label_of(Form::LegacyAllow, &rules),
                rules.join(", ")
            )
        });
        let validity = validate(form, &rules, has_reason);
        found.push(Directive {
            at: Location::at(file.to_owned(), line, comment.column),
            form,
            scope,
            validity,
            legacy_note,
        });
    }
    found
}

/// Reads `korsai-ignore[a, b]: reason`, `korsai-ignore-file[a]: reason` or the legacy
/// `korsai: allow(a, b) — reason`: the form, the rules named and whether a reason follows.
fn parse(body: &str) -> Option<(Form, Vec<&str>, bool)> {
    // A placeholder such as `<rule>`, in docs or a usage text, is no rule name.
    fn names(list: &str) -> Option<Vec<&str>> {
        list.split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    .then_some(name)
            })
            .collect()
    }
    if let Some(rest) = body.strip_prefix(MARKER) {
        let (form, rest) = match rest.strip_prefix("-file") {
            Some(rest) => (Form::IgnoreFile, rest),
            None => (Form::Ignore, rest),
        };
        // Avoid matching prose like `korsai-ignored` or `korsai-ignore_foo`.
        if rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return None;
        }
        let (rules, rest) = match rest.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
            Some((list, rest)) => (names(list)?, rest),
            None => (Vec::new(), rest),
        };
        let reason = rest.trim_start().strip_prefix(':').unwrap_or(rest).trim();
        return Some((form, rules, !reason.is_empty()));
    }
    let rest = body.strip_prefix(LEGACY_MARKER)?.trim_start();
    let (list, rest) = rest
        .strip_prefix("allow")?
        .trim_start()
        .strip_prefix('(')?
        .split_once(')')?;
    let rules = names(list).filter(|rules| !rules.is_empty())?;
    let rest = rest.trim();
    let reason = ["—", "–", "--", ":", "-"]
        .into_iter()
        .find_map(|separator| rest.strip_prefix(separator))
        .unwrap_or(rest);
    Some((Form::LegacyAllow, rules, !reason.trim().is_empty()))
}

/// The comment's own line when code comes before it on that line. Otherwise the next line of
/// code, through the attribute lines that start there to the item below them.
fn covered_lines(
    lines: &[LineInfo<'_>],
    after_code: bool,
    line_index: usize,
    line: u32,
) -> RangeInclusive<u32> {
    if after_code {
        return line..=line;
    }
    let Some(first) = ((line_index + 1)..lines.len())
        .find(|&index| lines.get(index).is_some_and(|info| info.has_code))
    else {
        return line..=line;
    };
    // Attributes may span lines (`#[derive(\n  Debug,\n)]`): track code-only brackets.
    let mut last = first;
    let mut depth = 0i32;
    for (index, info) in lines.iter().enumerate().skip(first) {
        last = index;
        if depth == 0 && info.has_code && !info.only_outer_attrs {
            break;
        }
        depth = (depth + info.bracket_delta).max(0);
    }
    let number = |index: usize| u32::try_from(index + 1).unwrap_or(u32::MAX);
    number(first)..=number(last)
}

pub struct Outcome {
    pub kept: Vec<Diagnostic>,
    pub suppressed: usize,
    pub notes: Vec<Note>,
}

/// Drops the diagnostics that a valid suppression covers. Notes the comments that are
/// ignored, the old `korsai: allow` form, and the rules in `files` that silence nothing
/// while selected.
pub fn apply(
    workspace: &Path,
    edits: &EditedSources,
    files: &BTreeSet<String>,
    is_active: impl Fn(&str, Lint) -> bool,
    diagnostics: Vec<Diagnostic>,
) -> Outcome {
    let mut to_read: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    for diagnostic in &diagnostics {
        for place in diagnostic.location.iter().chain(&diagnostic.declarations) {
            to_read.insert(place.file.as_str());
        }
    }
    let paths: Vec<&str> = to_read.into_iter().collect();
    let mut sources = load_sources(workspace, edits, &paths);
    let mut kept = Vec::new();
    let mut suppressed = 0;
    for diagnostic in diagnostics {
        let Some(location) = &diagnostic.location else {
            kept.push(diagnostic);
            continue;
        };
        let silenced = std::iter::once(location)
            .chain(&diagnostic.declarations)
            .any(|place| silence(&mut sources, place, diagnostic.lint));
        if silenced {
            suppressed += 1;
        } else {
            kept.push(diagnostic);
        }
    }

    let mut notes = Vec::new();
    for file in files {
        let Some(source) = sources.get(file) else {
            continue;
        };
        for directive in source {
            let mut note = |message: String| {
                notes.push(Note {
                    location: directive.at.clone(),
                    message,
                });
            };
            if let Some(message) = &directive.legacy_note {
                note(message.clone());
            }
            match &directive.validity {
                Validity::Invalid(problem) => note(problem.clone()),
                Validity::Valid(rules) => {
                    let unused: Vec<&str> = rules
                        .iter()
                        .filter(|&&(lint, used)| !used && is_active(file, lint))
                        .map(|&(lint, _)| lint.name())
                        .collect();
                    if !unused.is_empty() {
                        note(format!(
                            "unused {}: nothing here is reported any more; remove it",
                            label_of(directive.form, &unused)
                        ));
                    }
                }
            }
        }
    }
    notes.sort();
    Outcome {
        kept,
        suppressed,
        notes,
    }
}

/// Whether a valid suppression covers `lint` at `place`; the first that does counts as used.
fn silence(sources: &mut BTreeMap<String, Vec<Directive>>, place: &Location, lint: Lint) -> bool {
    let used = sources.get_mut(&place.file).and_then(|source| {
        source.iter_mut().find_map(|directive| {
            if !directive.covers(place.line) {
                return None;
            }
            let Validity::Valid(rules) = &mut directive.validity else {
                return None;
            };
            rules
                .iter_mut()
                .find(|(named, _)| *named == lint)
                .map(|(_, used)| used)
        })
    });
    used.map(|used| *used = true).is_some()
}

fn read_file_directives(workspace: &Path, file: &str) -> Vec<Directive> {
    // Ignore unreadable files: a file that cannot be read has no suppressions; its findings stay.
    let Ok(text) = fs::read_to_string(workspace.join(file)) else {
        return Vec::new();
    };
    directives(file, &text)
}

fn load_sources(
    workspace: &Path,
    edits: &EditedSources,
    paths: &[&str],
) -> BTreeMap<String, Vec<Directive>> {
    let loaded = crate::parallel_map(paths, |&file| match edits.get(file) {
        Some(text) => directives(file, text),
        None => read_file_directives(workspace, file),
    });
    paths
        .iter()
        .zip(loaded)
        .filter(|(_, found)| !found.is_empty())
        .map(|(&file, found)| (file.to_owned(), found))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rules_form_and_reason() {
        let (form, rules, reason) =
            parse("korsai-ignore[pass-through-layer, tangle]: the API is frozen").unwrap();
        assert!(form == Form::Ignore);
        assert_eq!(rules, ["pass-through-layer", "tangle"]);
        assert!(reason);

        let (form, rules, reason) = parse("korsai-ignore-file[module-cycle]").unwrap();
        assert!(form == Form::IgnoreFile);
        assert_eq!(rules, ["module-cycle"]);
        assert!(!reason);

        let (_, rules, reason) = parse("korsai-ignore: why").unwrap();
        assert_eq!(rules, Vec::<&str>::new());
        assert!(reason);

        let (form, rules, reason) = parse("korsai: allow(silent-error) — best effort").unwrap();
        assert!(form == Form::LegacyAllow);
        assert_eq!(rules, ["silent-error"]);
        assert!(reason);

        assert!(parse("korsai-ignore[<rule>]: <reason>").is_none());
        assert!(directives("a.rs", "// see korsai-ignore in the README").is_empty());
        assert!(directives("a.rs", r#"let s = "// korsai-ignore[x]: y";"#).is_empty());
        let found = directives("a.rs", "let x = f(); // korsai-ignore[silent-error]: y");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].at.column, 14);
        assert!(found[0].covers(1));
        assert!(!found[0].covers(2));
    }

    #[test]
    fn handles_korsai_in_strings_backslash_escapes_and_quote_chars() {
        let src = concat!(
            "let a = \"korsai: not a comment\"; // korsai-ignore[silent-error]: reason\n",
            "let b = \"\\\\\"; // korsai-ignore[silent-error]: backslash escape\n",
            "let c = '\"'; // korsai-ignore[silent-error]: quote char literal\n",
            "let d = r#\"// korsai-ignore[silent-error]: inside raw string\"#;\n",
        );
        let found = directives("a.rs", src);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].at.line, 1);
        assert!(found[0].covers(1));
        assert_eq!(found[1].at.line, 2);
        assert!(found[1].covers(2));
        assert_eq!(found[2].at.line, 3);
        assert!(found[2].covers(3));
    }

    #[test]
    fn covers_the_next_code_line_through_attributes_ignoring_brackets_in_strings() {
        let src = [
            "// korsai-ignore[unwired-code]: y",
            "",
            "// more words",
            "#[derive(",
            "    Debug,",
            ")]",
            "#[doc = \"[unmatched bracket in string\"]",
            "#[allow(dead_code)] // [bracket in comment",
            "struct A;",
            "fn b() {}",
        ]
        .join("\n");
        let found = directives("a.rs", &src);
        assert_eq!(found.len(), 1);
        assert!(!found[0].covers(3));
        assert!(found[0].covers(4));
        assert!(found[0].covers(9));
        assert!(!found[0].covers(10));
    }

    #[test]
    fn an_attribute_with_its_item_on_one_line_ends_the_covered_lines() {
        let src = [
            "// korsai-ignore[unwired-code]: y",
            "#[derive(Debug)] #[doc = \"]\"] struct A;",
            "fn b() {}",
        ]
        .join("\n");
        let found = directives("a.rs", &src);
        assert_eq!(found.len(), 1);
        assert!(found[0].covers(2));
        assert!(!found[0].covers(3));

        let src = [
            "// korsai-ignore[unwired-code]: y",
            "#[derive(Debug)] #[inline]",
            "struct A;",
            "fn b() {}",
        ]
        .join("\n");
        let found = directives("a.rs", &src);
        assert!(found[0].covers(3));
        assert!(!found[0].covers(4));
    }

    #[test]
    fn tracks_unused_rules_individually_in_multi_rule_directive() {
        let dir = std::env::temp_dir().join(format!("korsai-suppress-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("lib.rs"),
            "// korsai-ignore[unwired-code, silent-error]: temporary\nfn f() {}\n",
        )
        .unwrap();
        let files = BTreeSet::from(["lib.rs".to_owned()]);
        let selected = BTreeSet::from([Lint::UnwiredCode, Lint::SilentError]);
        let diag = Diagnostic {
            lint: Lint::UnwiredCode,
            key: "f".to_owned(),
            message: "unused".to_owned(),
            location: Some(Location::at("lib.rs".to_owned(), 2, 4)),
            evidence: Vec::new(),
            fix: String::new(),
            legit_if: String::new(),
            edits: Vec::new(),
            declarations: Vec::new(),
        };
        let outcome = apply(
            &dir,
            &EditedSources::default(),
            &files,
            |_, lint| selected.contains(&lint),
            vec![diag],
        );
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(outcome.suppressed, 1);
        assert_eq!(outcome.kept, []);
        assert_eq!(outcome.notes.len(), 1);
        assert!(
            outcome.notes[0]
                .message
                .contains("unused korsai-ignore[silent-error]"),
            "{}",
            outcome.notes[0].message
        );
    }
}
