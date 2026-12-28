mod cargo;
mod code;
mod fold;
mod instances;
mod load;
mod manifest;
mod merge;
pub mod models;
mod neighbours;
mod program;
mod reuse;
mod revision;
mod toolchain;
mod tree;

use std::path::{Path, PathBuf};

use crate::config::Configuration;
use crate::diagnostic::Error;
use crate::wire::EditedSources;
use models::schema::ModelsConfig;

pub use crate::wire::TargetKind;
pub use cargo::BuildFailure;
pub use code::{Code, CodeBase};
pub use load::{TARGET_DIR, WorkspaceMember};
pub use program::{
    BlockingCall, BoolArg, BoolArgVia, BoundKind, BoundSite, Callee, ClockContextKind, ClockUse,
    CrateAllow, DetachedTask, ErrorTextMatch, File, FileId, ForcedClone, Forwarder, Gate,
    GenericParam, HeldAcrossAwait, ImportPath, InstanceArg, Item, ItemFlags, ItemId, ItemKind,
    JsonAccess, LockSection, LogSwallow, LookupKind, NeedlessClone, PanicKind, PanicSite,
    ParamDecl, Program, Reexport, ReexportKind, RefFlags, Reference, SourceErasure, StubFn,
    SwallowedError, TestInstance, TupleIndex, TyArg, UnsharedPointer, Visibility, Wrapper,
};
pub use reuse::lend;
pub use revision::Base;
pub(crate) use toolchain::rustc_path;
pub use tree::{NodeId, NodeKind, Tree};

/// A located workspace: either a Cargo workspace discovered via `cargo metadata`, or a
/// pre-extracted facts manifest from an external build system (such as Bazel `rules_rust`).
pub struct Located {
    kind: LocatedKind,
}

enum LocatedKind {
    Cargo(load::CargoLocated),
    Manifest(manifest::ManifestLocated),
}

impl Located {
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        match &self.kind {
            LocatedKind::Cargo(cargo) => cargo.workspace_root(),
            LocatedKind::Manifest(manifest) => &manifest.workspace_root,
        }
    }

    /// Directories of Cargo projects outside the workspace that build its packages by path.
    #[must_use]
    pub fn neighbours(&self) -> Vec<PathBuf> {
        match &self.kind {
            LocatedKind::Cargo(cargo) => cargo.neighbours(),
            LocatedKind::Manifest(_) => Vec::new(),
        }
    }

    #[must_use]
    pub fn workspace_members(&self) -> Vec<WorkspaceMember> {
        match &self.kind {
            LocatedKind::Cargo(cargo) => cargo.workspace_members(),
            LocatedKind::Manifest(_) => Vec::new(),
        }
    }
}

/// Finds the workspace through `--facts-manifest` or `cargo metadata` without compiling anything.
pub fn locate(configuration: &Configuration) -> Result<Located, Error> {
    if let Some(manifest_path) = &configuration.facts_manifest {
        let located = manifest::locate(manifest_path, &configuration.root)?;
        Ok(Located {
            kind: LocatedKind::Manifest(located),
        })
    } else {
        let located = load::locate(configuration)?;
        Ok(Located {
            kind: LocatedKind::Cargo(located),
        })
    }
}

/// Compiles the workspace, with `edits` in place of the files they name (or loads pre-extracted
/// facts), and merges the facts. Comes with the failure
/// when some packages did not compile: the program then holds the facts of the others.
pub fn analyze(
    located: Located,
    configuration: &Configuration,
    models: &ModelsConfig,
    edits: &EditedSources,
) -> Result<(Program, Option<BuildFailure>), Error> {
    let loaded = match located.kind {
        LocatedKind::Cargo(cargo) => load::load(cargo, configuration, models, edits)?,
        LocatedKind::Manifest(manifest) => manifest::load(manifest)?,
    };
    let program = merge::merge(loaded.crates, &loaded.packages);
    Ok((program, loaded.failure))
}

pub fn setup(target: Option<&str>) -> Result<(), Error> {
    toolchain::setup(target)
}
