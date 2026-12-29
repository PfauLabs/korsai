//! Source text without a compiler: its lexical pieces, and the code that a build leaves out,
//! which `#[cfg(..)]`, `cfg_if!` and `cfg_select!` drop before rustc looks at it.

mod files;
mod names;
pub(crate) mod scan;

use std::collections::BTreeSet;

use self::scan::{Piece, Scanner, code_chars, string_literal_len};

pub use files::{ModuleFile, TestModules, module_files};
pub use names::{NameUse, production_names};
pub(crate) use names::{code_only, identifiers};
use names::{is_test_attribute, test_stretches};

/// What a `#[cfg(predicate)]` does with its code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// The build has it.
    Compiled,
    /// The build leaves it out, and another one has it.
    LeftOut,
    /// Only builds for tests have it.
    Test,
    /// Some build has it. That rules out none of the other branches of a choice.
    Possible,
}

/// What rustc's `cfg` holds for a build: lines as `rustc --print cfg` writes them (`unix`,
/// `target_os="linux"`).
pub struct Cfg {
    set: BTreeSet<String>,
    /// Whether `set` also has the features. If not, no one knows which are on.
    features: Features,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Features {
    InSet,
    All,
    Unknown,
}

/// Predicates that hold only for tools that test or prove code.
const TEST_TOOLS: [&str; 7] = [
    "test", "doctest", "loom", "shuttle", "miri", "kani", "fuzzing",
];

impl Cfg {
    /// The `cfg` of one compiler run, features included.
    #[must_use]
    pub const fn of_unit(set: BTreeSet<String>) -> Self {
        Self {
            set,
            features: Features::InSet,
        }
    }

    /// The `cfg` of a target, for a build with every feature on or with features that no one
    /// knows.
    pub(crate) const fn of_target(set: BTreeSet<String>, all_features: bool) -> Self {
        Self {
            set,
            features: if all_features {
                Features::All
            } else {
                Features::Unknown
            },
        }
    }

    /// Whether the build leaves out code under `predicate` both with tests and without them.
    pub(crate) fn leaves_out(&self, predicate: &str) -> bool {
        let tokens = tokens(predicate);
        [true, false].into_iter().all(|test| {
            let atom = |atom: Atom<'_>| match atom {
                Atom::Name("test") => Some(test),
                _ => self.atom(atom),
            };
            holds(&tokens, &mut 0, &atom) != Some(true)
        })
    }

    /// What a build without tests does with code under `predicate`.
    #[must_use]
    pub fn production(&self, predicate: &str) -> Gate {
        let tokens = tokens(predicate);
        if holds(&tokens, &mut 0, &|atom| self.atom(atom)) == Some(true) {
            return Gate::Compiled;
        }
        let for_tests = |atom: Atom<'_>| match atom {
            Atom::Name(name) if TEST_TOOLS.contains(&name) => Some(false),
            _ => None,
        };
        if holds(&tokens, &mut 0, &for_tests) == Some(false) {
            Gate::Test
        } else {
            Gate::LeftOut
        }
    }

    /// `test` is only in the set of a build for tests.
    fn atom(&self, atom: Atom<'_>) -> Option<bool> {
        match atom {
            Atom::Name(name) => Some(self.set.contains(name)),
            Atom::Value("feature", _) if self.features == Features::All => Some(true),
            Atom::Value("feature", _) if self.features == Features::Unknown => None,
            Atom::Value(name, value) => Some(self.set.contains(&format!("{name}={value}"))),
        }
    }
}

#[derive(Clone, Copy)]
enum Atom<'a> {
    Name(&'a str),
    /// The value has its quotes.
    Value(&'a str, &'a str),
}

/// The value of the predicate at `tokens[*at]`, or `None` when it cannot be told.
fn holds(
    tokens: &[&str],
    at: &mut usize,
    atom: &impl Fn(Atom<'_>) -> Option<bool>,
) -> Option<bool> {
    let &name = tokens.get(*at)?;
    *at += 1;
    match tokens.get(*at).copied() {
        Some("(") => {
            *at += 1;
            let mut values = Vec::new();
            while tokens.get(*at).is_some_and(|&token| token != ")") {
                values.push(holds(tokens, at, atom));
                if tokens.get(*at).is_some_and(|&token| token == ",") {
                    *at += 1;
                }
            }
            *at += 1;
            match name {
                "all" if values.contains(&Some(false)) => Some(false),
                "all" => values.iter().all(|&v| v == Some(true)).then_some(true),
                "any" if values.contains(&Some(true)) => Some(true),
                "any" => values.iter().all(|&v| v == Some(false)).then_some(false),
                "not" => values.first().copied().flatten().map(|v| !v),
                _ => None,
            }
        }
        Some("=") => {
            let &value = tokens.get(*at + 1)?;
            *at += 2;
            atom(Atom::Value(name, value))
        }
        // `_` is the last arm of a `cfg_select!`.
        _ if matches!(name, "true" | "_") => Some(true),
        _ if name == "false" => Some(false),
        _ => atom(Atom::Name(name)),
    }
}

/// The words, string literals (with their quotes) and punctuation of a `cfg` predicate.
fn tokens(predicate: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = predicate;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = rest.get(c.len_utf8()..).unwrap_or("");
            continue;
        }
        let len = if c == '"' {
            string_literal_len(rest)
        } else if c.is_alphanumeric() || c == '_' {
            rest.char_indices()
                .find(|&(_, ch)| !(ch.is_alphanumeric() || ch == '_'))
                .map_or(rest.len(), |(idx, _)| idx)
        } else {
            c.len_utf8()
        };
        if let Some(token) = rest.get(..len) {
            out.push(token);
        }
        rest = rest.get(len..).unwrap_or("");
    }
    out
}

/// A stretch of source text that the build does not compile.
#[derive(Debug, PartialEq, Eq)]
pub struct Region {
    pub from: usize,
    pub to: usize,
    /// [`Gate::LeftOut`] or [`Gate::Test`].
    pub gate: Gate,
    /// The modules it declares whose bodies are in files of their own.
    pub modules: Vec<ModuleFile>,
}

/// The stretches of `text` that `judge`, which tells what becomes of code under a predicate,
/// drops. None lies in another.
pub fn regions(text: &str, judge: &impl Fn(&str) -> Gate) -> Vec<Region> {
    let mut scan = Regions {
        text,
        judge,
        modules: Vec::new(),
        found: Vec::new(),
    };
    let mut next = scan.next_gate(0);
    if next.is_some() {
        scan.modules = files::declarations(text);
    }
    while let Some(at) = next {
        let at = scan.step(at);
        next = scan.next_gate(at);
    }
    scan.found.sort_by_key(|region| region.from);
    scan.found
}

struct Regions<'a, J> {
    text: &'a str,
    judge: &'a J,
    modules: Vec<ModuleFile>,
    /// Also has the branches of a `cfg_if!` or `cfg_select!` that lie ahead.
    found: Vec<Region>,
}

const SELECT: &str = "cfg_select!";

impl<J: Fn(&str) -> Gate> Regions<'_, J> {
    fn slice(&self, from: usize, to: usize) -> &str {
        self.text.get(from..to).unwrap_or_default()
    }

    fn starts(&self, at: usize, with: &str) -> bool {
        self.text
            .get(at..)
            .is_some_and(|rest| rest.starts_with(with))
    }

    /// The next `#[cfg..` or `cfg_select!` in code from `from` on.
    fn next_gate(&self, from: usize) -> Option<usize> {
        Scanner::from_offset(self.text, from)
            .filter(|span| span.kind == Piece::Code)
            .find_map(|span| {
                self.slice(span.start, span.end)
                    .match_indices(['#', 'c'])
                    .map(|(at, _)| span.start + at)
                    .find(|&at| {
                        ["#[cfg(", "#![cfg(", "#[cfg_attr(", SELECT]
                            .iter()
                            .any(|gate| self.starts(at, gate))
                    })
            })
    }

    /// Handles the gate at `start`; the scan goes on where it returns.
    fn step(&mut self, start: usize) -> usize {
        if let Some(known) = self
            .found
            .iter()
            .find(|region| (region.from..region.to).contains(&start))
        {
            return known.to;
        }
        let open = start
            + self
                .slice(start, self.text.len())
                .find(['(', '!'])
                .unwrap_or(0);
        if self.starts(start, SELECT) {
            self.select(open + 1);
            return open + 1;
        }
        if self.starts(start, "#![cfg(") {
            return self.inner(start, open + "![cfg".len());
        }
        let Some(close) = matching(self.text, open) else {
            return open;
        };
        if self.starts(start, "#[cfg_attr(") {
            self.attribute(start, open + 1, close);
            return close;
        }
        let Some((bracket, _)) = code_chars(self.text, close).find(|&(_, ch)| ch == ']') else {
            return close;
        };
        let item = bracket + 1;
        let gate = (self.judge)(self.slice(open + 1, close));
        if gate == Gate::Possible {
            return item;
        }
        if gate == Gate::Compiled {
            // `if #[cfg(..)] { .. } else { .. }` of `cfg_if!`: the build has this branch only.
            if self.slice(0, start).trim_end().ends_with(" if")
                || self.slice(0, start).trim_end().ends_with("{if")
                || self.slice(0, start).trim_end().ends_with("\nif")
            {
                self.other_branches(item_end(self.text, item));
            }
            return item;
        }
        let end = item_end(self.text, item);
        self.push(start, end, gate);
        end.max(item)
    }

    /// `#![cfg(..)]` at `start`, which gates the module around it: a file, or a block in one.
    fn inner(&mut self, start: usize, open: usize) -> usize {
        let Some(close) = matching(self.text, open) else {
            return open;
        };
        let gate = (self.judge)(self.slice(open + 1, close));
        if !matches!(gate, Gate::LeftOut | Gate::Test) {
            return close;
        }
        let mut blocks = Vec::new();
        for (at, ch) in code_chars(self.text, 0).take_while(|&(at, _)| at < start) {
            match ch {
                '{' => blocks.push(at),
                '}' => {
                    blocks.pop();
                }
                _ => {}
            }
        }
        let (from, to) = blocks.last().map_or((0, self.text.len()), |&block| {
            let end = matching(self.text, block).unwrap_or(self.text.len());
            (block + 1, end)
        });
        self.found
            .retain(|region| region.to <= from || to <= region.from);
        self.push(from, to, gate);
        to
    }

    fn push(&mut self, from: usize, to: usize, gate: Gate) {
        // `#[test] #[cfg(windows)] fn check() {}`
        let before = self.slice(0, from).trim_end();
        let is_test = before.ends_with(']')
            && before
                .rfind("#[")
                .is_some_and(|at| is_test_attribute(self.slice(at, from)));
        self.found.push(Region {
            from,
            to,
            gate: if is_test { Gate::Test } else { gate },
            modules: self
                .modules
                .iter()
                .filter(|module| (from..to).contains(&module.at))
                .cloned()
                .collect(),
        });
    }

    /// The `else` branches of a `cfg_if!` that follow a taken one, which ends at `end`.
    fn other_branches(&mut self, mut end: usize) {
        let from = end;
        while let Some((at, _)) = code_chars(self.text, end).find(|(_, ch)| !ch.is_whitespace())
            && self.starts(at, "else")
        {
            end = item_end(self.text, at + "else".len());
        }
        if end > from {
            self.push(from, end, Gate::LeftOut);
        }
    }

    /// The arms that a `cfg_select!`, whose name ends at `from`, does not take.
    fn select(&mut self, from: usize) {
        let Some((open, _)) = code_chars(self.text, from).find(|(_, ch)| !ch.is_whitespace())
        else {
            return;
        };
        let Some(close) = matching(self.text, open) else {
            return;
        };
        let mut at = open + 1;
        let mut taken = false;
        while let Some(arrow) = arrow(self.text, at).filter(|&arrow| arrow < close) {
            let predicate = self.slice(at, arrow).trim_start_matches([',', ' ', '\n']);
            let gate = if taken {
                Gate::LeftOut
            } else {
                (self.judge)(predicate)
            };
            let end = item_end(self.text, arrow + 2).min(close);
            match gate {
                Gate::Compiled => taken = true,
                Gate::Possible => {}
                Gate::LeftOut | Gate::Test => self.push(arrow + 2, end, gate),
            }
            at = end;
        }
    }

    /// `#[cfg_attr(windows, path = "windows.rs")] mod imp;`, between the parentheses.
    fn attribute(&mut self, start: usize, from: usize, close: usize) {
        let mut depth = 0_i32;
        let comma = code_chars(self.text, from).find(|&(_, ch)| {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            ch == ',' && depth == 0
        });
        if let Some((comma, _)) = comma.filter(|&(comma, _)| comma < close)
            && (self.judge)(self.slice(from, comma)) == Gate::LeftOut
            && let Some((_, path)) = self.slice(comma + 1, close).split_once("path")
            && let Some(path) = files::assigned(path)
            && let Some(module) = self.modules.iter().find(|module| module.at > close)
        {
            let module = ModuleFile {
                path: Some(path),
                ..module.clone()
            };
            self.found.push(Region {
                from: start,
                to: close,
                gate: Gate::LeftOut,
                modules: vec![module],
            });
        }
    }
}

/// The `)`, `]` or `}` that closes the bracket at `open`.
fn matching(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0_i32;
    for (at, c) in code_chars(text, open) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// The first `=>` from `from` on.
fn arrow(text: &str, from: usize) -> Option<usize> {
    code_chars(text, from)
        .zip(code_chars(text, from).skip(1))
        .find(|&((_, first), (_, second))| first == '=' && second == '>')
        .map(|((at, _), _)| at)
}

/// Where the item, statement, field or arm that starts at `from` ends: after its first
/// top-level `{ .. }`, or at its `;` or `,`, or where its enclosing block closes. A comma
/// between generic arguments (`fn a<T, U>`, `Result<(), E>`) does not end it, and nothing but
/// the `;` ends a `let`.
fn item_end(text: &str, from: usize) -> usize {
    let is_let = text
        .get(from..)
        .is_some_and(|rest| rest.trim_start().starts_with("let "));
    let mut depth = 0_i32;
    let mut angles = 0_i32;
    let mut previous = ' ';
    for (at, c) in code_chars(text, from) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 {
                    return at;
                }
                if depth == 0 && c == '}' && !is_let {
                    return at + 1;
                }
            }
            '<' if depth == 0 => angles += 1,
            // Not the arrow of `->` or `=>`.
            '>' if depth == 0 && !matches!(previous, '-' | '=') => angles = (angles - 1).max(0),
            ';' if depth == 0 => return at + 1,
            ',' if depth == 0 && angles == 0 && !is_let => return at + 1,
            _ => {}
        }
        previous = c;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::{Cfg, Gate, NameUse, Region, production_names, regions};

    fn mac() -> Cfg {
        Cfg::of_target(
            ["unix", "target_os=\"macos\"", "debug_assertions"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            false,
        )
    }

    fn modules(region: &Region) -> Vec<(String, Option<String>)> {
        region
            .modules
            .iter()
            .map(|module| (module.name.clone(), module.path.clone()))
            .collect()
    }

    fn left_out(text: &str) -> Vec<Region> {
        let cfg = mac();
        regions(text, &|predicate| {
            if cfg.leaves_out(predicate) {
                Gate::LeftOut
            } else {
                Gate::Compiled
            }
        })
    }

    #[test]
    fn predicates_are_told_against_the_build() {
        let active = mac();
        for (predicate, out) in [
            ("unix", false),
            ("windows", true),
            ("target_os = \"macos\"", false),
            ("any(target_os = \"linux\", target_os = \"android\")", true),
            ("all(unix, not(target_os = \"macos\"))", true),
            ("test", false),
            ("not(test)", false),
            ("all(test, windows)", true),
            ("feature = \"gui\"", true),
            ("not(feature = \"gui\")", true),
            ("any(unix, feature = \"gui\")", false),
        ] {
            assert_eq!(active.leaves_out(predicate), out, "{predicate}");
        }
    }

    #[test]
    fn left_out_code_is_found_and_built_code_is_not() {
        let text = "fn a() {}\n#[cfg(target_os = \"linux\")]\nfn b() { c(\"}\") }\n#[cfg(test)]\nmod tests {}\n#[cfg(unix)]\nfn u() {}\n#[cfg(windows)]\nmod win;\n";
        let found: Vec<&str> = left_out(text)
            .iter()
            .map(|region| text.get(region.from..region.to).unwrap_or_default())
            .collect();
        assert_eq!(
            found,
            [
                "#[cfg(target_os = \"linux\")]\nfn b() { c(\"}\") }",
                "#[cfg(windows)]\nmod win;"
            ]
        );
        assert_eq!(
            left_out(text).get(1).map(modules),
            Some(vec![("win".to_owned(), None)])
        );
    }

    #[test]
    fn ignores_cfg_inside_comments_and_raw_strings_and_handles_nested_block_comments() {
        let text = concat!(
            "// #![cfg(windows)]\n",
            "/* outer /* #[cfg(windows)] */ #![cfg(windows)] */\n",
            "const DOC: &str = r#\"#![cfg(windows)]\n#[cfg(windows)]\nfn fake() {}\"#;\n",
            "#[cfg(windows)]\n",
            "fn real() { let s = r#\"}\"#; /* /* } */ */ }\n",
        );
        let found: Vec<&str> = left_out(text)
            .iter()
            .map(|region| text.get(region.from..region.to).unwrap_or_default())
            .collect();
        assert_eq!(
            found,
            ["#[cfg(windows)]\nfn real() { let s = r#\"}\"#; /* /* } */ */ }"]
        );
    }

    #[test]
    fn a_gated_statement_ends_at_its_semicolon() {
        let text = "fn a() {\n    #[cfg(windows)]\n    set(PROBE);\n    other();\n}\n";
        let found: Vec<&str> = left_out(text)
            .iter()
            .map(|region| text.get(region.from..region.to).unwrap_or_default())
            .collect();
        assert_eq!(found, ["#[cfg(windows)]\n    set(PROBE);"]);
    }

    #[test]
    fn commas_of_generic_arguments_do_not_end_a_gated_item() {
        let text = concat!(
            "#[cfg(windows)]\n",
            "fn a<T, U>() -> Result<(), E> where T: Fn(U) -> U { helper() }\n",
            "struct S {\n",
            "    #[cfg(windows)]\n",
            "    map: HashMap<K, V>,\n",
            "    other: u8,\n",
            "}\n",
            "fn b(x: u8) -> u8 { match x {\n",
            "    #[cfg(windows)]\n",
            "    0 => 1,\n",
            "    _ => 2,\n",
            "} }\n",
        );
        let found: Vec<&str> = left_out(text)
            .iter()
            .map(|region| text.get(region.from..region.to).unwrap_or_default())
            .collect();
        assert_eq!(
            found,
            [
                "#[cfg(windows)]\nfn a<T, U>() -> Result<(), E> where T: Fn(U) -> U { helper() }",
                "#[cfg(windows)]\n    map: HashMap<K, V>,",
                "#[cfg(windows)]\n    0 => 1,",
            ]
        );
    }

    #[test]
    fn a_production_build_tells_tests_from_other_builds() {
        let unit = Cfg::of_unit(
            ["unix", "feature=\"gui\""]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        );
        for (predicate, gate) in [
            ("unix", Gate::Compiled),
            ("feature = \"gui\"", Gate::Compiled),
            ("feature = \"cli\"", Gate::LeftOut),
            ("windows", Gate::LeftOut),
            ("not(unix)", Gate::LeftOut),
            ("test", Gate::Test),
            ("all(test, windows)", Gate::Test),
            ("any(test, windows)", Gate::LeftOut),
            ("loom", Gate::Test),
            ("not(test)", Gate::Compiled),
        ] {
            assert_eq!(unit.production(predicate), gate, "{predicate}");
        }
    }

    #[test]
    fn only_one_branch_of_a_choice_is_built() {
        let text = concat!(
            "cfg_if! {\n",
            "    if #[cfg(unix)] { mod a; #[cfg(windows)] fn b() {} }\n",
            "    else if #[cfg(target_os = \"macos\")] { mod c; }\n",
            "    else { mod d; pub use d::run; }\n",
            "}\n",
            "fn e() { cfg_select! {\n",
            "    windows => f(),\n",
            "    unix => { g() }\n",
            "    _ => { h() }\n",
            "} }\n",
        );
        let found: Vec<&str> = left_out(text)
            .iter()
            .map(|region| text.get(region.from..region.to).unwrap_or_default().trim())
            .collect();
        assert_eq!(
            found,
            [
                "#[cfg(windows)] fn b() {}",
                "else if #[cfg(target_os = \"macos\")] { mod c; }\n    else { mod d; pub use d::run; }",
                "f(),",
                "{ h() }",
            ]
        );
    }

    #[test]
    fn modules_of_other_builds_are_found_by_name_and_by_path() {
        let text = concat!(
            "#[cfg(windows)]\n#[path = \"win/imp.rs\"]\nmod imp;\n",
            "#[cfg_attr(unix, path = \"unix.rs\")]\n",
            "#[cfg_attr(windows, path = \"windows.rs\")]\nmod sys;\n",
        );
        let found: Vec<_> = left_out(text).iter().flat_map(modules).collect();
        assert_eq!(
            found,
            [("imp", "win/imp.rs"), ("sys", "windows.rs")]
                .map(|(name, path)| (name.to_owned(), Some(path.to_owned())))
        );
    }

    #[test]
    fn a_gated_let_ends_at_its_semicolon() {
        let text = "fn a() { #[cfg(windows)] let b = if c { 1 } else { d() }; e(); }";
        let found = left_out(text);
        assert_eq!(found.len(), 1);
        assert!(
            found
                .iter()
                .all(|region| text.get(region.to..) == Some(" e(); }"))
        );
    }

    #[test]
    fn an_inner_attribute_gates_the_module_around_it() {
        let text = "fn a() {}\nmod win {\n    #![cfg(windows)]\n    fn b() {}\n}\nfn c() {}\n";
        let found = left_out(text);
        assert_eq!(found.len(), 1);
        assert!(found.iter().all(|region| {
            let code = text.get(region.from..region.to).unwrap_or_default();
            code.contains("fn b") && !code.contains("fn a") && !code.contains("fn c")
        }));
        assert_eq!(left_out("#![cfg(windows)]\nfn a() {}\n").len(), 1);
    }

    #[test]
    fn names_of_every_production_branch_count_and_those_of_tests_do_not() {
        let text = concat!(
            "cfg_if! { if #[cfg(windows)] { fn run() { first(); } } else { fn run() { second(); } } }\n",
            "fn pick() { cfg_select! { unix => { third() } _ => { fourth() } } }\n",
            "fn local() { let fifth = fifth; register(fifth); }\n",
            "fn shadow() { let gone = 1; gone.max(2); }\n",
            "fn nested() { let sixth = { let n = 1; sixth }; register(sixth); }\n",
            "fn block() { { let seventh = 1; } seventh(); }\n",
            "fn pattern() { let Pair(a, b) = pair; }\n",
            "#[tokio::test(flavor = \"multi_thread\")]\nasync fn t() { only_in_tests(); }\n",
            "#[test]\n#[should_panic]\nfn u() { only_in_tests(); }\n",
        );
        let names = production_names(text);
        let has = |name: &str| names.contains(&NameUse::Bare(name.to_owned()));
        for name in [
            "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "Pair",
        ] {
            assert!(has(name), "{name}");
        }
        assert!(!has("only_in_tests") && !has("gone"));
    }

    #[test]
    fn names_tell_what_they_belong_to() {
        let text = concat!(
            "#[cfg(windows)]\nfn open(path: &Path) -> Handle {\n",
            "    let size = clock.slept() + Clock::new() + crate::win::LIMIT;\n",
            "    let mut width = width(); resize(size, width);\n",
            "    <Clock as Tick>::tick(std::fs::read(\"in_text\"));\n",
            "}\n",
            "#[cfg(test)]\nmod tests { fn t() { only_in_tests(); } }\n",
        );
        let names = production_names(text);
        for name in [
            NameUse::Member("slept".to_owned()),
            NameUse::In("Clock".to_owned(), "new".to_owned()),
            NameUse::In("win".to_owned(), "LIMIT".to_owned()),
            NameUse::InType("tick".to_owned()),
            NameUse::Bare("Handle".to_owned()),
            NameUse::Bare("width".to_owned()),
        ] {
            assert!(names.contains(&name), "{name:?}");
        }
        for absent in ["open", "path", "size", "read", "in_text", "only_in_tests"] {
            assert!(!names.iter().any(|name| matches!(name, NameUse::Bare(n) | NameUse::Member(n) | NameUse::InType(n) | NameUse::In(_, n) if n == absent)), "{absent}");
        }
    }
}
