//! An earlier state of the repository in a temporary directory, for `--since`.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::diagnostic::Error;

/// The size above which a file is taken for data that no `cargo check` reads: a dump, a video,
/// the weights of a model.
const LARGEST_COPY: u64 = 64 * 1024 * 1024;

/// The commit where `HEAD` left the history of a revision.
pub struct Base {
    /// The top of the work tree.
    top: PathBuf,
    /// The directory it was looked up in, relative to `top`.
    prefix: PathBuf,
    commit: String,
}

impl Base {
    /// Looks the commit up in the repository around `dir`.
    ///
    /// # Errors
    ///
    /// Returns an error when `dir` is in no repository, or `revision` names no commit there or
    /// one that has no history in common with `HEAD`.
    pub fn find(dir: &Path, revision: &str) -> Result<Self, Error> {
        let top = run(git(dir).args(["rev-parse", "--show-toplevel"]))
            .map_err(|error| Error::git(format!("--since needs a git repository: {error}")))?;
        let top = PathBuf::from(line(&top));
        run(git(&top)
            .args(["rev-parse", "--quiet", "--verify", "--end-of-options"])
            .arg(format!("{revision}^{{commit}}")))
        .map_err(|_| Error::git(format!("--since: there is no commit `{revision}` here; a shallow clone lacks it until it is fetched, with `fetch-depth: 0` of actions/checkout for example")))?;
        let commit = run(git(&top).args(["merge-base", "--end-of-options", revision, "HEAD"]))
            .map_err(|_| Error::git(format!("--since: `{revision}` and HEAD have no commit in common here; a shallow clone may lack it, and `git fetch --unshallow` gets it")))?;
        let prefix = run(git(dir).args(["rev-parse", "--show-prefix"]))?;
        Ok(Self {
            top,
            prefix: PathBuf::from(line(&prefix)),
            commit: line(&commit).to_owned(),
        })
    }

    /// Writes the repository as it was at the commit into a new directory. Nothing is written
    /// into the repository.
    ///
    /// Files that git ignores have no history, but a build may need them, such as generated
    /// code or the page a server embeds. Those of today stand in for them, and so do submodules.
    ///
    /// # Errors
    ///
    /// Returns an error when git fails or a file cannot be written.
    pub fn check_out(&self) -> Result<CheckOut, Error> {
        let checkout = CheckOut::new(&self.prefix)?;
        let tree = &checkout.tree;
        self.make_repository(tree)?;

        let index = tree.join(".git").join("index");
        let with_index = || {
            let mut command = git(&self.top);
            command.env("GIT_INDEX_FILE", &index);
            command
        };
        run(with_index().args(["read-tree", &self.commit]))?;
        let mut into = OsString::from("--prefix=");
        into.push(tree);
        into.push("/");
        // Git LFS would download the older files into the user's repository.
        run(with_index()
            .args(["checkout-index", "--all"])
            .arg(into)
            .env("GIT_LFS_SKIP_SMUDGE", "1"))?;

        let ignored = run(git(&self.top)
            .args(["ls-files", "-z", "--others", "--ignored"])
            .args(["--exclude-standard", "--directory"]))?;
        let entries = run(with_index().args(["ls-files", "-z", "--stage"]))?;
        let submodules = entries
            .split_terminator('\0')
            .filter(|entry| entry.starts_with("160000 "))
            .filter_map(|entry| entry.split_once('\t'))
            .map(|(_, name)| name);
        for name in ignored.split_terminator('\0').chain(submodules) {
            // Without the slash at the end of a directory, which would follow a link.
            let path = Path::new(name.trim_end_matches('/'));
            lend(&self.top, tree, path).map_err(|error| {
                Error::io(format!("--since: cannot copy the ignored `{name}`"), error)
            })?;
        }
        Ok(checkout)
    }

    /// Makes `tree` a repository of its own at the commit, which reads the objects of the
    /// user's one: build scripts and macros ask git for the version of the code.
    fn make_repository(&self, tree: &Path) -> Result<(), Error> {
        let format = run(git(&self.top).args(["rev-parse", "--show-object-format"]))?;
        run(git(&self.top)
            .args(["init", "--quiet", "--template="])
            .arg(format!("--object-format={}", line(&format)))
            .arg(tree))?;
        let paths = run(git(&self.top)
            .args(["rev-parse", "--path-format=absolute"])
            .args(["--git-path", "objects", "--git-path", "shallow"]))?;
        let tags = run(git(&self.top)
            .args(["for-each-ref", "--format=%(objectname) %(refname)"])
            .arg("refs/tags"))?;
        let mut paths = paths.lines();
        let own = tree.join(".git");
        let written = (|| {
            let info = own.join("objects").join("info");
            fs::create_dir_all(&info)?;
            fs::write(
                info.join("alternates"),
                format!("{}\n", paths.next().unwrap_or_default()),
            )?;
            fs::write(own.join("packed-refs"), &tags)?;
            // The commits where the history of a shallow clone ends.
            match paths.next().map(Path::new) {
                Some(shallow) if shallow.is_file() => {
                    fs::copy(shallow, own.join("shallow")).map(|_| ())
                }
                _ => Ok(()),
            }
        })();
        written.map_err(|error| {
            Error::io(format!("--since: cannot write {}", own.display()), error)
        })?;
        run(git(tree).args(["update-ref", "--no-deref", "HEAD", &self.commit])).map(|_| ())
    }
}

/// A temporary directory with an earlier state of a repository, deleted when dropped.
pub struct CheckOut {
    temp: PathBuf,
    /// The top of the repository.
    tree: PathBuf,
    /// The directory that the commit was looked up in.
    root: PathBuf,
}

impl CheckOut {
    fn new(prefix: &Path) -> Result<Self, Error> {
        let failed = |error| Error::io("--since: cannot create a temporary directory", error);
        let parent = crate::wire::canonicalize(&std::env::temp_dir()).map_err(failed)?;
        let mut attempt = 0_u32;
        loop {
            let temp = parent.join(format!("korsai-since-{}-{attempt}", std::process::id()));
            match create_private(&temp) {
                Ok(()) => {
                    let tree = temp.join("tree");
                    return Ok(Self {
                        root: tree.join(prefix),
                        tree,
                        temp,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
                Err(error) => return Err(failed(error)),
            }
        }
    }

    /// The directory that the commit was looked up in, if it was a Cargo workspace then.
    pub fn workspace(&self) -> Option<&Path> {
        self.root
            .join("Cargo.toml")
            .is_file()
            .then_some(self.root.as_path())
    }

    /// `message` about the older state with the paths as they are in the repository.
    pub fn explain(&self, message: &str) -> String {
        let below = |dir: &Path| format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR);
        let message = message.replace(&below(&self.tree), "");
        let outside = message.replace(&below(&self.temp), "../");
        if outside == message {
            return message;
        }
        format!(
            "{outside}\n\nThe older state is in a temporary directory, where a relative path to something outside of the repository leads nowhere; an absolute path works"
        )
    }
}

impl Drop for CheckOut {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.temp) {
            eprintln!("korsai: cannot delete {}: {error}", self.temp.display());
        }
    }
}

/// Creates a directory that other users of the machine cannot look into.
fn create_private(dir: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix has a mode"))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Copies what is at `name` below `from` to the same place below `to`, as far as nothing is
/// there and a build can need it. It never writes through a link of the older state.
fn lend(from: &Path, to: &Path, name: &Path) -> io::Result<()> {
    let parents: Vec<&Path> = name.ancestors().skip(1).collect();
    for parent in parents.into_iter().rev() {
        if parent.as_os_str().is_empty() {
            continue;
        }
        if left_out(&from.join(parent)) || !make_dir(&to.join(parent))? {
            return Ok(());
        }
    }
    copy(&from.join(name), &to.join(name))
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    // A build could not read a file of another user either, and one that is gone was a
    // temporary file.
    let readable = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => Ok(()),
        _ => Err(error),
    };
    let metadata = match from.symlink_metadata() {
        // A build may read a file through a link. A directory would be copied twice.
        Ok(link) if link.is_symlink() => match from.metadata() {
            Ok(metadata) if metadata.is_file() => metadata,
            _ => return Ok(()),
        },
        Ok(metadata) => metadata,
        Err(error) => return readable(error),
    };
    if metadata.is_file() {
        if metadata.len() > LARGEST_COPY
            || to.symlink_metadata().is_ok()
            || from.file_name() == Some(OsStr::new(".git"))
        {
            return Ok(());
        }
        return fs::copy(from, to).map_or_else(readable, |_| Ok(()));
    }
    // The directory for temporary files may be an ignored one.
    if !metadata.is_dir() || to.starts_with(from) || left_out(from) || !make_dir(to)? {
        return Ok(());
    }
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(error) => return readable(error),
    };
    for entry in entries {
        let entry = entry?;
        copy(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Makes sure that `dir` is a directory, and gives `false` when something else is there.
fn make_dir(dir: &Path) -> io::Result<bool> {
    match dir.symlink_metadata() {
        Ok(metadata) => Ok(metadata.is_dir()),
        Err(_) => fs::create_dir(dir).map(|()| true),
    }
}

/// Directories that can be large and that no `cargo check` reads: caches, build output and
/// what other tools keep in `node_modules` and hidden directories.
fn left_out(dir: &Path) -> bool {
    let name = dir.file_name().unwrap_or_default();
    name == "node_modules"
        || (name != ".cargo" && name.as_encoded_bytes().starts_with(b"."))
        || dir.join("CACHEDIR.TAG").is_file()
        || (name == "target" && dir.with_file_name("Cargo.toml").is_file())
}

/// A git command in `dir`. A hook of git has set variables for its own repository and index,
/// which would lead astray here.
pub fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_PREFIX",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
    ] {
        command.env_remove(variable);
    }
    command
}

/// What a git command prints.
fn run(command: &mut Command) -> Result<String, Error> {
    let output = command
        .output()
        .map_err(|error| Error::io("cannot run git", error))?;
    if !output.status.success() {
        return Err(Error::git(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `output` without the line break at its end.
fn line(output: &str) -> &str {
    output.trim_end_matches(['\r', '\n'])
}
