use std::collections::{BTreeMap, BTreeSet};

use rustc_hash::{FxHashMap, FxHashSet};

use super::code::CodeBase;
use super::tree::{NodeId, Tree};
use crate::source::NameUse;
pub use crate::wire::{
    BoolArgVia, ClockContextKind, ItemFlags, LineCount, RawAwaitSite, RawCrateAllow as CrateAllow,
    ReexportKind, RefFlags, WireArgKind as ArgKind, WireFieldFacts as FieldFacts,
    WireItemKind as ItemKind, WireLookupKind as LookupKind, WirePanicKind as PanicKind,
    WireVis as Visibility,
};
use crate::wire::{
    CanonicalKey, CopyUse, RawConfigField, RawConfigUse, RawConversion, RawLayerFn, RawLayerType,
    TargetKind, WireLayer, WireLock, WireLookup, WirePoint, WireSpan,
};

#[derive(Debug, Default)]
pub struct Program {
    pub tree: Tree,
    pub files: Vec<File>,
    /// The files and places of the `mod` items of each module but the crate roots; a library and a
    /// binary of one package can both declare it.
    pub module_declarations: FxHashMap<NodeId, BTreeSet<(String, WirePoint)>>,
    pub items: Vec<Item>,
    pub references: Vec<Reference>,
    pub wrappers: FxHashMap<ItemId, Wrapper>,
    pub clock_uses: Vec<ClockUse>,
    pub clock_contexts: Vec<ClockContext>,
    /// `(test, helper)` where `test` returns early on a call to `helper`.
    pub env_gate_calls: Vec<(ItemId, ItemId)>,
    pub publishable_packages: FxHashSet<NodeId>,
    /// Publishable libraries that a registry would accept (`publish` names a registry, or
    /// `description` and `license` / `license-file` are set), and libraries that a Cargo
    /// project of the repository outside the workspace builds by path.
    pub registry_packages: FxHashSet<NodeId>,
    /// Whether any non-excluded workspace member declares a `[[bin]]` target.
    pub has_binary_target: bool,
    /// Workspace packages that declare a `[[bin]]` target with `required-features` whose
    /// binary was not compiled in the loaded units.
    pub uncompiled_bin_packages: BTreeSet<NodeId>,
    pub dev_only_packages: FxHashSet<NodeId>,
    /// Libraries that export entry points alone, such as procedural macros: no other package can
    /// call their functions.
    pub macro_packages: FxHashSet<NodeId>,
    pub build_only_packages: FxHashSet<NodeId>,
    /// The workspace packages each package depends on as a normal dependency.
    pub workspace_deps: FxHashMap<NodeId, BTreeSet<NodeId>>,
    /// Distinct unindexed cross-package `RawRef` targets referenced by production code,
    /// per `(from_pkg, dep_pkg)` (e.g. macro-generated public items absent from `items`).
    pub unindexed_cross_pkg_refs: BTreeMap<(NodeId, NodeId), usize>,
    /// Features of each package that only dev-dependency edges switch on.
    pub dev_only_features: FxHashMap<NodeId, BTreeSet<String>>,
    pub swallowed_errors: Vec<SwallowedError>,
    pub blocking_calls: Vec<BlockingCall>,
    pub error_text_matches: Vec<ErrorTextMatch>,
    /// Places in production code that panic on some input.
    pub panic_sites: Vec<PanicSite>,
    /// Acquisitions of standard library locks in production code, with the analysis of the
    /// code under each guard.
    pub lock_sections: Vec<LockSection>,
    /// Calls of trait methods resolved to a workspace implementation: (caller, implementation).
    pub dispatches: Vec<(ItemId, ItemId)>,
    /// Resolved workspace trait dispatches from test units (`time-in-test` propagation).
    pub test_dispatches: Vec<(ItemId, ItemId)>,
    pub traits: Vec<TraitInfo>,
    pub trait_impls: Vec<TraitImpl>,
    pub derive_used: FxHashSet<ItemId>,
    /// What the code that the build leaves out names, by its package.
    pub left_out_names: BTreeMap<NodeId, BTreeSet<NameUse>>,
    pub log_swallows: Vec<LogSwallow>,
    pub source_erasures: Vec<SourceErasure>,
    pub needless_clones: Vec<NeedlessClone>,
    pub forced_clones: Vec<ForcedClone>,
    /// Production calls that make an `Rc` or `Arc` which nothing shares.
    pub unshared_pointers: Vec<UnsharedPointer>,
    /// By-value parameters that their function only reads, by function and position.
    pub read_params: BTreeMap<(ItemId, u32), ReadParam>,
    pub detached_tasks: Vec<DetachedTask>,
    pub held_across_await: Vec<HeldAcrossAwait>,
    /// Production reads of `serde_json::Value` by literal string keys or JSON pointers.
    pub json_accesses: Vec<JsonAccess>,
    pub stub_fns: Vec<StubFn>,
    /// Production calls passing a `bool` written in the code to a workspace function.
    pub bool_args: Vec<BoolArg>,
    /// Production reads of a field of the tuple that a workspace function returns, by position.
    pub tuple_indexes: Vec<TupleIndex>,
    /// Fields filled in by a derived `Deserialize` or clap parser, by field key.
    pub config_fields: Vec<ConfigField>,
    /// Reads of workspace fields outside derive-generated code, by field key.
    pub field_reads: FxHashMap<CanonicalKey, FieldReads>,
    /// Types production code deserializes (`false`) or serializes (`true`).
    pub config_uses: FxHashSet<RawConfigUse>,
    /// Production inherent methods and free functions, by item key.
    pub layer_fns: Vec<RawLayerFn>,
    pub layer_types: FxHashMap<CanonicalKey, RawLayerType>,
    /// Production impls of `From`, `TryFrom` and `FromStr` for workspace types.
    pub conversions: Vec<RawConversion>,
    /// The tree node of every module layer.
    pub layer_modules: FxHashMap<WireLayer, NodeId>,
    /// Layer functions exported by a publishable library.
    pub public_layer_fns: FxHashSet<CanonicalKey>,
    /// Every item, by its key.
    pub item_ids: FxHashMap<CanonicalKey, ItemId>,
    /// Workspace types named by exported non-body item signatures (fields, consts, statics,
    /// type aliases, traits, trait items, type generics), from production units.
    pub item_sig_types: BTreeMap<ItemId, Vec<ItemId>>,
    /// `pub` names for definitions of another workspace package, from production units.
    pub reexports: Vec<Reexport>,
    /// `use` paths through the crate of a workspace package.
    pub import_paths: Vec<ImportPath>,
    /// How much code production functions have.
    pub body_sizes: Vec<BodySize>,
    /// The code of production functions.
    pub code: CodeBase,
    /// Functions whose body only calls another function, one per function, by item.
    pub forwarders: Vec<Forwarder>,
    /// The type parameters of workspace functions and types.
    pub generic_params: BTreeMap<GenericParam, ParamDecl>,
    /// The types production code gives type parameters of workspace items, one per parameter,
    /// argument and holder.
    pub instantiations: Vec<Instantiation>,
    /// The types production code gives each type parameter, directly or through other
    /// generics.
    pub instance_sets: FxHashMap<GenericParam, InstanceSet>,
    /// The concrete types test code gives each type parameter, one place for each type.
    pub test_instances: FxHashMap<GenericParam, BTreeMap<u64, TestInstance>>,
    /// Places in production code that name a workspace trait as a bound, one per trait, kind
    /// and holder.
    pub bound_sites: Vec<BoundSite>,
    /// The types test code coerces to `dyn Trait`, by the trait.
    pub test_objects: FxHashMap<ItemId, BTreeSet<TyArg>>,
    /// Precomputed set of trait item IDs for O(1) trait membership checks.
    pub trait_ids: FxHashSet<ItemId>,
    /// Precomputed direct child items for each item, indexed by `ItemId::index()`.
    pub(super) children_of: Vec<Vec<ItemId>>,
    /// Precomputed types that own at least one field or variant.
    pub with_members: FxHashSet<ItemId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(u32);

#[derive(Debug)]
pub struct File {
    pub path: String,
    pub module: NodeId,
    pub test: bool,
    pub generated: bool,
    /// Without top-level inline `#[cfg(test)]` modules.
    pub prod_lines: LineCount,
}

#[derive(Debug)]
pub struct Item {
    pub name: String,
    pub owner: NodeId,
    pub kind: ItemKind,
    pub parent: Option<ItemId>,
    pub file: Option<FileId>,
    pub line: u32,
    pub column: u32,
    pub flags: ItemFlags,
    pub gate: Gate,
    pub field: Option<FieldFacts>,
    /// The crate-root allow that silences this item.
    pub crate_allow: Option<CrateAllow>,
    pub visibility: Visibility,
    /// For `Visibility::Restricted`, the module within which the item is visible.
    pub vis_scope: Option<NodeId>,
    /// The features a production build needs on to compile the item.
    pub cfg_features: Vec<String>,
    /// Where its visibility is written as a bare `pub`.
    pub pub_at: Option<WirePoint>,
    /// Its code without attributes, from start to the point after its end.
    pub extent: Option<(WirePoint, WirePoint)>,
    /// Defined in the package's library target.
    pub in_lib: bool,
}

impl Item {
    pub fn is_test(&self) -> bool {
        self.gate != Gate::Production
    }

    pub fn in_test_scope(&self) -> bool {
        self.gate == Gate::TestScope
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Gate {
    #[default]
    Production,
    TestItem,
    TestScope,
}

#[derive(Debug, Clone)]
pub struct Reference {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub from: NodeId,
    pub holder: Option<ItemId>,
    pub item: ItemId,
    pub copies: bool,
    pub flags: RefFlags,
    /// The kind of the target the reference is written in.
    pub unit: TargetKind,
}

#[derive(Debug, Clone)]
pub struct ClockUse {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub call: String,
    pub is_now: bool,
}

#[derive(Debug, Clone)]
pub struct ClockContext {
    pub holder: ItemId,
    pub kind: ClockContextKind,
    pub call: String,
}

#[derive(Debug, Clone)]
pub struct SwallowedError {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    /// The discard as written, on one line (`let _pending = fallible()`).
    pub code: String,
    /// The discarded error type, by path.
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct ErrorTextMatch {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    /// The function whose `Err` the text comes from.
    pub producer: ItemId,
    /// `contains`, `starts_with`, `ends_with`, `==`, `!=` or `match`.
    pub method: String,
    /// The inspection as written, on one line.
    pub code: String,
    /// The error type, by path.
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct BlockingCall {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub call: String,
    pub in_async: bool,
}

/// An acquisition of a lock and the code under its guard; fields as in `RawLockSection`.
#[derive(Debug, Clone)]
pub struct LockSection {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub holder: Option<ItemId>,
    pub lock: WireLock,
    pub unwrapped_at: Option<WireSpan>,
    pub scope: Option<WireSpan>,
    /// Why the analysis does not know all the code under the guard, and `file:line` of the
    /// code behind the reason.
    pub blocker: Option<(String, String)>,
    /// The workspace functions the code under the guard calls.
    pub callees: Vec<ItemId>,
    pub overflow: Option<String>,
}

/// A place that panics on some input; fields as in `RawPanicSite`.
#[derive(Debug, Clone)]
pub struct PanicSite {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub kind: PanicKind,
    pub call: String,
    /// Canonical `krate::...::ErrType` for `Result::unwrap`/`Result::expect`.
    pub error_type: Option<String>,
    /// Whether the site is `.expect(...)` / `.expect_err(...)` with a non-empty reason.
    pub expect_with_reason: bool,
    /// The input is built from constants by `const fn`s only, so a `const` item can hold it.
    pub const_input: bool,
    /// The lookup in a collection that an `unwrap` or an `expect` takes the value out of.
    pub lookup: Option<WireLookup>,
    /// The workspace `macro_rules!` whose body the place is in, such as `dep::must!`.
    pub macro_body: Option<String>,
    /// The innermost closure that holds the place, inside its function.
    pub closure: Option<WireSpan>,
    /// The panicking macro is how a function declared to return `!` ends.
    pub declared: bool,
}

#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own, not a state"
)]
pub struct TraitInfo {
    pub item: ItemId,
    pub file: Option<FileId>,
    pub line: u32,
    pub column: u32,
    pub exported: bool,
    pub has_members: bool,
    pub is_supertrait: bool,
    /// A framework takes the trait as `dyn Trait` only.
    pub used_as_dyn: bool,
}

#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own, not a state"
)]
pub struct TraitImpl {
    pub trait_item: ItemId,
    /// The `impl` item itself, when its block was recorded.
    pub impl_item: Option<ItemId>,
    pub self_in_trait_crate: bool,
    /// The `Self` type, when it is a type of the workspace.
    pub self_key: Option<ItemId>,
    pub is_blanket: bool,
    pub test: bool,
    pub cfg_gated: bool,
}

#[derive(Debug, Clone)]
pub struct Reexport {
    /// The module of the `pub use` or `pub type`.
    pub owner: NodeId,
    /// The name it adds; `None` for a glob, a module or a crate.
    pub alias: Option<CanonicalKey>,
    /// The definition it names; `None` for a glob, a module or a crate.
    pub target: Option<ItemId>,
    /// The package that defines what it names.
    pub target_package: NodeId,
    pub kind: ReexportKind,
    pub file: Option<FileId>,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone)]
pub struct ImportPath {
    /// The module of the `use`.
    pub from: NodeId,
    pub target: ItemId,
    /// The package whose crate the path starts at.
    pub via: NodeId,
    pub written: Vec<String>,
    pub test: bool,
    pub file: Option<FileId>,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrapper {
    Forwarder {
        target: ItemId,
        fields: Vec<ItemId>,
    },
    Accessor {
        lent: Vec<ItemId>,
        copied: Vec<ItemId>,
        stored: Vec<ItemId>,
        to_read: bool,
        /// As in `RawAccessor::unwraps`.
        unwraps: bool,
    },
}

/// An error handled only by logging it (`log-and-swallow`); fields as in `RawLogSwallow`.
#[derive(Debug, Clone)]
pub struct LogSwallow {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub shape: String,
    pub error: String,
    pub call: Option<String>,
    pub logger: String,
    pub outcome: String,
    pub returns: String,
}

/// An error converted without its `source()` chain (`error-source-erasure`); fields as in
/// `RawSourceErasure`.
#[derive(Debug, Clone)]
pub struct SourceErasure {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub error: String,
    pub call: Option<String>,
    pub target: String,
    pub via: String,
    pub holds: String,
    /// Where the conversion is written: "`map_err`", "the `Err` arm", "the `if let Err` branch".
    pub shape: String,
}

/// A copy that a reference could replace (`needless-clone`); fields as in `RawNeedlessClone`.
#[derive(Debug, Clone)]
pub struct NeedlessClone {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub copied: String,
    pub borrow: Option<String>,
    pub ty: String,
    pub binding: Option<String>,
    pub usage: CopyUse,
    pub in_loop: bool,
}

/// A copy that a by-value parameter asks for; fields as in `RawForcedClone`.
#[derive(Debug, Clone)]
pub struct ForcedClone {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub holder: Option<ItemId>,
    pub copied: String,
    pub callee: ItemId,
    pub index: u32,
}

/// An `Rc` or `Arc` that never gets a second owner; fields as in `RawNewPointer`.
#[derive(Debug, Clone)]
pub struct UnsharedPointer {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub key: String,
    pub ty: String,
    pub pointee: String,
    pub is_unsized: bool,
}

/// A by-value parameter that its function only reads; fields as in `RawReadParam`.
#[derive(Debug, Clone)]
pub struct ReadParam {
    pub name: String,
    pub ty: String,
    pub borrowed: String,
}

/// A spawned task or thread with a fallible output whose handle is dropped.
#[derive(Debug, Clone)]
pub struct DetachedTask {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub spawner: String,
    pub output: String,
    pub dropped: String,
    pub runs: Option<String>,
    pub option_failure: Option<u32>,
}

/// The size of a function's body; fields as in `RawBodySize`.
#[derive(Debug, Clone, Copy)]
pub struct BodySize {
    pub item: ItemId,
    pub size: u32,
}

/// A function whose body only calls another function; fields as in `RawForwarder`.
#[derive(Debug, Clone)]
pub struct Forwarder {
    pub item: ItemId,
    pub target: Callee,
    pub fields: Vec<ItemId>,
    pub arg_map: Vec<u32>,
    pub instance: u64,
    pub stripped: bool,
    /// The forwarder is declared to return `!`.
    pub never_returns: bool,
}

/// The function a forwarder calls.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Callee {
    Workspace(ItemId),
    /// Outside the workspace, by crate and definition path.
    External(String),
}

/// A function whose body is a constant "success" value while it ignores parameters.
#[derive(Debug, Clone)]
pub struct StubFn {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub item: ItemId,
    pub returns: String,
    pub unused: Vec<String>,
    pub marker: String,
    pub trait_impl: bool,
    pub from_string: bool,
}

#[derive(Debug)]
pub struct BoolArg {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub callee: ItemId,
    /// Index of the parameter in the callee's signature, `self` included.
    pub param_index: u32,
    pub param_name: String,
    pub code: String,
    pub via: BoolArgVia,
}

#[derive(Debug)]
pub struct TupleIndex {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub callee: ItemId,
    pub index: u32,
}

/// A type parameter: the item that declares it and its index in that item's generics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GenericParam {
    pub owner: ItemId,
    pub index: u32,
}

#[derive(Debug, Clone)]
pub struct ParamDecl {
    pub name: String,
    pub file: Option<FileId>,
    pub line: u32,
    pub column: u32,
    pub closure_output: bool,
    pub forwarded_only: bool,
    /// As in `RawGenericParam::picks_items`.
    pub picks_items: bool,
}

/// An argument of a type parameter; fields as in `WireTyArg`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TyArg {
    Type {
        text: String,
        hash: u64,
        key: Option<ItemId>,
        kind: ArgKind,
    },
    Param(GenericParam),
    Opaque,
}

#[derive(Debug, Clone)]
pub struct Instantiation {
    pub param: GenericParam,
    pub arg: TyArg,
    pub holder: Option<ItemId>,
    pub file: FileId,
    pub line: u32,
    pub column: u32,
}

/// The concrete types production code gives one type parameter. Each map keeps at most
/// [`InstanceSet::KEPT`] types, by hash: enough to tell one type from several.
#[derive(Debug, Clone, Default)]
pub struct InstanceSet {
    pub counted: BTreeMap<u64, InstanceArg>,
    /// `PhantomData`, marker types (fieldless workspace types that are the argument of no
    /// other parameter and bring no associated type or constant to this one), and `()` and `!` for a parameter of a type. For a parameter of a
    /// function, `()` is most often a real result, such as the value of a closure.
    pub fillers: BTreeMap<u64, InstanceArg>,
    /// Some argument is not known: a type that code cannot name, or a parameter that a
    /// trait call or code outside the workspace fills.
    pub open: bool,
}

impl InstanceSet {
    pub const KEPT: usize = 2;
}

/// A concrete argument that test code gives a type parameter, and the first place that does.
#[derive(Debug, Clone)]
pub struct TestInstance {
    pub text: String,
    /// The workspace struct, enum or union it is, references peeled.
    pub key: Option<ItemId>,
    pub kind: ArgKind,
    pub path: String,
    pub line: u32,
}

/// A concrete argument and where it comes from.
#[derive(Debug, Clone)]
pub struct InstanceArg {
    pub text: String,
    /// The workspace struct, enum or union it is, references peeled.
    pub key: Option<ItemId>,
    /// The first production place that gives it, for an argument given directly.
    pub site: Option<(FileId, u32, u32)>,
    /// The parameter it comes through, for an argument passed on by another generic.
    pub via: Option<GenericParam>,
}

/// A non-suspendable guard held alive across `.await` in production async code.
#[derive(Debug)]
pub struct HeldAcrossAwait {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    pub guard_type: String,
    pub await_sites: Vec<RawAwaitSite>,
}

/// A production read of a `serde_json::Value` by literal string keys or a JSON pointer.
#[derive(Debug, Clone)]
pub struct JsonAccess {
    pub file: FileId,
    pub line: u32,
    pub column: u32,
    /// The last line and the column after the code the fact is about.
    pub end: (u32, u32),
    pub holder: Option<ItemId>,
    /// Literal string keys traversed along this lookup chain (length >= 1).
    pub keys: Vec<String>,
    /// The expression as written, on one line.
    pub code: String,
}

/// A place that names a trait as a bound; fields as in `RawBoundSite`.
#[derive(Debug, Clone)]
pub struct BoundSite {
    pub trait_item: ItemId,
    pub kind: BoundKind,
    pub file: FileId,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BoundKind {
    Param(GenericParam),
    Dyn(TyArg),
    Untracked,
}

impl Program {
    /// The workspace packages that `package` depends on, directly or through others.
    pub fn dependencies(&self, package: NodeId) -> BTreeSet<NodeId> {
        let mut seen = BTreeSet::new();
        let mut stack = vec![package];
        while let Some(node) = stack.pop() {
            for &dep in self.workspace_deps.get(&node).into_iter().flatten() {
                if dep != package && seen.insert(dep) {
                    stack.push(dep);
                }
            }
        }
        seen
    }

    /// A type parameter of an item that a call through a trait fills: a trait, a trait
    /// method, an impl of a trait or one of its methods. Korsai records the trait's
    /// arguments at such a call, not the implementation's.
    pub fn filled_by_dispatch(&self, owner: ItemId) -> bool {
        self.item(owner).is_some_and(|item| {
            item.flags.contains(ItemFlags::TRAIT_IMPL)
                || self.trait_ids.contains(&owner)
                || item
                    .parent
                    .is_some_and(|parent| self.trait_ids.contains(&parent))
        })
    }

    /// Direct child items whose `parent` is `id`, in ascending `ItemId` order.
    pub fn children(&self, id: ItemId) -> &[ItemId] {
        self.children_of.get(id.index()).map_or(&[], Vec::as_slice)
    }

    /// Iterates every item paired with its [`ItemId`].
    pub fn iter_items(&self) -> impl Iterator<Item = (ItemId, &Item)> {
        self.items
            .iter()
            .enumerate()
            .map(|(index, item)| (ItemId::new(index), item))
    }

    /// Whether `pkg` exposes external public API to callers outside the workspace.
    ///
    /// In workspaces that contain at least one binary target, only registry-ready libraries
    /// (`registry_packages`) count as external API so internal libraries lacking both
    /// `publish = false` and crates.io metadata are analyzed like workspace-internal code.
    /// Libraries with a user next to the workspace are in that set too.
    /// In library-only workspaces with zero binary targets, all libraries without
    /// `publish = false` (`publishable_packages`) stay conservatively treated as external API.
    pub fn is_external_api_package(&self, pkg: NodeId) -> bool {
        if self.has_binary_target {
            self.registry_packages.contains(&pkg)
        } else {
            self.publishable_packages.contains(&pkg)
        }
    }

    /// An item that code outside the workspace can name: exported by a package with external
    /// API. For an impl, its type.
    pub fn used_outside(&self, id: ItemId) -> bool {
        let Some(item) = self.item(id) else {
            return false;
        };
        if item.kind == ItemKind::Impl {
            return item.parent.is_some_and(|parent| self.used_outside(parent));
        }
        item.flags.contains(ItemFlags::EXPORTED)
            && self
                .tree
                .package_of(item.owner)
                .is_some_and(|package| self.is_external_api_package(package))
    }

    pub fn item(&self, id: ItemId) -> Option<&Item> {
        self.items.get(id.index())
    }

    pub fn file(&self, id: FileId) -> Option<&File> {
        self.files.get(id.index())
    }

    pub fn field(&self, id: ItemId) -> FieldFacts {
        self.item(id)
            .and_then(|item| item.field)
            .unwrap_or_default()
    }

    /// The feature that gates an item and that only dev-dependency edges switch on.
    pub fn dev_only_gate(&self, id: ItemId) -> Option<&str> {
        let item = self.item(id)?;
        let features = self
            .dev_only_features
            .get(&self.tree.package_of(item.owner)?)?;
        item.cfg_features
            .iter()
            .find(|feature| features.contains(*feature))
            .map(String::as_str)
    }
}

impl ItemId {
    pub(super) fn new(index: usize) -> Self {
        Self(u32::try_from(index).unwrap_or(u32::MAX))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl FileId {
    pub(super) fn new(index: usize) -> Self {
        Self(u32::try_from(index).unwrap_or(u32::MAX))
    }

    #[cfg(test)]
    pub(crate) const fn for_test(index: u32) -> Self {
        Self(index)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone)]
pub struct ConfigField {
    pub raw: RawConfigField,
    /// The owner is exported by a library a registry would accept: its users may read the field.
    pub public_api: bool,
}

/// Where a field is first read: in production code, and in test code.
#[derive(Debug, Clone, Default)]
pub struct FieldReads {
    pub production: Option<(FileId, u32, u32)>,
    pub test: Option<(FileId, u32, u32)>,
}
