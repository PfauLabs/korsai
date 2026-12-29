//! Works out the workspace plan of one unit from the compiler session, for build systems that
//! run every crate with one fixed driver command and so cannot hand each target its own
//! `KORSAI_PLAN` (Buck2 through its `clippy_driver` toolchain slot).

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use rustc_middle::ty::TyCtxt;
use rustc_span::def_id::{CrateNum, LOCAL_CRATE};

use korsai::units::invocation::flag_value;
use korsai::wire::{
    PackageInfo, Role, TargetInfo, TargetKind, UNMATCHED_TEST_PREFIX, WorkspacePlan,
};

use crate::files::FilePathCache;

/// Turns discovery on; must come before the rustc arguments.
const DISCOVER_FLAG: &str = "--korsai-discover";
/// A directory (relative to the project root) whose crates are third-party code.
const THIRD_PARTY_FLAG: &str = "--korsai-third-party=";

/// Why a unit's plan cannot be worked out.
#[derive(Debug)]
pub enum DiscoverError {
    UnknownFlag(String),
    EmptyThirdParty,
    NoMetadataPath,
    SourcesOutsideProject { crate_name: String },
}

impl fmt::Display for DiscoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFlag(flag) => write!(f, "unknown argument `{flag}`"),
            Self::EmptyThirdParty => write!(f, "`{THIRD_PARTY_FLAG}` names no directory"),
            Self::NoMetadataPath => {
                write!(f, "`{DISCOVER_FLAG}` needs `--emit=metadata=<path>`")
            }
            Self::SourcesOutsideProject { crate_name } => {
                write!(f, "the sources of `{crate_name}` are outside the project")
            }
        }
    }
}

impl std::error::Error for DiscoverError {}

/// What the command line of a discovering driver says about its unit.
pub struct Discovery {
    third_party: Vec<String>,
    /// Where the build system expects the unit's metadata; the facts go there instead.
    pub facts_file: PathBuf,
    /// The package directory, relative to the project root.
    package_dir: String,
    is_bin: bool,
}

/// Takes the leading `--korsai-*` arguments off `args`: `None` when discovery is off, otherwise
/// the third-party directories.
pub fn take_flags(args: &mut Vec<String>) -> Result<Option<Vec<String>>, DiscoverError> {
    let count = args
        .iter()
        .skip(1)
        .take_while(|arg| arg.starts_with("--korsai-"))
        .count();
    let mut discover = false;
    let mut third_party = Vec::new();
    for flag in args.drain(1..=count) {
        if flag == DISCOVER_FLAG {
            discover = true;
        } else if let Some(dir) = flag.strip_prefix(THIRD_PARTY_FLAG) {
            let dir = dir.trim_matches('/');
            if dir.is_empty() {
                return Err(DiscoverError::EmptyThirdParty);
            }
            third_party.push(dir.to_owned());
        } else {
            return Err(DiscoverError::UnknownFlag(flag));
        }
    }
    Ok(discover.then_some(third_party))
}

impl Discovery {
    /// Reads the expanded rustc arguments of a unit whose crate root is `source`.
    pub fn new(
        third_party: Vec<String>,
        args: &[String],
        source: &str,
    ) -> Result<Self, DiscoverError> {
        let facts_file = flag_value(args, "--emit")
            .as_deref()
            .and_then(|emit| emit.strip_prefix("metadata="))
            .map(PathBuf::from)
            .ok_or(DiscoverError::NoMetadataPath)?;
        Ok(Self {
            third_party,
            facts_file,
            package_dir: package_dir(args, source),
            is_bin: flag_value(args, "--crate-type").as_deref() == Some("bin"),
        })
    }

    /// The plan and target of the crate being compiled: every dependency whose sources belong to
    /// the project, outside the third-party directories, is a workspace library.
    pub fn plan(
        &self,
        tcx: TyCtxt<'_>,
        paths: &FilePathCache,
        is_test_harness: bool,
    ) -> Result<(WorkspacePlan, TargetInfo), DiscoverError> {
        let crate_name = tcx.crate_name(LOCAL_CRATE).as_str().to_owned();
        let Some(src_path) = root_file(tcx, paths, LOCAL_CRATE) else {
            return Err(DiscoverError::SourcesOutsideProject { crate_name });
        };
        let libs: BTreeSet<String> = tcx
            .crates(())
            .iter()
            .filter(|&&krate| {
                root_file(tcx, paths, krate).is_some_and(|file| self.is_first_party(&file))
            })
            .map(|&krate| tcx.crate_name(krate).as_str().to_owned())
            .collect();
        let package = if is_test_harness {
            format!("{UNMATCHED_TEST_PREFIX}{crate_name}")
        } else {
            crate_name.clone()
        };
        let mut packages = vec![PackageInfo {
            package: package.clone(),
            manifest_dir: self.package_dir.clone(),
            // A binary may use a library with its own name.
            lib_crate: libs.contains(&package).then(|| package.clone()),
            publishable_lib: false,
        }];
        packages.extend(
            libs.into_iter()
                .filter(|name| *name != package)
                .map(|name| PackageInfo {
                    package: name.clone(),
                    manifest_dir: String::new(),
                    lib_crate: Some(name),
                    publishable_lib: false,
                }),
        );
        let target = TargetInfo {
            src_path,
            package,
            crate_name,
            role: Role::Normal,
            // Whether a `--test` build is a crate's own test harness or an integration test shows
            // only next to the other units, so `korsai` decides (`test_facts` in the manifest).
            target_kind: if is_test_harness {
                TargetKind::Test
            } else if self.is_bin {
                TargetKind::Bin
            } else {
                TargetKind::Lib
            },
        };
        let plan = WorkspacePlan {
            packages,
            targets: vec![target.clone()],
        };
        Ok((plan, target))
    }

    fn is_first_party(&self, file: &str) -> bool {
        !is_under(file, "buck-out") && !self.third_party.iter().any(|dir| is_under(file, dir))
    }
}

fn is_under(file: &str, dir: &str) -> bool {
    file.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The file of `krate`'s root module relative to the project, `None` outside of it (the standard
/// library's `/rustc/<hash>/..`).
fn root_file(tcx: TyCtxt<'_>, paths: &FilePathCache, krate: CrateNum) -> Option<String> {
    let span = tcx.def_span(krate.as_def_id());
    let file = tcx.sess.source_map().lookup_source_file(span.lo());
    paths.rel_path(&file)
}

/// The directory `--remap-path-prefix` says the sources in the build directory come from.
fn package_dir(args: &[String], source: &str) -> String {
    args.iter()
        .filter_map(|arg| arg.strip_prefix("--remap-path-prefix="))
        .filter_map(|remap| remap.split_once('='))
        .find(|(from, _)| !from.is_empty() && source.starts_with(from))
        .map_or_default(|(_, to)| to.trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::{is_under, package_dir, take_flags};

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|&value| value.to_owned()).collect()
    }

    #[test]
    fn takes_only_leading_korsai_flags() {
        let mut line = args(&[
            "korsai-driver",
            "--korsai-discover",
            "--korsai-third-party=third-party/",
            "--crate-name=app",
        ]);
        assert_eq!(take_flags(&mut line).unwrap(), Some(args(&["third-party"])));
        assert_eq!(line, args(&["korsai-driver", "--crate-name=app"]));

        let mut plain = args(&["korsai-driver", "--crate-name=app"]);
        assert_eq!(take_flags(&mut plain).unwrap(), None);
        assert_eq!(plain.len(), 2);

        take_flags(&mut args(&["korsai-driver", "--korsai-typo"])).unwrap_err();
        take_flags(&mut args(&["korsai-driver", "--korsai-third-party=/"])).unwrap_err();
    }

    #[test]
    fn third_party_matches_whole_directories() {
        assert!(is_under("third-party/serde/src/lib.rs", "third-party"));
        assert!(!is_under("third-party-tools/src/lib.rs", "third-party"));
    }

    #[test]
    fn package_dir_comes_from_the_matching_remap() {
        let line = args(&[
            "--remap-path-prefix=other/=x/",
            "--remap-path-prefix=buck-out/v2/__app__/=crates/app/",
        ]);
        assert_eq!(
            package_dir(&line, "buck-out/v2/__app__/src/main.rs"),
            "crates/app"
        );
        assert_eq!(package_dir(&line, "src/main.rs"), "");
    }
}
