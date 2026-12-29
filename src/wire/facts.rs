use serde::{Deserialize, Serialize};

use super::{
    CanonicalKey, ConfigFieldFlags, ItemFlags, LayerFnFlags, RefFlags, WireAccess, WireFieldFacts,
    WirePoint, WireSpan, WireVis,
};

/// A positional field read (`.0`) of the tuple that a workspace function declares as its
/// return type, on the call itself or on an immutable local bound to the call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawTupleIndex {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub callee: CanonicalKey,
    pub index: u32,
    pub test: bool,
}

/// A call that passes a `bool` written in the code to a `bool` parameter of a workspace
/// function.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawBoolArg {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub callee: CanonicalKey,
    /// Index of the parameter in the callee's signature, `self` included.
    pub param_index: u32,
    pub param_name: String,
    /// The argument as written (`true`, `flag`, `Self::FAST`).
    pub code: String,
    pub via: BoolArgVia,
    pub test: bool,
}

/// How a `bool` argument got its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BoolArgVia {
    /// `true` or `false` written in the call.
    Literal,
    /// An immutable local bound to a literal (or to another such value).
    Local,
    /// A constant of the crate whose value is a literal.
    Const,
}

/// The lines of a piece of source by what they hold. Doc comments are in none of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineCount {
    /// Lines with code, also when a comment shares the line.
    pub code: usize,
    /// Lines with nothing but whitespace.
    pub blank: usize,
    /// Lines with nothing but `//` and `/* */` comments.
    pub comment: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawModule {
    pub path: Vec<String>,
    pub file: Option<String>,
    pub lines: LineCount,
    pub generated: bool,
    pub inline_in_file: Option<(String, LineCount)>,
    pub test_only: bool,
    /// The file and place of its `mod` item; `None` for a crate root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<(String, WirePoint)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawFile {
    pub path: String,
    pub module: Vec<String>,
    pub test: bool,
    pub lines: LineCount,
    pub generated: bool,
}

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct RawItem {
    pub key: CanonicalKey,
    pub owner: Vec<String>,
    pub parent: Option<CanonicalKey>,
    pub file: Option<String>,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    pub flags: ItemFlags,
    pub field: Option<WireFieldFacts>,
    /// The bare crate-root `#![allow(dead_code)]` that silences this item, if any.
    pub crate_allow: Option<RawCrateAllow>,
    pub visibility: WireVis,
    /// For `WireVis::Restricted`, the module path within which the item is visible.
    pub vis_scope: Option<Vec<String>>,
    /// The features that a production build needs to compile the item: those of each
    /// `cfg(feature = "..")` on it and on the items and modules around it, sorted.
    pub cfg_features: Vec<String>,
    /// Where the definition's visibility is written as a bare `pub`, for `korsai fix`.
    pub pub_at: Option<WirePoint>,
    /// The code of the definition, its body included and its attributes not: where it starts
    /// and the point after its end, for `korsai fix`. `None` when a macro wrote it.
    pub extent: Option<(WirePoint, WirePoint)>,
    /// Workspace structs, enums, unions, aliases and traits named by an exported non-body
    /// signature (a `pub` field, `pub const`/`static`, trait/trait item, or type generics).
    pub sig_types: Vec<CanonicalKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RawCrateAllow {
    pub file: Option<String>,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// Lint name the attribute allows: `dead_code`, `unused` or `warnings`.
    pub lint: String,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct RawRef {
    /// Index into [`References::files`].
    pub file: u32,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// Index into [`References::modules`].
    pub from: u32,
    /// Indices into [`References::keys`].
    pub holder: Option<u32>,
    pub item: u32,
    pub access: WireAccess,
    pub result: Option<WireAccess>,
    pub flags: RefFlags,
}

/// The references of a crate. The files, modules and keys they name are stored once and named
/// by index: a large workspace has hundreds of thousands of references to a few thousand items.
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct References {
    pub files: Vec<String>,
    pub modules: Vec<Vec<String>>,
    pub keys: Vec<CanonicalKey>,
    pub refs: Vec<RawRef>,
}

impl References {
    #[must_use]
    pub fn file(&self, reference: &RawRef) -> Option<&str> {
        entry(&self.files, reference.file).map(String::as_str)
    }

    /// The module the reference is written in.
    #[must_use]
    pub fn module(&self, reference: &RawRef) -> Option<&[String]> {
        entry(&self.modules, reference.from).map(Vec::as_slice)
    }

    #[must_use]
    pub fn item(&self, reference: &RawRef) -> Option<&CanonicalKey> {
        entry(&self.keys, reference.item)
    }
}

/// The entry of `table` that a reference names by `index`.
pub(crate) fn entry<T>(table: &[T], index: u32) -> Option<&T> {
    let index = usize::try_from(index).ok()?;
    table.get(index)
}

/// A place in production code that panics on some input: `unwrap`, `expect`, indexing, a
/// panicking macro, or a call of a known panicking API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawPanicSite {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub kind: WirePanicKind,
    /// What panics, as written: `Option::unwrap`, `panic!`, `assert_eq!`, `[]`.
    pub call: String,
    /// Canonical `crate::...::Type` of the `Err` type for `Result::unwrap`/`Result::expect`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_type: Option<String>,
    /// Whether the site is `.expect(...)` / `.expect_err(...)` with a non-empty reason.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expect_with_reason: bool,
    /// The input is built from constants by `const fn`s only, so a `const` item can hold it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub const_input: bool,
    /// The lookup in a collection that an `unwrap` or an `expect` takes the value out of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup: Option<WireLookup>,
    /// The workspace `macro_rules!` whose body writes the panic, where the site is a call of
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_in: Option<RawMacroBody>,
    /// The innermost closure that holds the place, inside its function.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closure: Option<WireSpan>,
    /// The panicking macro is how a function declared to return `!` ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declared: bool,
    /// Features required by enclosing statement/expression `#[cfg(...)]` attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cfg_features: Vec<String>,
}

/// An acquisition of a standard library lock, or another use of a lock field, with what the
/// code does while the guard is live. Production units only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawLockSection {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub lock: WireLock,
    /// The `unwrap` or `expect` that takes the guard out of the result, where it is the
    /// place of a `Poisoned` panic site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unwrapped_at: Option<WireSpan>,
    /// From the first to the last statement or expression that runs while the guard is live,
    /// in the file of the section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<WireSpan>,
    pub verdict: WireSection,
    /// `file:line` of the first arithmetic under the guard that panics when it overflows and
    /// the build checks for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow: Option<String>,
}

/// Which lock a section holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WireLock {
    /// A field of a workspace struct, of type `Mutex<T>` or `RwLock<T>` by value, also when a
    /// private function gets it by reference.
    Field {
        field: CanonicalKey,
        /// The path of the field, for words.
        name: String,
        data: WireLockData,
    },
    /// Any other receiver: the section has no identity that other sections can share.
    Opaque { reason: String },
}

/// What the lock guards.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireLockData {
    /// The scalar fields of the `T` of `Mutex<T>` with their widths, when `T` has nothing else.
    pub scalars: Option<Vec<WireScalar>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireScalar {
    pub name: String,
    pub bits: u32,
}

/// What the analysis of the code under a guard found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireSection {
    /// Every expression is of a kind that cannot panic, and each workspace callee is as well.
    Clean { callees: Vec<CanonicalKey> },
    /// The analysis does not know all the code that runs under the guard.
    Unknown {
        reason: String,
        /// `file:line` of the code behind the reason.
        at: String,
        callees: Vec<CanonicalKey>,
    },
}

/// Where a workspace `macro_rules!` writes a panic in its body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawMacroBody {
    /// The crate and the name of the macro with `!`, such as `dep::must!`.
    pub name: String,
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum WirePanicKind {
    Unwrap,
    /// `unwrap` or `expect` on what `Mutex::lock` or `RwLock::read` returns: it fails when an
    /// earlier holder of the lock panicked.
    Poisoned,
    Indexing,
    Macro,
    Assert,
    Call,
}

/// The lookup in a collection that an `unwrap` or an `expect` takes the value out of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireLookup {
    pub kind: WireLookupKind,
    /// The lookup, as `Owner::name`: `slice::last`, `HashMap::get_mut`, `Iterator::find`.
    pub method: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum WireLookupKind {
    /// The first or the last item, or the largest or the smallest: `None` only when the
    /// collection is empty.
    End,
    /// A search over a range without an end, which stops only when it finds an item.
    Endless,
    /// A search in a `const` or a `static` table.
    Table,
    /// A search in a `const` or a `static` table for a row that constants alone pick.
    ConstTable,
    /// A search for an item that a condition picks.
    Search,
    /// A key that the same function put in or looked up before.
    KeySeen,
    /// A key that the function did not put in or look up before: other code put it there.
    Key,
}

/// A call of a trait method that the type checker resolves to a workspace implementation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawDispatch {
    pub holder: CanonicalKey,
    pub callee: CanonicalKey,
}

/// A type parameter of a workspace function or type, where it is declared.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawGenericParam {
    pub param: WireParam,
    /// `T`, or `impl Trait` for an argument-position `impl Trait`.
    pub name: String,
    pub file: Option<String>,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The parameter of a function is only the return type of an `Fn*` bound of the function.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closure_output: bool,
    /// The parameter of a function has no bound beyond `Sized` and `Copy`, and appears only
    /// as a type argument of a type of another crate, in the signature and in the body.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forwarded_only: bool,
    /// A bound of the parameter is a trait with an associated type or constant, so even a
    /// type without fields that fills it brings types or values of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub picks_items: bool,
}

/// A type parameter: the workspace item that declares it and its index in the generics of
/// that item, the parameters of its parent (an impl, a trait) first. A trait's `Self` has
/// index 0 and the trait as its owner.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WireParam {
    pub owner: CanonicalKey,
    pub index: u32,
}

/// A type that code gives a type parameter of a workspace item: as an argument of a call,
/// a method call or a path, in the type of an expression, a signature, a field, an alias or
/// an impl header. Found once per parameter, argument and holder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawInstantiation {
    pub param: WireParam,
    pub arg: WireTyArg,
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WireTyArg {
    /// A type without generic parameters in it.
    Type {
        /// The type as rustc prints it with full paths and without lifetimes.
        text: String,
        /// Equal for the same type in every unit.
        hash: u64,
        /// The workspace struct, enum or union it is, references peeled.
        key: Option<CanonicalKey>,
        kind: WireArgKind,
    },
    /// A type parameter of the code that gives the argument, passed on.
    Param(WireParam),
    /// A type that code cannot name or that depends on a type parameter: a closure, a
    /// function item, `impl Trait`, a projection, `Vec<T>`, or a parameter of an item
    /// without a key.
    Opaque,
}

/// A place that names a workspace trait as a bound: a bound on a type parameter, a coercion
/// to `dyn Trait`, or a bound korsai does not follow. Found once per trait, kind and holder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawBoundSite {
    pub trait_key: CanonicalKey,
    pub kind: WireBoundKind,
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WireBoundKind {
    /// `T: Trait` or `impl Trait` in argument position: the parameter it bounds.
    Param(WireParam),
    /// A coercion to `dyn Trait` from the type that becomes the trait object.
    Dyn(WireTyArg),
    /// A bound whose types korsai does not record: on an associated type, on a return-position
    /// `impl Trait`, or on a type that is not a parameter.
    Untracked,
}

/// What a concrete argument is, for the arguments that do not count as a real use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WireArgKind {
    Named,
    Unit,
    Never,
    PhantomData,
}

/// A function whose body only calls another function, passing its own parameters on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawForwarder {
    pub item: CanonicalKey,
    pub target: ForwardTarget,
    /// The fields of `self` the call goes through to reach its receiver (`self.a.b.len()`).
    pub fields: Vec<CanonicalKey>,
    /// For each argument of the call, the receiver first, the position of the parameter it
    /// passes on; `self` is position 0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arg_map: Vec<u32>,
    /// A hash of the callee's generic arguments and the forwarder's parameter types, equal in
    /// every unit: `Vec<A>::len` and `Vec<B>::len` differ, as do `into::<A>` and `into::<B>`.
    pub instance: u64,
    /// The body is a call only once `.clone()`, an `as` cast to the same type or `+ 0` is
    /// dropped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stripped: bool,
    /// The forwarder is declared to return `!`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub never_returns: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ForwardTarget {
    Workspace(CanonicalKey),
    /// A function outside the workspace by its crate and definition path, with an inherent
    /// impl named by its self type: `alloc::vec::Vec::len`.
    External(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawAccessor {
    pub item: CanonicalKey,
    pub lent: Vec<CanonicalKey>,
    pub copied: Vec<CanonicalKey>,
    pub stored: Vec<CanonicalKey>,
    pub to_read: bool,
    /// The body calls `unwrap` or `expect`, so it panics where a plain read hands on the `None`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unwraps: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawClock {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub call: String,
    pub in_test: bool,
    /// Whether this call reads a clock timestamp (`now`) rather than waiting (`sleep`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_now: bool,
}

/// Whole-program context for `time-in-test` attached to a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ClockContextKind {
    /// Pauses Tokio's clock (`start_paused = true`, `tokio::time::pause`, `tokio::time::advance`).
    Paused,
    /// Skipped in normal test runs (`#[ignore]`, or early-return on missing `std::env::var`).
    SkippedTest,
    /// Calls real external/async I/O that `start_paused = true` auto-advance breaks.
    RealIo,
    /// Reads the system wall clock (`std::time::Instant::now`, `SystemTime::now`, `chrono::{Utc, Local}::now`).
    WallClock,
    /// Returns a `bool`, `Option` or `Result` computed from `std::env::var`/`var_os` (a live-test gate helper).
    EnvGateHelper,
    /// Returns a `bool`, `Option` or `Result` without loops, calling another helper that may be an `EnvGateHelper`.
    EnvGateCandidate,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RawClockContext {
    pub holder: CanonicalKey,
    pub kind: ClockContextKind,
    /// Representative call name (`tokio::net::TcpListener::bind`, `std::time::Instant::now`), empty for `Paused`/`SkippedTest`/`EnvGateHelper`.
    pub call: String,
}

/// A `#[test]` that returns early on the result of a workspace helper (`if !live() { return; }`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RawEnvGateCall {
    pub test: CanonicalKey,
    pub helper: CanonicalKey,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawSwallowedError {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The discard as written, on one line (`let _pending = fallible()`).
    pub code: String,
    /// The discarded error type, by path (`std::io::Error`).
    pub error: String,
    /// Features required by enclosing statement/expression `#[cfg(...)]` attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cfg_features: Vec<String>,
}

/// Code that tells the errors of a workspace function apart by their text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawErrorTextMatch {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The function whose `Err` the text comes from.
    pub producer: CanonicalKey,
    /// How the text is inspected: `contains`, `starts_with`, `ends_with`, `==`, `!=` or `match`.
    pub method: String,
    /// The inspection as written, on one line (`e.to_string().contains("busy")`).
    pub code: String,
    /// The error type, by path.
    pub error: String,
}

/// A call passing text derived from a workspace error to a `&str`/`String` parameter of a
/// workspace function (1-hop `stringly-matched-error` propagation).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawErrorTextCall {
    pub file: String,
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The workspace function or method called.
    pub callee: CanonicalKey,
    /// Index of the parameter in `callee`'s signature, `self` included.
    pub param_index: u32,
    /// The workspace function or error type the error comes from.
    pub producer: CanonicalKey,
    /// The error type, by path.
    pub error: String,
}

/// String matching on a `&str`/`String` parameter of a workspace function, intersected in Phase 2
/// with [`RawErrorTextCall`] so only helpers called with workspace error text are reported.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawErrorTextParamMatch {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The workspace function or method whose parameter is matched.
    pub callee: CanonicalKey,
    /// Index of the parameter in `callee`'s signature, `self` included.
    pub param_index: u32,
    /// How the text is inspected: `contains`, `starts_with`, `ends_with`, `==`, `!=` or `match`.
    pub method: String,
    /// The inspection as written, on one line.
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawBlockingCall {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub call: String,
    pub in_async: bool,
    /// Features required by enclosing statement/expression `#[cfg(...)]` attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cfg_features: Vec<String>,
}

/// A parameter that its function only hands on: to calls that run it off the async executor, and
/// to the parameters in `to`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawOffloadParam {
    pub function: CanonicalKey,
    /// The position of the parameter, `self` included.
    pub index: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<(CanonicalKey, u32)>,
}

/// A closure, a future or a function that production code passes to a workspace function.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawHandedCode {
    pub file: String,
    /// The line and the 1-based character column it starts at.
    pub start: (u32, u32),
    /// The last line and the 1-based column after it.
    pub end: (u32, u32),
    /// Where the items declared in it start and end: they can run elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<((u32, u32), (u32, u32))>,
    pub callee: CanonicalKey,
    /// The position of the parameter it is for, `self` included.
    pub index: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own, not a state"
)]
pub struct RawTraitInfo {
    pub key: CanonicalKey,
    pub file: Option<String>,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    pub exported: bool,
    pub has_members: bool,
    pub is_supertrait: bool,
    /// A framework takes the trait as `dyn Trait` only, as salsa does with a database trait.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub used_as_dyn: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own, not a state"
)]
pub struct RawTraitImpl {
    pub impl_key: CanonicalKey,
    pub trait_key: CanonicalKey,
    pub self_in_trait_crate: bool,
    pub is_blanket: bool,
    pub test: bool,
    /// The self type, references peeled, when it is a workspace struct, enum or union.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_key: Option<CanonicalKey>,
    /// Whether this `impl` or an enclosing module carries a target/feature `#[cfg(...)]` gate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cfg_gated: bool,
}

/// A `pub` name in one package for a definition of another workspace package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RawReexport {
    /// The module of the `pub use` or `pub type`.
    pub module: Vec<String>,
    /// The name the re-export adds; `None` for a glob, a module or a crate.
    pub alias: Option<CanonicalKey>,
    /// The definition it names; `None` for a glob, a module or a crate.
    pub target: Option<CanonicalKey>,
    /// The package of the definition.
    pub target_package: String,
    pub kind: ReexportKind,
    pub file: Option<String>,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ReexportKind {
    /// `pub use other::Item;`
    Use,
    /// `pub type Alias = other::Item;`
    TypeAlias,
    /// `pub use other::*;`, `pub use other::module;` or `pub use other;`.
    Glob,
}

/// A `use` of a workspace definition through the crate of another workspace package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RawImportPath {
    /// The module of the `use`.
    pub module: Vec<String>,
    pub target: CanonicalKey,
    /// The package whose crate the path starts at.
    pub via: String,
    /// The path as written, the crate name first.
    pub written: Vec<String>,
    pub file: Option<String>,
    pub line: u32,
    pub column: u32,
}

/// An error handled only by logging it, after which the code goes on as if the call had
/// succeeded (`log-and-swallow`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawLogSwallow {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// `match arm`, `if let Err`, `unwrap_or_else(|e| ..)`, ...
    pub shape: String,
    /// The error type, by path (`std::io::Error`).
    pub error: String,
    /// The function or method the error came from (`std::fs::read_to_string`), or the local
    /// holding it in backticks; `None` when neither is known.
    pub call: Option<String>,
    /// The logging macro (`log::warn!`, `tracing::error!`, `eprintln!`).
    pub logger: String,
    /// What happens after logging: "continues", "returns \`Ok(())\`", "continues with \`None\`".
    pub outcome: String,
    /// Why `?` was available: "it returns \`Result\`".
    pub returns: String,
}

/// A copy of heap data that a reference could replace (`needless-clone`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawNeedlessClone {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The last line of the call and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The copied expression (`self.tables`).
    pub copied: String,
    /// The code that lends it (`&self.tables`), unless it is too long to quote.
    pub borrow: Option<String>,
    /// The type of the copy (`HashMap<String, Table>`).
    pub ty: String,
    /// The variable that the copy initializes.
    pub binding: Option<String>,
    pub usage: CopyUse,
    /// Workspace types in the copy whose `Clone` is written by hand.
    pub hand_cloned: Vec<CanonicalKey>,
    /// The function makes the copy again and again in a loop.
    pub in_loop: bool,
}

/// A copy of heap data made only to fill a parameter that takes it by value, where a reference
/// would do for the caller.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawForcedClone {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The copied expression.
    pub copied: String,
    pub callee: CanonicalKey,
    /// The position of the parameter, `self` included.
    pub index: u32,
    /// As in `RawNeedlessClone`.
    pub hand_cloned: Vec<CanonicalKey>,
}

/// A parameter that a function takes by value but only reads (`needless-owned-param`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawReadParam {
    pub function: CanonicalKey,
    /// The position of the parameter, `self` included.
    pub index: u32,
    pub name: String,
    pub ty: String,
    /// The type to take instead (`&str`).
    pub borrowed: String,
}

/// A call that makes an `Rc` or `Arc` (`unshared-pointer`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawNewPointer {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The last line of the call and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The type by full paths, the same in every crate.
    pub key: String,
    /// The type as a finding names it (`Arc<Config>`).
    pub ty: String,
    /// The type behind the pointer.
    pub pointee: String,
    /// `str`, a slice or a `dyn Trait`, which needs some pointer.
    pub is_unsized: bool,
}

/// What a crate does with one `Rc` or `Arc` type.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawPointerType {
    /// As in `RawNewPointer`.
    pub key: String,
    /// It gets a second owner, or into the hands of code that may add one.
    pub shared: bool,
    /// The crate exports it.
    pub exposed: bool,
    /// The types it turns into, such as `Arc<dyn Storage>` for an `Arc<Disk>`.
    pub becomes: Vec<String>,
}

/// What a function does with a copy it need not make.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyUse {
    /// Only reads it, and nothing changes the original meanwhile.
    Read,
    /// Uses one field of it, while others own heap data too.
    Field { used: String, wasted: Vec<String> },
}

/// An error converted in a way that drops its `source()` chain (`error-source-erasure`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawSourceErasure {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The error type converted, by path.
    pub error: String,
    pub call: Option<String>,
    /// The error type it is converted into.
    pub target: String,
    /// How the error is erased: `` `to_string()` ``, `` `format!` ``, `` `anyhow::anyhow!` ``, `` `|_|` ``.
    pub via: String,
    /// Evidence that `target` could have kept the error as its source.
    pub holds: String,
    /// Where the conversion is written: "`map_err`", "the `Err` arm", "the `if let Err` branch".
    pub shape: String,
}

/// A spawned task or thread whose fallible output is lost: its handle is dropped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawDetachedTask {
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// The resolved spawner, `tokio::spawn` or `std::thread::spawn`.
    pub spawner: String,
    /// The task's output type, `Result<(), anyhow::Error>`.
    pub output: String,
    /// How the handle is lost: dropped at the end of its statement, discarded by `let _ =`,
    /// bound to an unused `_name`, passed to `drop`, or detached by `.detach()`.
    pub dropped: String,
    /// What the task runs, when it is a call: `worker::Worker::run`.
    pub runs: Option<String>,
    /// Why an `Option` output counts as a failure (`?` on an `Option` in the task body).
    pub option_failure: Option<u32>,
}

/// A function whose whole body is a constant "success" value while it ignores parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawStubFn {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub module: Vec<String>,
    pub item: CanonicalKey,
    /// The constant the body returns, as written (`Ok(())`, `Vec::new()`).
    pub returns: String,
    /// Parameters the body ignores, as written (`_input`, `request`).
    pub unused: Vec<String>,
    /// The comment line in or above the function that calls it a placeholder
    /// (`In a real implementation, this would ...`).
    pub marker: String,
    /// Implements a trait method.
    pub trait_impl: bool,
    /// Whether `marker` came from a placeholder string in the return value rather than a comment.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_string: bool,
}

/// A named field of a struct or enum variant that a derived `serde::Deserialize` or clap
/// parser fills in from user input.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawConfigField {
    pub field: CanonicalKey,
    /// The struct or enum the derive is on.
    pub owner: CanonicalKey,
    /// `Config` for a struct, `Command::Serve` for an enum variant.
    pub owner_name: String,
    pub source: ConfigSource,
    pub file: Option<String>,
    pub line: u32,
    pub column: u32,
    pub flags: ConfigFieldFlags,
    /// Workspace types named in the field's type, which the derive deserializes too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested: Vec<CanonicalKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ConfigSource {
    Deserialize,
    Clap,
}

/// The first read of a workspace struct or variant field in one unit: a field projection
/// (`x.field`) or a struct pattern, outside derive-generated code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawFieldRead {
    pub field: CanonicalKey,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub test: bool,
}

/// A workspace type that production code deserializes (`Load`) or serializes (`Output`)
/// through a callee bounded by a config or `Serialize` trait, or loads through a handler
/// parameter such as `axum::Json<T>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RawConfigUse {
    pub owner: CanonicalKey,
    pub output: bool,
    /// The callee belongs to a configuration crate (`toml`, `config`, `figment`, `envy`, ...).
    pub config_crate: bool,
}

/// Where a function lives for `pass-through-layer`: an inherent impl's self type, or a module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WireLayer {
    Type(CanonicalKey),
    Trait(CanonicalKey),
    Module { package: String, path: Vec<String> },
}

/// A production inherent method or free function with a body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawLayerFn {
    pub item: CanonicalKey,
    pub layer: WireLayer,
    pub flags: LayerFnFlags,
    /// The workspace function its body only forwards to, with that function's layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<(CanonicalKey, WireLayer)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub line: u32,
    pub column: u32,
    /// The workspace structs, enums, unions, aliases and traits that its signature names:
    /// parameters, return type, generic arguments and bounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sig_types: Vec<CanonicalKey>,
}

/// A workspace struct or enum that holds inherent functions, as a `pass-through-layer` candidate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawLayerType {
    pub key: CanonicalKey,
    pub file: Option<String>,
    pub line: u32,
    pub column: u32,
    /// A struct with exactly one field.
    pub newtype: bool,
    /// Implements `Deref` or `DerefMut`.
    pub deref: bool,
}

/// A production impl of a std conversion trait for a workspace struct, enum or union.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RawConversion {
    pub target: CanonicalKey,
    pub via: ConversionTrait,
    /// The conversion function checks its input, as in [`LayerFnFlags::VALIDATES`].
    pub validates: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ConversionTrait {
    From,
    TryFrom,
    FromStr,
}

/// How much code a production function has.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawBodySize {
    pub item: CanonicalKey,
    /// The expressions in the body.
    pub size: u32,
}

/// One `.await` suspension site across which a guard remains alive.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RawAwaitSite {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// A non-suspendable guard (tracing span guard, sync lock guard, `RefCell` borrow, or
/// modeled guard type) kept alive across one or more `.await` points in production async code.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawHeldAcrossAwait {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    pub guard_type: String,
    pub await_sites: Vec<RawAwaitSite>,
}

/// A read of a `serde_json::Value` by literal string keys or a JSON pointer in production code.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub struct RawJsonAccess {
    pub file: String,
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
    pub module: Vec<String>,
    pub holder: Option<CanonicalKey>,
    /// Literal string keys traversed along this lookup chain (length >= 1).
    pub keys: Vec<String>,
    /// The expression as written, on one line.
    pub code: String,
    /// Features required by enclosing statement/expression `#[cfg(...)]` attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cfg_features: Vec<String>,
}
