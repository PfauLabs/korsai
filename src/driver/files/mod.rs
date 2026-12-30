use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use rustc_lexer::{FrontmatterAllowed, TokenKind};
use rustc_middle::ty::TyCtxt;
use rustc_span::source_map::{FileLoader as _, SourceMap};
use rustc_span::{BytePos, FileName, RemapPathScopeComponents, SourceFile, Span, Symbol};

use korsai::wire::{LineCount, edit_variable};

mod edits;
pub mod left_out;
mod reads;

pub use edits::EditedFiles;
pub use reads::FileReads;

struct CachedFile {
    abs: Option<PathBuf>,
    rel: Option<String>,
}

/// Per-crate cache of canonicalized file paths and workspace-relative paths, keyed by
/// `SourceFile::start_pos`, so `fs::canonicalize` runs at most once per `SourceFile` across
/// all passes.
pub struct FilePathCache {
    ws_root: PathBuf,
    reads: FileReads,
    files: RefCell<HashMap<BytePos, CachedFile>>,
}

impl FilePathCache {
    pub fn new(ws_root: &Path, reads: FileReads) -> Self {
        Self {
            ws_root: ws_root.to_path_buf(),
            reads,
            files: RefCell::new(HashMap::new()),
        }
    }

    fn with_cached<R>(&self, file: &SourceFile, f: impl FnOnce(&CachedFile) -> R) -> R {
        let mut map = self.files.borrow_mut();
        let entry = map
            .entry(file.start_pos)
            .or_insert_with(|| self.resolve_file(&file.name));
        f(entry)
    }

    fn resolve_file(&self, name: &FileName) -> CachedFile {
        let FileName::Real(real) = name else {
            return CachedFile {
                abs: None,
                rel: None,
            };
        };
        // The metadata of a crate compiled with `--remap-path-prefix` keeps no local path. A name
        // passed relative stays relative to the workspace root (or Bazel execroot), where the driver runs.
        let Some(raw) = real.local_path().or_else(|| {
            let written = real.path(RemapPathScopeComponents::DIAGNOSTICS);
            written.is_relative().then_some(written)
        }) else {
            return CachedFile {
                abs: None,
                rel: None,
            };
        };
        let canonical = self.reads.canonicalize(raw);
        if let Some(canon) = &canonical
            && let Some(rel) = relative_path(&self.ws_root, canon)
        {
            return CachedFile {
                abs: Some(canon.clone()),
                rel: Some(rel),
            };
        }
        // In symlinked sandboxes (e.g. Bazel's execroot), `canonicalize` resolves outside the
        // sandbox root; keep relative paths lexically anchored under `ws_root`.
        if raw.is_relative() {
            let lexical = normalize_lexical(&self.ws_root.join(raw));
            if let Some(rel) = relative_path(&self.ws_root, &lexical) {
                return CachedFile {
                    abs: Some(lexical),
                    rel: Some(rel),
                };
            }
        }
        CachedFile {
            abs: Some(canonical.unwrap_or_else(|| raw.to_path_buf())),
            rel: None,
        }
    }

    pub fn abs_path(&self, file: &SourceFile) -> Option<PathBuf> {
        self.with_cached(file, |entry| entry.abs.clone())
    }

    pub fn rel_path(&self, file: &SourceFile) -> Option<String> {
        self.with_cached(file, |entry| entry.rel.clone())
    }

    pub fn is_in_ws_root(&self, file: &SourceFile) -> bool {
        self.with_cached(file, |entry| entry.rel.is_some())
    }

    pub fn is_in_dir(&self, file: &SourceFile, dir: &Path) -> bool {
        self.with_cached(file, |entry| {
            entry.abs.as_deref().is_some_and(|p| p.starts_with(dir))
        })
    }

    /// Makes the edited text of every workspace file the unit read part of Cargo's freshness
    /// check for it. Call it after expansion, which reads the last file, and before rustc
    /// writes the dep-info.
    pub fn track_edits(&self, tcx: TyCtxt<'_>) {
        let mut env_depinfo = tcx.sess.env_depinfo.lock();
        for file in tcx.sess.source_map().files().iter() {
            if file.is_imported() {
                continue;
            }
            if let Some(file) = self.rel_path(file) {
                env_depinfo.insert(edit_entry(&file));
            }
        }
    }

    /// Makes the file at `path`, which rustc does not read, part of Cargo's freshness check
    /// too, with its edited text.
    pub fn track_unloaded(&self, tcx: TyCtxt<'_>, path: &Path) {
        if let Some(path) = path.to_str() {
            tcx.sess.file_depinfo.lock().insert(Symbol::intern(path));
        }
        if let Some(file) = self.relative(path) {
            tcx.sess.env_depinfo.lock().insert(edit_entry(&file));
        }
    }

    /// [`Self::stats`] of the text that rustc read, where it still has it.
    pub fn stats_of(&self, file: &SourceFile, path: &Path) -> (LineCount, bool) {
        file.src
            .as_ref()
            .map_or_else(|| self.stats(path), |text| file_stats(text))
    }

    /// The production lines of the file at `path`, and whether its header says it is generated.
    fn stats(&self, path: &Path) -> (LineCount, bool) {
        self.text(path)
            .map_or_else(|| (LineCount::default(), false), |text| file_stats(&text))
    }

    /// The text of the file at `path`, as the compiler would read it.
    pub fn text(&self, path: &Path) -> Option<String> {
        let bytes = self.reads.read_binary_file(path).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Whether a file that rustc does not look for is at `path`. A directory there can become one.
    pub fn is_file(&self, tcx: TyCtxt<'_>, path: &Path) -> bool {
        let exists = self.reads.file_exists(path);
        if exists && !path.is_file() {
            self.track_unloaded(tcx, path);
            self.reads.distrust(path);
            return false;
        }
        exists
    }

    pub fn relative(&self, path: &Path) -> Option<String> {
        relative_path(&self.ws_root, path)
    }

    /// The real file `span` starts in (canonical path and workspace-relative path), if it has one.
    pub fn span_file_paths(
        &self,
        source_map: &SourceMap,
        span: Span,
    ) -> (Option<PathBuf>, Option<String>) {
        let file = source_map.lookup_source_file(span.lo());
        self.with_cached(&file, |entry| (entry.abs.clone(), entry.rel.clone()))
    }

    /// File (relative to `ws_root`, `None` outside it), line and 1-based column of `span`, at the
    /// macro call site for code a macro expanded.
    pub fn span_location(&self, tcx: TyCtxt<'_>, span: Span) -> (Option<String>, u32, u32) {
        let loc = tcx
            .sess
            .source_map()
            .lookup_char_pos(span.source_callsite().lo());
        let file = self.rel_path(&loc.file);
        (file, one_based(loc.line), one_based(loc.col.0 + 1))
    }
}

/// The variable that names the edited text of `file`, and its value.
fn edit_entry(file: &str) -> (Symbol, Option<Symbol>) {
    let name = edit_variable(file);
    let value = std::env::var(&name).ok();
    (Symbol::intern(&name), value.as_deref().map(Symbol::intern))
}

/// Resolves `.` and `..` segments lexically without touching the filesystem or following
/// symlinks (so sandboxed build roots like Bazel's `execroot` stay inside the workspace root).
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir | Component::CurDir) | None => {
                    out.push(component);
                }
            },
            other => out.push(other),
        }
    }
    out
}

pub fn relative_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

pub fn span_line_count(source_map: &SourceMap, span: Span) -> LineCount {
    if let Ok(snippet) = source_map.span_to_snippet(span) {
        return count_prod_lines(&snippet);
    }
    let lo = source_map.lookup_char_pos(span.lo());
    let hi = source_map.lookup_char_pos(span.hi());
    LineCount {
        code: hi.line.saturating_sub(lo.line) + 1,
        ..LineCount::default()
    }
}

/// Counts the lines of `text` outside doc comments.
pub fn count_prod_lines(text: &str) -> LineCount {
    let mut lines = LineCount::default();
    let mut in_block_doc = false;
    for (line, has_code) in text.lines().zip(lines_with_code(text)) {
        let trimmed = line.trim_start();
        if in_block_doc {
            if trimmed.contains("*/") {
                in_block_doc = false;
            }
            continue;
        }
        if trimmed.starts_with("///") || trimmed.starts_with("//!") {
            continue;
        }
        if trimmed.starts_with("/**") || trimmed.starts_with("/*!") {
            if !trimmed[3..].contains("*/") {
                in_block_doc = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            lines.blank += 1;
        } else if has_code {
            lines.code += 1;
        } else {
            lines.comment += 1;
        }
    }
    lines
}

/// For each line of `text`, whether a token other than whitespace and comments is on it.
fn lines_with_code(text: &str) -> Vec<bool> {
    let mut has_code = vec![false; text.lines().count()];
    let mut line = 0usize;
    let mut offset = 0usize;
    for token in rustc_lexer::tokenize(text, FrontmatterAllowed::No) {
        let end = offset + usize::try_from(token.len).unwrap_or(0);
        let last = line + text.get(offset..end).unwrap_or("").matches('\n').count();
        offset = end;
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) && let Some(touched) = has_code.get_mut(line..=last)
        {
            touched.fill(true);
        }
        line = last;
    }
    has_code
}

fn file_stats(text: &str) -> (LineCount, bool) {
    // rustc drops a byte order mark too; the lexer alone takes it for code.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines = count_prod_lines(text);
    let generated = text.lines().take(10).any(|line| {
        let trimmed = line.trim();
        let is_comment = trimmed.starts_with("//") || trimmed.starts_with("/*");
        if !is_comment {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        lower.contains("@generated")
            || lower.contains("do not edit")
            || lower.contains("do not modify")
            || lower.contains("automatically generated")
            || lower.contains("auto-generated")
            || lower.contains("generated by ")
            || lower.contains("generated with ")
            || lower.contains("code generated ")
            || lower.contains("this is a generated file")
    });
    (lines, generated)
}

/// Source text split into its code and its comments.
pub struct SplitSource {
    pub code: String,
    pub comments: String,
}

/// Splits Rust source into its code and its comments using `rustc_lexer`, so strings, raw
/// strings, char literals and nested block comments are handled accurately.
pub fn split_comments(text: &str) -> SplitSource {
    let mut code = String::with_capacity(text.len());
    let mut comments = String::new();
    let mut offset = 0usize;
    for token in rustc_lexer::tokenize(text, FrontmatterAllowed::No) {
        let len = usize::try_from(token.len).unwrap_or(0);
        let end = offset + len;
        let slice = text.get(offset..end).unwrap_or("");
        offset = end;
        match token.kind {
            TokenKind::LineComment { .. } => {
                comments.push_str(slice.strip_prefix("//").unwrap_or(slice));
                comments.push('\n');
            }
            TokenKind::BlockComment { terminated, .. } => {
                let inner = slice.strip_prefix("/*").unwrap_or(slice);
                let inner = if terminated {
                    inner.strip_suffix("*/").unwrap_or(inner)
                } else {
                    inner
                };
                comments.push_str(inner);
                comments.push('\n');
                code.push(' ');
            }
            _ => code.push_str(slice),
        }
    }
    SplitSource { code, comments }
}

/// The code of `span` (its macro call site for an expansion) on one line: comments go,
/// whitespace runs become one space, a line that starts a method call (`.unwrap()`) joins the
/// one before it, and text longer than `max` characters is cut with `…`. `None` without
/// source.
pub fn one_line(tcx: TyCtxt<'_>, span: Span, max: usize) -> Option<String> {
    let text = tcx
        .sess
        .source_map()
        .span_to_snippet(span.source_callsite())
        .ok()?;
    let code = split_comments(&text).code;
    let mut flat = String::with_capacity(code.len());
    for line in code.lines() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        if !flat.is_empty() && !first.starts_with(['.', '?']) {
            flat.push(' ');
        }
        flat.push_str(first);
        for word in words {
            flat.push(' ');
            flat.push_str(word);
        }
    }
    if let Some((cut, _)) = flat.char_indices().nth(max) {
        flat.truncate(cut);
        flat.truncate(flat.trim_end().len());
        flat.push('…');
    }
    Some(flat)
}

/// The source of `span` on one line, shortened to at most 40 characters; `..` when the source
/// is not available (a span in another crate's macro).
pub fn short_snippet(tcx: TyCtxt<'_>, span: Span) -> String {
    let Ok(text) = tcx
        .sess
        .source_map()
        .span_to_snippet(span.source_callsite())
    else {
        return "..".to_owned();
    };
    let mut flat = String::with_capacity(text.len().min(40));
    for word in text.split_whitespace() {
        if !flat.is_empty() {
            flat.push(' ');
        }
        flat.push_str(word);
    }
    if flat.chars().nth(40).is_some()
        && let Some((cutoff, _)) = flat.char_indices().nth(37)
    {
        flat.truncate(cutoff);
        flat.push_str("...");
    }
    flat
}

/// Where `span` ends, at its macro call site for an expansion: its last line and the
/// 1-based column after its last character.
pub fn span_end(tcx: TyCtxt<'_>, span: Span) -> (u32, u32) {
    let loc = tcx
        .sess
        .source_map()
        .lookup_char_pos(span.source_callsite().hi());
    (one_based(loc.line), one_based(loc.col.0 + 1))
}

/// A 1-based source position as `u32`, saturating and never 0.
pub fn one_based(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX).max(1)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use korsai::wire::LineCount;

    use super::{count_prod_lines, file_stats, normalize_lexical, split_comments};

    #[test]
    fn normalize_lexical_resolves_dots_without_following_symlinks() {
        assert_eq!(
            normalize_lexical(Path::new("/execroot/_main/./crates/a/../b/src/lib.rs")),
            PathBuf::from("/execroot/_main/crates/b/src/lib.rs")
        );
        assert_eq!(
            normalize_lexical(Path::new("/a/../../b")),
            PathBuf::from("/b")
        );
        assert_eq!(
            normalize_lexical(Path::new("../a/./b/..")),
            PathBuf::from("../a")
        );
    }

    #[test]
    fn prod_lines_are_told_apart_by_what_they_hold() {
        let src = concat!(
            "//! crate docs\n",
            "\n",
            "// plain\n",
            "/* block\n",
            "   \n",
            "   end */\n",
            "/// item docs\n",
            "fn f() { // trailing\n",
            "    /* before */ g();\n",
            "    let s = \"\n",
            "// in a string\n",
            "\";\n",
            "}\n",
        );
        assert_eq!(
            count_prod_lines(src),
            LineCount {
                code: 6,
                blank: 2,
                comment: 3
            }
        );
        assert_eq!(
            count_prod_lines(&src.replace('\n', "\r\n")),
            count_prod_lines(src)
        );
    }

    #[test]
    fn a_byte_order_mark_does_not_change_the_stats_of_a_file() {
        for src in [
            "// comment\nfn f() {}\n",
            "//! docs\nfn f() {}\n",
            "// @generated\nfn f() {}\n",
        ] {
            assert_eq!(file_stats(&format!("\u{feff}{src}")), file_stats(src));
        }
    }

    #[test]
    fn split_comments_preserves_urls_raw_strings_and_nested_blocks() {
        let src = concat!(
            "let url = \"https://example.com/a/*b*/\"; // real line comment\n",
            "let raw = r#\"// not a comment /* also not */\"#;\n",
            "let ch = '/'; /* outer /* inner */ still comment */ let x = 1;\n",
        );
        let split = split_comments(src);
        assert!(split.code.contains("\"https://example.com/a/*b*/\""));
        assert!(
            split
                .code
                .contains("r#\"// not a comment /* also not */\"#")
        );
        assert!(split.code.contains("let x = 1;"));
        assert!(!split.code.contains("real line comment"));
        assert!(!split.code.contains("still comment"));
        assert!(split.comments.contains("real line comment"));
        assert!(split.comments.contains("outer /* inner */ still comment"));
        assert!(!split.comments.contains("example.com"));
        assert!(!split.comments.contains("not a comment"));
    }
}
