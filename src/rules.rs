//! The one table of korsai rules: each entry declares the `Lint` variant and
//! its metadata. Adding a rule is one entry here plus its check in `lints`.

use crate::diagnostic::Error;

const DOCS_BASE: &str = "https://github.com/PfauLabs/korsai/blob/main/docs/rules";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    /// Precise anti-slop rules; their findings are errors.
    Slop,
    /// Opinionated design rules; idiomatic crates trip them, so their findings are warnings.
    Architecture,
}

impl Profile {
    pub const ALL: [Self; 2] = [Self::Slop, Self::Architecture];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Slop => "slop",
            Self::Architecture => "architecture",
        }
    }

    /// Findings of the `slop` rules are errors; the others are warnings.
    #[must_use]
    pub fn severity(self) -> Severity {
        match self {
            Self::Slop => Severity::Error,
            Self::Architecture => Severity::Warning,
        }
    }

    /// Reads a profile name; `all` stands for every profile.
    #[must_use]
    pub fn parse(name: &str) -> Option<&'static [Self]> {
        match name {
            "all" => Some(&Self::ALL),
            "slop" => Some(&[Self::Slop]),
            "architecture" => Some(&[Self::Architecture]),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Rule {
    pub lint: Lint,
    pub name: &'static str,
    pub profile: Profile,
    /// The group the README lists the rule under.
    pub category: &'static str,
    pub summary: &'static str,
    /// What to do about any finding of the rule, for SARIF's rule metadata.
    pub help: &'static str,
}

impl Rule {
    #[must_use]
    pub fn docs(&self) -> String {
        format!("{DOCS_BASE}/{}.md", self.name)
    }

    /// The comment that suppresses a finding of this rule, with the reason left to fill in.
    #[must_use]
    pub fn suppression(&self) -> String {
        format!("// korsai-ignore[{}]: <reason>", self.name)
    }

    /// The comment that suppresses this rule's findings in a whole file.
    #[must_use]
    pub fn file_suppression(&self) -> String {
        format!("// korsai-ignore-file[{}]: <reason>", self.name)
    }
}

macro_rules! rules {
    ($($lint:ident => $name:literal, $profile:ident, $category:ident, $summary:literal, $help:literal;)*) => {
        /// A korsai rule. Variant order is the report order of the JSON output.
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord,
            serde::Serialize, serde::Deserialize,
        )]
        pub enum Lint {
            $($lint),*
        }

        const RULE_TABLE: [Rule; 0 $(+ { let _ = Lint::$lint; 1 })*] = [$(Rule {
            lint: Lint::$lint,
            name: $name,
            profile: Profile::$profile,
            category: $category,
            summary: $summary,
            help: $help,
        }),*];

        /// Every rule, in `Lint` order.
        pub const RULES: &[Rule] = &RULE_TABLE;

        impl Lint {
            #[must_use]
            pub fn rule(self) -> &'static Rule {
                match self {
                    $(Lint::$lint => &RULE_TABLE[Lint::$lint as usize],)*
                }
            }
        }
    };
}

const ERRORS: &str = "Error discipline";
const ASYNC: &str = "Async safety";
const HOLLOW: &str = "Dead & hollow layers";
const STATE: &str = "Architecture & state";
const OWNERSHIP: &str = "Ownership";
const LAYOUT: &str = "Layout";
const TESTS: &str = "Tests";

rules! {
    ModuleCycle => "module-cycle", Architecture, STATE,
        "Circular dependencies between sibling modules within a package.",
        "move the items both modules need into a lower module, or merge the modules, so dependencies point one way";
    Tangle => "tangle", Architecture, STATE,
        "Strongly connected cycles of tightly coupled types and functions spanning modules.",
        "break the cycle: pull the shared core into its own module, or invert one dependency behind a trait or a callback";
    FieldLeak => "field-leak", Architecture, STATE,
        "Struct internals mutated or leaked outside their owning type.",
        "make the field private and give the owning type an operation that does the work, instead of handing out the field or `&mut` to it";
    PassThroughLayer => "pass-through-layer", Architecture, HOLLOW,
        "Types and modules whose public functions mostly just forward to one other layer.",
        "let callers use the layer underneath directly and delete the pass-through, or give the layer real work (validation, caching, transactions, error mapping)";
    WideDirectory => "wide-directory", Architecture, LAYOUT,
        "Directories with more than 15 source files or subdirectories (`max_entries`).",
        "group related files into submodules, or split the directory by responsibility";
    LongFile => "long-file", Architecture, LAYOUT,
        "Non-generated production files longer than 2,000 lines (`max_lines`).",
        "split the file along its responsibilities into submodules";
    WideFile => "wide-file", Architecture, LAYOUT,
        "Files that define more than 15 items for the code outside them (`max_items`).",
        "move each type, with what belongs to it, into a file of its own";
    TimeInTest => "time-in-test", Slop, TESTS,
        "Tests that rely on real wall-clock sleeps or elapsed-time measurements.",
        "use a paused or fake clock (`tokio::time::pause`, `#[tokio::test(start_paused = true)]`, an injected clock) instead of real sleeps and elapsed-time asserts";
    TestOnlyApi => "test-only-api", Slop, TESTS,
        "Library items that exist only for tests: gated by a feature that only dev-dependencies switch on, or `#[cfg(test)]` items that tests of other modules use.",
        "test through the production API, or move the test support into a dev-only crate or a shared `#[cfg(test)]` module";
    SilentError => "silent-error", Slop, ERRORS,
        "Production code that silently discards `Result` errors.",
        "propagate the error with `?`, handle it, or log it; if dropping it is right, suppress the finding and say why";
    BlockingInAsync => "blocking-in-async", Slop, ASYNC,
        "Blocking calls reached directly or transitively from async code.",
        "use the async equivalent (`tokio::fs`, `tokio::time::sleep`, `tokio::process`) or move the blocking work into `spawn_blocking`";
    StringlyError => "stringly-error", Slop, ERRORS,
        "Public functions returning `Result<_, String>`, `&str` or `Cow<str>` errors.",
        "return a typed error (an enum implementing `std::error::Error`) so callers can match on the failure";
    StringlyMatchedError => "stringly-matched-error", Slop, ERRORS,
        "Callers that tell the errors of a workspace function apart by their text: `contains`, `starts_with`, `ends_with`, `==` or a `match` on string literals.",
        "give the function an error enum with a variant for each failure that callers check, and match on the variants instead of the text";
    SingleImplTrait => "single-impl-trait", Slop, HOLLOW,
        "Internal traits with no production implementation, or one and no test double.",
        "delete the unused trait, or use the concrete type until a second implementation or a test double exists";
    UnwiredCode => "unwired-code", Slop, HOLLOW,
        "Production items that no production code uses.",
        "wire the item into production code or delete it with its tests; a bare `#[allow(dead_code)]` only hides dead code";
    LogAndSwallow => "log-and-swallow", Architecture, ERRORS,
        "Errors handled only by logging them, after which the code goes on as if the call had succeeded.",
        "propagate the error with `?` (add context with `.context(..)` or a typed variant) or handle it; if going on is right, say why in a comment in the branch";
    ErrorSourceErasure => "error-source-erasure", Slop, ERRORS,
        "Errors converted to text (`to_string()`, `format!`, `anyhow!(\"{e}\")`) where the target error type could keep them as its source.",
        "keep the error as the source: `.context(..)` / `.with_context(..)` with anyhow, a `#[source]` / `#[from]` field, or pass it on (`std::io::Error::other(e)`)";
    DetachedFallibleTask => "detached-fallible-task", Slop, ASYNC,
        "Spawned tasks and threads whose `Result` output is lost because their handle is dropped.",
        "keep the handle and `.await` or `.join()` it (or hold it in a `JoinSet`), or handle the error inside the task so its output is `()`";
    HeldAcrossAwait => "held-across-await", Slop, ASYNC,
        "Thread-local span guards, synchronous lock guards, `RefCell` borrows, or modeled non-suspendable guards held alive across `.await`.",
        "drop the guard before `.await` (limit it to a sync block `{ ... }`), use `.instrument(span)` for tracing spans, or use an async lock if it must stay locked across `.await`";
    FakeImplementation => "fake-implementation", Slop, HOLLOW,
        "Reachable functions whose body is a placeholder: a constant success value that ignores the parameters, under an \"in a real implementation\" / \"for now\" / TODO comment.",
        "implement the function, or make the placeholder loud (`todo!()`, an error) until it is; a deliberate no-op says so in a comment or its name";
    InertConfigField => "inert-config-field", Slop, HOLLOW,
        "Config fields that are deserialized or parsed from user input but never read.",
        "use the setting where it should take effect, or delete the field (and its documentation) so users cannot set a knob that does nothing";
    ImplAwayFromType => "impl-away-from-type", Architecture, STATE,
        "Inherent impls written outside their type's module, and impls of a workspace trait in a module of neither the type nor the trait.",
        "move the impl into the module of its type (or, for a trait impl, of the trait); if the methods need another module's items, they belong to that module as functions over the type's public API";
    AccessorBesidePubField => "accessor-beside-pub-field", Architecture, STATE,
        "Getters and setters of a field that is visible at least as far as the accessor.",
        "keep one access path: make the field private and keep the accessor, or delete the accessor and let callers use the field";
    SynonymFunction => "synonym-function", Architecture, STATE,
        "Getters of one type that read the same field the same way under different names.",
        "keep one name: delete the other getters and change their callers to the one that stays";
    ShimReexport => "shim-reexport", Architecture, STATE,
        "`pub use` and `pub type` names for another workspace crate's item that no public signature of the crate needs, or that give callers a second path to the item.",
        "delete the re-export and import the item from its own crate where it is used";
    PubWithoutWorkspaceUser => "pub-without-workspace-user", Architecture, STATE,
        "`pub` items of a library with `publish = false` that no other workspace crate and no other target of the package uses.",
        "change `pub` to `pub(crate)`";
    DependencyForOneItem => "dependency-for-one-item", Architecture, STATE,
        "A normal dependency on another workspace crate of which production code uses one item.",
        "move the item next to its user and remove the dependency";
    BoolLiteralArgument => "bool-literal-argument", Architecture, STATE,
        "`bool` parameters of workspace functions that calls fill with `true`, `false` or a local or constant bound to one.",
        "replace the parameter with an enum whose variants name both cases, or split the function into two named functions";
    DuplicateBody => "duplicate-body", Slop, STATE,
        "Functions with the same signature and body, up to local names.",
        "keep one copy and call it: in the closest module that all callers can use, or in a crate that their packages depend on";
    RepeatedLogic => "repeated-logic", Architecture, STATE,
        "Functions that are the same code but for a few places, code that repeats the body of an existing function, and blocks of statements that several functions share.",
        "write the code once and call it: with a parameter for each place that differs, or by calling the function that already does it";
    TupleReturnIndexed => "tuple-return-indexed", Architecture, STATE,
        "Workspace functions that return a tuple whose fields production calls read by position (`.0`, `.1`).",
        "return a struct whose fields name the parts of the tuple";
    ForwardingWrapper => "forwarding-wrapper", Architecture, HOLLOW,
        "One-field tuple structs whose methods forward to the field and that every constructor builds without a check.",
        "use the field's type directly and delete the wrapper, or give it an invariant: a private field and a constructor that rejects bad input";
    PanicReachableFromPub => "panic-reachable-from-pub", Architecture, ERRORS,
        "Panics (`unwrap`, `expect`, indexing, `panic!`, `assert!`, panicking std calls) that a function a library exports reaches through workspace calls.",
        "make the panic impossible by the shape of the code (iterate instead of indexing, take slices apart, `match` instead of `unwrap`, a type that holds only valid values), or return the failure as an `Option` or a `Result` up to the public function where real input can fail it";
    UnwrapOnLookup => "unwrap-on-lookup", Architecture, ERRORS,
        "`unwrap` and `expect` on what a lookup in a collection returns (`get`, `first`, `last`, `pop`, `find`, `position`, `max`), in libraries and binaries.",
        "hold the value in a shape the compiler checks: a type that is never empty, the `&mut` that `entry` returns, a `match` over an enum instead of a table, a `loop` that `break`s with the value, the item that the first search found; or handle the missing item";
    SingleInstantiationGeneric => "single-instantiation-generic", Architecture, HOLLOW,
        "Type parameters that production code fills with one concrete type only, directly or through other generics; `PhantomData`, marker types, and `()` or `!` for a type's parameter do not count.",
        "replace the parameter with the one type and delete it, or add the second type that needs it";
    UntypedJson => "untyped-json", Architecture, STATE,
        "Production code that traverses `serde_json::Value` by nested literal string keys or extracts three or more literal string keys in one function instead of deserializing into typed structs.",
        "define a `#[derive(Deserialize)]` struct for the expected JSON shape and deserialize with `serde_json::from_value` or `serde_json::from_str`";
    NeedlessClone => "needless-clone", Slop, OWNERSHIP,
        "Copies of heap data (`clone`, `to_owned`, `to_string`, `to_vec`) that are only read while the original stays in place, and copies of a whole struct for one of its fields.",
        "borrow the original instead of copying it, or copy only the field you use";
    NeedlessOwnedParam => "needless-owned-param", Slop, OWNERSHIP,
        "Parameters that a workspace function takes by value but only reads, so that callers copy heap data to fill them.",
        "take the parameter by reference (`&str`, `&[T]`, `&T`) and drop the copies at the calls";
    UnsharedPointer => "unshared-pointer", Slop, OWNERSHIP,
        "`Rc` and `Arc` values that nothing in the workspace, tests included, ever gives a second owner.",
        "hold the value itself, or a `Box` where it needs a pointer";
}

impl Lint {
    #[must_use]
    pub fn name(self) -> &'static str {
        self.rule().name
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        RULES
            .iter()
            .find(|rule| rule.name == name)
            .map(|rule| rule.lint)
    }

    /// Whether the rule runs only when the settings turn it on or `--only` names it: how large a
    /// file or a directory may be is up to the project.
    #[must_use]
    pub const fn is_opt_in(self) -> bool {
        matches!(self, Self::WideDirectory | Self::LongFile | Self::WideFile)
    }

    /// Whether the rule's findings still hold when some packages did not compile and have
    /// no facts: it reports what the code it looks at contains, never that nothing in the
    /// workspace uses, calls, implements, instantiates or reads something. `long-file` does
    /// not: a package whose dev-dependency failed has no test build to tell its inline
    /// `#[cfg(test)]` modules apart.
    #[must_use]
    pub fn holds_on_partial_facts(self) -> bool {
        matches!(
            self,
            Self::ModuleCycle
                | Self::WideDirectory
                | Self::WideFile
                | Self::SilentError
                | Self::BlockingInAsync
                | Self::StringlyError
                | Self::StringlyMatchedError
                | Self::LogAndSwallow
                | Self::ErrorSourceErasure
                | Self::DetachedFallibleTask
                | Self::HeldAcrossAwait
                | Self::BoolLiteralArgument
                | Self::DuplicateBody
                | Self::RepeatedLogic
                | Self::UntypedJson
                | Self::UnwrapOnLookup
                | Self::NeedlessClone
                | Self::NeedlessOwnedParam
        )
    }
}

/// Every rule name, for error messages.
#[must_use]
fn known_rules() -> String {
    RULES
        .iter()
        .map(|rule| rule.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Reads one rule name, or explains which names exist.
///
/// # Errors
///
/// Returns a message naming the known rules when `name` is not one of them.
pub fn parse_rule(name: &str) -> Result<Lint, Error> {
    if let Some((_, replacement)) = REMOVED_RULES.iter().find(|(removed, _)| *removed == name) {
        return Err(Error::config(format!(
            "rule `{name}` was removed; `{replacement}` replaces it but judges something else, see {DOCS_BASE}/{replacement}.md"
        )));
    }
    Lint::parse(name).ok_or_else(|| {
        Error::config(format!(
            "unknown rule `{name}` (known rules: {})",
            known_rules()
        ))
    })
}

/// Removed rule names and the rule that replaced each. Configuration naming one is an error
/// that points to the replacement; korsai does not map them, because the rules differ.
const REMOVED_RULES: &[(&str, &str)] = &[("shallow-module", "pass-through-layer")];

/// Reads one profile name, or explains which names exist.
///
/// # Errors
///
/// Returns a message naming the known profiles when `name` is not one of them.
pub fn parse_profile(name: &str) -> Result<&'static [Profile], Error> {
    Profile::parse(name).ok_or_else(|| {
        Error::config(format!(
            "unknown profile `{name}` (known profiles: slop, architecture, all)"
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    #[test]
    fn rules_table_matches_lint_discriminants() {
        for (index, rule) in RULES.iter().enumerate() {
            assert_eq!(rule.lint as usize, index);
            assert_eq!(RULES[rule.lint as usize].lint, rule.lint);
            assert_eq!(rule.lint.rule().lint, rule.lint);
        }
    }

    #[test]
    fn every_rule_has_a_docs_page_with_its_profile_example_and_suppression() {
        let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/rules");
        for rule in RULES {
            let path = docs.join(format!("{}.md", rule.name));
            let page = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let severity = rule.profile.severity();
            let header = format!(
                "**Profile:** {} · **Severity:** {severity} · **Category:** {}",
                rule.profile.name(),
                rule.category
            );
            assert!(page.contains(&header), "{}: no `{header}`", rule.name);
            assert!(
                page.contains(&format!("\n{severity}[{}]: ", rule.name)),
                "{}: no example finding",
                rule.name
            );
            assert!(
                page.contains("## When the finding is wrong")
                    && page.contains(&format!("korsai-ignore[{}]", rule.name)),
                "{}: no suppression section",
                rule.name
            );
            assert_eq!(
                page.contains("\n**Off by default.**"),
                rule.lint.is_opt_in(),
                "{}: whether it is off by default",
                rule.name
            );
        }
    }
}
