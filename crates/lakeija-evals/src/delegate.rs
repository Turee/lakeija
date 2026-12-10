//! The delegation shim of the `parent` arm (design decision 7).
//!
//! The parent's `bin/lakeija` runs `lakeija-evals delegate`, which:
//! - takes only `run` and `resume`, with `--dir` (and a brief or message
//!   file) inside the attempt's copy;
//! - refuses a call once the delegation limit has run;
//! - runs the real `lakeija` with the harness's `LAKEIJA_` settings from
//!   `state/delegate.env`, and `XDG_STATE_HOME` in `state/`, passing stdin,
//!   stdout, stderr and the exit code through;
//! - appends the call to `state/delegations.jsonl`, with digests of the copy
//!   before and after it.
//!
//! The harness reads that log back with [`read_log`] and [`sum`]. Calls hold
//! a lock on `state/` for their whole run, so they never overlap: the count
//! and the digests stay true even for a parent that starts two at once.

use std::io::{BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The delegation limit when `--max-delegations` is not given.
pub const DEFAULT_MAX_DELEGATIONS: u32 = 5;

/// lakeija's exit code for `budget_exhausted`.
const BUDGET_EXHAUSTED_CODE: u8 = 5;

/// lakeija's exit code for `error`.
const ERROR_CODE: u8 = 3;

/// What the shim of one attempt works with.
#[derive(Debug, Clone, PartialEq)]
pub struct Shim {
    /// `state/`: the settings, the log, the lock and lakeija's sessions.
    pub state: PathBuf,
    /// The attempt's copy.
    pub work: PathBuf,
    /// The real `lakeija`.
    pub lakeija_bin: PathBuf,
    pub max_delegations: u32,
}

impl Shim {
    pub fn env_file(&self) -> PathBuf {
        self.state.join("delegate.env")
    }

    pub fn log_file(&self) -> PathBuf {
        self.state.join("delegations.jsonl")
    }

    fn lock_file(&self) -> PathBuf {
        self.state.join("delegate.lock")
    }

    /// lakeija's `XDG_STATE_HOME`.
    pub fn xdg_state(&self) -> PathBuf {
        self.state.join("xdg-state")
    }

    /// The final `messages.jsonl` of session `id`, if it has one.
    pub fn session_transcript(&self, id: &str) -> Option<String> {
        let plain = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !plain {
            return None;
        }
        let path = self
            .xdg_state()
            .join("lakeija/sessions")
            .join(id)
            .join("messages.jsonl");
        std::fs::read_to_string(path).ok()
    }
}

/// One line of the delegation log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delegation {
    /// `run` or `resume`, or the word given in place of it.
    pub kind: String,
    /// lakeija ran. A refused call did not.
    #[serde(default)]
    pub ran: bool,
    pub exit_code: i32,
    pub wall_secs: f64,
    /// lakeija's JSON result, or the shim's own for a refused call.
    #[serde(default)]
    pub result: Option<Value>,
    /// Digests of the copy before and after lakeija ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// The usage the shim answers anything else with.
const USAGE: &str = "usage: lakeija run --dir . <brief>  |  lakeija resume <session> <message>\n\
     (here lakeija takes only `run` and `resume`, in the current project)";

/// Run one call of the shim: `args` are what the parent gave `lakeija`.
/// Returns the exit code.
pub fn delegate(shim: &Shim, args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let mut usage = |message: String| {
        let _ = writeln!(err, "lakeija: {message}\n{USAGE}");
        2
    };
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(error) => return usage(format!("cannot read the working directory: {error}")),
    };
    let kind = match check(args, &cwd, &shim.work) {
        Ok(kind) => kind,
        Err(message) => return usage(message),
    };

    // One call at a time: the count, the run and the log line together.
    let lock = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(shim.lock_file())
    {
        Ok(file) => file,
        Err(error) => return shim_error(shim, kind, out, err, &format!("cannot lock: {error}")),
    };
    {
        use std::os::fd::AsRawFd;
        // SAFETY: flock(2) on a descriptor this function owns; released
        // when the file is closed.
        unsafe {
            libc::flock(lock.as_raw_fd(), libc::LOCK_EX);
        }
    }

    let ran_before = read_log(&shim.log_file())
        .map(|log| log.iter().filter(|call| call.ran).count())
        .unwrap_or(0);
    if ran_before >= shim.max_delegations as usize {
        let result = serde_json::json!({
            "outcome": "budget_exhausted",
            "reason": format!(
                "the delegation limit of {} lakeija calls is reached; this call did not run",
                shim.max_delegations
            ),
            "turns": 0,
            "usage": {"input_tokens": 0, "output_tokens": 0},
        });
        let _ = writeln!(out, "{result}");
        let _ = out.flush();
        append(
            shim,
            &Delegation {
                kind: kind.into(),
                ran: false,
                exit_code: i32::from(BUDGET_EXHAUSTED_CODE),
                wall_secs: 0.0,
                result: Some(result),
                before: None,
                after: None,
            },
            err,
        );
        return BUDGET_EXHAUSTED_CODE;
    }

    let mut command = std::process::Command::new(&shim.lakeija_bin);
    command
        .args(args)
        .envs(read_env(&shim.env_file()))
        .env("XDG_STATE_HOME", shim.xdg_state())
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let before = digest(&shim.work);
    let started = Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let message = format!(
                "cannot start lakeija `{}`: {error}",
                shim.lakeija_bin.display()
            );
            return shim_error(shim, kind, out, err, &message);
        }
    };
    // lakeija's stdout goes on as it comes, and is kept for its result.
    let mut kept = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            kept.extend_from_slice(&chunk[..n]);
            let _ = out.write_all(&chunk[..n]);
            let _ = out.flush();
        }
    }
    let status = child.wait();
    let wall_secs = started.elapsed().as_secs_f64();
    let after = digest(&shim.work);
    let exit_code = match &status {
        Ok(status) => {
            use std::os::unix::process::ExitStatusExt;
            status
                .code()
                .or_else(|| status.signal().map(|signal| 128 + signal))
                .unwrap_or(1)
        }
        Err(_) => 1,
    };
    append(
        shim,
        &Delegation {
            kind: kind.into(),
            ran: true,
            exit_code,
            wall_secs,
            result: last_result(&kept),
            before: Some(before),
            after: Some(after),
        },
        err,
    );
    u8::try_from(exit_code).unwrap_or(1)
}

/// A call the shim could not run: a JSON result with outcome `error`, a log
/// line, and lakeija's exit code for an error.
fn shim_error(
    shim: &Shim,
    kind: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
    message: &str,
) -> u8 {
    let result = serde_json::json!({
        "outcome": "error",
        "reason": message,
        "turns": 0,
        "usage": {"input_tokens": 0, "output_tokens": 0},
    });
    let _ = writeln!(err, "lakeija: {message}");
    let _ = writeln!(out, "{result}");
    append(
        shim,
        &Delegation {
            kind: kind.into(),
            ran: false,
            exit_code: i32::from(ERROR_CODE),
            wall_secs: 0.0,
            result: Some(result),
            before: None,
            after: None,
        },
        err,
    );
    ERROR_CODE
}

fn append(shim: &Shim, call: &Delegation, err: &mut dyn Write) {
    let mut line = serde_json::to_string(call).unwrap_or_default();
    line.push('\n');
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(shim.log_file())
        .and_then(|mut file| file.write_all(line.as_bytes()));
    if let Err(error) = written {
        let _ = writeln!(err, "lakeija: cannot write the delegation log: {error}");
    }
}

/// The subcommand, when `args` is a call the shim lets through: `run` or
/// `resume`, with its project directory, and any brief or message file,
/// inside `work`. Relative paths are the caller's, in `cwd`.
fn check<'a>(args: &'a [String], cwd: &Path, work: &Path) -> Result<&'a str, String> {
    let kind = match args.first().map(String::as_str) {
        Some(kind @ ("run" | "resume")) => kind,
        Some(other) => return Err(format!("`{other}` is not allowed here")),
        None => return Err("a subcommand is missing".into()),
    };
    let work =
        std::fs::canonicalize(work).map_err(|error| format!("cannot find the project: {error}"))?;
    let inside = |option: &str, value: &str| -> Result<(), String> {
        let path = std::fs::canonicalize(cwd.join(value))
            .map_err(|error| format!("{option} {value}: {error}"))?;
        if path.starts_with(&work) {
            Ok(())
        } else {
            Err(format!("{option} {value} is outside the project"))
        }
    };
    let mut dir = None;
    let mut rest = args[1..].iter();
    while let Some(word) = rest.next() {
        if word == "--" {
            break;
        }
        for option in ["--dir", "--brief", "--message"] {
            let value = if word == option {
                rest.next().map(String::as_str)
            } else {
                word.strip_prefix(option)
                    .and_then(|tail| tail.strip_prefix('='))
            };
            let Some(value) = value else { continue };
            if option == "--dir" {
                dir = Some(value);
            }
            if value != "-" || option == "--dir" {
                inside(option, value)?;
            }
        }
    }
    // Without --dir, lakeija works in the caller's directory.
    if dir.is_none() {
        let here = std::fs::canonicalize(cwd)
            .map_err(|error| format!("cannot read the working directory: {error}"))?;
        if !here.starts_with(&work) {
            return Err(format!(
                "--dir is missing, and the current directory {} is outside the project",
                cwd.display()
            ));
        }
    }
    Ok(kind)
}

/// lakeija's JSON result: the last line of its stdout that is a JSON object
/// with an `outcome`.
fn last_result(stdout: &[u8]) -> Option<Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|value| value.get("outcome").is_some())
}

/// The `NAME=VALUE` lines of `delegate.env`.
fn read_env(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// The lines of a delegation log; a missing log is an empty one, and an
/// unreadable line is skipped.
pub fn read_log(path: &Path) -> std::io::Result<Vec<Delegation>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut calls = Vec::new();
    for line in std::io::BufReader::new(file).lines() {
        if let Ok(call) = serde_json::from_str(&line?) {
            calls.push(call);
        }
    }
    Ok(calls)
}

/// lakeija's side of an attempt, summed over the log.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LakeijaSide {
    /// Calls that ran lakeija.
    pub invocations: u32,
    /// Calls the shim refused or could not run.
    pub refused: u32,
    /// Calls whose lakeija outcome was `done`.
    pub successful: u32,
    /// The outcome of the last call that ran; empty without one.
    pub last_outcome: String,
    pub turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub wall_secs: f64,
    /// The sessions, in the order they were first reported.
    pub sessions: Vec<String>,
    /// The copy changed between `start`, the calls and `end`: the parent
    /// changed it.
    pub changed_outside: bool,
}

/// Sum `log`; `start` and `end` are the copy's digests when the parent
/// started and ended.
pub fn sum(log: &[Delegation], start: &str, end: &str) -> LakeijaSide {
    let mut side = LakeijaSide::default();
    let mut expected = start.to_owned();
    for call in log {
        if !call.ran {
            side.refused += 1;
            continue;
        }
        side.invocations += 1;
        side.wall_secs += call.wall_secs;
        if call.before.as_deref() != Some(expected.as_str()) {
            side.changed_outside = true;
        }
        expected = call.after.clone().unwrap_or_default();
        let result = call.result.clone().unwrap_or(Value::Null);
        let outcome = result
            .get("outcome")
            .and_then(Value::as_str)
            .map_or_else(|| outcome_of_exit(call.exit_code).to_owned(), str::to_owned);
        if outcome == "done" {
            side.successful += 1;
        }
        side.last_outcome = outcome;
        side.turns += result
            .get("turns")
            .and_then(Value::as_u64)
            .and_then(|turns| u32::try_from(turns).ok())
            .unwrap_or(0);
        let usage = &result["usage"];
        side.input_tokens += usage["input_tokens"].as_u64().unwrap_or(0);
        side.output_tokens += usage["output_tokens"].as_u64().unwrap_or(0);
        if let Some(id) = result.get("session").and_then(Value::as_str)
            && !side.sessions.iter().any(|known| known == id)
        {
            side.sessions.push(id.to_owned());
        }
    }
    if expected != end {
        side.changed_outside = true;
    }
    side
}

/// lakeija's outcome for its exit code, for a call that printed no result.
fn outcome_of_exit(code: i32) -> &'static str {
    match code {
        0 => "done",
        1 => "failed",
        4 => "ask",
        5 => "budget_exhausted",
        _ => "error",
    }
}

/// A digest of the files under `dir`: their paths, kinds and contents, in
/// sorted order (FNV-1a, 64 bits). Unreadable entries count as such.
pub fn digest(dir: &Path) -> String {
    let mut hash = Fnv::default();
    walk(dir, Path::new(""), &mut hash);
    format!("{:016x}", hash.0)
}

fn walk(root: &Path, rel: &Path, hash: &mut Fnv) {
    let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
        hash.write(b"E");
        return;
    };
    let mut names: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name())
        .collect();
    names.sort();
    for name in names {
        let path = rel.join(&name);
        debug_assert!(path.components().all(|c| matches!(c, Component::Normal(_))));
        hash.write(path.as_os_str().as_encoded_bytes());
        hash.write(b"\0");
        let full = root.join(&path);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_dir() => {
                hash.write(b"D");
                walk(root, &path, hash);
            }
            Ok(meta) if meta.is_symlink() => {
                hash.write(b"L");
                if let Ok(target) = std::fs::read_link(&full) {
                    hash.write(target.as_os_str().as_encoded_bytes());
                }
            }
            Ok(meta) if meta.is_file() => {
                hash.write(b"F");
                match std::fs::read(&full) {
                    Ok(bytes) => {
                        hash.write(&(bytes.len() as u64).to_le_bytes());
                        hash.write(&bytes);
                    }
                    Err(_) => hash.write(b"E"),
                }
            }
            _ => hash.write(b"O"),
        }
        hash.write(b"\0");
    }
}

/// FNV-1a, 64 bits: stable across builds, which the shim and the harness
/// compare.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ran(before: &str, after: &str, result: Value) -> Delegation {
        Delegation {
            kind: "run".into(),
            ran: true,
            exit_code: 0,
            wall_secs: 1.5,
            result: Some(result),
            before: Some(before.into()),
            after: Some(after.into()),
        }
    }

    #[test]
    fn two_delegations_are_summed() {
        let log = [
            ran(
                "a",
                "b",
                json!({"outcome": "ask", "turns": 2, "usage": {"input_tokens": 100, "output_tokens": 20}, "session": "s1"}),
            ),
            ran(
                "b",
                "c",
                json!({"outcome": "done", "turns": 1, "usage": {"input_tokens": 150, "output_tokens": 10}, "session": "s1"}),
            ),
        ];
        let side = sum(&log, "a", "c");
        assert_eq!((side.invocations, side.turns), (2, 3));
        assert_eq!((side.input_tokens, side.output_tokens), (250, 30));
        assert_eq!((side.successful, side.last_outcome.as_str()), (1, "done"));
        assert_eq!(side.sessions, ["s1"]);
        assert_eq!(side.wall_secs, 3.0);
        assert!(!side.changed_outside);
    }

    #[test]
    fn a_change_between_calls_or_after_the_last_is_the_parents() {
        let call = |b: &str, a: &str| ran(b, a, json!({"outcome": "done"}));
        assert!(sum(&[call("a", "b"), call("x", "c")], "a", "c").changed_outside);
        assert!(sum(&[call("a", "b")], "a", "z").changed_outside);
        assert!(sum(&[call("z", "b")], "a", "b").changed_outside);
        assert!(sum(&[], "a", "b").changed_outside);
        assert!(!sum(&[], "a", "a").changed_outside);
    }

    #[test]
    fn refused_calls_are_counted_apart() {
        let refused = Delegation {
            kind: "run".into(),
            ran: false,
            exit_code: 5,
            wall_secs: 0.0,
            result: Some(json!({"outcome": "budget_exhausted"})),
            before: None,
            after: None,
        };
        let side = sum(&[refused], "a", "a");
        assert_eq!((side.invocations, side.refused), (0, 1));
        assert_eq!(side.last_outcome, "");
    }

    #[test]
    fn the_check_takes_run_and_resume_inside_the_project() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        std::fs::create_dir_all(work.join("sub")).unwrap();
        std::fs::write(work.join("brief.txt"), "b").unwrap();
        let args = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let ok = |words: &[&str], cwd: &Path| check(&args(words), cwd, &work).is_ok();
        assert!(ok(&["run", "--dir", ".", "hi"], &work));
        assert!(ok(&["run", "hi"], &work.join("sub")));
        assert!(ok(&["run", "--dir=sub", "--brief", "brief.txt"], &work));
        assert!(ok(&["resume", "s1", "--message", "-"], &work));
        assert!(ok(&["run", "--dir", ".", "--", "--dir", "/"], &work));
        assert!(!ok(&["sessions", "list"], &work));
        assert!(!ok(&[], &work));
        assert!(!ok(&["run", "--dir", "..", "hi"], &work));
        assert!(!ok(&["run", "hi"], root.path()));
        assert!(!ok(&["run", "--brief", "/etc/hostname"], &work));
    }

    #[test]
    fn the_digest_sees_contents_names_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "1").unwrap();
        let first = digest(dir.path());
        assert_eq!(first, digest(dir.path()));
        std::fs::write(dir.path().join("a"), "2").unwrap();
        let second = digest(dir.path());
        assert_ne!(first, second);
        std::fs::create_dir(dir.path().join("d")).unwrap();
        assert_ne!(second, digest(dir.path()));
    }
}
