//! The command line that Cargo or another build tool gives to `rustc`.

use std::fs;
use std::path::{Path, PathBuf};

/// Supports both Cargo's `RUSTC_WORKSPACE_WRAPPER` mode (`korsai-driver /path/to/rustc ...`)
/// and direct invocation (`korsai-driver --crate-name ...`), matching `clippy-driver`.
#[must_use]
pub fn driver_args(args: Vec<String>) -> Vec<String> {
    let is_wrapper = args
        .get(1)
        .and_then(|arg| Path::new(arg).file_stem())
        .is_some_and(|stem| stem == "rustc");
    if is_wrapper { args[1..].to_vec() } else { args }
}

/// Expands rustc `@argfile` response files (used by Bazel `rules_rust` and long Windows command
/// lines) for local flag inspection while leaving `rustc_args` untouched for `rustc_driver`.
#[must_use]
pub fn expand_argfiles(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    if let Some(first) = args.first() {
        out.push(first.clone());
    }
    if args.len() > 1 {
        expand_argfiles_inner(&args[1..], 0, &mut out);
    }
    out
}

fn expand_argfiles_inner(args: &[String], depth: usize, out: &mut Vec<String>) {
    const MAX_DEPTH: usize = 16;
    for arg in args {
        if depth < MAX_DEPTH
            && let Some(path) = arg.strip_prefix('@')
            && !path.is_empty()
            && let Ok(text) = fs::read_to_string(path)
        {
            let nested: Vec<String> = text.lines().map(str::to_owned).collect();
            expand_argfiles_inner(&nested, depth + 1, out);
            continue;
        }
        out.push(arg.clone());
    }
}

#[must_use]
pub fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| {
        arg == flag
            || arg
                .strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='))
    })
}

#[must_use]
pub fn is_probe(args: &[String]) -> bool {
    has_flag(args, "--print")
        || args
            .iter()
            .any(|arg| matches!(arg.as_str(), "-vV" | "-V" | "--version" | "--help" | "-h"))
        || flag_value(args, "--crate-name").as_deref() == Some("___")
}

#[must_use]
pub fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(rest) = arg.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
            return Some(rest.to_owned());
        }
    }
    None
}

#[must_use]
pub fn find_source_arg(args: &[String]) -> Option<PathBuf> {
    args.iter()
        .skip(1)
        .find(|arg| {
            !arg.starts_with('-')
                && Path::new(arg)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
        })
        .map(PathBuf::from)
}

#[must_use]
pub fn codegen_option(args: &[String], key: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let option = if arg == "-C" || arg == "--codegen" {
            iter.next().map(String::as_str)
        } else {
            arg.strip_prefix("-C")
                .or_else(|| arg.strip_prefix("--codegen="))
        };
        if let Some((name, value)) = option.and_then(|o| o.split_once('='))
            && name == key
        {
            return Some(value.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{driver_args, expand_argfiles};

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|&value| value.to_owned()).collect()
    }

    #[test]
    fn driver_args_supports_cargo_wrapper_and_direct_invocation() {
        assert_eq!(
            driver_args(args(&[
                "/bin/korsai-driver",
                "/sysroot/bin/rustc",
                "--crate-name",
                "app",
                "src/lib.rs",
            ])),
            args(&["/sysroot/bin/rustc", "--crate-name", "app", "src/lib.rs"])
        );
        assert_eq!(
            driver_args(args(&[
                "/bin/korsai-driver",
                "--crate-name",
                "app",
                "src/lib.rs",
            ])),
            args(&["/bin/korsai-driver", "--crate-name", "app", "src/lib.rs"])
        );
    }

    #[test]
    fn expand_argfiles_reads_response_files() {
        let dir = std::env::temp_dir().join(format!("korsai-argfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rsp = dir.join("args.rsp");
        std::fs::write(&rsp, "--crate-name\napp\n--test\nsrc/lib.rs\n").unwrap();
        let expanded = expand_argfiles(&args(&["korsai-driver", &format!("@{}", rsp.display())]));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            expanded,
            args(&[
                "korsai-driver",
                "--crate-name",
                "app",
                "--test",
                "src/lib.rs"
            ])
        );
    }
}
