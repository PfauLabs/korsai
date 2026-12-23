use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::diagnostic::Error;

const BUILD_SYSROOT: &str = env!("KORSAI_BUILD_SYSROOT");
const TOOLCHAIN: &str = env!("KORSAI_TOOLCHAIN");
pub(super) const HOST: &str = env!("KORSAI_HOST");
/// The library korsai-driver links against, whose name differs between compiler versions.
const RUSTC_DRIVER: &str = env!("KORSAI_RUSTC_DRIVER");

pub(super) fn setup(target: Option<&str>) -> Result<(), Error> {
    if let Some(triple) = target
        && !is_target_triple(triple)
    {
        return Err(Error::cli(format!("`{triple}` is not a target triple")));
    }
    if let Some(sysroot) = bundled_sysroot() {
        match target {
            Some(triple) => install_bundled_std(&sysroot, triple)?,
            None => eprintln!("korsai: bundled rustc sysroot is already present; no setup needed"),
        }
        return Ok(());
    }
    let toolchain = host_toolchain();
    eprintln!("korsai: installing `{toolchain}` via rustup...");
    let had_default = Command::new("rustup")
        .arg("default")
        .output()
        .is_ok_and(|output| output.status.success());
    run_tool(
        // korsai itself runs on this host, so its toolchain does too, whatever rustup's own
        // host is (an x86_64 korsai on Apple Silicon).
        Command::new("rustup")
            .args(["toolchain", "install", &toolchain, "--profile", "minimal"])
            .args(["--no-self-update", "--force-non-host"]),
        &format!("rustup failed to install `{toolchain}`"),
    )?;
    if !had_default {
        // rustup makes the first toolchain the default one; the user's projects must not
        // start to build with korsai's nightly.
        run_tool(
            Command::new("rustup").args(["default", "none"]),
            "rustup failed to leave the default toolchain unset",
        )?;
    }
    if let Some(triple) = target {
        eprintln!("korsai: adding the `{triple}` standard library to `{toolchain}` via rustup...");
        run_tool(
            Command::new("rustup").args(["target", "add", "--toolchain", &toolchain, triple]),
            &format!("rustup failed to add target `{triple}`"),
        )?;
    }
    Ok(())
}

/// The pinned nightly for the host korsai was built for: the driver cannot load the
/// libraries of another one.
fn host_toolchain() -> String {
    format!("{TOOLCHAIN}-{HOST}")
}

fn is_target_triple(triple: &str) -> bool {
    !triple.is_empty()
        && !triple.starts_with(['.', '-'])
        && triple
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Downloads the pinned nightly's `rust-std` component for `triple` from
/// static.rust-lang.org, checks its SHA-256 and unpacks it into the bundle.
fn install_bundled_std(sysroot: &Path, triple: &str) -> Result<(), Error> {
    let rustlib = sysroot.join("lib").join("rustlib");
    let dest = rustlib.join(triple);
    if dest.join("lib").is_dir() {
        eprintln!("korsai: the `{triple}` standard library is already installed");
        return Ok(());
    }
    let date = TOOLCHAIN.strip_prefix("nightly-").ok_or_else(|| {
        Error::toolchain(format!(
            "cannot download the standard library for toolchain `{TOOLCHAIN}`"
        ))
    })?;
    let name = format!("rust-std-nightly-{triple}");
    let url = format!("https://static.rust-lang.org/dist/{date}/{name}.tar.xz");
    let work = rustlib.join(format!(".korsai-setup-{}", std::process::id()));
    fs::create_dir_all(&work)
        .map_err(|e| Error::io(format!("failed to create `{}`", work.display()), e))?;
    eprintln!("korsai: downloading {url}...");
    let installed = download_std(&url, &work, &name, triple, &dest);
    let cleaned = fs::remove_dir_all(&work)
        .map_err(|e| Error::io(format!("failed to remove `{}`", work.display()), e));
    installed.and(cleaned)?;
    eprintln!("korsai: installed the `{triple}` standard library");
    Ok(())
}

fn download_std(
    url: &str,
    work: &Path,
    name: &str,
    triple: &str,
    dest: &Path,
) -> Result<(), Error> {
    let archive = work.join(format!("{name}.tar.xz"));
    let checksum = work.join(format!("{name}.tar.xz.sha256"));
    for (from, to) in [
        (url.to_owned(), &archive),
        (format!("{url}.sha256"), &checksum),
    ] {
        run_tool(
            Command::new("curl")
                .args(["--proto", "=https", "--tlsv1.2", "-fsSL", "-o"])
                .arg(to)
                .arg(&from),
            &format!("failed to download {from}"),
        )?;
    }
    let expected = fs::read_to_string(&checksum)
        .map_err(|e| Error::io(format!("failed to read `{}`", checksum.display()), e))?;
    let actual = sha256(&archive)?;
    if expected.split_whitespace().next() != Some(actual.as_str()) {
        return Err(Error::toolchain(format!("checksum mismatch for {url}")));
    }
    run_tool(
        Command::new("tar")
            .arg("-xJf")
            .arg(&archive)
            .arg("-C")
            .arg(work),
        &format!("failed to unpack {name}.tar.xz (is `xz` installed?)"),
    )?;
    let unpacked = work
        .join(name)
        .join(format!("rust-std-{triple}"))
        .join("lib")
        .join("rustlib")
        .join(triple);
    fs::rename(&unpacked, dest).map_err(|e| {
        Error::io(
            format!(
                "failed to move `{}` to `{}`",
                unpacked.display(),
                dest.display()
            ),
            e,
        )
    })
}

fn sha256(file: &Path) -> Result<String, Error> {
    let mut last_error: Option<Error> = None;
    for (tool, args) in [("sha256sum", &[][..]), ("shasum", &["-a", "256"][..])] {
        match Command::new(tool).args(args).arg(file).output() {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout);
                if let Some(hash) = text.split_whitespace().next() {
                    return Ok(hash.to_owned());
                }
                last_error = Some(Error::toolchain(format!(
                    "cannot compute SHA-256 of `{}`: `{tool}` printed no checksum",
                    file.display()
                )));
            }
            Ok(output) => {
                last_error = Some(Error::toolchain(format!(
                    "cannot compute SHA-256 of `{}`: `{tool}` failed: {}",
                    file.display(),
                    output.status
                )));
            }
            Err(error) => {
                last_error = Some(Error::io(
                    format!(
                        "cannot compute SHA-256 of `{}`: failed to run `{tool}`",
                        file.display()
                    ),
                    error,
                ));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        Error::toolchain(format!("cannot compute SHA-256 of `{}`", file.display()))
    }))
}

fn run_tool(command: &mut Command, context: &str) -> Result<(), Error> {
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command
        .status()
        .map_err(|e| Error::io(format!("{context}: failed to execute `{program}`"), e))?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::toolchain(format!(
            "{context}: `{program}` exited with {status}"
        )))
    }
}

pub(super) fn find_driver() -> Result<PathBuf, Error> {
    if let Some(explicit) = std::env::var_os("KORSAI_DRIVER")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(Error::toolchain(format!(
            "KORSAI_DRIVER `{}` does not exist or is not a file",
            path.display()
        )));
    }
    let name = if cfg!(windows) {
        "korsai-driver.exe"
    } else {
        "korsai-driver"
    };
    if let Ok(exe) = std::env::current_exe() {
        // Fine if it fails: the unresolved path is still where the executable runs from.
        let resolved = crate::wire::canonicalize(&exe).unwrap_or(exe);
        for dir in resolved.ancestors().skip(1).take(6) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(Error::toolchain(format!(
        "could not locate `{name}` next to the `korsai` executable (set KORSAI_DRIVER to override)"
    )))
}

pub(super) fn resolve_sysroot() -> Result<PathBuf, Error> {
    if let Some(explicit) = std::env::var_os("KORSAI_SYSROOT")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        if is_valid_sysroot(&path) {
            return Ok(path);
        }
        return Err(Error::toolchain(format!(
            "KORSAI_SYSROOT `{}` does not contain `bin/rustc`",
            path.display()
        )));
    }
    if let Some(sysroot) = local_sysroot() {
        return Ok(sysroot);
    }
    if let Some(via_rustup) = rustup_sysroot(&host_toolchain()) {
        return Ok(via_rustup);
    }
    Err(Error::toolchain(format!(
        "could not locate the `{TOOLCHAIN}` rustc sysroot; run `korsai setup` (requires rustup) or install a standalone release bundle"
    )))
}

/// Resolves the `rustc` binary using `KORSAI_SYSROOT`, the bundled sysroot next to the
/// executable, `KORSAI_BUILD_SYSROOT`, `RUSTC`, or a plain `rustc` fallback.
pub(crate) fn rustc_path() -> PathBuf {
    if let Some(explicit) = std::env::var_os("KORSAI_SYSROOT")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        if is_valid_sysroot(&path) {
            return tool_path(&path, "rustc");
        }
    }
    if let Some(sysroot) = local_sysroot() {
        return tool_path(&sysroot, "rustc");
    }
    if let Some(rustc) = std::env::var_os("RUSTC")
        && !rustc.is_empty()
    {
        return PathBuf::from(rustc);
    }
    PathBuf::from(if cfg!(windows) { "rustc.exe" } else { "rustc" })
}

fn local_sysroot() -> Option<PathBuf> {
    if let Some(bundled) = bundled_sysroot() {
        return Some(bundled);
    }
    if !BUILD_SYSROOT.is_empty() {
        let build_sysroot = PathBuf::from(BUILD_SYSROOT);
        if has_own_compiler(&build_sysroot) {
            return Some(build_sysroot);
        }
    }
    None
}

fn bundled_sysroot() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // Fine if it fails: the unresolved path is still where the executable runs from.
    let resolved = crate::wire::canonicalize(&exe).unwrap_or(exe);
    let prefix = resolved.parent()?.parent()?;
    has_own_compiler(prefix).then(|| prefix.to_path_buf())
}

fn is_valid_sysroot(dir: &Path) -> bool {
    tool_path(dir, "rustc").is_file() && dir.join("lib").is_dir()
}

/// Whether `dir` holds the very compiler korsai-driver was built with. korsai may sit in a
/// `bin` next to another one, such as `/usr/local/bin`.
fn has_own_compiler(dir: &Path) -> bool {
    is_valid_sysroot(dir) && library_dir(dir).join(RUSTC_DRIVER).is_file()
}

fn library_dir(sysroot: &Path) -> PathBuf {
    sysroot.join(if cfg!(windows) { "bin" } else { "lib" })
}

/// The variable that makes the system find the compiler's libraries in `sysroot` for
/// korsai-driver, with its value. `None` when the driver finds them by its rpath: in a
/// release bundle, or in the toolchain it was built with. Windows has no rpath.
pub(super) fn library_path(sysroot: &Path) -> Option<(&'static str, OsString)> {
    if !cfg!(windows) && local_sysroot().is_some() {
        return None;
    }
    let variable = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let mut dirs = vec![library_dir(sysroot)];
    match std::env::var_os(variable) {
        Some(inherited) => dirs.extend(std::env::split_paths(&inherited)),
        // What dyld searches while the variable is unset.
        None if cfg!(target_os = "macos") => {
            dirs.extend(std::env::var_os("HOME").map(|home| Path::new(&home).join("lib")));
            dirs.extend(["/usr/local/lib", "/usr/lib"].map(PathBuf::from));
        }
        None => {}
    }
    // An empty entry would mean the current directory.
    dirs.retain(|dir| !dir.as_os_str().is_empty());
    Some((variable, std::env::join_paths(dirs).ok()?))
}

fn rustup_sysroot(toolchain: &str) -> Option<PathBuf> {
    let output = Command::new("rustup")
        .args(["run", toolchain, "rustc", "--print", "sysroot"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    has_own_compiler(&path).then_some(path)
}

pub(super) fn cargo_path(sysroot: &Path) -> PathBuf {
    let bundled = tool_path(sysroot, "cargo");
    if bundled.is_file() {
        bundled
    } else {
        PathBuf::from(if cfg!(windows) { "cargo.exe" } else { "cargo" })
    }
}

pub(super) fn tool_path(sysroot: &Path, name: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    sysroot.join("bin").join(file)
}
