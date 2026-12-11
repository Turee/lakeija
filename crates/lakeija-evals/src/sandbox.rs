//! `lakeija-evals sandbox-test <language>`: a language's tests, run once in
//! a one-shot bubblewrap jail over a temporary copy of a directory.
//!
//! The jail:
//! - no network and no host processes (every namespace unshared);
//! - the read-only system directories of [`crate::jail`], and nothing of the
//!   home directory or of the directory the copy came from;
//! - the copy read-write at `/work`, the working directory, and a private
//!   `/tmp`;
//! - only `PATH`, `HOME=/tmp`, `LANG` and the language's own variables.
//!
//! The copy is removed afterwards, so nothing the tests write reaches the
//! directory. The jail is killed with its process group after the time limit,
//! and with `lakeija-evals` when that dies. Where no jail can be set up the
//! tests never run.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::attempt::copy_dir;
use crate::jail::{base_args, bwrap_error, exit_code, find_on_path, find_program, system_path};
use crate::language::Language;

/// The default time limit of a test run.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);

/// The exit code of a test run past its limit, as with `timeout(1)`.
pub const TIMEOUT_EXIT_CODE: i32 = 124;

/// The exit code when the tests could not be run at all: no jail, no
/// program, no copy.
pub const NO_JAIL_EXIT_CODE: i32 = 126;

/// How long the probe jail may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// How much of each output stream is kept.
pub(crate) const STREAM_CAP: usize = 8 * 1024 * 1024;

/// What a test run printed, and its exit code.
#[derive(Debug, Default)]
pub struct TestRun {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl TestRun {
    fn refused(message: String) -> Self {
        Self {
            exit_code: NO_JAIL_EXIT_CODE,
            stdout: Vec::new(),
            stderr: format!("lakeija-evals: {message}\n").into_bytes(),
        }
    }
}

/// Run `language`'s tests, with `args` after its own arguments, in a jail over
/// a copy of `dir`. `bwrap` and the language's program are looked up on
/// `path` (a `PATH` value).
pub async fn run_tests(
    language: &Language,
    dir: &Path,
    path: Option<&OsStr>,
    timeout: Duration,
    args: &[String],
) -> TestRun {
    let path = path.unwrap_or_default();
    let Some(bwrap) = find_program(path, "bwrap") else {
        return TestRun::refused(
            "the tests need a bubblewrap jail, and bubblewrap (bwrap) is not on the PATH".into(),
        );
    };
    let Some(program) = find_on_path(path, language.program) else {
        return TestRun::refused(format!("{} is not on the PATH", language.program));
    };
    let copy = match tempfile::Builder::new()
        .prefix("lakeija-sandbox-")
        .tempdir()
    {
        Ok(copy) => copy,
        Err(error) => {
            return TestRun::refused(format!("cannot make a temporary directory: {error}"));
        }
    };
    let work = copy.path().join("work");
    if let Err(error) = copy_writable(dir, &work) {
        return TestRun::refused(format!(
            "cannot copy {} for the tests: {error}",
            dir.display()
        ));
    }
    let jail = jail_args(language, &work, &program);

    if let Err(message) = probe(&bwrap, &jail, &program, language.probe_args).await {
        return TestRun::refused(format!(
            "the tests need a bubblewrap jail, and this host cannot set one up: {message}"
        ));
    }

    let mut command = Command::new(&bwrap);
    command
        .args(&jail)
        .arg(&program)
        .args(language.args)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return TestRun::refused(format!("cannot start bubblewrap (bwrap): {error}"));
        }
    };
    let stdout = child
        .stdout
        .take()
        .map(|pipe| tokio::spawn(read_capped(pipe)));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(read_capped(pipe)));

    let (exit_code, late) = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => (exit_code(status), None),
        Ok(Err(error)) => (
            NO_JAIL_EXIT_CODE,
            Some(format!("cannot wait for bubblewrap (bwrap): {error}")),
        ),
        Err(_) => {
            // bwrap leads its own process group; the jail's processes die
            // with it (--die-with-parent, and the PID namespace's end).
            if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
                // SAFETY: kill(2) on the group this child leads.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.start_kill();
            let _ = child.wait().await;
            (
                TIMEOUT_EXIT_CODE,
                Some(format!(
                    "the tests ran past their {}s limit and were killed",
                    timeout.as_secs()
                )),
            )
        }
    };
    let collect = |reader: Option<tokio::task::JoinHandle<Vec<u8>>>| async move {
        match reader {
            Some(reader) => tokio::time::timeout(Duration::from_secs(5), reader)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
            None => Vec::new(),
        }
    };
    let stdout = collect(stdout).await;
    let mut stderr = collect(stderr).await;
    if let Some(late) = late {
        if !stderr.is_empty() && !stderr.ends_with(b"\n") {
            stderr.push(b'\n');
        }
        stderr.extend_from_slice(format!("lakeija-evals: {late}\n").as_bytes());
    }
    drop(copy);
    TestRun {
        exit_code,
        stdout,
        stderr,
    }
}

/// bwrap's arguments up to the program: the copy at `/work`, a clean
/// environment whose `PATH` starts with the program's directory.
fn jail_args(language: &Language, work: &Path, program: &Path) -> Vec<OsString> {
    let mut args = base_args();
    let mut push = |words: &[&dyn AsRef<OsStr>]| {
        args.extend(words.iter().map(|word| word.as_ref().to_owned()));
    };
    push(&[&"--bind", &work, &"/work"]);
    push(&[&"--tmpfs", &"/tmp", &"--proc", &"/proc", &"--dev", &"/dev"]);
    push(&[&"--chdir", &"/work", &"--clearenv"]);
    let path = program
        .parent()
        .into_iter()
        .map(Path::to_path_buf)
        .chain(system_path())
        .map(|dir| dir.display().to_string())
        .collect::<Vec<_>>()
        .join(":");
    push(&[&"--setenv", &"PATH", &path]);
    push(&[&"--setenv", &"HOME", &"/tmp"]);
    push(&[&"--setenv", &"LANG", &"C.UTF-8"]);
    for (name, value) in language.env {
        push(&[&"--setenv", name, value]);
    }
    push(&[&"--"]);
    args
}

/// Set the jail up once with the program doing nothing: bwrap's message if
/// it cannot be.
async fn probe(
    bwrap: &Path,
    jail: &[OsString],
    program: &Path,
    probe_args: &[&str],
) -> Result<(), String> {
    let run = Command::new(bwrap)
        .args(jail)
        .arg(program)
        .args(probe_args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(PROBE_TIMEOUT, run).await {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(Ok(output)) => Err(bwrap_error(&output.stderr)),
        Ok(Err(error)) => Err(format!("cannot start bubblewrap (bwrap): {error}")),
        Err(_) => Err(format!(
            "the jail did not come up within {}s",
            PROBE_TIMEOUT.as_secs()
        )),
    }
}

/// Copy `from` to `to`, and make `to` itself writable by its owner.
fn copy_writable(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    copy_dir(from, to)?;
    let mut permissions = std::fs::metadata(to)?.permissions();
    permissions.set_mode(permissions.mode() | 0o700);
    std::fs::set_permissions(to, permissions)
}

/// Everything `reader` gives, up to [`STREAM_CAP`] bytes; the rest is read
/// and dropped, so the writer never blocks.
pub(crate) async fn read_capped(mut reader: impl tokio::io::AsyncRead + Unpin) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut dropped = 0usize;
    while let Ok(n @ 1..) = reader.read(&mut chunk).await {
        let room = STREAM_CAP.saturating_sub(kept.len());
        kept.extend_from_slice(&chunk[..n.min(room)]);
        dropped += n.saturating_sub(room);
    }
    if dropped > 0 {
        kept.extend_from_slice(format!("\n[... {dropped} bytes cut ...]\n").as_bytes());
    }
    kept
}
