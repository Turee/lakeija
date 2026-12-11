//! The agent arms (design decisions 1, 2, 3, 5 and 6): an outside coding
//! agent, started by a small adapter, always in a bubblewrap jail.
//!
//! An adapter is a directory ([`Adapter::load`]): `agent.json` and three
//! executables.
//! - `locate` runs on the host, once per run, and prints what the jail must
//!   hold for the agent: read-only binds, `PATH` entries and variables
//!   ([`locate`]).
//! - `run` runs in the jail: once in probe mode, whose first stdout line is
//!   the agent's version ([`probe`]), and once per attempt with the prompt on
//!   stdin ([`run_attempt`]).
//! - `usage` runs on the host after each attempt, reads `run`'s stdout and
//!   prints one JSON line with the outcome and the numbers ([`usage`]).
//!
//! The jail ([`JailSpec`]) starts from [`crate::jail::base_args`] and adds the
//! attempt's copy at `/work`, a fresh home at `/home/agent`, a private `/tmp`,
//! the adapter, the prompt, `test-python` and this program under `/eval`, the
//! relay's socket, and `locate`'s binds. Its only way out is the model relay
//! ([`crate::relay`]): the real base URL and key stay in the harness.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::jail::{SYSTEM_DIRS, base_args, bwrap_error, exit_code, find_program, system_path};
use crate::language;
use crate::relay::{Relay, RelayReport, Upstream};
use crate::sandbox::{DEFAULT_TIMEOUT, TIMEOUT_EXIT_CODE, read_capped};

/// The adapter contract this harness speaks.
pub const CONTRACT: u64 = 1;

/// The relay's port on the jail's own loopback.
pub const RELAY_PORT: u16 = 8080;

/// The key `run` gets in `AGENT_API_KEY`: never the real one, which the relay
/// adds outside the jail.
pub const PLACEHOLDER_KEY: &str = "lakeija-evals-placeholder";

/// The arms' names an adapter may not take.
const RESERVED_NAMES: &[&str] = &["lakeija", "baseline", "parent", "parent-alone"];

/// The variables the jail sets itself; `locate`'s `env` may not name them.
const JAIL_VARS: &[&str] = &["PATH", "HOME", "TMPDIR", "LANG", "PYTHONDONTWRITEBYTECODE"];

/// The jail's own places: a bind of `locate` may not be one of them, lie
/// above one, or lie under one other than `/tmp`.
const JAIL_PLACES: &[&str] = &["/work", "/home/agent", "/eval", "/tmp", "/proc", "/dev"];

/// How long `locate` and `usage` may take.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);

/// How long each step of the probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// The agent arms' instructions, before the brief (design decision 8).
pub const INSTRUCTIONS: &str = "You work alone in the current directory, which holds a small \
     project. Do the task yourself: read the files, change them, and check your work with the \
     shell command `test-python`, which runs the project's tests and takes pytest's arguments. \
     Stay inside the current directory. When the tests pass, stop and say in a sentence what \
     you did.";

/// The prompt of an agent arm: the instructions, then the task's brief.
pub fn prompt(brief: &str) -> String {
    format!("{INSTRUCTIONS}\n\n---\n\n{brief}")
}

/// An adapter: its name and its directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    /// Absolute, so that it binds into the jail.
    pub dir: PathBuf,
}

/// `agent.json`: exactly these keys.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    contract: serde_json::Value,
    name: serde_json::Value,
}

impl Adapter {
    /// Load the adapter in `dir`. The error names the directory and the
    /// problem.
    pub fn load(dir: &Path) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt;
        let bad = |problem: String| format!("the adapter in {}: {problem}", dir.display());
        let dir_abs = std::path::absolute(dir).map_err(|error| bad(error.to_string()))?;
        if !dir_abs.is_dir() {
            return Err(bad("is not a directory".into()));
        }
        let text = std::fs::read_to_string(dir_abs.join("agent.json"))
            .map_err(|error| bad(format!("cannot read agent.json: {error}")))?;
        let manifest: Manifest = serde_json::from_str(&text)
            .map_err(|error| bad(format!("agent.json is not valid: {error}")))?;
        if manifest.contract != serde_json::json!(CONTRACT) {
            return Err(bad(format!(
                "agent.json has contract {}, and this lakeija-evals speaks contract {CONTRACT}",
                manifest.contract
            )));
        }
        let Some(name) = manifest.name.as_str() else {
            return Err(bad(format!(
                "agent.json's name {} is not a string",
                manifest.name
            )));
        };
        check_name(name).map_err(|problem| bad(format!("agent.json's name `{name}` {problem}")))?;
        for script in ["locate", "run", "usage"] {
            let path = dir_abs.join(script);
            let meta = std::fs::metadata(&path)
                .map_err(|error| bad(format!("cannot find `{script}`: {error}")))?;
            if !meta.is_file() {
                return Err(bad(format!("`{script}` is not a file")));
            }
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(bad(format!("`{script}` is not executable")));
            }
        }
        Ok(Self {
            name: name.to_owned(),
            dir: dir_abs,
        })
    }
}

/// Why `name` is no adapter's name.
fn check_name(name: &str) -> Result<(), &'static str> {
    let mut chars = name.chars();
    if !(1..=32).contains(&name.len()) {
        return Err("is not 1 to 32 characters long");
    }
    if !chars.next().is_some_and(|first| first.is_ascii_lowercase()) {
        return Err("does not start with a lowercase letter");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("holds a character other than a-z, 0-9 and -");
    }
    if RESERVED_NAMES.contains(&name) {
        return Err("is the name of a built-in arm");
    }
    Ok(())
}

/// What `locate` found: read-only binds, `PATH` entries, and variables for
/// `run`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Located {
    pub binds: Vec<PathBuf>,
    pub path: Vec<PathBuf>,
    pub env: BTreeMap<String, String>,
}

/// `locate`'s line as it is printed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocatedLine {
    #[serde(default)]
    binds: Vec<String>,
    #[serde(default)]
    path: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// The harness's environment as an adapter's host scripts get it: without
/// any `LAKEIJA_` variable.
fn host_script_env(env: &HashMap<String, String>) -> impl Iterator<Item = (&String, &String)> {
    env.iter().filter(|(name, _)| !name.starts_with("LAKEIJA_"))
}

/// Run one of `adapter`'s host scripts in its directory, with the harness's
/// environment less `LAKEIJA_` variables plus `extra`, and `stdin` on its
/// standard input.
async fn host_script(
    adapter: &Adapter,
    script: &str,
    env: &HashMap<String, String>,
    extra: &[(&str, String)],
    stdin: Vec<u8>,
) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
    let mut command = Command::new(adapter.dir.join(script));
    command
        .current_dir(&adapter.dir)
        .env_clear()
        .envs(host_script_env(env))
        .envs(extra.iter().map(|(name, value)| (*name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = crate::spawn::retrying(|| command.spawn())
        .await
        .map_err(|error| format!("cannot start `{script}`: {error}"))?;
    if let Some(mut pipe) = child.stdin.take() {
        // A script that does not read its input is no error.
        tokio::spawn(async move {
            let _ = pipe.write_all(&stdin).await;
        });
    }
    match tokio::time::timeout(SCRIPT_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(output)) => Ok((output.status.code(), output.stdout, output.stderr)),
        Ok(Err(error)) => Err(format!("cannot wait for `{script}`: {error}")),
        Err(_) => Err(format!(
            "`{script}` ran past its {}s limit",
            SCRIPT_TIMEOUT.as_secs()
        )),
    }
}

/// The start of a script's stderr, for a message.
fn first_lines(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(5)
        .collect();
    let mut joined = lines.join(" / ");
    if joined.len() > 600 {
        let mut end = 600;
        while !joined.is_char_boundary(end) {
            end -= 1;
        }
        joined.truncate(end);
        joined.push_str(" ...");
    }
    joined
}

/// Run `adapter`'s `locate` and check what it printed. The error names the
/// arm and `locate`'s stderr or the problem.
pub async fn locate(adapter: &Adapter, env: &HashMap<String, String>) -> Result<Located, String> {
    let name = &adapter.name;
    let fail = |problem: String| format!("agent arm `{name}`: locate {problem}");
    let (code, stdout, stderr) = host_script(adapter, "locate", env, &[], Vec::new())
        .await
        .map_err(|error| format!("agent arm `{name}`: {error}"))?;
    if code != Some(0) {
        let how = code.map_or("was killed".to_owned(), |code| format!("exited {code}"));
        return Err(fail(format!("failed ({how}): {}", first_lines(&stderr))));
    }
    let text = String::from_utf8_lossy(&stdout);
    let line: LocatedLine = serde_json::from_str(text.trim())
        .map_err(|error| fail(format!("printed no valid JSON object: {error}")))?;
    let mut located = Located::default();
    for bind in &line.binds {
        let path = existing_absolute(bind).map_err(|problem| fail(format!("bind {problem}")))?;
        if let Some(place) = clashing_place(&path) {
            return Err(fail(format!(
                "bind `{bind}` would cover the jail's own `{place}`"
            )));
        }
        located.binds.push(path);
    }
    for dir in &line.path {
        located
            .path
            .push(existing_absolute(dir).map_err(|problem| fail(format!("path entry {problem}")))?);
    }
    for (var, value) in line.env {
        if var.starts_with("LAKEIJA_") || var.starts_with("AGENT_") || JAIL_VARS.contains(&&*var) {
            return Err(fail(format!(
                "env names `{var}`, which is reserved for the harness"
            )));
        }
        let valid = var
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid || value.contains('\0') {
            return Err(fail(format!("env names `{var}`, which is not a variable")));
        }
        located.env.insert(var, value);
    }
    Ok(located)
}

/// `text` as an absolute path that exists on the host.
fn existing_absolute(text: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err(format!("`{text}` is not an absolute path"));
    }
    if !path.exists() {
        return Err(format!("`{text}` does not exist"));
    }
    Ok(path)
}

/// The jail's own place that a bind of `path` would cover or overlay.
fn clashing_place(path: &Path) -> Option<&'static str> {
    JAIL_PLACES.iter().copied().find(|place| {
        Path::new(place).starts_with(path) || (*place != "/tmp" && path.starts_with(place))
    })
}

/// A selected agent arm, ready for its attempts: its adapter, what `locate`
/// found, and the version its probe printed.
#[derive(Debug, Clone)]
pub struct AgentArm {
    pub adapter: Adapter,
    pub located: Located,
    pub version: String,
}

/// Locate and probe `adapter`: the arm, ready to run. `env` is the
/// harness's environment, whose `PATH` gives bwrap and the jail's tools.
pub async fn prepare(
    adapter: &Adapter,
    env: &HashMap<String, String>,
    evals_bin: &Path,
    model: &str,
) -> Result<AgentArm, String> {
    let located = locate(adapter, env).await?;
    let version = probe(adapter, &located, env, evals_bin, model).await?;
    Ok(AgentArm {
        adapter: adapter.clone(),
        located,
        version,
    })
}

/// The `test-python` of an agent's jail: the command line and the time limit
/// of `sandbox-test python`, run in place.
pub fn test_python_script() -> String {
    let python = language::language("python").expect("python is in the language table");
    let limit = DEFAULT_TIMEOUT.as_secs();
    format!(
        "#!/bin/sh\n\
         # The project's tests, as `lakeija-evals sandbox-test python` runs them,\n\
         # in place in the agent's jail.\n\
         timeout -k 5 {limit} {} {} \"$@\"\n\
         code=$?\n\
         if [ \"$code\" -eq {TIMEOUT_EXIT_CODE} ]; then\n\
         \x20 echo \"test-python: the tests ran past their {limit}s limit and were killed\" >&2\n\
         fi\n\
         exit \"$code\"\n",
        python.program,
        python.args.join(" ")
    )
}

/// The host side of one jail's files: the copy, the home, `test-python`'s
/// directory and the prompt. All of it lies in one attempt's directory.
pub(crate) struct JailFiles {
    pub work: PathBuf,
    pub home: PathBuf,
    pub bin: PathBuf,
    pub prompt: PathBuf,
}

impl JailFiles {
    /// Make the home, `bin/test-python` and the prompt under `root`, next to
    /// `work`.
    pub fn make(root: &Path, work: &Path, prompt: &str) -> std::io::Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let files = Self {
            work: work.to_owned(),
            home: root.join("home"),
            bin: root.join("eval-bin"),
            prompt: root.join("prompt.md"),
        };
        std::fs::DirBuilder::new().mode(0o700).create(&files.home)?;
        std::fs::create_dir(&files.bin)?;
        let test_python = files.bin.join("test-python");
        std::fs::write(&test_python, test_python_script())?;
        std::fs::set_permissions(&test_python, std::fs::Permissions::from_mode(0o755))?;
        std::fs::write(&files.prompt, prompt)?;
        Ok(files)
    }
}

/// One agent jail, as bwrap's arguments.
pub(crate) struct JailSpec<'a> {
    pub adapter: &'a Adapter,
    pub located: &'a Located,
    pub files: &'a JailFiles,
    pub evals_bin: &'a Path,
    /// The relay's socket, bound at `/eval/model.sock`: none in the probe.
    pub socket: Option<&'a Path>,
    /// The harness's `PATH`.
    pub harness_path: Option<&'a OsStr>,
    /// The `AGENT_` variables.
    pub vars: Vec<(&'static str, String)>,
}

impl JailSpec<'_> {
    /// bwrap's arguments up to the command.
    pub fn args(&self) -> Vec<OsString> {
        let mut args = base_args();
        let mut push = |words: &[&dyn AsRef<OsStr>]| {
            args.extend(words.iter().map(|word| word.as_ref().to_owned()));
        };
        // `/tmp` before the binds: a bind may lie under it.
        push(&[&"--tmpfs", &"/tmp", &"--proc", &"/proc", &"--dev", &"/dev"]);
        for bind in &self.located.binds {
            push(&[&"--ro-bind", bind, bind]);
        }
        push(&[&"--bind", &self.files.work, &"/work"]);
        push(&[&"--bind", &self.files.home, &"/home/agent"]);
        push(&[&"--ro-bind", &self.adapter.dir, &"/eval/adapter"]);
        push(&[&"--ro-bind", &self.files.prompt, &"/eval/prompt.md"]);
        push(&[&"--ro-bind", &self.files.bin, &"/eval/bin"]);
        push(&[&"--ro-bind", &self.evals_bin, &"/eval/lakeija-evals"]);
        if let Some(socket) = self.socket {
            push(&[&"--bind", &socket, &"/eval/model.sock"]);
        }
        push(&[&"--chdir", &"/work", &"--clearenv"]);
        let path = jail_path(self.located, self.harness_path);
        push(&[&"--setenv", &"PATH", &path]);
        push(&[&"--setenv", &"HOME", &"/home/agent"]);
        push(&[&"--setenv", &"TMPDIR", &"/tmp"]);
        push(&[&"--setenv", &"LANG", &"C.UTF-8"]);
        push(&[&"--setenv", &"PYTHONDONTWRITEBYTECODE", &"1"]);
        for (name, value) in &self.located.env {
            push(&[&"--setenv", name, value]);
        }
        for (name, value) in &self.vars {
            push(&[&"--setenv", name, value]);
        }
        args
    }
}

/// The jail's `PATH`: `test-python`'s directory, `locate`'s `path`, the
/// harness's absolute entries under the system directories, then the system
/// path. Entries anywhere else, such as under the operator's home, are left
/// out.
pub fn jail_path(located: &Located, harness_path: Option<&OsStr>) -> String {
    let harness: Vec<PathBuf> = harness_path
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    let mut entries: Vec<PathBuf> = vec![PathBuf::from("/eval/bin")];
    entries.extend(located.path.iter().cloned());
    entries.extend(harness.into_iter().filter(|dir| {
        dir.is_absolute() && SYSTEM_DIRS.iter().any(|system| dir.starts_with(system))
    }));
    entries.extend(system_path());
    let mut seen = Vec::new();
    for entry in entries {
        if !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    seen.iter()
        .map(|dir| dir.display().to_string())
        .collect::<Vec<_>>()
        .join(":")
}

/// How a jail's command ended.
#[derive(Debug)]
pub(crate) struct Ran {
    /// The command's exit code, or 128 + the signal that ended bwrap.
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The jail was killed at its time limit.
    pub killed: bool,
    pub wall: Duration,
}

/// Run `command` in the jail of `args` with `stdin` on its standard input,
/// and kill the jail after `limit`. An error is bwrap's own: the jail could
/// not be set up, and the command never ran.
pub(crate) async fn run_jail(
    bwrap: &Path,
    args: &[OsString],
    command: &[&str],
    stdin: Vec<u8>,
    limit: Duration,
) -> Result<Ran, String> {
    // bwrap reports the jail's first process on this pipe once the jail is
    // set up: without that report, the command never ran.
    let (status_reader, status_writer) =
        std::io::pipe().map_err(|error| format!("cannot make a pipe: {error}"))?;
    let writer_fd = status_writer.as_raw_fd();
    let mut jail = Command::new(bwrap);
    jail.args(args)
        .args(["--json-status-fd", &writer_fd.to_string(), "--"])
        .args(command)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    // The pipe is close-on-exec; bwrap alone gets its writer, at the same
    // number. SAFETY: only fcntl(2), between fork and exec.
    unsafe {
        jail.pre_exec(move || {
            let flags = libc::fcntl(writer_fd, libc::F_GETFD);
            if flags == -1 || libc::fcntl(writer_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) == -1
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let started = Instant::now();
    let spawned = jail.spawn();
    drop(status_writer);
    let mut child = spawned.map_err(|error| format!("cannot start bubblewrap (bwrap): {error}"))?;
    let status = tokio::task::spawn_blocking(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut { status_reader }, &mut text);
        text
    });
    if let Some(mut pipe) = child.stdin.take() {
        // An agent that does not read its stdin is no error.
        tokio::spawn(async move {
            let _ = pipe.write_all(&stdin).await;
        });
    }
    let stdout = child
        .stdout
        .take()
        .map(|pipe| tokio::spawn(read_capped(pipe)));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| tokio::spawn(read_capped(pipe)));
    let (code, killed) = match tokio::time::timeout(limit, child.wait()).await {
        Ok(Ok(status)) => (exit_code(status), false),
        Ok(Err(error)) => return Err(format!("cannot wait for bubblewrap (bwrap): {error}")),
        Err(_) => {
            // bwrap leads its own process group. The jail's first process
            // dies with bwrap (--die-with-parent), and the rest of the jail
            // with it (the PID namespace's end).
            if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
                // SAFETY: kill(2) on the group this child leads.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.start_kill();
            let status = child.wait().await;
            (status.map_or(128 + libc::SIGKILL, exit_code), true)
        }
    };
    let wall = started.elapsed();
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
    let stderr = collect(stderr).await;
    let status = tokio::time::timeout(Duration::from_secs(5), status)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    if !status.contains("\"child-pid\"") {
        return Err(bwrap_error(&stderr));
    }
    Ok(Ran {
        code,
        stdout,
        stderr,
        killed,
        wall,
    })
}

/// bwrap on the harness's `PATH`.
fn find_bwrap(env: &HashMap<String, String>) -> Result<PathBuf, String> {
    let path = env.get("PATH").map(OsStr::new).unwrap_or_default();
    find_program(path, "bwrap").ok_or_else(|| "bubblewrap (bwrap) is not on the PATH".to_owned())
}

/// The `AGENT_` variables of `run`.
fn agent_vars(mode: &str, model: &str, base_path: &str) -> Vec<(&'static str, String)> {
    vec![
        ("AGENT_MODE", mode.to_owned()),
        ("AGENT_MODEL", model.to_owned()),
        (
            "AGENT_BASE_URL",
            format!("http://127.0.0.1:{RELAY_PORT}{base_path}"),
        ),
        ("AGENT_API_KEY", PLACEHOLDER_KEY.to_owned()),
        ("AGENT_PROMPT_FILE", "/eval/prompt.md".to_owned()),
    ]
}

/// Set the arm's jail up over an empty copy: check that its `python3`
/// imports pytest, then run `run` in probe mode, without a relay. Its first
/// stdout line is the version. The error names the arm and the problem.
pub async fn probe(
    adapter: &Adapter,
    located: &Located,
    env: &HashMap<String, String>,
    evals_bin: &Path,
    model: &str,
) -> Result<String, String> {
    let name = &adapter.name;
    let fail = |problem: String| format!("agent arm `{name}`: {problem}");
    let bwrap = find_bwrap(env).map_err(|problem| {
        fail(format!(
            "an agent arm needs a bubblewrap jail, and {problem}"
        ))
    })?;
    let root = tempfile::Builder::new()
        .prefix("lakeija-agent-probe-")
        .tempdir()
        .map_err(|error| fail(format!("cannot make a temporary directory: {error}")))?;
    let work = root.path().join("work");
    let files = std::fs::create_dir(&work)
        .and_then(|()| JailFiles::make(root.path(), &work, ""))
        .map_err(|error| fail(format!("cannot make the probe's files: {error}")))?;
    let args = JailSpec {
        adapter,
        located,
        files: &files,
        evals_bin,
        socket: None,
        harness_path: env.get("PATH").map(OsStr::new),
        vars: agent_vars("probe", model, ""),
    }
    .args();
    let no_jail = |error: String| {
        fail(format!(
            "an agent arm needs a bubblewrap jail, and this host cannot set one up: {error}"
        ))
    };

    let pytest = run_jail(
        &bwrap,
        &args,
        &["python3", "-c", "import pytest"],
        Vec::new(),
        PROBE_TIMEOUT,
    )
    .await
    .map_err(no_jail)?;
    if pytest.killed {
        return Err(fail(format!(
            "the jail's python3 did not import pytest within {}s",
            PROBE_TIMEOUT.as_secs()
        )));
    }
    if pytest.code != 0 {
        return Err(fail(format!(
            "the jail's python3 cannot import pytest (exit {}): {}",
            pytest.code,
            first_lines(&pytest.stderr)
        )));
    }

    let ran = run_jail(
        &bwrap,
        &args,
        &["/eval/adapter/run"],
        Vec::new(),
        PROBE_TIMEOUT,
    )
    .await
    .map_err(no_jail)?;
    if ran.killed {
        return Err(fail(format!(
            "run in probe mode did not end within {}s",
            PROBE_TIMEOUT.as_secs()
        )));
    }
    if ran.code != 0 {
        return Err(fail(format!(
            "run in probe mode failed (exit {}): {}",
            ran.code,
            first_lines(&ran.stderr)
        )));
    }
    let stdout = String::from_utf8_lossy(&ran.stdout);
    match stdout.lines().map(str::trim).find(|line| !line.is_empty()) {
        Some(version) => Ok(version.to_owned()),
        None => Err(fail("run in probe mode printed no version".into())),
    }
}

/// What one attempt's jail did.
#[derive(Debug)]
pub(crate) struct AttemptRun {
    pub ran: Ran,
    pub relay: RelayReport,
}

/// The settings of one attempt of an agent arm.
pub(crate) struct AttemptSettings<'a> {
    pub agent: &'a AgentArm,
    /// The harness's environment.
    pub env: &'a HashMap<String, String>,
    pub evals_bin: &'a Path,
    pub model: &'a str,
    pub upstream: Upstream,
    pub max_turns: u32,
    pub max_wall_time: Duration,
}

/// Run one attempt of an agent arm: the jail over `work`, with the files of
/// the attempt under `root`, the relay serving its socket, and `prompt` on
/// `run`'s stdin. An error is the harness's: no jail, or no relay.
pub(crate) async fn run_attempt(
    at: &AttemptSettings<'_>,
    root: &Path,
    work: &Path,
    prompt: &str,
) -> Result<AttemptRun, String> {
    let name = &at.agent.adapter.name;
    let fail = |problem: String| format!("agent arm `{name}`: {problem}");
    let bwrap = find_bwrap(at.env).map_err(fail)?;
    let files = JailFiles::make(root, work, prompt)
        .map_err(|error| fail(format!("cannot make the jail's files: {error}")))?;
    let socket = root.join("model.sock");
    let base_path = at.upstream.base_path().to_owned();
    let relay = Relay::start(&socket, at.upstream.clone(), Some(at.max_turns)).map_err(fail)?;
    let spec = JailSpec {
        adapter: &at.agent.adapter,
        located: &at.agent.located,
        files: &files,
        evals_bin: at.evals_bin,
        socket: Some(relay.socket()),
        harness_path: at.env.get("PATH").map(OsStr::new),
        vars: agent_vars("attempt", at.model, &base_path),
    };
    let listen = format!("127.0.0.1:{RELAY_PORT}");
    let command = [
        "/eval/lakeija-evals",
        "agent-relay",
        "--listen",
        &listen,
        "--socket",
        "/eval/model.sock",
        "--",
        "/eval/adapter/run",
    ];
    let ran = run_jail(
        &bwrap,
        &spec.args(),
        &command,
        prompt.as_bytes().to_vec(),
        at.max_wall_time,
    )
    .await
    .map_err(|error| fail(format!("the jail could not be set up: {error}")))?;
    Ok(AttemptRun {
        ran,
        relay: relay.stop(),
    })
}

/// `usage`'s line.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Usage {
    pub outcome: String,
    pub reason: String,
    pub turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub commands: u32,
    #[serde(default)]
    pub failed_commands: u32,
}

/// Run `adapter`'s `usage` on `stdout`, what `run` printed, with
/// `AGENT_EXIT_CODE` set. The error names the arm and `usage`.
pub async fn usage(
    adapter: &Adapter,
    env: &HashMap<String, String>,
    stdout: &[u8],
    exit_code: i32,
) -> Result<Usage, String> {
    let name = &adapter.name;
    let fail = |problem: String| format!("agent arm `{name}`: usage {problem}");
    let (code, out, err) = host_script(
        adapter,
        "usage",
        env,
        &[("AGENT_EXIT_CODE", exit_code.to_string())],
        stdout.to_vec(),
    )
    .await
    .map_err(|error| format!("agent arm `{name}`: {error}"))?;
    if code != Some(0) {
        let how = code.map_or("was killed".to_owned(), |code| format!("exited {code}"));
        return Err(fail(format!("failed ({how}): {}", first_lines(&err))));
    }
    let text = String::from_utf8_lossy(&out);
    let Some(line) = text.lines().map(str::trim).rfind(|line| !line.is_empty()) else {
        return Err(fail("printed nothing".into()));
    };
    let usage: Usage = serde_json::from_str(line).map_err(|error| {
        fail(format!(
            "printed no valid JSON line (`{}`): {error}",
            first_lines(line.as_bytes())
        ))
    })?;
    if !matches!(usage.outcome.as_str(), "done" | "failed") {
        return Err(fail(format!(
            "printed the outcome `{}`, not `done` or `failed`",
            usage.outcome
        )));
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter_dir(manifest: &str) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("agent.json"), manifest).unwrap();
        for script in ["locate", "run", "usage"] {
            let path = dir.path().join(script);
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        dir
    }

    #[test]
    fn a_minimal_adapter_loads() {
        let dir = adapter_dir(r#"{"contract": 1, "name": "fake"}"#);
        let adapter = Adapter::load(dir.path()).unwrap();
        assert_eq!(adapter.name, "fake");
        assert_eq!(adapter.dir, dir.path());
    }

    #[test]
    fn each_malformation_is_named_with_the_directory() {
        let cases: &[(&str, &str)] = &[
            ("not json", "agent.json is not valid"),
            (r#"{"contract": 1}"#, "agent.json is not valid"),
            (r#"{"name": "fake"}"#, "agent.json is not valid"),
            (
                r#"{"contract": 1, "name": "fake", "extra": 1}"#,
                "unknown field `extra`",
            ),
            (r#"{"contract": 2, "name": "fake"}"#, "contract 2"),
            (r#"{"contract": "1", "name": "fake"}"#, "contract \"1\""),
            (r#"{"contract": 1, "name": 7}"#, "is not a string"),
            (r#"{"contract": 1, "name": "baseline"}"#, "`baseline`"),
            (r#"{"contract": 1, "name": "lakeija"}"#, "built-in arm"),
            (r#"{"contract": 1, "name": "Fake"}"#, "lowercase letter"),
            (r#"{"contract": 1, "name": "9fake"}"#, "lowercase letter"),
            (r#"{"contract": 1, "name": "fa_ke"}"#, "a-z, 0-9 and -"),
            (r#"{"contract": 1, "name": ""}"#, "1 to 32"),
            (
                r#"{"contract": 1, "name": "abcdefghijklmnopqrstuvwxyzabcdefg"}"#,
                "1 to 32",
            ),
        ];
        for (manifest, problem) in cases {
            let dir = adapter_dir(manifest);
            let error = Adapter::load(dir.path()).unwrap_err();
            assert!(
                error.contains(&dir.path().display().to_string()),
                "{manifest}: {error}"
            );
            assert!(error.contains(problem), "{manifest}: {error}");
        }
    }

    #[test]
    fn a_missing_or_unexecutable_script_is_named() {
        use std::os::unix::fs::PermissionsExt;
        let dir = adapter_dir(r#"{"contract": 1, "name": "fake"}"#);
        std::fs::remove_file(dir.path().join("usage")).unwrap();
        let error = Adapter::load(dir.path()).unwrap_err();
        assert!(error.contains("`usage`"), "{error}");

        let dir = adapter_dir(r#"{"contract": 1, "name": "fake"}"#);
        std::fs::set_permissions(
            dir.path().join("run"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let error = Adapter::load(dir.path()).unwrap_err();
        assert!(error.contains("`run` is not executable"), "{error}");

        let dir = adapter_dir(r#"{"contract": 1, "name": "fake"}"#);
        std::fs::remove_file(dir.path().join("agent.json")).unwrap();
        let error = Adapter::load(dir.path()).unwrap_err();
        assert!(error.contains("agent.json"), "{error}");
    }

    #[test]
    fn a_bind_may_not_cover_the_jails_own_places() {
        for bad in ["/", "/home", "/tmp", "/eval/x", "/work", "/proc/1", "/dev"] {
            assert!(clashing_place(Path::new(bad)).is_some(), "{bad}");
        }
        for good in [
            "/tmp/x/node",
            "/opt/agent",
            "/home/someone/.local/lib",
            "/nix/store/x",
        ] {
            assert_eq!(clashing_place(Path::new(good)), None, "{good}");
        }
    }

    #[test]
    fn the_jail_path_keeps_only_system_entries_of_the_harness() {
        let located = Located {
            path: vec![PathBuf::from("/opt/agent/bin")],
            ..Located::default()
        };
        let harness =
            OsString::from("/home/someone/.local/bin:/nix/store/abc-git/bin:relative:/usr/bin");
        let path = jail_path(&located, Some(&harness));
        let entries: Vec<&str> = path.split(':').collect();
        assert_eq!(
            entries[..3],
            ["/eval/bin", "/opt/agent/bin", "/nix/store/abc-git/bin"]
        );
        assert!(!path.contains("/home/someone"), "{path}");
        assert!(!path.contains("relative"), "{path}");
        let usr = entries.iter().filter(|entry| **entry == "/usr/bin").count();
        assert!(usr <= 1, "{path}");
    }

    #[test]
    fn test_python_runs_the_sandbox_command_line_under_its_limit() {
        let script = test_python_script();
        assert!(
            script.contains("timeout -k 5 180 python3 -m pytest -q -p no:cacheprovider \"$@\""),
            "{script}"
        );
        assert!(script.contains("180s limit"), "{script}");
    }

    #[test]
    fn the_prompt_is_the_instructions_then_the_brief() {
        let text = prompt("Fix it.");
        assert!(text.starts_with(INSTRUCTIONS));
        assert!(text.contains("`test-python`"));
        assert!(text.ends_with("---\n\nFix it."));
    }
}
