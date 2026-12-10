//! What every bubblewrap jail of the harness shares: the host's system
//! directories it sees read-only, its `PATH`, finding programs, and reading
//! bwrap's own error.
//!
//! Two jails use it: the baseline arm's persistent bash
//! ([`crate::baseline`]) and the one-shot test run of `sandbox-test`
//! ([`crate::sandbox`]). Neither has an unjailed fallback.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// The host's system directories a jail sees read-only, where they exist.
pub const SYSTEM_DIRS: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/etc",
    "/nix/store",
    "/run/current-system",
];

/// The system directories on a jail's `PATH`, where they exist.
const SYSTEM_PATH: &[&str] = &["/usr/bin", "/bin", "/run/current-system/sw/bin"];

/// The system directories on a jail's `PATH`: the ones that exist on this
/// host. They are the same paths inside the jail.
pub fn system_path() -> Vec<PathBuf> {
    SYSTEM_PATH
        .iter()
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .collect()
}

/// bwrap's arguments that every jail starts with: no namespace shared with
/// the host (so no network and no host processes), the jail killed with its
/// parent, a new session (no terminal), and the [`SYSTEM_DIRS`] read-only.
pub fn base_args() -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--unshare-all", "--die-with-parent", "--new-session"]
        .iter()
        .map(OsString::from)
        .collect();
    for dir in SYSTEM_DIRS {
        args.extend([
            OsString::from("--ro-bind-try"),
            OsString::from(dir),
            OsString::from(dir),
        ]);
    }
    args
}

/// An executable `name` in a directory of `path` (a `PATH` value), as found.
pub fn find_on_path(path: &OsStr, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// `name` on `path`, resolved through its symlinks.
pub fn find_program(path: &OsStr, name: &str) -> Option<PathBuf> {
    find_on_path(path, name).and_then(|found| std::fs::canonicalize(found).ok())
}

/// bwrap's message from what it wrote to stderr: its first non-empty line.
pub fn bwrap_error(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || "bubblewrap (bwrap) could not set up the jail".to_owned(),
            str::to_owned,
        )
}

/// The exit code of a process: its own, or 128 + the signal that ended it.
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(signal) => 128 + signal,
        None => status.code().unwrap_or(1),
    }
}
