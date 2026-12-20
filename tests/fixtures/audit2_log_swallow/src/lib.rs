use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;

use log::warn;

// ---- positive (benign formatting / stdout / stderr does not defeat main_effect) ----

pub fn pos_followed_by_fmt_write(path: &Path) -> anyhow::Result<String> {
    let text = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            warn!("read failed: {e}");
            String::new()
        }
    };
    let mut out = String::new();
    write!(&mut out, "loaded: {text}")?;
    Ok(out)
}

pub fn pos_followed_by_stdout_writeln(path: &Path) -> anyhow::Result<()> {
    if let Err(e) = fs::write(path, "data") {
        warn!("write failed: {e}");
    }
    writeln!(io::stdout(), "done")?;
    io::stdout().flush()?;
    Ok(())
}

pub fn pos_followed_by_stderr_write_all(path: &Path) -> anyhow::Result<()> {
    if let Err(e) = fs::remove_file(path) {
        warn!("remove failed: {e}");
    }
    io::stderr().write_all(b"removed\n")?;
    Ok(())
}

// ---- negative (real fallible work, non-Result fn, and loops still veto) ----

pub fn neg_followed_by_file_write(path: &Path, file: &mut File) -> anyhow::Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            warn!("read failed: {e}");
            String::new()
        }
    };
    writeln!(file, "loaded: {text}")?;
    Ok(())
}

pub fn neg_followed_by_real_io(a: &Path, b: &Path) -> anyhow::Result<()> {
    if let Err(e) = fs::remove_file(a) {
        warn!("remove failed: {e}");
    }
    fs::write(b, "fresh")?;
    Ok(())
}

pub fn neg_followed_by_stdout_with_fallible_arg(a: &Path, b: &Path) -> anyhow::Result<()> {
    if let Err(e) = fs::remove_file(a) {
        warn!("remove failed: {e}");
    }
    writeln!(io::stdout(), "{}", fs::read_to_string(b)?)?;
    Ok(())
}

pub fn neg_non_result_fn(path: &Path) {
    if let Err(e) = fs::remove_file(path) {
        warn!("remove failed: {e}");
    }
}

pub fn neg_in_loop(paths: &[&Path]) -> anyhow::Result<()> {
    for path in paths {
        if let Err(e) = fs::remove_file(path) {
            warn!("remove failed: {e}");
        }
    }
    Ok(())
}
