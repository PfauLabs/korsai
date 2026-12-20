use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

pub enum OpErr {
    NotFound,
    Fatal(io::Error),
    Other,
}

fn check_hint(path: &Path) -> io::Result<bool> {
    Ok(fs::metadata(path)?.is_file())
}

fn primary(path: &Path) -> io::Result<u32> {
    Ok(u32::try_from(fs::read_to_string(path)?.len()).unwrap_or(0))
}

fn alt(path: &Path) -> Option<u32> {
    if path.exists() { Some(1) } else { None }
}

fn fallback() {}

fn handle() {}

fn consume(_s: String) {}

// ---- negative (must NOT report) ----

pub fn neg_inside_err_ctor(path: &Path) -> Result<(), String> {
    Err(format!(
        "failed: {}",
        fs::read_to_string(path).unwrap_or_default()
    ))
}

pub fn neg_in_err_guard_with_propagating_later_arm(path: &Path) -> io::Result<u32> {
    match primary(path) {
        Ok(v) => Ok(v),
        Err(_) if check_hint(path).unwrap_or(false) => Ok(0),
        Err(e) => Err(e),
    }
}

pub fn neg_in_err_arm_ok_or(path: &Path) -> io::Result<u32> {
    match primary(path) {
        Ok(v) => Ok(v),
        Err(err) => {
            let _ = fs::remove_file(path);
            alt(path).ok_or(err)
        }
    }
}

pub fn neg_in_err_arm_ok_or_else(path: &Path) -> io::Result<u32> {
    match primary(path) {
        Ok(v) => Ok(v),
        Err(err) => primary(path).ok().ok_or_else(|| err),
    }
}

pub fn neg_trailing_catchall_after_guarded_err(path: &Path) {
    match fs::read_to_string(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => handle(),
        Err(_) => {}
    }
}

pub fn neg_trailing_catchall_after_propagating_err(res: Result<u32, OpErr>) -> Result<(), io::Error> {
    match res {
        Ok(_) => Ok(()),
        Err(OpErr::Fatal(e)) => Err(e),
        Err(_) => Ok(()),
    }
}

pub fn neg_unwrap_or_else_panic(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|_| panic!("boom"))
}

pub fn neg_unwrap_or_else_exit(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|_| std::process::exit(1))
}

pub fn neg_channel_send_timeout_and_unit_barriers(
    tx: &tokio::sync::mpsc::Sender<u32>,
    std_rx: &mpsc::Receiver<()>,
    oneshot_rx: &mut tokio::sync::oneshot::Receiver<()>,
    fut_rx: &mut futures_channel::Receiver<()>,
) {
    let _ = tx.send_timeout(1);
    let _ = std_rx.recv();
    let _ = oneshot_rx.recv();
    let _ = fut_rx.recv();
}

pub fn neg_shared_intent_comment_group(a: &Path, b: &Path, c: &Path) {
    // Best-effort cleanup of temp files.
    let _ = fs::remove_file(a);
    fs::remove_file(b).ok();
    drop(fs::remove_file(c));
}

pub fn neg_canonicalize_parity(path: &Path) -> (PathBuf, PathBuf, PathBuf) {
    (
        std::path::absolute(path).unwrap_or_default(),
        fs_err::canonicalize(path).unwrap_or_default(),
        dunce::canonicalize(path).unwrap_or_default(),
    )
}

pub fn neg_let_ok_else_safe(
    path: &Path,
    entries: Vec<io::Result<String>>,
) -> Option<String> {
    for entry in entries {
        let Ok(e) = entry else {
            continue;
        };
        consume(e);
    }
    let Ok(dir) = fs::read_dir(path) else {
        return None;
    };
    drop(dir);
    for _ in 0..1 {
        let Ok(s) = fs::read_to_string(path) else {
            break;
        };
        consume(s);
    }
    for _ in 0..1 {
        let Ok(s) = fs::read_to_string(path) else {
            log::warn!("skipping");
            continue;
        };
        consume(s);
    }
    for _ in 0..1 {
        let Ok(s) = fs::read_to_string(path) else {
            // Ignore missing file.
            continue;
        };
        consume(s);
    }
    let Ok(text) = fs::read_to_string(path) else {
        return None;
    };
    Some(text)
}

pub fn neg_write_infallible(s: &mut String, buf: &mut Vec<u8>) {
    let _ = writeln!(s, "fmt write");
    let _ = writeln!(io::stdout(), "stdout write");
    let _ = writeln!(io::stderr(), "stderr write");
    let _ = writeln!(io::sink(), "sink write");
    let _ = writeln!(buf, "vec write");
    write!(buf, "vec write ok").ok();
}

pub fn neg_match_safe_arms(path: &Path) -> (Option<String>, String, PathBuf) {
    let a = match fs::read_to_string(path) {
        Ok(s) => Some(s),
        Err(_) => None,
    };
    let mut count = 0u32;
    let b = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => {
            count += 1;
            String::new()
        }
    };
    let _ = count;
    let c = match fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) => Default::default(),
    };
    (a, b, c)
}

// ---- positive (MUST report) ----

pub fn pos_err_arm_returns_ok_not_propagating(path: &Path) -> io::Result<u32> {
    match primary(path) {
        Ok(v) => Ok(v),
        Err(_err) => {
            let _ = fs::remove_file(path);
            Ok(0)
        }
    }
}

pub fn pos_trailing_catchall_after_fallback_err(res: Result<u32, OpErr>) {
    match res {
        Ok(_) => {}
        Err(OpErr::NotFound) => fallback(),
        Err(_) => {}
    }
}

pub fn pos_unwrap_or_else_return_value(path: &Path) -> String {
    #[allow(clippy::needless_return)]
    fs::read_to_string(path).unwrap_or_else(|_| return String::new())
}

pub fn pos_non_unit_recv_discarded(rx: &mpsc::Receiver<String>) {
    let _ = rx.recv();
}

pub fn pos_group_broken_by_blank_line(a: &Path, b: &Path) {
    // Best-effort cleanup of temp files.
    let _ = fs::remove_file(a);

    let _ = fs::remove_file(b);
}

pub fn pos_let_ok_else_continue(path: &Path) {
    for _ in 0..1 {
        let Ok(s) = fs::read_to_string(path) else {
            continue;
        };
        consume(s);
    }
}

pub fn pos_let_ok_else_bare_return(path: &Path) {
    let Ok(s) = fs::read_to_string(path) else {
        return;
    };
    consume(s);
}

pub fn pos_let_ok_else_return_ok(path: &Path) -> io::Result<()> {
    let Ok(s) = fs::read_to_string(path) else {
        return Ok(());
    };
    consume(s);
    Ok(())
}

pub fn pos_let_ok_else_return_empty(path: &Path) -> Vec<u8> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    bytes
}

pub fn pos_writeln_file_discarded(file: &mut File) {
    let _ = writeln!(file, "payload");
}

pub fn pos_write_file_ok(file: &mut File) {
    write!(file, "payload").ok();
}

pub fn pos_match_bare_return(path: &Path) {
    let s = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return,
    };
    consume(s);
}

pub fn pos_match_expr_default(path: &Path) -> String {
    match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => String::new(),
    }
}

pub fn pos_match_expr_vec_new(path: &Path) -> Vec<u8> {
    match fs::read(path) {
        Ok(b) => b,
        Err(_) => Vec::new(),
    }
}

pub fn pos_returns_err_after_intervening_ok(path: &Path, flag: bool) -> io::Result<()> {
    let _ = fs::remove_file(path);
    if flag {
        return Ok(());
    }
    Err(io::Error::other("later failure"))
}
