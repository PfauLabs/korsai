use rustc_hir::Expr;
use rustc_hir::def_id::DefId;
use rustc_middle::ty::{self, Ty, TyCtxt, TypeckResults};
use rustc_span::sym;

use korsai::models::schema::ActiveModels;

use super::paths;

const STD_BLOCKING_TABLE: &[&str] = &[
    "std::thread::sleep",
    "std::thread::sleep_ms",
    "std::thread::park",
    "std::thread::park_timeout",
    "std::thread::JoinHandle::join",
    "std::fs::read",
    "std::fs::read_to_string",
    "std::fs::write",
    "std::fs::read_dir",
    "std::fs::read_link",
    "std::fs::create_dir",
    "std::fs::create_dir_all",
    "std::fs::remove_file",
    "std::fs::remove_dir",
    "std::fs::remove_dir_all",
    "std::fs::copy",
    "std::fs::rename",
    "std::fs::hard_link",
    "std::fs::set_permissions",
    "std::fs::exists",
    "std::fs::metadata",
    "std::fs::symlink_metadata",
    "std::fs::canonicalize",
    "std::fs::File::open",
    "std::fs::File::create",
    "std::fs::OpenOptions::open",
    "std::path::Path::exists",
    "std::path::Path::try_exists",
    "std::path::Path::is_file",
    "std::path::Path::is_dir",
    "std::path::Path::metadata",
    "std::path::Path::symlink_metadata",
    "std::path::Path::read_dir",
    "std::path::Path::read_link",
    "std::path::Path::canonicalize",
    "std::process::Command::output",
    "std::process::Command::status",
    "std::process::Child::wait",
    "std::process::Child::wait_with_output",
    "std::net::TcpStream::connect",
    "std::net::TcpStream::connect_timeout",
    "std::net::TcpListener::bind",
    "std::net::TcpListener::accept",
    "std::net::UdpSocket::bind",
    "std::net::ToSocketAddrs::to_socket_addrs",
    "std::io::Stdin::read_line",
    "std::sync::mpsc::Receiver::recv",
    "std::sync::mpsc::Receiver::recv_timeout",
    "std::sync::Barrier::wait",
    "std::sync::Condvar::wait",
    "std::sync::Condvar::wait_while",
    "std::sync::Condvar::wait_timeout",
    "std::sync::Condvar::wait_timeout_ms",
    "std::sync::Condvar::wait_timeout_while",
];

const STD_OFFLOAD_TABLE: &[&str] = &["std::thread::spawn", "std::thread::Builder::spawn"];

const IO_POOL_SPAWN_TABLE: &[&str] = &[
    "bevy_tasks::TaskPool::spawn",
    "bevy_tasks::TaskPool::spawn_local",
];

/// `std::io` traits whose methods block when the receiver is a blocking OS handle.
const FILE_IO_TRAITS: [&str; 4] = ["Read", "Write", "BufRead", "Seek"];

/// Buffering wrappers that still block on their inner handle.
const FILE_WRAPPERS: [&str; 3] = ["BufReader", "BufWriter", "LineWriter"];

/// Blocking `std` I/O handle ADTs: `(item_name, display_path)`.
/// Deliberately omits `Stdout`/`Stderr`, `Cursor`, `&[u8]`, and `Vec<u8>`.
const BLOCKING_IO_HANDLES: [(&str, &str); 8] = [
    ("File", "std::fs::File"),
    ("Stdin", "std::io::Stdin"),
    ("StdinLock", "std::io::StdinLock"),
    ("ChildStdin", "std::process::ChildStdin"),
    ("ChildStdout", "std::process::ChildStdout"),
    ("ChildStderr", "std::process::ChildStderr"),
    ("TcpStream", "std::net::TcpStream"),
    ("UnixStream", "std::os::unix::net::UnixStream"),
];

pub fn blocking_call<'tcx>(
    tcx: TyCtxt<'tcx>,
    typeck: Option<&TypeckResults<'tcx>>,
    def_id: DefId,
    call: &Expr<'_>,
    models: &ActiveModels,
) -> Option<String> {
    if tcx.crate_name(def_id.krate) == sym::std
        && let Some(&hit) = paths::lookup(tcx, def_id, STD_BLOCKING_TABLE, |path| path)
    {
        return Some(hit.to_owned());
    }
    paths::lookup_call(tcx, typeck, def_id, call, &models.blocking.calls)
        .map(|pat| paths::display_matched_call(tcx, def_id, pat))
}

/// A `std::io::{Read, Write, BufRead, Seek}` method called on a blocking `std` I/O handle
/// (directly, by reference, or through `BufReader`/`BufWriter`/`LineWriter`).
pub fn blocking_file_io<'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: DefId,
    receiver: Ty<'tcx>,
) -> Option<String> {
    let trait_did = tcx.trait_of_assoc(def_id).or_else(|| {
        tcx.trait_item_of(def_id)
            .and_then(|item| tcx.trait_of_assoc(item))
    })?;
    let trait_name = tcx.item_name(trait_did);
    if !paths::is_std_crate(tcx, trait_did.krate) || !FILE_IO_TRAITS.contains(&trait_name.as_str())
    {
        return None;
    }
    let handle = blocking_io_handle(tcx, receiver)?;
    Some(format!(
        "<{handle} as std::io::{trait_name}>::{}",
        tcx.item_name(def_id)
    ))
}

fn blocking_io_handle<'tcx>(tcx: TyCtxt<'tcx>, mut ty: Ty<'tcx>) -> Option<&'static str> {
    for _ in 0..4 {
        ty = ty.peel_refs();
        let ty::Adt(adt, args) = ty.kind() else {
            return None;
        };
        if !paths::is_std_crate(tcx, adt.did().krate) {
            return None;
        }
        let name = tcx.item_name(adt.did());
        let name = name.as_str();
        if let Some(&(_, path)) = BLOCKING_IO_HANDLES
            .iter()
            .find(|&&(handle_name, _)| handle_name == name)
        {
            return Some(path);
        }
        if !FILE_WRAPPERS.contains(&name) {
            return None;
        }
        ty = args.types().next()?;
    }
    None
}

pub fn is_blocking_offload(tcx: TyCtxt<'_>, def_id: DefId, models: &ActiveModels) -> bool {
    (tcx.crate_name(def_id.krate) == sym::std && paths::matches(tcx, def_id, STD_OFFLOAD_TABLE))
        || paths::lookup_set(tcx, def_id, &models.blocking.offload).is_some()
}

/// `IoTaskPool::get().spawn(..)`: the pool exists to run blocking I/O, so its tasks may block.
/// `receiver` is the type of the receiver before auto-deref, which tells `IoTaskPool` from
/// `ComputeTaskPool`, both of which deref to the same `TaskPool`.
pub fn is_io_pool_spawn<'tcx>(tcx: TyCtxt<'tcx>, def_id: DefId, receiver: Ty<'tcx>) -> bool {
    matches!(
        receiver.peel_refs().kind(),
        ty::Adt(adt, _) if tcx.crate_name(adt.did().krate).as_str() == "bevy_tasks"
            && tcx.item_name(adt.did()).as_str() == "IoTaskPool"
    ) && paths::matches(tcx, def_id, IO_POOL_SPAWN_TABLE)
}
