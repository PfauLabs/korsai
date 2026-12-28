//! What the check of an earlier state of a workspace takes from the check of today, so that it
//! compiles little more than the workspace itself.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use super::load::{TARGET_DIR, WorkspaceMember};
use crate::diagnostic::Error;

/// Gives the workspace at `then`, which has no `target/korsai`, copies of the compiled
/// dependencies of the one at `now`, which was just checked. Cargo compiles again what it cannot
/// use. The packages of the workspace, `members`, are left out: their code differs.
///
/// Without a `Cargo.lock` of its own, `then` also gets the versions of `now`.
///
/// # Errors
///
/// Returns an error when a file cannot be copied.
pub fn lend(now: &Path, then: &Path, members: &[WorkspaceMember]) -> Result<(), Error> {
    let from = now.join(TARGET_DIR);
    let to = then.join(TARGET_DIR);
    let failed = |error| Error::io(format!("cannot copy from `{}`", from.display()), error);
    // The older state may have a link there, which leads to the output of today.
    let target = then.join("target");
    if target.is_symlink() {
        fs::remove_file(&target)
            .or_else(|_| fs::remove_dir(&target))
            .map_err(failed)?;
    }
    let lockfile = then.join("Cargo.lock");
    if !lockfile.exists() {
        fs::copy(from.join("Cargo.lock"), lockfile).map_err(failed)?;
    }
    let packages: Vec<PathBuf> = compiled(&from)
        .map_err(failed)?
        .into_iter()
        .filter(|dir| {
            !members
                .iter()
                .any(|member| dir.ends_with(Path::new(&member.name)))
        })
        .collect();
    crate::parallel_map(&packages, |dir| {
        dir.strip_prefix(&from)
            .map_or(Ok(()), |package| copy(dir, &to.join(package)))
    })
    .into_iter()
    .collect::<io::Result<()>>()
    .map_err(failed)
}

/// The directories of the packages compiled in `target`: in `debug/build`, and for `--target` in
/// `<triple>/debug/build`.
fn compiled(target: &Path) -> io::Result<Vec<PathBuf>> {
    let mut packages = Vec::new();
    for dir in directories(target)?
        .into_iter()
        .chain([target.to_path_buf()])
    {
        let build = dir.join("debug").join("build");
        if build.is_dir() {
            packages.extend(directories(&build)?);
        }
    }
    Ok(packages)
}

fn directories(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Copies a directory with the times of its files, by which Cargo tells what is fresh.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            copy(&path, &target)?;
        } else if path.is_file() {
            fs::copy(&path, &target)?;
            // On Windows, a copy has the time of the original.
            if cfg!(unix) {
                File::open(&target)?.set_modified(path.metadata()?.modified()?)?;
            }
        }
    }
    Ok(())
}
