//! `korsai fix`: makes the changes that findings with edits ask for, keeps those that build,
//! and reports what is left for a person.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::diagnostic::{Change, Diagnostic, Edit, Error, Lint};
use crate::lints::counted;
use crate::source::{code_only, identifiers};
use crate::wire::EditedSources;
use crate::{Configuration, Fixing, Report, check_edited, whole};

mod hidden;

/// What `korsai fix` did.
#[derive(Debug)]
pub struct Fixed {
    /// Findings whose edits were kept.
    pub applied: Vec<Diagnostic>,
    /// Findings whose edits broke the build, and were undone.
    pub undone: Vec<Diagnostic>,
    /// Findings whose code is not in a shape their edits can change, or whose lines another
    /// finding's edits change.
    pub unmatched: Vec<Diagnostic>,
    /// Findings left alone because code outside this build, left out by `#[cfg]` or in a Cargo
    /// project next to the workspace, mentions a name their edits remove or narrow: the build
    /// here cannot tell whether it still compiles.
    pub gated: Vec<Diagnostic>,
    /// Whether `cargo fmt` formatted the changed code.
    pub formatted: bool,
    /// The findings after the fixes; with `--dry-run`, those the fixes would leave.
    pub left: Report,
    /// Whether the files stayed as they were.
    pub dry_run: bool,
}

/// Runs the selected rules, keeps the edits of their findings with which the workspace still
/// builds, and runs the rules again. The compiler reads the edited text from korsai meanwhile:
/// the files change only at the end, when the result is known to build, and with `--dry-run`
/// not at all.
///
/// # Errors
///
/// Returns an error when the workspace does not build or has uncommitted changes (unless
/// `--allow-dirty`), a file cannot be read or written, a file changed while korsai tried the
/// edits, or the analysis fails.
pub fn fix(configuration: &Configuration, fixing: Fixing) -> Result<Fixed, Error> {
    let report = check_built(configuration, &EditedSources::default())?;
    if !fixing.allow_dirty {
        clean_tree(&report.root)?;
    }
    let root = report.root.clone();
    let has_edits = report.diagnostics.iter().any(|d| !d.edits.is_empty());
    if !has_edits {
        return Ok(Fixed {
            applied: Vec::new(),
            undone: Vec::new(),
            unmatched: Vec::new(),
            gated: Vec::new(),
            formatted: false,
            left: report,
            dry_run: fixing.dry_run,
        });
    }

    let Collected {
        groups,
        originals,
        unmatched,
        gated,
    } = collect_groups(&report, configuration)?;

    if groups.is_empty() {
        return Ok(Fixed {
            applied: Vec::new(),
            undone: Vec::new(),
            unmatched,
            gated,
            formatted: false,
            left: report,
            dry_run: fixing.dry_run,
        });
    }

    let formatted_before = !fixing.dry_run && formatted(&root);
    let indices: Vec<usize> = (0..groups.len()).collect();
    let mut state = SettleState {
        configuration,
        groups: &groups,
        originals: &originals,
        kept: Vec::new(),
        broke: Vec::new(),
        left: report,
    };
    settle(&mut state, &indices)?;
    let SettleState {
        kept,
        broke,
        mut left,
        ..
    } = state;
    let mut formatted_after = false;
    if !fixing.dry_run && !kept.is_empty() {
        write(&root, &originals, &edited(&groups, &originals, &kept))?;
        if formatted_before && !formatted(&root) && run_fmt(&root) {
            // `cargo fmt` moved lines of the fixed code: find the findings where they are now.
            formatted_after = true;
            left = check_built(configuration, &EditedSources::default())?;
        }
    }
    let mut groups: Vec<Option<Group>> = groups.into_iter().map(Some).collect();
    let mut take = |index: usize| groups.get_mut(index).and_then(Option::take);
    let applied = kept
        .iter()
        .filter_map(|&i| take(i))
        .map(|g| g.diagnostic)
        .collect();
    let undone = broke
        .iter()
        .filter_map(|&i| take(i))
        .map(|g| g.diagnostic)
        .collect();
    Ok(Fixed {
        applied,
        undone,
        unmatched,
        gated,
        formatted: formatted_after,
        left,
        dry_run: fixing.dry_run,
    })
}

struct Collected {
    groups: Vec<Group>,
    originals: BTreeMap<String, String>,
    unmatched: Vec<Diagnostic>,
    gated: Vec<Diagnostic>,
}

fn collect_groups(report: &Report, configuration: &Configuration) -> Result<Collected, Error> {
    let root = &report.root;
    let mut packages = hidden::Packages::default();
    let active = hidden::target_cfg(
        root,
        configuration.target.as_deref(),
        configuration.all_features,
    )?;
    let mut elsewhere = hidden::scan(root, &active, &mut packages)?;
    elsewhere.extend(hidden::neighbours(&report.neighbours, &mut packages)?);

    let mut groups: Vec<Group> = Vec::new();
    let mut read_cache: BTreeMap<String, String> = BTreeMap::new();
    let mut originals: BTreeMap<String, String> = BTreeMap::new();
    let mut unmatched = Vec::new();
    let mut gated = Vec::new();
    for diagnostic in &report.diagnostics {
        if diagnostic.edits.is_empty() {
            continue;
        }
        match locate_all(root, &diagnostic.edits, &mut read_cache)? {
            Some(spans)
                if mentioned_elsewhere(root, &spans, &read_cache, &elsewhere, &mut packages) =>
            {
                gated.push(diagnostic.clone());
            }
            Some(spans) if !overlapping(&spans, &groups) => {
                for span in &spans {
                    if !originals.contains_key(&span.file)
                        && let Some(text) = read_cache.get(&span.file)
                    {
                        originals.insert(span.file.clone(), text.clone());
                    }
                }
                groups.push(Group {
                    diagnostic: diagnostic.clone(),
                    spans,
                });
            }
            _ => unmatched.push(diagnostic.clone()),
        }
    }
    Ok(Collected {
        groups,
        originals,
        unmatched,
        gated,
    })
}

/// The edits of one finding, as byte ranges of the original files.
struct Group {
    diagnostic: Diagnostic,
    spans: Vec<Span>,
}

struct Span {
    file: String,
    from: usize,
    to: usize,
    /// What replaces the range; `None` when a deletion takes it, which may overlap another.
    text: Option<String>,
}

/// [`check_edited`] of a workspace that compiles: fixes are kept only while it does.
fn check_built(configuration: &Configuration, edits: &EditedSources) -> Result<Report, Error> {
    whole(check_edited(configuration, edits)?, "fix")
}

struct SettleState<'a> {
    configuration: &'a Configuration,
    groups: &'a [Group],
    originals: &'a BTreeMap<String, String>,
    kept: Vec<usize>,
    broke: Vec<usize>,
    /// The findings with the edits of `kept`.
    left: Report,
}

/// Keeps every group of `trying` with which the workspace builds on top of `kept`: all at
/// once when they build together, else each half on its own.
fn settle(state: &mut SettleState<'_>, trying: &[usize]) -> Result<(), Error> {
    if trying.is_empty() {
        return Ok(());
    }
    let with: Vec<usize> = state.kept.iter().chain(trying).copied().collect();
    let edits = edited(state.groups, state.originals, &with);
    if let Ok(report) = check_built(state.configuration, &edits) {
        state.kept.extend_from_slice(trying);
        state.left = report;
        return Ok(());
    }
    if let [only] = trying {
        state.broke.push(*only);
        return Ok(());
    }
    let Some((left, right)) = trying.split_at_checked(trying.len() / 2) else {
        return Ok(());
    };
    settle(state, left)?;
    settle(state, right)
}

/// The text of every file that the edits of the `chosen` groups change.
fn edited(
    groups: &[Group],
    originals: &BTreeMap<String, String>,
    chosen: &[usize],
) -> EditedSources {
    let mut by_file: BTreeMap<&str, Vec<&Span>> = BTreeMap::new();
    for &index in chosen {
        for span in groups.get(index).into_iter().flat_map(|group| &group.spans) {
            by_file.entry(span.file.as_str()).or_default().push(span);
        }
    }
    let texts = by_file
        .into_iter()
        .filter_map(|(file, mut spans)| {
            let original = originals.get(file)?;
            Some((file.to_owned(), apply_spans(original, &mut spans)))
        })
        .collect();
    EditedSources::new(texts)
}

/// Writes the edited files, or none of them: when one no longer holds the text the edits were
/// made for, or cannot be written, the others stay or go back as they were.
fn write(
    root: &Path,
    originals: &BTreeMap<String, String>,
    edits: &EditedSources,
) -> Result<(), Error> {
    for (file, _) in edits.iter() {
        let path = root.join(file);
        let now = fs::read_to_string(&path)
            .map_err(|e| Error::io(format!("cannot read {}", path.display()), e))?;
        if originals.get(file).is_none_or(|original| *original != now) {
            return Err(Error::fix(format!(
                "{} changed while korsai tried the fixes, so it wrote none of them; run it again",
                path.display()
            )));
        }
    }
    let mut written = Vec::new();
    for (file, text) in edits.iter() {
        let path = root.join(file);
        // A failed write may have truncated the file, so it goes back too.
        written.push(file);
        if let Err(error) = fs::write(&path, text) {
            let mut context = format!("cannot write {}", path.display());
            for file in put_back(root, originals, &written) {
                let _ = write!(context, "; {file} could not be put back");
            }
            return Err(Error::io(context, error));
        }
    }
    Ok(())
}

/// Gives `files` their original text again; returns those that could not be written and no
/// longer hold it.
fn put_back<'a>(
    root: &Path,
    originals: &BTreeMap<String, String>,
    files: &[&'a str],
) -> Vec<&'a str> {
    let mut lost = Vec::new();
    for &file in files {
        let Some(original) = originals.get(file) else {
            continue;
        };
        let path = root.join(file);
        if fs::write(&path, original).is_err()
            && fs::read_to_string(&path).ok().as_ref() != Some(original)
        {
            lost.push(file);
        }
    }
    lost
}

/// Applies `spans` to `original`, merging adjacent or overlapping deletions and trimming a
/// trailing blank line before a closing `}` without crossing any preceding span.
fn apply_spans(original: &str, spans: &mut [&Span]) -> String {
    spans.sort_by_key(|span| (span.from, span.to));
    // Deletions of neighbours can share or touch the blank line between them: merge them.
    let mut merged: Vec<(usize, usize, Option<&str>)> = Vec::new();
    for span in spans.iter() {
        match merged.last_mut() {
            Some(last) if span.text.is_none() && last.2.is_none() && span.from <= last.1 => {
                last.1 = last.1.max(span.to);
            }
            _ => merged.push((span.from, span.to, span.text.as_deref())),
        }
    }
    let mut text = original.to_owned();
    for (idx, &(mut from, to, with)) in merged.iter().enumerate().rev() {
        let prev_to = idx
            .checked_sub(1)
            .and_then(|prev| merged.get(prev))
            .map_or(0, |span| span.1);
        // A run of deletions that ends a block takes the blank line above it too.
        let closes = original
            .get(to..)
            .is_some_and(|after| after.trim_start_matches([' ', '\t']).starts_with('}'));
        if with.is_none()
            && closes
            && from > prev_to
            && original.get(..from).is_some_and(|b| b.ends_with("\n\n"))
        {
            from -= 1;
        }
        text.replace_range(from..to, with.unwrap_or_default());
    }
    text
}

/// The byte ranges of `edits`, reading each file once into `files`; `None` when one of
/// them does not match the source.
fn locate_all(
    root: &Path,
    edits: &[Edit],
    files: &mut BTreeMap<String, String>,
) -> Result<Option<Vec<Span>>, Error> {
    let mut spans = Vec::new();
    for edit in edits {
        let text = match files.entry(edit.file.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let path = root.join(&edit.file);
                let content = fs::read_to_string(&path)
                    .map_err(|e| Error::io(format!("cannot read {}", path.display()), e))?;
                entry.insert(content)
            }
        };
        match locate(text, edit) {
            Some(span) => spans.push(span),
            None => return Ok(None),
        }
    }
    Ok(Some(spans))
}

fn locate(text: &str, edit: &Edit) -> Option<Span> {
    let from = offset(text, edit.start)?;
    let to = offset(text, edit.end)?;
    match &edit.change {
        Change::Replace { from: was, to: now } => (text.get(from..to)? == was).then(|| Span {
            file: edit.file.clone(),
            from,
            to,
            text: Some(now.clone()),
        }),
        Change::Delete => {
            let (from, to) = whole_lines(text, from, to)?;
            Some(Span {
                file: edit.file.clone(),
                from,
                to,
                text: None,
            })
        }
        Change::Rename { from: was, to: now } => {
            let line = text.get(from..)?;
            let line = line.get(..line.find('\n').unwrap_or(line.len()))?;
            let at = from + hidden::whole_word(line, was)?;
            Some(Span {
                file: edit.file.clone(),
                from: at,
                to: at + was.len(),
                text: Some(now.clone()),
            })
        }
        Change::DeleteUse => {
            let head = text.get(..from)?.rfind("pub use ")?;
            let end = to + text.get(to..)?.find(';')?;
            let name = text.get(from..to)?;
            let elsewhere = format!(
                "{} {}",
                code_only(text.get(..head)?),
                code_only(text.get(end..)?)
            );
            if hidden::mentions(&elsewhere, name) {
                // The module uses the name itself: it keeps a private `use` of a lone path.
                let alone = !text.get(head..end)?.contains('{');
                return alone.then(|| Span {
                    file: edit.file.clone(),
                    from: head,
                    to: head + "pub use".len(),
                    text: Some("use".to_owned()),
                });
            }
            let (from, to) = delete_use_at(text, head, from, to, end)?;
            Some(Span {
                file: edit.file.clone(),
                from,
                to,
                text: None,
            })
        }
    }
}

/// What goes when the name from `from` to `to` leaves its `pub use` spanning `head..=end`:
/// the whole statement when it is the only name, else the name and a comma beside it in
/// its `{ .. }` group.
fn delete_use_at(
    text: &str,
    head: usize,
    from: usize,
    to: usize,
    end: usize,
) -> Option<(usize, usize)> {
    let path = text.get(head + "pub use ".len()..from)?;
    let plain = |c: char| c.is_alphanumeric() || "_:{},".contains(c) || c.is_whitespace();
    if !path.chars().all(plain) || !text.get(to..end)?.chars().all(plain) {
        return None;
    }
    let before = text.get(..from)?.trim_end();
    let after = text.get(to..)?;
    let next = after.trim_start();
    match (before.chars().next_back()?, next.chars().next()?) {
        // `pub use a::B;`, or `pub use a::{B};`.
        (':', ';') | ('{', '}') if path.matches('{').count() <= 1 => {
            whole_lines(text, head, end + 1)
        }
        // `B, ` up to the next name.
        (previous @ ('{' | ','), ',') => {
            let comma = to + (after.len() - next.len()) + 1;
            let rest = text.get(comma..)?;
            let following = rest.trim_start();
            if previous == ',' && following.starts_with('}') {
                // The last name, with a trailing comma: from the comma before it, so the
                // `}` keeps its place.
                return Some((before.len(), comma));
            }
            Some((from, comma + (rest.len() - following.len())))
        }
        // `, B` after the last but one.
        (',', '}') => Some((before.len() - 1, to)),
        _ => None,
    }
}

/// The byte offset of a 1-based line and character column.
fn offset(text: &str, (line, column): (u32, u32)) -> Option<usize> {
    let line_start = if line <= 1 {
        0
    } else {
        text.match_indices('\n')
            .nth(usize::try_from(line).ok()? - 2)
            .map(|(at, _)| at + 1)?
    };
    let rest = text.get(line_start..)?;
    let column = usize::try_from(column).ok()?.checked_sub(1)?;
    let within = rest
        .char_indices()
        .map(|(at, _)| at)
        .chain(std::iter::once(rest.len()))
        .nth(column)?;
    Some(line_start + within)
}

/// The lines a definition from `from` to `to` takes, with the comments and attributes
/// right above it, and the blank line after it when one is also before it. `None` when other
/// code shares its first or last line.
fn whole_lines(text: &str, from: usize, to: usize) -> Option<(usize, usize)> {
    let mut start = line_start(text, from);
    if !text.get(start..from)?.trim().is_empty() {
        return None;
    }
    let mut end = text
        .get(to..)?
        .find('\n')
        .map_or(text.len(), |at| to + at + 1);
    if !text.get(to..end)?.trim().is_empty() {
        return None;
    }
    while let Some(top) = attribute_above(text, start) {
        start = top;
    }
    let before = text.get(..start)?;
    let blank_before = before.is_empty() || before.ends_with("\n\n");
    let after = text.get(end..)?;
    if let Some(nl) = after.find('\n') {
        let next = after.get(..nl).unwrap_or("");
        if blank_before && next.trim().is_empty() {
            // One blank line stays between the neighbours.
            end += nl + 1;
        } else if blank_before && !before.is_empty() && next.trim_start().starts_with('}') {
            // The last definition of a block: the blank line above it goes too.
            start -= 1;
        }
    } else if blank_before
        && !before.is_empty()
        && (after.trim().is_empty() || after.trim_start().starts_with('}'))
    {
        // The last definition of a block or file: the blank line above it goes too.
        start -= 1;
    }
    Some((start, end))
}

/// Where the comment or attribute that ends on the line above `start` begins.
fn attribute_above(text: &str, start: usize) -> Option<usize> {
    let above = line_start(text, start.checked_sub(1)?);
    let line = text.get(above..start)?.trim();
    if line.starts_with("//") && !line.starts_with("//!") {
        return Some(above);
    }
    if line.starts_with("#[") && brackets(line) == 0 {
        return Some(above);
    }
    if !line.ends_with(']') || brackets(line) <= 0 {
        return None;
    }
    // An attribute over several lines: climb to the `#[` that opens it.
    let mut depth = brackets(line);
    let mut top = above;
    while depth > 0 {
        let up = line_start(text, top.checked_sub(1)?);
        let line = text.get(up..top)?.trim();
        depth += brackets(line);
        top = up;
        if depth == 0 {
            return line.starts_with("#[").then_some(top);
        }
    }
    None
}

/// The start of the line that holds byte `at`.
fn line_start(text: &str, at: usize) -> usize {
    text.get(..at)
        .and_then(|before| before.rfind('\n'))
        .map_or(0, |newline| newline + 1)
}

/// `]` count minus `[` count: how many brackets a line closes that open above it.
fn brackets(line: &str) -> i32 {
    let mut depth = 0_i32;
    for c in line.chars() {
        match c {
            ']' => depth += 1,
            '[' => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// Whether code outside this build, and outside `spans`, mentions a name that
/// `spans` remove or narrow.
fn mentioned_elsewhere(
    root: &Path,
    spans: &[Span],
    files: &BTreeMap<String, String>,
    elsewhere: &[hidden::Hidden],
    packages: &mut hidden::Packages,
) -> bool {
    let names: Vec<String> = spans
        .iter()
        .flat_map(|span| touched(files.get(&span.file).map_or("", String::as_str), span))
        .collect();
    // A name that becomes `pub(crate)` stays visible in its own library; another package
    // reaches it only through a dependency.
    let narrows = spans
        .iter()
        .all(|span| span.text.as_deref() == Some("pub(crate)"));
    let owners: Vec<(Option<std::path::PathBuf>, Option<String>)> = spans
        .iter()
        .map(|span| {
            let (dir, manifest) = packages.owner(&root.join(&span.file));
            let name = manifest.and_then(|m| m.name.clone());
            (dir, name)
        })
        .collect();
    elsewhere.iter().any(|gated| {
        let inside = spans.iter().any(|span| {
            gated.file == root.join(&span.file) && gated.from < span.to && span.from < gated.to
        });
        let reaches = owners.iter().any(|(dir, name)| {
            if *dir == gated.package {
                !(narrows && gated.in_library())
            } else {
                name.as_deref().is_none_or(|name| gated.may_depend_on(name))
            }
        });
        !inside && reaches && names.iter().any(|name| gated.mentions(name))
    })
}

/// The names a span removes, or the one it narrows: a `pub` before `fn name` or a field.
fn touched(original: &str, span: &Span) -> Vec<String> {
    let Some(changed) = original.get(span.from..span.to) else {
        return Vec::new();
    };
    if span.text.is_none() && !changed.ends_with('\n') {
        // A name taken out of a `use` group.
        return identifiers(changed);
    }
    if span.text.is_none() {
        let mut names = hidden::defined(changed);
        // A `pub use` takes away the last name of its path.
        for line in changed.lines() {
            if let Some(path) = line.trim_start().strip_prefix("pub use ") {
                let path = path.split(';').next().unwrap_or_default();
                names.extend(path.rsplit("::").next().map(|name| name.trim().to_owned()));
            }
        }
        return names;
    }
    let rest = original.get(span.to..).unwrap_or_default();
    let line = rest.lines().next().unwrap_or_default();
    if changed == "pub use" {
        // A re-export that turns into a private import: its last name.
        let path = line.split(';').next().unwrap_or_default();
        return path
            .rsplit("::")
            .next()
            .map_or_else(Vec::new, |name| vec![name.trim().to_owned()]);
    }
    let mut names = hidden::defined(line);
    names.truncate(1);
    if names.is_empty() {
        // A field: `pub name: Type`.
        let field: String = code_only(line)
            .trim_start()
            .chars()
            .take_while(|&c| c.is_alphanumeric() || c == '_')
            .collect();
        names.extend((!field.is_empty()).then_some(field));
    }
    names
}

/// Whether two of `spans`, or one of them and an already-chosen group's span, change the same text.
fn overlapping(spans: &[Span], groups: &[Group]) -> bool {
    spans.iter().enumerate().any(|(index, span)| {
        let conflicts = |other: &Span| {
            other.file == span.file
                && span.from < other.to
                && other.from < span.to
                // Two deletions may overlap: `apply_spans` merges them.
                && !(span.text.is_none() && other.text.is_none())
        };
        groups.iter().flat_map(|group| &group.spans).any(conflicts)
            || spans.get(..index).into_iter().flatten().any(conflicts)
    })
}

/// Fails when git shows uncommitted changes under `root`, or git does not track `root`:
/// then the fixes could not be told apart and undone.
fn clean_tree(root: &Path) -> Result<(), Error> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "--untracked-files=no", "--", "."])
        .output()
        .map_err(|e| Error::io("cannot run git (pass --allow-dirty to fix anyway)", e))?;
    // A workspace in a directory git ignores is not under version control either.
    let ignored = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "-q", "."])
        .status()
        .is_ok_and(|status| status.success());
    if !output.status.success() || ignored {
        return Err(Error::fix(format!(
            "git does not track {}, so the fixes could not be undone; pass --allow-dirty to fix anyway",
            root.display()
        )));
    }
    let changed = String::from_utf8_lossy(&output.stdout);
    if changed.trim().is_empty() {
        return Ok(());
    }
    Err(Error::fix(format!(
        "the work tree has uncommitted changes; commit or stash them so the fixes can be reviewed apart, or pass --allow-dirty:\n{}",
        changed.trim_end()
    )))
}

/// Whether `cargo fmt --check` passes: then formatting the fixed code changes only the fixes.
fn formatted(root: &Path) -> bool {
    Command::new("cargo")
        .current_dir(root)
        .args(["fmt", "--all", "--check"])
        .output()
        .is_ok_and(|output| output.status.success())
}

fn run_fmt(root: &Path) -> bool {
    Command::new("cargo")
        .current_dir(root)
        .args(["fmt", "--all"])
        .output()
        .is_ok_and(|output| output.status.success())
}

/// The summary `korsai fix` prints.
#[must_use]
pub fn render(fixed: &Fixed) -> String {
    let mut out = String::new();
    let verb = if fixed.dry_run { "would fix" } else { "fixed" };
    let _ = writeln!(
        out,
        "korsai: {verb} {}",
        counted(fixed.applied.len(), "finding")
    );
    for (lint, count) in by_rule(&fixed.applied) {
        let _ = writeln!(out, "  {count:>5}  {}", lint.name());
    }
    for (left, why) in [
        (&fixed.undone, "the fix broke the build"),
        (
            &fixed.unmatched,
            "the code is not in a shape korsai can edit, or another fix changes the same lines",
        ),
        (
            &fixed.gated,
            "code outside this build mentions their names, under a `#[cfg]` that is off here or in a Cargo project next to the workspace, so korsai cannot tell whether it would still compile",
        ),
    ] {
        if left.is_empty() {
            continue;
        }
        let _ = writeln!(
            out,
            "korsai: left {} as they were: {why}",
            counted(left.len(), "fixable finding")
        );
        for diagnostic in left {
            let _ = writeln!(out, "  {}", described(diagnostic));
        }
    }
    if fixed.formatted {
        let _ = writeln!(out, "korsai: formatted the fixed code with cargo fmt");
    }
    let left = &fixed.left.diagnostics;
    if left.is_empty() {
        let _ = writeln!(out, "korsai: no findings left");
    } else {
        let _ = writeln!(
            out,
            "korsai: {} left that korsai could not fix by itself; `korsai check` lists them",
            counted(left.len(), "finding")
        );
        for (lint, count) in by_rule(left) {
            let _ = writeln!(out, "  {count:>5}  {}", lint.name());
        }
    }
    out
}

/// The finding as `file:line:column: rule` and its key in backticks.
fn described(diagnostic: &Diagnostic) -> String {
    let at = diagnostic.location.as_ref().map_or_else(String::new, |at| {
        format!("{}:{}:{}: ", at.file, at.line, at.column)
    });
    format!("{at}{} `{}`", diagnostic.lint.name(), diagnostic.key)
}

fn by_rule(diagnostics: &[Diagnostic]) -> Vec<(Lint, usize)> {
    let mut counts: BTreeMap<Lint, usize> = BTreeMap::new();
    for diagnostic in diagnostics {
        *counts.entry(diagnostic.lint).or_default() += 1;
    }
    let mut counts: Vec<(Lint, usize)> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    counts
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Span, apply_spans, delete_use_at, offset, whole_lines, write};
    use crate::wire::EditedSources;

    fn delete_use(text: &str, from: usize, to: usize) -> Option<(usize, usize)> {
        let head = text.get(..from)?.rfind("pub use ")?;
        let end = to + text.get(to..)?.find(';')?;
        delete_use_at(text, head, from, to, end)
    }

    /// `text` without what `delete_use` takes for `name`.
    fn without(text: &str, name: &str) -> String {
        let from = text.rfind(name).unwrap_or(0);
        let (start, end) = delete_use(text, from, from + name.len()).unwrap_or((0, 0));
        let mut kept = text.to_owned();
        kept.replace_range(start..end, "");
        kept
    }

    #[test]
    fn a_name_leaves_its_pub_use() {
        let single = "use a::X;\n\npub use b::c::D;\n\nfn e() {}\n";
        assert_eq!(without(single, "D"), "use a::X;\n\nfn e() {}\n");
        let group = "pub use b::{C, D, E};\n";
        assert_eq!(without(group, "C"), "pub use b::{D, E};\n");
        assert_eq!(without(group, "D"), "pub use b::{C, E};\n");
        assert_eq!(without(group, "E"), "pub use b::{C, D};\n");
        let lines = "pub use b::{\n    C,\n    D,\n};\n";
        assert_eq!(without(lines, "C"), "pub use b::{\n    D,\n};\n");
        assert_eq!(without(lines, "D"), "pub use b::{\n    C,\n};\n");
        assert_eq!(without("pub use b::{C, D,};\n", "D"), "pub use b::{C,};\n");
        assert_eq!(without("pub use b::{C};\n", "C"), "");
        assert_eq!(delete_use("pub use b::C as D;\n", 11, 12), None);
    }

    #[test]
    fn offsets_count_characters() {
        let text = "ab\nпривет x\n";
        assert_eq!(offset(text, (1, 1)), Some(0));
        assert_eq!(offset(text, (2, 1)), Some(3));
        assert_eq!(offset(text, (2, 8)), Some(3 + "привет ".len()));
    }

    #[test]
    fn a_deleted_definition_takes_its_docs_attributes_and_one_blank_line() {
        let text = "fn a() {}\n\n/// Doc.\n#[cfg_attr(\n    test,\n    allow(x)\n)]\n#[inline]\nfn b() {}\n\nfn c() {}\n";
        let from = text.find("fn b").unwrap_or(0);
        let to = from + "fn b() {}".len();
        let (start, end) = whole_lines(text, from, to).unwrap_or((0, 0));
        let mut kept = text.to_owned();
        kept.replace_range(start..end, "");
        assert_eq!(kept, "fn a() {}\n\nfn c() {}\n");
    }

    #[test]
    fn the_last_definition_of_a_block_takes_the_blank_line_above() {
        let text = "impl A {\n    fn a() {}\n\n    fn b() {}\n}\n";
        let from = text.find("fn b").unwrap_or(0);
        let (start, end) = whole_lines(text, from, from + "fn b() {}".len()).unwrap_or((0, 0));
        let mut kept = text.to_owned();
        kept.replace_range(start..end, "");
        assert_eq!(kept, "impl A {\n    fn a() {}\n}\n");
    }

    #[test]
    fn whole_lines_handles_eof_whitespace_without_trailing_newline() {
        let text = "fn a() {}\n\nfn b() {}\n   ";
        let from = text.find("fn b").unwrap();
        let (start, end) = whole_lines(text, from, from + "fn b() {}".len()).unwrap();
        assert!(end <= text.len(), "end {end} exceeded len {}", text.len());
        let mut kept = text.to_owned();
        kept.replace_range(start..end, "");
        assert_eq!(kept, "fn a() {}\n   ");

        let only = "fn b() {}\n   ";
        let (start, end) = whole_lines(only, 0, "fn b() {}".len()).unwrap();
        assert!(end <= only.len());
        let mut kept = only.to_owned();
        kept.replace_range(start..end, "");
        assert_eq!(kept, "   ");
    }

    #[test]
    fn adjacent_spans_before_closing_brace_do_not_corrupt_or_panic() {
        // Two adjacent deletions at the end of a block are merged cleanly.
        let text = "impl A {\n    fn keep() {}\n\n    fn dead1() {}\n\n    fn dead2() {}\n}\n";
        let d1_from = text.find("fn dead1").unwrap();
        let (s1, e1) = whole_lines(text, d1_from, d1_from + "fn dead1() {}".len()).unwrap();
        let d2_from = text.find("fn dead2").unwrap();
        let (s2, e2) = whole_lines(text, d2_from, d2_from + "fn dead2() {}".len()).unwrap();
        let sp1 = Span {
            file: "a.rs".to_owned(),
            from: s1,
            to: e1,
            text: None,
        };
        let sp2 = Span {
            file: "a.rs".to_owned(),
            from: s2,
            to: e2,
            text: None,
        };
        let mut spans = [&sp1, &sp2];
        assert_eq!(
            apply_spans(text, &mut spans),
            "impl A {\n    fn keep() {}\n}\n"
        );

        // A replacement ending right before a closing-block deletion never has its range crossed.
        let text2 = "impl A {\n    fn a() {}\n\n    fn b() {}\n}\n";
        let b_start = text2.find("    fn b").unwrap();
        let rep = Span {
            file: "a.rs".to_owned(),
            from: text2.find("fn a").unwrap(),
            to: b_start,
            text: Some("fn a_new() {}\n\n".to_owned()),
        };
        let del = Span {
            file: "a.rs".to_owned(),
            from: b_start,
            to: text2.rfind("}\n").unwrap(),
            text: None,
        };
        let mut spans2 = [&rep, &del];
        assert_eq!(
            apply_spans(text2, &mut spans2),
            "impl A {\n    fn a_new() {}\n\n}\n"
        );
    }

    #[test]
    fn a_definition_that_shares_its_line_stays() {
        let text = "struct A; struct B;\n";
        let from = text.find("struct B").unwrap_or(0);
        assert_eq!(whole_lines(text, from, text.len() - 1), None);
    }

    #[test]
    fn a_failed_or_outdated_write_changes_no_file() {
        let root = std::env::temp_dir().join(format!("korsai-fix-write-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let old = "fn a() {}\n".to_owned();
        let texts = |text: &str| {
            BTreeMap::from(["a.rs", "b.rs"].map(|file| (file.to_owned(), text.to_owned())))
        };
        let originals = texts(&old);
        let edits = EditedSources::new(texts("fn b() {}\n"));
        std::fs::write(root.join("a.rs"), &old).unwrap();
        std::fs::write(root.join("b.rs"), "fn edited_meanwhile() {}\n").unwrap();
        let outdated = write(&root, &originals, &edits);
        let after_outdated = std::fs::read_to_string(root.join("a.rs")).unwrap();

        std::fs::write(root.join("b.rs"), &old).unwrap();
        let read_only = |on: bool| {
            let mut permissions = std::fs::metadata(root.join("b.rs")).unwrap().permissions();
            permissions.set_readonly(on);
            std::fs::set_permissions(root.join("b.rs"), permissions).unwrap();
        };
        read_only(true);
        let failed = write(&root, &originals, &edits);
        let after_failed = std::fs::read_to_string(root.join("a.rs")).unwrap();
        read_only(false);
        let written = write(&root, &originals, &edits);
        let after_written = std::fs::read_to_string(root.join("b.rs")).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert!(outdated.unwrap_err().to_string().contains("b.rs changed"));
        assert_eq!(after_outdated, old);
        let failed = failed.unwrap_err().to_string();
        assert!(failed.contains("cannot write"), "{failed}");
        // The read-only file never lost its text, so there is nothing to put back.
        assert!(!failed.contains("could not be put back"), "{failed}");
        assert_eq!(after_failed, old);
        written.unwrap();
        assert_eq!(after_written, "fn b() {}\n");
    }
}
