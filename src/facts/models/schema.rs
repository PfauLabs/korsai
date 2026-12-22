//! Declarative crate model TOML schema and wire-serializable resolved `ActiveModels`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::semver::VersionReq;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrateHeader {
    pub name: String,
    #[serde(default)]
    pub version: VersionReq,
}

/// User model configuration extracted from `korsai.toml` / `[workspace.metadata.korsai]`.
#[derive(Debug, Clone, Default)]
pub struct ModelsConfig {
    /// Paths to additional model TOML files, relative to workspace root.
    pub files: Vec<String>,
    /// Built-in preset crate or pack names to disable (normalized `-` -> `_`).
    pub disable_models: BTreeSet<String>,
    /// Project-local inline model rules (always active).
    pub inline: InlineModels,
}

/// Model rules for `time-in-test`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimeInTestModel {
    /// Clock crates or types whose `elapsed`/`duration_since` count as timing measurements.
    pub clocks: BTreeSet<String>,
    /// Real external/async I/O calls, types (`Type::*`), or modules (`krate::mod::*`).
    pub real_io: BTreeSet<String>,
    /// Real-time wait calls (`tokio::time::sleep`, `async_std::task::sleep`, ...).
    pub sleep: BTreeSet<String>,
    /// Clock-read calls (`chrono::Utc::now`, `tokio::time::Instant::now`, ...).
    pub now: BTreeSet<String>,
    /// Calls that pause or advance a fake clock (`tokio::time::pause`, ...).
    pub fake: BTreeSet<String>,
    /// Timeout wrappers that bound polling loops (`tokio::time::timeout`, ...).
    pub timeouts: BTreeSet<String>,
    /// Attribute macros marking a function as a test (`tokio::test`, `rstest`, ...).
    pub test_macros: BTreeSet<String>,
    /// Test attribute macros that always run under a paused/simulated clock (`madsim::test`, ...).
    pub paused_test_macros: BTreeSet<String>,
}

/// Model rules for `panic-reachable-from-pub`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PanicsModel {
    /// Calls (including trait methods on concrete `Self`) guaranteed `Ok`/`Some` so `.unwrap()`/`.expect()` cannot panic.
    pub infallible: BTreeSet<String>,
    /// External `.len()` methods for sequence bounds proofs (`bytes::Bytes::len`, ...).
    pub len_methods: BTreeSet<String>,
    /// External byte-buffer / sequence ADTs with slice-like `0..len()` indexing (`bytes::Bytes`, ...).
    pub slice_types: BTreeSet<String>,
    /// Methods converting `Option<T>` -> `Result<T, E>` preserving the inner value (`anyhow::Context::context`, ...).
    pub context_methods: BTreeSet<String>,
    /// Calls whose result depends only on their arguments (`regex::Regex::new`, ...): an
    /// `unwrap` of one with constant arguments fails on every run or on none.
    pub pure: BTreeSet<String>,
}

/// Model rules for `silent-error`, `log-and-swallow`, and `error-source-erasure`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SilentErrorModel {
    /// Calls whose `Err` is a normal expected outcome when discarded (`rustls::CryptoProvider::install_default`, ...).
    pub normal_err: BTreeSet<String>,
    /// Error types whose `Err` is a normal control-flow outcome (`chrono::OutOfRangeError`, ...).
    pub normal_err_types: BTreeSet<String>,
    /// Calls whose `Err` is benign with `.unwrap_or*` (`tracing_subscriber::EnvFilter::try_from_default_env`, ...).
    pub optional_api: BTreeSet<String>,
    /// Crates whose macros log (`log`, `tracing`, `tracing_core`).
    pub log_crates: BTreeSet<String>,
    /// Crates whose channel send/recv errors mean the peer dropped (`tokio`, `flume`, ...).
    pub channel_crates: BTreeSet<String>,
    /// Third-party I/O, network, database, and parse error types flagged even on `if let Ok(..)`.
    pub strict_errors: BTreeSet<String>,
    /// Signal futures returning `()` whose `timeout(d, sig)` is a pure wait (`tokio::sync::Notify::notified`, ...).
    pub timeout_waits: BTreeSet<String>,
    /// Error chain containers that do not directly implement `std::error::Error` (`anyhow::Error`, `eyre::Report`).
    pub error_containers: BTreeSet<String>,
}

/// Model rules for `blocking-in-async`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BlockingModel {
    /// Blocking calls disallowed inside async functions.
    pub calls: BTreeSet<String>,
    /// Calls that offload blocking work off the async executor (`tokio::task::spawn_blocking`, ...).
    pub offload: BTreeSet<String>,
}

/// Model rules for `detached-fallible-task`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TasksModel {
    /// Crates whose `spawn`/`spawn_local`/`spawn_blocking` return a `JoinHandle`.
    pub spawner_crates: BTreeSet<String>,
    /// Task methods whose call explicitly detaches a task (`gpui::Task::detach`, ...).
    pub detach_methods: BTreeSet<String>,
}

/// Model rules for `inert-config-field` and CLI DTO detection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigModel {
    /// CLI parser traits whose derived fields are read by the macro (`clap::Parser`, ...).
    pub cli_traits: BTreeSet<String>,
    /// Framework request extractors that deserialize their type argument (`axum::Json`, ...).
    pub extractors: BTreeSet<String>,
    /// Crates whose deserializers load configuration files/env.
    pub config_crates: BTreeSet<String>,
}

/// Model rules for `pass-through-layer`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PassthroughModel {
    /// Lock methods whose guard a forwarder may call through (`tokio::sync::Mutex::lock`, ...).
    pub locks: BTreeSet<String>,
}

/// Model rules for `held-across-await`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HeldAcrossAwaitModel {
    /// Guard types that must not be held alive across `.await` (`tracing::span::EnteredSpan`, ...).
    pub types: BTreeSet<String>,
}

/// Model rules for `single-impl-trait`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SingleImplModel {
    /// Traits whose subtraits the framework takes as `dyn Trait` only, so the one type that
    /// implements such a subtrait cannot stand in for it (`salsa::Database`).
    pub dyn_supertraits: BTreeSet<String>,
}

macro_rules! impl_rule_section {
    ($ty:ty { $($field:ident),+ $(,)? }) => {
        impl $ty {
            #[must_use]
            pub fn is_empty(&self) -> bool {
                $(self.$field.is_empty())&&+
            }

            pub fn merge_from(&mut self, other: &Self) {
                $(self.$field.extend(other.$field.iter().cloned());)+
            }
        }
    };
}

impl_rule_section!(TimeInTestModel {
    clocks,
    real_io,
    sleep,
    now,
    fake,
    timeouts,
    test_macros,
    paused_test_macros,
});
impl_rule_section!(PanicsModel {
    infallible,
    len_methods,
    slice_types,
    context_methods,
    pure,
});
impl_rule_section!(SilentErrorModel {
    normal_err,
    normal_err_types,
    optional_api,
    log_crates,
    channel_crates,
    strict_errors,
    timeout_waits,
    error_containers,
});
impl_rule_section!(BlockingModel { calls, offload });
impl_rule_section!(TasksModel {
    spawner_crates,
    detach_methods,
});
impl_rule_section!(ConfigModel {
    cli_traits,
    extractors,
    config_crates,
});
impl_rule_section!(PassthroughModel { locks });
impl_rule_section!(HeldAcrossAwaitModel { types });
impl_rule_section!(SingleImplModel { dyn_supertraits });

macro_rules! define_model_containers {
    ($($section:ident : $ty:ty),+ $(,)?) => {
        /// A parsed model TOML file (`models/*.toml` or a user-supplied `models = ["..."]` file).
        ///
        /// A file may use one of three forms:
        /// 1. Single crate pack: `[crate]` header (`name` + optional `version`) plus top-level rule sections.
        /// 2. Multi-crate pack: `[[crates]]` array, each entry with `name`, optional `version`, and rule sections.
        /// 3. Project-local file (no `[crate]` or `[[crates]]`): top-level rule sections, always active.
        #[derive(Debug, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct ModelFile {
            #[serde(rename = "crate")]
            pub krate: Option<CrateHeader>,
            pub crates: Vec<CratePackEntry>,
            $(pub $section: $ty,)+
        }

        #[derive(Debug, Clone, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct CratePackEntry {
            pub name: String,
            #[serde(default)]
            pub version: VersionReq,
            $(
                #[serde(default)]
                pub $section: $ty,
            )+
        }

        /// Inline `[models]` table in `korsai.toml` / `[workspace.metadata.korsai]`.
        #[derive(Debug, Clone, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct InlineModels {
            /// Additional model TOML files relative to the workspace root (useful when combining
            /// external files with inline `[models.*]` tables in one TOML document).
            pub files: Vec<String>,
            $(pub $section: $ty,)+
        }

        /// The deterministic, merged set of active crate models passed from Phase 2 (`korsai`)
        /// to Phase 1 (`korsai-driver`) via `models.json`.
        #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct ActiveModels {
            $(pub $section: $ty,)+
        }

        impl ModelFile {
            /// Whether any top-level rule section is non-empty.
            #[must_use]
            pub fn has_top_level_rules(&self) -> bool {
                $(!self.$section.is_empty())||+
            }
        }

        #[cfg(test)]
        impl CratePackEntry {
            /// Whether any rule section is non-empty.
            #[must_use]
            pub fn has_rules(&self) -> bool {
                $(!self.$section.is_empty())||+
            }
        }

        impl ActiveModels {
            pub fn merge_inline(&mut self, source: &InlineModels) {
                $(self.$section.merge_from(&source.$section);)+
            }

            pub fn merge_entry(&mut self, source: &CratePackEntry) {
                $(self.$section.merge_from(&source.$section);)+
            }

            pub fn merge_file_top(&mut self, source: &ModelFile) {
                $(self.$section.merge_from(&source.$section);)+
            }
        }
    };
}

define_model_containers!(
    time_in_test: TimeInTestModel,
    panics: PanicsModel,
    silent_error: SilentErrorModel,
    blocking: BlockingModel,
    tasks: TasksModel,
    config: ConfigModel,
    passthrough: PassthroughModel,
    held_across_await: HeldAcrossAwaitModel,
    single_impl: SingleImplModel,
);
