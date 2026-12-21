mod compact;
mod facts;
mod hash;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

pub use facts::*;
pub use hash::{StableHash, canonicalize, facts_file_name, normalize_lexical};

/// Version of the facts format that `korsai-driver` writes and `korsai` reads.
/// Bump it whenever a change to these types or to the extraction makes old facts
/// files wrong; the loader regenerates any facts file whose version differs.
pub const WIRE_VERSION: u32 = 61;

/// Schema version of the pre-extracted facts manifest accepted by `korsai check --facts-manifest`.
pub const FACTS_MANIFEST_VERSION: u32 = 1;

macro_rules! define_flags {
    (
        $(#[$meta:meta])*
        pub struct $name:ident($repr:ty) {
            $(
                $(#[$flag_meta:meta])*
                const $flag:ident = $bit:expr;
            )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
        pub struct $name($repr);

        impl $name {
            pub const EMPTY: Self = Self(0);
            $(
                $(#[$flag_meta])*
                pub const $flag: Self = Self($bit);
            )+
            const ALL_BITS: $repr = 0 $(| $bit)+;

            #[must_use]
            pub const fn bits(self) -> $repr {
                self.0
            }

            #[must_use]
            pub const fn from_bits(bits: $repr) -> Option<Self> {
                if (bits & !Self::ALL_BITS) == 0 {
                    Some(Self(bits))
                } else {
                    None
                }
            }

            #[must_use]
            pub const fn contains(self, other: Self) -> bool {
                (self.0 & other.0) == other.0
            }

            #[must_use]
            pub const fn intersects(self, other: Self) -> bool {
                (self.0 & other.0) != 0
            }

            pub fn set(&mut self, flag: Self, enabled: bool) {
                if enabled {
                    self.0 |= flag.0;
                } else {
                    self.0 &= !flag.0;
                }
            }
        }

        impl BitOr for $name {
            type Output = Self;

            fn bitor(self, rhs: Self) -> Self {
                Self(self.0 | rhs.0)
            }
        }

        impl BitOrAssign for $name {
            fn bitor_assign(&mut self, rhs: Self) {
                self.0 |= rhs.0;
            }
        }
    };
}

define_flags! {
    /// Boolean attributes of a workspace definition ([`RawItem`] / `Item`).
    pub struct ItemFlags(u16) {
        const TRAIT_IMPL = 1 << 0;
        const TAKES_SELF = 1 << 1;
        const OWN_TEST = 1 << 2;
        const EXPORTED = 1 << 3;
        const ALLOW_DEAD_CODE = 1 << 4;
        const DEAD_CODE_JUSTIFIED = 1 << 5;
        const ENTRY_OR_FFI = 1 << 6;
        const ASYNC = 1 << 7;
        /// Not `async`, but returns a future built from an `async` block in its body.
        const ASYNC_LIKE = 1 << 8;
        const STRINGLY_ERROR = 1 << 9;
        const FROM_MACRO = 1 << 10;
        const CLI_DTO = 1 << 11;
        const DOC_HIDDEN = 1 << 12;
    }
}

define_flags! {
    /// Boolean attributes of a reference ([`RawRef`] / `Reference`).
    pub struct RefFlags(u8) {
        const TEST = 1 << 0;
        const OFFLOADED = 1 << 1;
        /// Written inside a `macro_rules!` body (or other expansion) of another package; positioned
        /// at the user's call site. Counts for liveness and call graphs, not for module structure.
        const FOREIGN_MACRO = 1 << 2;
        /// Runs only with debug assertions on: under `#[cfg(debug_assertions)]`, in
        /// `if cfg!(debug_assertions)` or in a `debug_assert!`.
        const DEBUG_ONLY = 1 << 3;
        /// Executed inside an `async fn`, `async` block, or `async` closure (as opposed to the
        /// synchronous preamble of an `ASYNC_LIKE` function before its `async` block).
        const IN_ASYNC = 1 << 4;
    }
}

define_flags! {
    /// Boolean attributes of a derived config field ([`RawConfigField`]).
    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct ConfigFieldFlags(u8) {
        /// `#[serde(skip)]`, `#[serde(skip_deserializing)]` or `#[arg(skip)]`: not read from input.
        const SKIPPED = 1 << 0;
        /// `#[serde(flatten)]` or `#[command(flatten)]`: the nested type's own fields are judged.
        const FLATTEN = 1 << 1;
        /// `#[allow(dead_code)]`/`#[expect(dead_code)]` with a reason (or another justified allow).
        const JUSTIFIED = 1 << 2;
        /// The owner is reachable from the crate's public API.
        const EXPORTED = 1 << 3;
        /// Initialized with a non-default value in a production struct literal.
        const INITIALIZED = 1 << 4;
    }
}

define_flags! {
    /// Boolean attributes of a production inherent method or free function ([`RawLayerFn`]).
    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct LayerFnFlags(u8) {
        /// Visible outside its own module (`pub`, `pub(crate)`, `pub(super)`, ...).
        const VISIBLE = 1 << 0;
        /// Reachable from the crate's public API.
        const EXPORTED = 1 << 1;
        /// An associated function without `self` that returns `Self` (or `Result`/`Option` of it).
        const CONSTRUCTOR = 1 << 2;
        /// The body checks its input: it branches, builds a `None` or an `Err`, or, for a
        /// constructor, returns `Option` or `Result` of `Self`.
        const VALIDATES = 1 << 3;
        /// The body is more than one expression over a field of `self`: it has control flow or a
        /// closure, calls a function or method that is neither on such a field nor a constructor
        /// of `Self`, or reads `self` itself, a parameter, a local or a static.
        const OWN_WORK = 1 << 4;
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Role {
    #[default]
    Normal,
    Test,
    Bench,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum WireItemKind {
    Type,
    Impl,
    Function,
    Field,
    Variant,
    Constant,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WireShape {
    Nothing,
    Scalar,
    Plain,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFieldFacts {
    pub shape: WireShape,
    pub may_escape: bool,
}

impl WireFieldFacts {
    #[must_use]
    pub fn holds_nothing(self) -> bool {
        self.shape == WireShape::Nothing
    }

    #[must_use]
    pub fn plain(self) -> bool {
        matches!(self.shape, WireShape::Scalar | WireShape::Plain)
    }

    #[must_use]
    pub fn scalar(self) -> bool {
        self.shape == WireShape::Scalar
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WireAccess {
    CopyOrRead,
    SharedBorrow,
    MethodCall,
    Work,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CanonicalKey {
    pub package: String,
    pub module: Vec<String>,
    pub kind: WireItemKind,
    pub name: String,
}

/// The workspace members that `korsai-driver` extracts. Each path is relative to the workspace
/// root, so that the plan is the same in every checkout of the workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspacePlan {
    #[serde(default)]
    pub packages: Vec<PackageInfo>,
    pub targets: Vec<TargetInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageInfo {
    pub package: String,
    #[serde(default)]
    pub manifest_dir: String,
    #[serde(default)]
    pub lib_crate: Option<String>,
    #[serde(default)]
    pub publishable_lib: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetInfo {
    pub src_path: String,
    pub package: String,
    pub crate_name: String,
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub target_kind: TargetKind,
}

/// Input manifest for `korsai check --facts-manifest <file>`, allowing non-Cargo build systems
/// (such as Bazel `rules_rust`) to run Phase 2 directly from pre-extracted `*.korsai.json` files.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactsManifest {
    /// Schema version; must equal [`FACTS_MANIFEST_VERSION`].
    pub version: u32,
    /// Optional workspace root for `korsai.toml`, suppressions, and source snippets. Relative paths
    /// are resolved from the manifest's directory; defaults to `<workspace>` (`.`).
    #[serde(default)]
    pub workspace_root: Option<String>,
    /// Paths to `*.korsai.json` files written by `korsai-driver`. Relative paths are resolved from
    /// the manifest's directory, falling back to `workspace_root`.
    pub facts: Vec<String>,
    /// Optional workspace-level package metadata that whole-workspace rules consult.
    #[serde(default)]
    pub workspace: WorkspaceMetadata,
}

/// Optional workspace-level package metadata for `--facts-manifest` runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceMetadata {
    /// Library packages whose `pub` API is exposed outside the workspace in library-only workspaces.
    pub publishable_packages: BTreeSet<String>,
    /// Publishable library packages published to a registry (external API even when binaries exist).
    pub registry_packages: BTreeSet<String>,
    /// Library packages used only by tests.
    pub dev_only_packages: BTreeSet<String>,
    /// Library packages used only at build time (build scripts / codegen).
    pub build_only_packages: BTreeSet<String>,
    /// Whether the workspace declares any binary target. When omitted, inferred from loaded facts.
    pub has_binary_target: Option<bool>,
    /// Packages declaring a binary target that was not compiled in this run.
    pub uncompiled_bin_packages: BTreeSet<String>,
    /// Normal workspace dependency edges (`package -> {dep_packages}`).
    pub workspace_deps: BTreeMap<String, BTreeSet<String>>,
    /// Features of a package enabled only via dev-dependencies (`package -> {features}`).
    pub dev_only_features: BTreeMap<String, BTreeSet<String>>,
}

/// A Cargo target's kind, in merge order: the library first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetKind {
    #[default]
    Lib,
    Bin,
    BuildScript,
    Example,
    Test,
    Bench,
    Other,
}

impl TargetKind {
    /// The module-path segment that keys a non-library target's own items (`bin`,
    /// `build-script`, ...); `None` for the library, whose items keep plain paths.
    #[must_use]
    pub fn segment(self) -> Option<&'static str> {
        match self {
            TargetKind::Lib => None,
            TargetKind::Bin => Some("bin"),
            TargetKind::BuildScript => Some("build-script"),
            TargetKind::Example => Some("example"),
            TargetKind::Test => Some("test"),
            TargetKind::Bench => Some("bench"),
            TargetKind::Other => Some("target"),
        }
    }
}

/// A place in a source file: a 1-based line and a 1-based column counted in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WirePoint {
    pub line: u32,
    pub column: u32,
}

/// How far a definition's own visibility reaches. A trait impl member has the trait's.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum WireVis {
    /// `pub`.
    Public,
    /// `pub(crate)`, or `pub(in ..)` up to the crate root.
    Crate,
    /// `pub(super)` or `pub(in ..)` short of the crate root.
    Restricted,
    /// No `pub`; also an impl block, which has no visibility of its own.
    #[default]
    Private,
}

/// A place in a file, as `RawPanicSite` writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSpan {
    pub line: u32,
    /// 1-based character column of `line`.
    pub column: u32,
    /// The last line of the construct and the 1-based column after it.
    pub end: (u32, u32),
}

#[derive(Debug, Clone, Default)]
pub struct CrateFacts {
    /// [`WIRE_VERSION`] of the driver that wrote the file; 0 when missing.
    pub wire_version: u32,
    pub package: String,
    pub target_src: String,
    pub role: Option<Role>,
    pub target_kind: TargetKind,
    pub is_test_harness: bool,
    pub modules: Vec<RawModule>,
    pub files: Vec<RawFile>,
    pub items: Vec<RawItem>,
    pub references: Vec<RawRef>,
    pub forwarders: Vec<RawForwarder>,
    pub accessors: Vec<RawAccessor>,
    pub clocks: Vec<RawClock>,
    pub clock_contexts: Vec<RawClockContext>,
    pub env_gate_calls: Vec<RawEnvGateCall>,
    pub swallowed_errors: Vec<RawSwallowedError>,
    pub blocking_calls: Vec<RawBlockingCall>,
    pub error_text_matches: Vec<RawErrorTextMatch>,
    pub error_text_calls: Vec<RawErrorTextCall>,
    pub error_text_param_matches: Vec<RawErrorTextParamMatch>,
    pub traits: Vec<RawTraitInfo>,
    pub trait_impls: Vec<RawTraitImpl>,
    pub derive_used: Vec<CanonicalKey>,
    pub log_swallows: Vec<RawLogSwallow>,
    pub source_erasures: Vec<RawSourceErasure>,
    pub detached_tasks: Vec<RawDetachedTask>,
    pub held_across_await: Vec<RawHeldAcrossAwait>,
    pub stub_fns: Vec<RawStubFn>,
    pub config_fields: Vec<RawConfigField>,
    pub field_reads: Vec<RawFieldRead>,
    pub config_uses: Vec<RawConfigUse>,
    pub layer_fns: Vec<RawLayerFn>,
    pub layer_types: Vec<RawLayerType>,
    pub conversions: Vec<RawConversion>,
    pub reexports: Vec<RawReexport>,
    pub import_paths: Vec<RawImportPath>,
    pub bool_args: Vec<RawBoolArg>,
    pub body_hashes: Vec<RawBodyHash>,
    pub tuple_indexes: Vec<RawTupleIndex>,
    pub panic_sites: Vec<RawPanicSite>,
    pub lock_sections: Vec<RawLockSection>,
    pub dispatches: Vec<RawDispatch>,
    pub generic_params: Vec<RawGenericParam>,
    pub instantiations: Vec<RawInstantiation>,
    pub bound_sites: Vec<RawBoundSite>,
    pub json_accesses: Vec<RawJsonAccess>,
}

impl CrateFacts {
    /// Whether this unit is a production build target (normal role and not a test harness).
    #[must_use]
    pub fn is_production_unit(&self) -> bool {
        self.role.unwrap_or(Role::Normal) == Role::Normal && !self.is_test_harness
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_flags_bit_round_trip_and_validation() {
        let all = [
            ItemFlags::TRAIT_IMPL,
            ItemFlags::TAKES_SELF,
            ItemFlags::OWN_TEST,
            ItemFlags::EXPORTED,
            ItemFlags::ALLOW_DEAD_CODE,
            ItemFlags::DEAD_CODE_JUSTIFIED,
            ItemFlags::ENTRY_OR_FFI,
            ItemFlags::ASYNC,
            ItemFlags::ASYNC_LIKE,
            ItemFlags::STRINGLY_ERROR,
            ItemFlags::FROM_MACRO,
            ItemFlags::CLI_DTO,
            ItemFlags::DOC_HIDDEN,
        ];
        let mut combined = ItemFlags::EMPTY;
        for flag in all {
            assert!(!combined.contains(flag));
            combined |= flag;
            assert!(combined.contains(flag));
            assert_eq!(ItemFlags::from_bits(flag.bits()), Some(flag));
        }
        assert_eq!(ItemFlags::from_bits(combined.bits()), Some(combined));
        assert_eq!(combined.bits(), (1 << 13) - 1);
        assert_eq!(ItemFlags::from_bits(1 << 13), None);
        assert_eq!(ItemFlags::from_bits(u16::MAX), None);

        combined.set(ItemFlags::EXPORTED, false);
        assert!(!combined.contains(ItemFlags::EXPORTED));
        combined.set(ItemFlags::EXPORTED, true);
        assert!(combined.contains(ItemFlags::EXPORTED));
    }

    #[test]
    fn ref_flags_bit_round_trip_and_validation() {
        let all = [
            RefFlags::TEST,
            RefFlags::OFFLOADED,
            RefFlags::FOREIGN_MACRO,
            RefFlags::DEBUG_ONLY,
            RefFlags::IN_ASYNC,
        ];
        let mut combined = RefFlags::EMPTY;
        for flag in all {
            combined |= flag;
            assert_eq!(RefFlags::from_bits(flag.bits()), Some(flag));
        }
        assert_eq!(RefFlags::from_bits(combined.bits()), Some(combined));
        assert_eq!(combined.bits(), (1 << 5) - 1);
        assert_eq!(RefFlags::from_bits(1 << 5), None);
        assert_eq!(RefFlags::from_bits(u8::MAX), None);
        assert!(combined.intersects(RefFlags::TEST | RefFlags::FOREIGN_MACRO));
        combined.set(RefFlags::TEST, false);
        assert!(!combined.contains(RefFlags::TEST));
        assert!(combined.intersects(RefFlags::TEST | RefFlags::FOREIGN_MACRO));
    }
}
