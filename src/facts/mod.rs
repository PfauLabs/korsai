mod cargo;
mod fold;
mod instances;
mod load;
mod merge;
pub mod models;
mod program;
mod toolchain;
mod tree;

use crate::config::Configuration;
use crate::diagnostic::Error;
use models::schema::ModelsConfig;

pub use crate::wire::TargetKind;
pub use cargo::BuildFailure;
pub use load::{Located, TARGET_DIR};
pub use program::{
    BlockingCall, BodyHash, BoolArg, BoolArgVia, BoundKind, BoundSite, Callee, ClockContextKind,
    ClockUse, CrateAllow, DetachedTask, ErrorTextMatch, File, FileId, Forwarder, Gate,
    GenericParam, HeldAcrossAwait, ImportPath, InstanceArg, Item, ItemFlags, ItemId, ItemKind,
    JsonAccess, LockSection, LogSwallow, LookupKind, PanicKind, PanicSite, ParamDecl, Program,
    Reexport, ReexportKind, RefFlags, Reference, SourceErasure, StubFn, SwallowedError,
    TestInstance, TupleIndex, TyArg, Visibility, Wrapper,
};
pub(crate) use toolchain::rustc_path;
pub use tree::{NodeId, NodeKind, Tree};

/// Finds the workspace through `cargo metadata` without compiling anything.
pub fn locate(configuration: &Configuration) -> Result<Located, Error> {
    load::locate(configuration)
}

/// Compiles the workspace and merges its facts. Comes with the failure when some packages
/// did not compile: the program then holds the facts of the others.
pub fn analyze(
    located: Located,
    configuration: &Configuration,
    models: &ModelsConfig,
) -> Result<(Program, Option<BuildFailure>), Error> {
    let loaded = load::load(located, configuration, models)?;
    let program = merge::merge(loaded.crates, &loaded.packages);
    Ok((program, loaded.failure))
}

pub fn setup(target: Option<&str>) -> Result<(), Error> {
    toolchain::setup(target)
}
