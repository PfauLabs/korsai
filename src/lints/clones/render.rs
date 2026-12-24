//! Code trees as text, for the places where two copies differ.

use super::names::{is_method, short_path, short_type};
use super::tree::{NodeIndex, Tree};
use crate::wire::{CodeKind, SILENT_BORROW};

/// Longer code is cut: a finding names a place, it does not reprint it.
const LONGEST: usize = 60;

pub fn render(tree: &Tree<'_>, index: NodeIndex) -> String {
    let mut out = String::new();
    write(tree, index, &mut out);
    let line = out.trim();
    let cut: String = line.chars().take(LONGEST).collect();
    if cut.len() < line.len() {
        format!("{}..", cut.trim_end())
    } else {
        cut
    }
}

/// The code as an argument of a call. None unless it is made of locals, fields and literals alone:
/// other text leaves things out.
pub fn exact(tree: &Tree<'_>, index: NodeIndex) -> Option<String> {
    let is_exact = |at| match tree.kind(at) {
        CodeKind::Local | CodeKind::Field | CodeKind::Unary | CodeKind::Borrow => true,
        // Of a long one the facts have a hash.
        CodeKind::Literal => !tree.text(at).contains("\"#"),
        // Of another path only the end is rendered, which can be the name of something else.
        CodeKind::Build => {
            tree.kids(at).is_empty()
                && ["core::option::Option::", "core::result::Result::"]
                    .iter()
                    .any(|path| tree.text(at).starts_with(path))
        }
        _ => false,
    };
    let text = render(tree, index);
    (tree.within(index).all(is_exact) && !text.ends_with("..")).then_some(text)
}

/// Whether the text of `parent` around that of its child would tear the child apart.
fn needs_parentheses(tree: &Tree<'_>, parent: NodeIndex, kid: NodeIndex, is_first: bool) -> bool {
    let is_before_dot = match tree.kind(parent) {
        CodeKind::Field | CodeKind::Try | CodeKind::Await => true,
        CodeKind::Index | CodeKind::CallValue => is_first,
        CodeKind::Call => is_first && is_method(tree.text(parent)),
        _ => false,
    };
    match tree.kind(kid) {
        CodeKind::Unary | CodeKind::Borrow => is_before_dot && tree.text(kid) != SILENT_BORROW,
        CodeKind::Binary | CodeKind::Cast | CodeKind::Closure => match tree.kind(parent) {
            CodeKind::Unary | CodeKind::Borrow | CodeKind::Cast => true,
            // `a + b + c`
            CodeKind::Binary => !(is_first && tree.label(parent) == tree.label(kid)),
            _ => is_before_dot,
        },
        _ => false,
    }
}

/// The text of a node around the texts of its children.
struct Frame {
    before: String,
    /// What goes between two children; the last one stands for all that follow.
    between: Vec<String>,
    after: String,
}

fn frame(before: impl Into<String>, between: &[&str], after: impl Into<String>) -> Frame {
    Frame {
        before: before.into(),
        between: between.iter().map(|&text| text.to_owned()).collect(),
        after: after.into(),
    }
}

fn write(tree: &Tree<'_>, index: NodeIndex, out: &mut String) {
    if out.len() > LONGEST * 4 {
        out.push_str("..");
        return;
    }
    let kids = tree.kids(index);
    let Frame {
        before,
        between,
        after,
    } = frame_of(tree, index, kids.len());
    out.push_str(&before);
    let mut separators = between.iter();
    let mut separator = "";
    for (at, kid) in kids.into_iter().enumerate() {
        if at > 0 {
            separator = separators.next().map_or(separator, String::as_str);
            out.push_str(separator);
        }
        let is_torn = needs_parentheses(tree, index, kid, at == 0);
        out.push_str(if is_torn { "(" } else { "" });
        write(tree, kid, out);
        out.push_str(if is_torn { ")" } else { "" });
    }
    out.push_str(&after);
}

fn frame_of(tree: &Tree<'_>, index: NodeIndex, kids: usize) -> Frame {
    let text = tree.text(index);
    match tree.kind(index) {
        CodeKind::Local => frame(
            tree.local(index).map_or("", |local| tree.local_name(local)),
            &[],
            "",
        ),
        CodeKind::Literal => frame(literal(text), &[], ""),
        CodeKind::Constant | CodeKind::FunctionPath => frame(short_path(text), &[""], ""),
        CodeKind::Call if is_method(text) => {
            let name = text.rsplit("::").next().unwrap_or(text);
            // `Config::default()`: nothing goes in but the type.
            let is_of_type = tree
                .kids(index)
                .first()
                .is_some_and(|&first| tree.kind(first) == CodeKind::TypeArgument);
            if is_of_type && kids == 1 {
                return frame("", &[], format!("::{name}()"));
            }
            match kids {
                0 => frame(format!("{name}()"), &[], ""),
                1 => frame("", &[], format!(".{name}()")),
                _ => frame("", &[&format!(".{name}("), ", "], ")"),
            }
        }
        CodeKind::Call => frame(format!("{}(", short_path(text)), &[", "], ")"),
        CodeKind::CallValue if kids == 1 => frame("", &[], "()"),
        CodeKind::CallValue => frame("", &["(", ", "], ")"),
        CodeKind::Build => {
            let is_struct = tree
                .kids(index)
                .first()
                .is_some_and(|&first| tree.kind(first) == CodeKind::FieldInit);
            in_brackets(short_path(text), kids, is_struct)
        }
        CodeKind::FieldInit => frame(format!("{text}: "), &[], ""),
        CodeKind::Field => frame(
            "",
            &[],
            format!(".{}", text.rsplit('.').next().unwrap_or(text)),
        ),
        CodeKind::Index => frame("", &["["], "]"),
        CodeKind::Borrow if text == SILENT_BORROW => frame("", &[], ""),
        CodeKind::Borrow if text != "&" => frame(format!("{text} "), &[], ""),
        CodeKind::Binding | CodeKind::Unary | CodeKind::Borrow => frame(text, &[], ""),
        CodeKind::Binary | CodeKind::AssignOp => frame("", &[&format!(" {text} ")], ""),
        CodeKind::Assign => frame("", &[" = "], ""),
        CodeKind::Try => frame("", &[], "?"),
        CodeKind::Await => frame("", &[], ".await"),
        CodeKind::Cast => frame("", &[], format!(" as {}", short_type(tree.ty_text(index)))),
        CodeKind::TypeArgument => frame(short_type(tree.ty_text(index)), &[], ""),
        CodeKind::Return => frame("return ", &[], ""),
        CodeKind::Break => frame("break ", &[], ""),
        CodeKind::Continue => frame("continue", &[], ""),
        CodeKind::Let | CodeKind::LetCondition => frame("let ", &[" = "], ""),
        CodeKind::LetElse => frame("let ", &[" = ", " else { "], " }"),
        CodeKind::If => frame("if ", &[" { ", " } else { "], " }"),
        CodeKind::Match => frame("match ", &[" { ", ", "], " }"),
        CodeKind::Arm if text == "if" => frame("", &[" if ", " => "], ""),
        CodeKind::Arm => frame("", &[" => "], ""),
        CodeKind::For => frame("for ", &[" in ", " { "], " }"),
        CodeKind::While => frame("while ", &[" { "], " }"),
        CodeKind::Loop => frame("loop { ", &[], " }"),
        CodeKind::Unsafe => frame("unsafe { ", &[], " }"),
        CodeKind::Block if kids == 0 => frame("{}", &[], ""),
        CodeKind::Block => frame("", &["; "], ""),
        CodeKind::Closure if kids < 2 => frame("|| ", &[], ""),
        CodeKind::Closure => {
            let mut between = vec![", "; kids - 2];
            between.push("| ");
            frame("|", &between, "")
        }
        CodeKind::Sequence if text == "()" => frame("(", &[", "], ")"),
        CodeKind::Sequence => frame("[", &[", "], "]"),
        CodeKind::Macro => {
            let path = text.split('#').next().unwrap_or(text);
            frame(format!("{}!(", short_path(path)), &[", "], ")")
        }
        CodeKind::Item => frame(text.split('#').next().unwrap_or(text), &[], ""),
        CodeKind::Pattern => pattern(text, kids),
        _ => frame("", &[" "], ""),
    }
}

/// `path`, `path(..)` or `path { .. }`.
fn in_brackets(path: String, kids: usize, is_struct: bool) -> Frame {
    if kids == 0 {
        frame(path, &[], "")
    } else if is_struct {
        frame(path + " { ", &[", "], " }")
    } else {
        frame(path + "(", &[", "], ")")
    }
}

fn pattern(text: &str, kids: usize) -> Frame {
    if text == "|" {
        frame("", &[" | "], "")
    } else if let Some((low, high)) = text.split_once("Included=") {
        // `0..=9`
        let end = |text: &str| literal(text.trim_start_matches('='));
        frame(format!("{}..={}", end(low), end(high)), &[], "")
    } else if let Some(value) = text.strip_prefix('=') {
        frame(literal(value), &[], "")
    } else if let Some((path, _)) = text.split_once(['(', '{', '[']) {
        in_brackets(short_path(path), kids, text.contains('{'))
    } else if text.contains("::") {
        frame(short_path(text), &[], "")
    } else if text == "_" || text.is_empty() {
        frame(text, &[], "")
    } else {
        // `ref`, `mut`, or the name of a field.
        frame(format!("{text} "), &[" @ "], "")
    }
}

/// A literal from the text of its label, whose start says what it is.
fn literal(text: &str) -> String {
    if let Some(string) = text.strip_prefix('"') {
        format!("{string:?}")
    } else if let Some(string) = text.strip_prefix("b\"") {
        format!("b\"{}\"", string.as_bytes().escape_ascii())
    } else if let Some(string) = text.strip_prefix("c\"") {
        format!("c{string:?}")
    } else if let Some(Ok(byte)) = text.strip_prefix("b'").map(str::parse::<u8>) {
        format!("b'{}'", byte.escape_ascii())
    } else if let Some(char) = text.strip_prefix('\'').and_then(|text| text.chars().next()) {
        format!("{char:?}")
    } else {
        text.to_owned()
    }
}
