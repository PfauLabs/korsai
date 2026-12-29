use std::collections::BTreeSet;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::{Cfg, Gate, item_end, matching, regions};
use crate::source::scan::code_chars;

/// How code that the build leaves out names something.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NameUse {
    /// `name`
    Bare(String),
    /// `value.name`
    Member(String),
    /// `owner::name`
    In(String, String),
    /// `<Type as Trait>::name`
    InType(String),
}

impl NameUse {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Bare(name) | Self::Member(name) | Self::In(_, name) | Self::InType(name) => name,
        }
    }
}

/// What `text`, which some other build compiles, names outside its tests. Names that it
/// defines or binds itself and paths into the standard library are not among them.
#[must_use]
pub fn production_names(text: &str) -> BTreeSet<NameUse> {
    let mut names = BTreeSet::new();
    let mut at = 0;
    for tests in test_stretches(text) {
        collect(text.get(at..tests.start).unwrap_or_default(), &mut names);
        at = at.max(tests.end);
    }
    collect(text.get(at..).unwrap_or_default(), &mut names);
    names
}

/// The code in `text` that only builds for tests have, in order.
pub(super) fn test_stretches(text: &str) -> Vec<Range<usize>> {
    let no_build = Cfg::of_unit(BTreeSet::new());
    let judge = |predicate: &str| match no_build.production(predicate) {
        Gate::Test => Gate::Test,
        Gate::Compiled | Gate::LeftOut | Gate::Possible => Gate::Possible,
    };
    let mut found: Vec<Range<usize>> = regions(text, &judge)
        .into_iter()
        .map(|region| region.from..region.to)
        .collect();
    for (start, _) in code_chars(text, 0).filter(|&(_, ch)| ch == '#') {
        if let Some(close) = matching(text, start + 1)
            && is_test_attribute(text.get(start..=close).unwrap_or_default())
        {
            found.push(start..item_end(text, close + 1));
        }
    }
    found.sort_by_key(|tests| (tests.start, tests.end));
    found
}

/// `#[test]`, `#[tokio::test(..)]`, `#[rstest]`
pub(super) fn is_test_attribute(attribute: &str) -> bool {
    attribute.strip_prefix("#[").is_some_and(|rest| {
        let path = rest.split(['(', ']', '=']).next().unwrap_or_default();
        let name = path.rsplit("::").next().unwrap_or_default().trim();
        matches!(name, "test" | "rstest" | "bench")
    })
}

fn collect(text: &str, names: &mut BTreeSet<NameUse>) {
    /// What introduces the name after it.
    const DEFINE: [&str; 9] = [
        "fn", "struct", "enum", "union", "trait", "type", "const", "static", "mod",
    ];
    const STANDARD: [&str; 3] = ["std", "core", "alloc"];
    let clean = code_only(text);
    let tokens = tokens(&clean);
    let mut in_standard = false;
    // Each local with the depth of its block, and whether its `let` has ended.
    let mut locals: Vec<(&str, usize, bool)> = Vec::new();
    let mut depth = 0usize;
    for (at, &token) in tokens.iter().enumerate() {
        let before = |back: usize| at.checked_sub(back).and_then(|at| tokens.get(at)).copied();
        let after = tokens.get(at + 1).copied();
        match token {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                locals.retain(|&(_, at, _)| at <= depth);
            }
            ";" => {
                for (_, at, ended) in &mut locals {
                    *ended |= *at == depth;
                }
            }
            _ => {}
        }
        if !is_name(token) {
            continue;
        }
        if before(1) != Some("::") {
            in_standard = STANDARD.contains(&token);
        }
        // Not the `Some` of `let Some(name)`.
        if matches!(before(1), Some("let" | "mut")) && matches!(after, Some("=" | ":" | ";")) {
            locals.push((token, depth, false));
            continue;
        }
        // `name: value` is a field, a parameter or a binding.
        if in_standard || after == Some(":") || before(1).is_some_and(|word| DEFINE.contains(&word))
        {
            continue;
        }
        let name = token.to_owned();
        names.insert(match before(1) {
            Some(".") => NameUse::Member(name),
            Some("::") => match before(2) {
                Some(owner) if is_name(owner) => NameUse::In(owner.to_owned(), name),
                Some(">") => NameUse::InType(name),
                _ => NameUse::Bare(name),
            },
            _ if locals
                .iter()
                .any(|&(local, _, ended)| ended && local == token) =>
            {
                continue;
            }
            _ => NameUse::Bare(name),
        });
    }
}

fn is_name(token: &str) -> bool {
    token
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
}

/// The words of `code`, `::`, `..` and its other characters one by one.
fn tokens(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = code;
    while let Some(first) = rest.chars().next() {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let len = if word(first) {
            rest.find(|c| !word(c)).unwrap_or(rest.len())
        } else if rest.starts_with("::") || rest.starts_with("..") {
            2
        } else {
            first.len_utf8()
        };
        let Some((token, after)) = rest.split_at_checked(len) else {
            break;
        };
        if !first.is_whitespace() {
            out.push(token);
        }
        rest = after;
    }
    out
}

/// `text` without string and character literals and comments, each replaced by a space.
pub(crate) fn code_only(text: &str) -> String {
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
pub(crate) fn identifiers(text: &str) -> Vec<String> {
    code_only(text)
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| word.chars().next().is_some_and(|c| !c.is_ascii_digit()))
        .map(str::to_owned)
        .collect()
}
