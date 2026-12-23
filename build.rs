use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rerun-if-env-changed=KORSAI_PORTABLE_RPATH");
    println!("cargo:rerun-if-env-changed=KORSAI_ALLOW_UNPINNED_RUSTC");
    println!("cargo:rerun-if-changed=rust-toolchain.toml");

    let toolchain = read_pinned_toolchain().unwrap_or_else(|| "nightly".to_owned());
    println!("cargo:rustc-env=KORSAI_TOOLCHAIN={toolchain}");

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let Ok(sysroot_out) = Command::new(&rustc).args(["--print", "sysroot"]).output() else {
        eprintln!("korsai build.rs: failed to query rustc sysroot");
        return ExitCode::FAILURE;
    };
    if !sysroot_out.status.success() {
        eprintln!("korsai build.rs: rustc --print sysroot failed");
        return ExitCode::FAILURE;
    }
    let Ok(stdout) = String::from_utf8(sysroot_out.stdout) else {
        eprintln!("korsai build.rs: sysroot path is not UTF-8");
        return ExitCode::FAILURE;
    };
    let sysroot = stdout.trim();

    let host = std::env::var("HOST").unwrap_or_default();
    if let Err(message) = verify_rustc(&rustc, sysroot, &host, &toolchain) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }

    let portable = std::env::var("KORSAI_PORTABLE_RPATH").ok().as_deref() == Some("1");
    let build_sysroot = if portable { "" } else { sysroot };
    println!("cargo:rustc-env=KORSAI_BUILD_SYSROOT={build_sysroot}");
    println!("cargo:rustc-env=KORSAI_HOST={host}");

    let Some(rustc_driver) = rustc_driver_library(Path::new(sysroot)) else {
        eprintln!("korsai build.rs: no `rustc_driver` shared library in `{sysroot}`");
        return ExitCode::FAILURE;
    };
    println!("cargo:rustc-env=KORSAI_RUSTC_DRIVER={rustc_driver}");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_unix = std::env::var_os("CARGO_CFG_UNIX").is_some();

    if target_os == "macos" {
        println!("cargo:rustc-link-arg-bin=korsai-driver=-Wl,-rpath,@executable_path/../lib");
        if !host.is_empty() {
            println!(
                "cargo:rustc-link-arg-bin=korsai-driver=-Wl,-rpath,@executable_path/../lib/rustlib/{host}/lib"
            );
        }
    } else if target_unix {
        println!("cargo:rustc-link-arg-bin=korsai-driver=-Wl,-rpath,$ORIGIN/../lib");
        if !host.is_empty() {
            println!(
                "cargo:rustc-link-arg-bin=korsai-driver=-Wl,-rpath,$ORIGIN/../lib/rustlib/{host}/lib"
            );
        }
    }

    if target_unix && !portable {
        println!("cargo:rustc-link-arg-bin=korsai-driver=-Wl,-rpath,{sysroot}/lib");
        if !host.is_empty() {
            println!(
                "cargo:rustc-link-arg-bin=korsai-driver=-Wl,-rpath,{sysroot}/lib/rustlib/{host}/lib"
            );
        }
    }
    ExitCode::SUCCESS
}

/// The file name of the library that korsai-driver links against. The hash in it differs
/// between compiler versions. Windows keeps DLLs in `bin`.
fn rustc_driver_library(sysroot: &Path) -> Option<String> {
    let entries = ["lib", "bin"]
        .iter()
        .filter_map(|dir| fs::read_dir(sysroot.join(dir)).ok())
        .flatten()
        .flatten();
    entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .find(|name| {
            name.trim_start_matches("lib").starts_with("rustc_driver-")
                && [".so", ".dylib", ".dll"]
                    .iter()
                    .any(|extension| name.ends_with(extension))
        })
}

fn verify_rustc(rustc: &str, sysroot: &str, host: &str, pinned: &str) -> Result<(), String> {
    if std::env::var("KORSAI_ALLOW_UNPINNED_RUSTC").ok().as_deref() == Some("1") {
        return Ok(());
    }
    let output = Command::new(rustc)
        .arg("-vV")
        .output()
        .map_err(|err| format!("korsai build.rs: failed to run `{rustc} -vV`: {err}"))?;
    if !output.status.success() {
        return Err(format!("korsai build.rs: `{rustc} -vV` failed"));
    }
    let version_text = String::from_utf8_lossy(&output.stdout);
    let mut release = None;
    let mut commit_date = None;
    for line in version_text.lines() {
        if let Some(rest) = line.strip_prefix("release:") {
            release = Some(rest.trim());
        } else if let Some(rest) = line.strip_prefix("commit-date:") {
            commit_date = Some(rest.trim());
        }
    }
    let release_str = release.unwrap_or("unknown");
    let commit_str = commit_date.unwrap_or("unknown");

    let is_nightly = release_str.contains("nightly");
    let date_matches = match (
        pinned.strip_prefix("nightly-").and_then(parse_ymd_days),
        commit_date.and_then(parse_ymd_days),
    ) {
        (Some(pinned_days), Some(commit_days)) => {
            let delta = pinned_days - commit_days;
            (0..=2).contains(&delta)
        }
        _ => true,
    };

    if !is_nightly || !date_matches {
        return Err(toolchain_mismatch_message(
            pinned,
            &format!("rustc {release_str} (commit-date {commit_str})"),
        ));
    }

    if !host.is_empty() && !has_rustc_dev(sysroot, host) {
        return Err(format!(
            "error: korsai-driver requires the `rustc-dev` and `llvm-tools-preview` components \
             on `{pinned}`, but `rustc-dev` was not found in `{sysroot}`.\n\n\
             Install the missing components:\n  \
             rustup component add --toolchain {pinned} rustc-dev llvm-tools-preview\n\n\
             Or install a prebuilt standalone bundle (no nightly Rust needed):\n  \
             brew install PfauLabs/tap/korsai\n  \
             curl -LsSf https://github.com/PfauLabs/korsai/releases/latest/download/install.sh | sh"
        ));
    }

    Ok(())
}

fn toolchain_mismatch_message(pinned: &str, found: &str) -> String {
    format!(
        "error: korsai-driver uses `#![feature(rustc_private)]` and requires the exact nightly \
         toolchain pinned in `rust-toolchain.toml` (`{pinned}` with `rustc-dev` and \
         `llvm-tools-preview`), found {found}.\n\n\
         Recommended (prebuilt standalone bundle, no nightly Rust needed):\n  \
         brew install PfauLabs/tap/korsai\n  \
         curl -LsSf https://github.com/PfauLabs/korsai/releases/latest/download/install.sh | sh\n  \
         cargo binstall --git https://github.com/PfauLabs/korsai korsai && korsai setup\n\n\
         To build from source with rustup (`cargo install --git` ignores `rust-toolchain.toml`):\n  \
         rustup toolchain install {pinned} --component rustc-dev llvm-tools-preview\n  \
         cargo +{pinned} install --git https://github.com/PfauLabs/korsai --locked korsai\n\n\
         Set `KORSAI_ALLOW_UNPINNED_RUSTC=1` to bypass this check when updating `rust-toolchain.toml`."
    )
}

fn has_rustc_dev(sysroot: &str, host: &str) -> bool {
    let dir = Path::new(sysroot)
        .join("lib")
        .join("rustlib")
        .join(host)
        .join("lib");
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        (name.starts_with("librustc_middle-") || name.starts_with("rustc_middle-"))
            && Path::new(name).extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("rmeta") || ext.eq_ignore_ascii_case("rlib")
            })
    })
}

/// Converts `YYYY-MM-DD` to a proleptic Gregorian day count (Howard Hinnant's civil algorithm).
fn parse_ymd_days(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe)
}

fn read_pinned_toolchain() -> Option<String> {
    let text = fs::read_to_string("rust-toolchain.toml").ok()?;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "channel" {
            let unquoted = value.trim().trim_matches('"').trim_matches('\'');
            if !unquoted.is_empty() {
                return Some(unquoted.to_owned());
            }
        }
    }
    None
}
