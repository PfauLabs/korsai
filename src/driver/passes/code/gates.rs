//! Code of a function that a `cfg` switches off, which the tree does not have.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rustc_lexer::{FrontmatterAllowed, TokenKind};
use rustc_middle::ty::TyCtxt;
use rustc_span::{BytePos, Span};

use korsai::wire::{CodeKind, StableHash};

use super::tree::{LabelId, Labels, Tree};

/// A hash of the `cfg`s inside the body at `span`, whose tree is `tree`, and of the code that is
/// off there, where a local of the tree counts by its type and its place among the locals of that
/// type. None without a `cfg`.
pub(super) fn hash(tcx: TyCtxt<'_>, labels: &Labels<'_>, tree: &Tree, span: Span) -> Option<u64> {
    let text = tcx.sess.source_map().span_to_snippet(span).ok()?;
    if !text.contains("cfg") {
        return None;
    }
    let mut seen = Seen::default();
    seen.collect(labels, tree, span);
    let tokens = tokens(&text);
    let mut has_gate = false;
    let mut hash = StableHash::new();
    let mut at = 0;
    while at < tokens.len() {
        let Some(after) = gate_end(tokens.get(at..).unwrap_or_default()) else {
            at += 1;
            continue;
        };
        has_gate = true;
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
            hash = match seen.local(token.text, span.lo() + BytePos(token.start)) {
                Some((ty, place)) => hash
                    .field(labels.text(ty).as_bytes())
                    .bytes(&place.to_le_bytes()),
                None => hash.field(token.text.as_bytes()),
            };
        }
        at = end;
    }
    has_gate.then(|| hash.finish())
}

/// A type, and how many locals of it are bound earlier.
type Local = (LabelId, u32);

/// What the tree has: where its nodes start, from the start of the body, and its locals by name
/// and by where they are bound.
#[derive(Default)]
struct Seen {
    starts: BTreeSet<u32>,
    locals: HashMap<String, BTreeMap<BytePos, Local>>,
    /// How many locals there are of each type.
    counts: HashMap<LabelId, u32>,
}

impl Seen {
    /// The last local called `name` that is bound before `at`.
    fn local(&self, name: &str, at: BytePos) -> Option<Local> {
        let bound = self.locals.get(name)?.range(..at).next_back();
        bound.map(|(_, &local)| local)
    }

    fn collect(&mut self, labels: &Labels<'_>, tree: &Tree, body: Span) {
        if body.contains(tree.span) {
            self.starts.insert((tree.span.lo() - body.lo()).0);
        }
        if labels.kind(tree.label) == CodeKind::Binding {
            let count = self.counts.entry(tree.ty).or_default();
            let name = labels.text(tree.label).to_owned();
            self.locals
                .entry(name)
                .or_default()
                .insert(tree.span.lo(), (tree.ty, *count));
            *count += 1;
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
    let text = |at: usize| tokens.get(at).map_or("", |token| token.text);
    let mut depth = 0_u32;
    // The code whose end is asked for: after attributes, and after the `=>` of an arm.
    let mut start = text(0);
    for (at, token) in tokens.iter().enumerate() {
        match token.text {
            "(" | "[" | "{" => {
                // The braces of `name! { .. }`, or of `macro_rules! name { .. }`.
                if depth == 0 && token.text == "{" && at > 1 {
                    let is_macro = text(at - 1) == "!" || text(at - 2) == "!";
                    start = if is_macro { "{" } else { start };
                }
                depth += 1;
            }
            ")" | "]" | "}" if depth == 0 => return at,
            ")" | "]" => {
                depth -= 1;
                if depth == 0 && start == "#" {
                    start = text(at + 1);
                }
            }
            "}" => {
                depth -= 1;
                let goes_on = matches!(
                    text(at + 1),
                    "else" | "." | "?" | ";" | "," | "=" | "+" | "/" | "%" | "^" | "as"
                );
                if depth == 0 && !goes_on && ends_in_braces(start) {
                    return at + 1;
                }
            }
            ">" if depth == 0 && at > 0 && text(at - 1) == "=" => start = text(at + 1),
            ";" | "," if depth == 0 => return at + 1,
            _ => {}
        }
    }
    tokens.len()
}

/// Whether code that starts with the token needs no `;` or `,` after its last brace.
fn ends_in_braces(start: &str) -> bool {
    start.starts_with('\'')
        || matches!(
            start,
            "{" | "if"
                | "match"
                | "for"
                | "while"
                | "loop"
                | "unsafe"
                | "async"
                | "const"
                | "extern"
                | "fn"
                | "pub"
                | "impl"
                | "mod"
                | "struct"
                | "enum"
                | "union"
                | "trait"
        )
}
