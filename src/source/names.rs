use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{Cfg, Gate, regions};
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
    let any_build = |predicate: &str| match Cfg::of_unit(BTreeSet::new()).production(predicate) {
        Gate::Test => Gate::Test,
        Gate::Compiled | Gate::LeftOut => Gate::Compiled,
    };
    let mut names = BTreeSet::new();
    let mut at = 0;
    for tests in regions(text, &any_build) {
        collect(text.get(at..tests.from).unwrap_or_default(), &mut names);
        at = tests.to;
    }
    collect(text.get(at..).unwrap_or_default(), &mut names);
    names
}

fn collect(text: &str, names: &mut BTreeSet<NameUse>) {
    /// What introduces the name after it.
    const DEFINE: [&str; 11] = [
        "fn", "struct", "enum", "union", "trait", "type", "const", "static", "mod", "let", "mut",
    ];
    const STANDARD: [&str; 3] = ["std", "core", "alloc"];
    let clean = code_only(text);
    let tokens = tokens(&clean);
    let locals: BTreeSet<&str> = tokens
        .windows(3)
        .filter_map(|words| match words {
            ["let", "mut", name, ..] | ["let", name, ..] => Some(*name),
            _ => None,
        })
        .collect();
    let mut in_standard = false;
    for (at, &token) in tokens.iter().enumerate() {
        let before = |back: usize| at.checked_sub(back).and_then(|at| tokens.get(at)).copied();
        if !is_name(token) {
            continue;
        }
        if before(1) != Some("::") {
            in_standard = STANDARD.contains(&token);
        }
        // `name: value` is a field, a parameter or a binding.
        if in_standard
            || tokens.get(at + 1) == Some(&":")
            || before(1).is_some_and(|word| DEFINE.contains(&word))
        {
            continue;
        }
        // `let size = size();` still calls a function.
        let is_local = locals.contains(token) && tokens.get(at + 1) != Some(&"(");
        let name = token.to_owned();
        names.insert(match before(1) {
            Some(".") => NameUse::Member(name),
            Some("::") => match before(2) {
                Some(owner) if is_name(owner) => NameUse::In(owner.to_owned(), name),
                Some(">") => NameUse::InType(name),
                _ => NameUse::Bare(name),
            },
            _ if is_local => continue,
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
