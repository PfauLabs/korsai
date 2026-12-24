//! Code of a function that a `cfg` switches off, which the tree does not have.

use std::collections::{BTreeSet, HashMap};

use rustc_lexer::{FrontmatterAllowed, TokenKind};
use rustc_middle::ty::TyCtxt;
use rustc_span::Span;

use korsai::wire::{CodeKind, StableHash};

use super::tree::{Labels, Tree};

/// A hash of the `cfg`s inside the body at `span`, whose tree is `tree`, and of the code that is
/// off there; names of locals count by where they first are. None without a `cfg`.
pub(super) fn hash(tcx: TyCtxt<'_>, labels: &Labels<'_>, tree: &Tree, span: Span) -> Option<u64> {
    let text = tcx.sess.source_map().span_to_snippet(span).ok()?;
    if !text.contains("#[cfg") {
        return None;
    }
    let mut seen = Seen::default();
    seen.collect(labels, tree, span);
    let tokens = tokens(&text);
    let mut numbers: HashMap<&str, usize> = HashMap::new();
    let mut hash = StableHash::new();
    let mut at = 0;
    while at < tokens.len() {
        let Some(after) = gate_end(tokens.get(at..).unwrap_or_default()) else {
            at += 1;
            continue;
        };
        let code = at + after;
        for token in tokens.get(at..code).into_iter().flatten() {
            hash = hash.field(token.text.as_bytes());
        }
        let end = code + piece_length(tokens.get(code..).unwrap_or_default());
        let piece = tokens.get(code..end).unwrap_or_default();
        let is_on = match (piece.first(), piece.last()) {
            (Some(first), Some(last)) => {
                seen.starts.range(first.start..=last.start).next().is_some()
            }
            _ => true,
        };
        if is_on {
            // The tree has it, and the gates in it are next.
            at = code;
            continue;
        }
        for token in piece {
            if seen.names.contains(token.text) {
                let next = numbers.len();
                let number = *numbers.entry(token.text).or_insert(next);
                hash = hash.bytes(&number.to_le_bytes());
            } else {
                hash = hash.field(token.text.as_bytes());
            }
        }
        at = end;
    }
    Some(hash.finish())
}

/// What the tree has: where its nodes start, from the start of the body, and names of locals.
#[derive(Default)]
struct Seen {
    starts: BTreeSet<u32>,
    names: BTreeSet<String>,
}

impl Seen {
    fn collect(&mut self, labels: &Labels<'_>, tree: &Tree, body: Span) {
        if body.contains(tree.span) {
            self.starts.insert((tree.span.lo() - body.lo()).0);
        }
        if labels.kind(tree.label) == CodeKind::Binding {
            self.names.insert(labels.text(tree.label).to_owned());
        }
        for kid in &tree.kids {
            self.collect(labels, kid, body);
        }
    }
}

struct Token<'a> {
    text: &'a str,
    start: u32,
}

/// The tokens of the code without comments and white space.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut start = 0;
    let mut tokens = Vec::new();
    for token in rustc_lexer::tokenize(text, FrontmatterAllowed::No) {
        let end = start + token.len;
        let is_blank = matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        );
        if !is_blank && let Some(text) = text.get(start as usize..end as usize) {
            tokens.push(Token { text, start });
        }
        start = end;
    }
    tokens
}

/// The number of tokens of the `#[cfg(..)]` that `tokens` start with.
fn gate_end(tokens: &[Token<'_>]) -> Option<usize> {
    let mut texts = tokens.iter().map(|token| token.text);
    if texts.next() != Some("#") || texts.next() != Some("[") || texts.next() != Some("cfg") {
        return None;
    }
    tokens
        .iter()
        .position(|token| token.text == "]")
        .map(|end| end + 1)
}

/// The number of tokens of the statement, arm or argument that `tokens` start with.
fn piece_length(tokens: &[Token<'_>]) -> usize {
    let mut depth = 0_u32;
    for (at, token) in tokens.iter().enumerate() {
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" if depth == 0 => return at,
            ")" | "]" => depth -= 1,
            "}" => {
                depth -= 1;
                let goes_on = tokens
                    .get(at + 1)
                    .is_some_and(|next| matches!(next.text, "else" | "." | "?" | ";" | ","));
                if depth == 0 && !goes_on {
                    return at + 1;
                }
            }
            ";" | "," if depth == 0 => return at + 1,
            _ => {}
        }
    }
    tokens.len()
}
