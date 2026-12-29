//! Minimal lexical scanner for Rust source: separates code from line comments,
//! nested block comments, normal/raw/byte/C string literals, and char literals.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Piece {
    Code,
    LineComment,
    BlockComment,
    Literal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) kind: Piece,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) struct Scanner<'a> {
    text: &'a str,
    at: usize,
    prev_ident: bool,
}

impl<'a> Scanner<'a> {
    #[must_use]
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            prev_ident: false,
        }
    }

    #[must_use]
    pub(crate) fn from_offset(text: &'a str, at: usize) -> Self {
        let prev_ident = text
            .get(..at)
            .and_then(|before| before.chars().next_back())
            .is_some_and(is_ident_continue);
        Self {
            text,
            at,
            prev_ident,
        }
    }
}

impl Iterator for Scanner<'_> {
    type Item = Span;

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.text.get(self.at..)?;
        if rest.is_empty() {
            return None;
        }
        if let Some((kind, len)) = non_code_span(rest, self.prev_ident) {
            let start = self.at;
            self.at += len;
            self.prev_ident = false;
            return Some(Span {
                kind,
                start,
                end: self.at,
            });
        }
        let start = self.at;
        while let Some(rest) = self.text.get(self.at..) {
            if rest.is_empty() {
                break;
            }
            if self.at > start && non_code_span(rest, self.prev_ident).is_some() {
                break;
            }
            let Some(ch) = rest.chars().next() else {
                break;
            };
            self.at += ch.len_utf8();
            self.prev_ident = is_ident_continue(ch);
        }
        Some(Span {
            kind: Piece::Code,
            start,
            end: self.at,
        })
    }
}

/// Yields `(byte_offset, char)` for every character in `Piece::Code` starting at `from`.
pub(crate) fn code_chars(text: &str, from: usize) -> impl Iterator<Item = (usize, char)> + '_ {
    Scanner::from_offset(text, from)
        .filter(|span| span.kind == Piece::Code)
        .flat_map(move |span| {
            text.get(span.start..span.end)
                .unwrap_or("")
                .char_indices()
                .map(move |(offset, ch)| (span.start + offset, ch))
        })
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn non_code_span(rest: &str, prev_ident: bool) -> Option<(Piece, usize)> {
    if rest.starts_with("//") {
        let len = rest.find('\n').unwrap_or(rest.len());
        return Some((Piece::LineComment, len));
    }
    if rest.starts_with("/*") {
        return Some((Piece::BlockComment, block_comment_len(rest)));
    }
    if !prev_ident {
        if let Some(len) = raw_string_len(rest) {
            return Some((Piece::Literal, len));
        }
        if (rest.starts_with("b\"") || rest.starts_with("c\""))
            && let Some(tail) = rest.get(1..)
        {
            return Some((Piece::Literal, 1 + string_literal_len(tail)));
        }
        if rest.starts_with("b'")
            && let Some(tail) = rest.get(1..)
            && let Some(len) = char_literal_len(tail)
        {
            return Some((Piece::Literal, 1 + len));
        }
    }
    if rest.starts_with('"') {
        return Some((Piece::Literal, string_literal_len(rest)));
    }
    if rest.starts_with('\'')
        && let Some(len) = char_literal_len(rest)
    {
        return Some((Piece::Literal, len));
    }
    None
}

/// Length of a nested Rust block comment starting with `/*`.
fn block_comment_len(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let mut depth = 1usize;
    let mut i = 2usize;
    while i + 1 < bytes.len() {
        match (bytes.get(i), bytes.get(i + 1)) {
            (Some(b'/'), Some(b'*')) => {
                depth += 1;
                i += 2;
            }
            (Some(b'*'), Some(b'/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    rest.len()
}

/// Length of a normal double-quoted string literal starting with `"`.
pub(crate) fn string_literal_len(rest: &str) -> usize {
    let mut escaped = false;
    for (at, c) in rest.char_indices().skip(1) {
        match c {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => return at + 1,
            _ => escaped = false,
        }
    }
    rest.len()
}

/// Length of a raw string literal (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`),
/// or `None` if `rest` does not begin with one (including raw identifiers like `r#type`).
fn raw_string_len(rest: &str) -> Option<usize> {
    let prefix_len = if rest.starts_with("br") || rest.starts_with("cr") {
        2
    } else if rest.starts_with('r') {
        1
    } else {
        return None;
    };
    let bytes = rest.as_bytes();
    let mut hashes = 0usize;
    let mut pos = prefix_len;
    while bytes.get(pos) == Some(&b'#') {
        hashes += 1;
        pos += 1;
    }
    if bytes.get(pos) != Some(&b'"') {
        return None;
    }
    pos += 1;
    while pos < bytes.len() {
        if bytes.get(pos) == Some(&b'"') {
            let close_end = pos + 1 + hashes;
            if bytes
                .get(pos + 1..close_end)
                .is_some_and(|slice| slice.iter().all(|&b| b == b'#'))
            {
                return Some(close_end);
            }
        }
        pos += 1;
    }
    Some(rest.len())
}

/// Length of a Rust character literal starting with `'`, or `None` for a lifetime/label.
fn char_literal_len(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices().skip(1);
    let (_, first) = chars.next()?;
    if first == '\'' || first == '\n' || first == '\r' {
        return None;
    }
    if first == '\\' {
        let (_, esc) = chars.next()?;
        if esc == 'x' {
            let (_, d1) = chars.next()?;
            let (_, d2) = chars.next()?;
            let (end, close) = chars.next()?;
            return (d1.is_ascii_hexdigit() && d2.is_ascii_hexdigit() && close == '\'')
                .then_some(end + 1);
        }
        if esc == 'u' {
            let (_, open) = chars.next()?;
            if open != '{' {
                return None;
            }
            let mut hex_count = 0usize;
            for (_, c) in chars.by_ref() {
                if c == '}' {
                    let (end, close) = chars.next()?;
                    return (hex_count > 0 && close == '\'').then_some(end + 1);
                }
                if c.is_ascii_hexdigit() {
                    hex_count += 1;
                } else if c != '_' {
                    return None;
                }
            }
            return None;
        }
        let (end, close) = chars.next()?;
        return (close == '\'').then_some(end + 1);
    }
    let (end, close) = chars.next()?;
    (close == '\'').then_some(end + 1)
}

#[cfg(test)]
mod tests {
    use super::{Piece, Scanner};

    fn collect(src: &str) -> Vec<(Piece, &str)> {
        Scanner::new(src)
            .map(|span| (span.kind, &src[span.start..span.end]))
            .collect()
    }

    #[test]
    fn scans_strings_escapes_chars_raw_strings_and_nested_comments() {
        assert_eq!(
            collect(r#"let s = "\\"; // hi"#),
            vec![
                (Piece::Code, "let s = "),
                (Piece::Literal, r#""\\""#),
                (Piece::Code, "; "),
                (Piece::LineComment, "// hi"),
            ]
        );
        assert_eq!(
            collect(r#"let q = '"'; let e = '\''; fn f<'a>() {}"#),
            vec![
                (Piece::Code, "let q = "),
                (Piece::Literal, "'\"'"),
                (Piece::Code, "; let e = "),
                (Piece::Literal, r"'\''"),
                (Piece::Code, "; fn f<'a>() {}"),
            ]
        );
        assert_eq!(
            collect(r##"let r = br#"a " b "#; let k = r#type;"##),
            vec![
                (Piece::Code, "let r = "),
                (Piece::Literal, r##"br#"a " b "#"##),
                (Piece::Code, "; let k = r#type;"),
            ]
        );
        assert_eq!(
            collect("/* outer /* inner */ still */ code"),
            vec![
                (Piece::BlockComment, "/* outer /* inner */ still */"),
                (Piece::Code, " code"),
            ]
        );
    }
}
