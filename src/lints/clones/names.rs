//! Definition paths and types as a reader knows them.

/// The last names of a definition path. The type of an inherent method is not in the path,
/// whose segment for the impl is `{impl#3}`.
pub fn short_path(path: &str) -> String {
    let names = plain_names(path);
    let short = match names.as_slice() {
        [.., owner, name] if owner.starts_with(char::is_uppercase) => format!("{owner}::{name}"),
        [.., name] => (*name).to_owned(),
        [] => path.to_owned(),
    };
    short.trim_start_matches('~').to_owned()
}

fn plain_names(path: &str) -> Vec<&str> {
    path.split("::")
        // `{impl#3}` and `bin:tool` are not written.
        .filter(|name| !name.starts_with('{') && !name.contains(':'))
        .collect()
}

/// Two paths that end in the same names, each from the last name that tells them apart.
pub fn distinct_paths(a: &str, b: &str) -> (String, String) {
    let (names_a, names_b) = (plain_names(a), plain_names(b));
    let common = names_a
        .iter()
        .rev()
        .zip(names_b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let tail = |names: &[&str]| {
        let skipped = names.len().saturating_sub(common + 1);
        names
            .iter()
            .skip(skipped)
            .copied()
            .collect::<Vec<_>>()
            .join("::")
    };
    (tail(&names_a), tail(&names_b))
}

/// A type without lifetimes and without the allocator that nobody writes.
pub fn plain_type(text: &str) -> String {
    text.replace(", alloc::alloc::Global", "")
        .replace("<'>", "")
        .replace("<', ", "<")
}

/// A type with the last names of its paths, and `T` for a generic parameter.
pub fn short_type(text: &str) -> String {
    let text = plain_type(text);
    let mut out = String::new();
    for part in type_parts(&text) {
        if part.starts_with('$') {
            out.push('T');
        } else if part.contains("::") {
            out.push_str(&short_path(part));
        } else {
            out.push_str(part);
        }
        if matches!(
            part,
            "," | "&mut" | ";" | "dyn" | "impl" | "*const" | "*mut"
        ) {
            out.push(' ');
        }
    }
    // The facts end each part of a tuple in a comma; the tuple of one needs it.
    if text.matches(',').count() > 1 {
        out = out.replace(", )", ")");
    }
    out
}

/// An array type as the slice it can be borrowed as.
pub fn without_length(ty: &str) -> String {
    let mut parts = ty.split("; ");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        match part.split_once(']') {
            Some((_, rest)) => {
                out.push(']');
                out.push_str(rest);
            }
            None => out.push_str(part),
        }
    }
    out
}

/// The names and the punctuation of a type; `&mut` is one of them.
pub fn type_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut braces = 0_u32;
    let pieces = text.split_inclusive(|char| {
        match char {
            '{' => braces += 1,
            '}' => braces = braces.saturating_sub(1),
            _ => {}
        }
        braces == 0 && is_type_punctuation(char)
    });
    for piece in pieces {
        let name = piece.trim_end_matches(is_type_punctuation);
        let mark = piece.strip_prefix(name).unwrap_or("").trim();
        if name == "mut" {
            parts.pop();
            parts.push("&mut");
        } else if !name.is_empty() {
            parts.push(name);
        }
        if !mark.is_empty() {
            parts.push(mark);
        }
    }
    parts
}

fn is_type_punctuation(char: char) -> bool {
    matches!(
        char,
        '<' | '>' | '(' | ')' | '[' | ']' | ',' | '&' | ' ' | ';'
    )
}

/// Whether a value of the type can hold a borrow of another one.
pub fn may_borrow(ty: &str) -> bool {
    ["&", "'", "dyn ", "impl ", "{closure}"]
        .iter()
        .any(|mark| ty.contains(mark))
}

/// Whether a call reads as `value.method(..)`: the callee sits in an impl or a trait and is
/// not named like a constructor. Other functions without `self` read the same, which only
/// matters for looks.
pub fn is_method(text: &str) -> bool {
    if text.starts_with('~') {
        return false;
    }
    let mut names = text.rsplit("::");
    let name = names.next().unwrap_or(text);
    let is_constructor = ["new", "from", "with_capacity"]
        .iter()
        .any(|start| name.starts_with(start));
    let owner = names.next();
    !is_constructor
        && owner.is_some_and(|owner| {
            owner.starts_with("{impl") || owner.starts_with(char::is_uppercase)
        })
}

/// Whether the type surely is `Copy`; the facts do not say it of others.
pub fn is_copy(ty: &str) -> bool {
    let ty = ty
        .strip_prefix("core::option::Option<")
        .and_then(|ty| ty.strip_suffix('>'))
        .unwrap_or(ty);
    is_number(ty)
        || matches!(ty, "bool" | "char" | "()")
        || (ty.starts_with('&') && !ty.starts_with("&mut"))
}

pub fn is_number(ty: &str) -> bool {
    matches!(
        ty,
        "u8" | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

#[cfg(test)]
mod tests {
    use super::{distinct_paths, short_path, short_type, type_parts, without_length};

    #[test]
    fn paths_keep_the_names_that_matter() {
        assert_eq!(short_path("app::store::{impl#2}::load"), "load");
        assert_eq!(short_path("app::store::Kind::Fast"), "Kind::Fast");
        assert_eq!(short_path("~itself"), "itself");
        assert_eq!(
            distinct_paths("app::a::{impl#0}::load", "app::b::load"),
            ("a::load".to_owned(), "b::load".to_owned())
        );
    }

    #[test]
    fn types_are_short() {
        assert_eq!(
            type_parts("&mut a::B<u8, {closure@x y}>"),
            ["&mut", "a::B", "<", "u8", ",", "{closure@x y}", ">"]
        );
        assert_eq!(
            short_type("&mut alloc::vec::Vec<(u8,$0,), alloc::alloc::Global>"),
            "&mut Vec<(u8, T)>"
        );
        assert_eq!(short_type("[u8; 4]"), "[u8; 4]");
        assert_eq!(short_type("a::Slice<'>"), "Slice");
        assert_eq!(short_type("a::Slice<', u8>"), "Slice<u8>");
        assert_eq!(short_type("&dyn a::Read"), "&dyn Read");
        assert_eq!(without_length("&[u8; 8]"), "&[u8]");
        assert_eq!(without_length("Box<[Name; 0]>"), "Box<[Name]>");
    }
}
