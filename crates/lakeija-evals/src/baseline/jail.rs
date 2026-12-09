//! The jail and the persistent bash in it.
//!
//! bwrap runs `bash --noprofile --norc` as the PID namespace's pid 1, with
//! its stdin a pipe from the harness. Each command is written to
//! `rpc/cmd.<n>` and run by one line on that pipe:
//!
//! ```text
//! { . rpc/cmd.<n>; } </dev/null >rpc/out.<n> 2>rpc/err.<n>; builtin printf '\n%s %s\n' <token>.<n> "$?"
//! ```
//!
//! Sourcing keeps `cd`, variables and functions. bash undoes the group's
//! redirections after it, so a model's `exec >file` cannot take the protocol
//! with it; the status line goes to bash's own stdout, a pipe to the harness.
//!
//! A timeout, the deadline, or bash's exit loses the shell: the harness kills
//! bwrap, `--die-with-parent` takes pid 1 with it and the kernel the whole
//! namespace, and the next command starts a new jail.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use lakeija_agent::shell::{CommandResult, Shell, ShellSettings, TaskFile, cut_to_budget};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::mpsc;

use super::bridge::{self, Bridge, read_no_follow, write_new};
use super::files::HostFiles;
use super::{BRIDGE_BIN, Programs, SYSTEM_DIRS, note_failure, system_path};

/// The bridge's request directory in the jail.
const RPC: &str = "/run/lakeija/rpc";

/// How long a new jail may take to answer.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// The exit code of a command that ran out of time, as with `timeout(1)`.
const TIMEOUT_EXIT_CODE: i32 = 124;

/// The exit code of a command no jail could be started for.
const NO_JAIL_EXIT_CODE: i32 = 126;

/// How much of the start and of the end of a command's stream is read: the
/// output budget cuts it much shorter.
const STREAM_CAP: u64 = 4 * 1024 * 1024;

/// What a command's stderr ends with when its shell was lost.
const RESTART_NOTE: &str = "bash: the shell was restarted in /work; its working directory, \
variables and functions were lost\n";

/// A [`Shell`] that is a real bash in a bubblewrap jail.
pub struct BaselineShell {
    programs: Programs,
    /// The copy behind `/work`, canonical.
    project: PathBuf,
    /// The harness's directory: `task/`, `bin/` and `rpc/`.
    state: tempfile::TempDir,
    brief: String,
    task_files: Vec<TaskFile>,
    timeout: Duration,
    deadline: Option<Instant>,
    output_budget: usize,
    /// What starts each status line, so no output passes for one.
    token: String,
    jail: Option<Jail>,
    /// The number of the last command.
    count: u64,
    _bridge: Bridge,
    /// The codes of calls that ended the script.
    ended: mpsc::UnboundedReceiver<i32>,
    /// Where a jail that cannot be (re)started is reported.
    failure: Arc<Mutex<Option<String>>>,
}

/// One running jail.
struct Jail {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// The start of bwrap's and bash's own stderr.
    stderr: Arc<Mutex<Vec<u8>>>,
}

/// How a command's wait ended.
enum Ended {
    /// bash wrote the status line.
    Status(i32),
    /// A host command ended the script, with this code.
    Finished(i32),
    /// bash exited.
    Exited,
    /// The command timeout or the deadline passed.
    OutOfTime,
}

impl BaselineShell {
    /// Set the jail up for `settings` and start its bash. Fails with bwrap's
    /// message when the jail cannot be set up.
    pub(crate) async fn start(
        programs: Programs,
        settings: ShellSettings,
        failure: Arc<Mutex<Option<String>>>,
    ) -> Result<Self, String> {
        let project = std::fs::canonicalize(&settings.project_dir).map_err(|error| {
            format!(
                "cannot open the project directory {}: {error}",
                settings.project_dir.display()
            )
        })?;
        let state = tempfile::Builder::new()
            .prefix("lakeija-baseline-")
            .tempdir()
            .map_err(|error| format!("cannot make the jail's directory: {error}"))?;
        let setup = |error: std::io::Error| format!("cannot set up the bridge: {error}");
        for dir in ["task", "bin", "rpc"] {
            std::fs::create_dir(state.path().join(dir)).map_err(setup)?;
        }
        let path_value = system_path()
            .iter()
            .map(|dir| dir.display().to_string())
            .collect::<Vec<_>>()
            .join(":");
        let names: Vec<&str> = settings
            .host_commands
            .iter()
            .map(|command| command.name())
            .filter(|name| bridge::bridgeable(name))
            .collect();
        bridge::write_scripts(
            &state.path().join("bin"),
            &names,
            &programs.bash,
            &path_value,
            RPC,
        )
        .map_err(setup)?;
        let (tell, ended) = mpsc::unbounded_channel();
        let files = HostFiles::new(project.clone(), state.path().join("task"));
        let bridge = bridge::serve(
            &state.path().join("rpc"),
            &settings.host_commands,
            files,
            tell,
        )
        .map_err(setup)?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut shell = Self {
            programs,
            project,
            state,
            brief: settings.brief,
            task_files: settings.task_files,
            timeout: settings.timeout,
            deadline: settings.deadline,
            output_budget: settings.output_budget,
            token: format!("__lakeija_status_{}_{nanos}", std::process::id()),
            jail: None,
            count: 0,
            _bridge: bridge,
            ended,
            failure,
        };
        shell.write_task_files();
        shell.jail = Some(shell.start_jail().await?);
        Ok(shell)
    }

    /// The host pid of the running jail's bwrap, if a jail runs: for tests
    /// that look for what a jail leaves behind.
    #[doc(hidden)]
    pub fn jail_pid(&self) -> Option<u32> {
        self.jail.as_ref().and_then(|jail| jail.child.id())
    }

    /// Write `/task` out as it is now.
    fn write_task_files(&self) {
        let task = self.state.path().join("task");
        let _ = std::fs::write(task.join("brief.md"), &self.brief);
        for file in &self.task_files {
            let _ = std::fs::write(task.join(file.name()), file.content());
        }
    }

    fn rpc(&self) -> PathBuf {
        self.state.path().join("rpc")
    }

    /// bwrap's arguments.
    fn bwrap_args(&self) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = Vec::new();
        let mut push = |words: &[&dyn AsRef<std::ffi::OsStr>]| {
            args.extend(words.iter().map(|word| word.as_ref().to_owned()));
        };
        push(&[
            &"--unshare-all",
            &"--die-with-parent",
            &"--new-session",
            &"--as-pid-1",
        ]);
        for dir in SYSTEM_DIRS {
            push(&[&"--ro-bind-try", dir, dir]);
        }
        push(&[&"--bind", &self.project, &"/work"]);
        for protected in [".git", "lakeija.json"] {
            let path = self.project.join(protected);
            if std::fs::symlink_metadata(&path).is_ok() {
                let inside = Path::new("/work").join(protected);
                push(&[&"--ro-bind", &path, &inside]);
            }
        }
        let state = self.state.path();
        push(&[&"--ro-bind", &state.join("task"), &"/task"]);
        push(&[&"--ro-bind", &state.join("bin"), &BRIDGE_BIN]);
        push(&[&"--bind", &state.join("rpc"), &RPC]);
        push(&[&"--tmpfs", &"/tmp", &"--proc", &"/proc", &"--dev", &"/dev"]);
        let mut path = BRIDGE_BIN.to_owned();
        for dir in system_path() {
            path.push(':');
            path.push_str(&dir.display().to_string());
        }
        push(&[&"--chdir", &"/work", &"--clearenv"]);
        for (name, value) in [
            ("PATH", path.as_str()),
            ("HOME", "/tmp"),
            ("LANG", "C.UTF-8"),
            ("TERM", "dumb"),
        ] {
            push(&[&"--setenv", &name, &value]);
        }
        push(&[&"--", &self.programs.bash, &"--noprofile", &"--norc"]);
        args
    }

    /// Start a jail and wait until its bash answers.
    async fn start_jail(&self) -> Result<Jail, String> {
        let mut child = tokio::process::Command::new(&self.programs.bwrap)
            .args(self.bwrap_args())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0)
            .spawn()
            .map_err(|error| format!("cannot start bubblewrap (bwrap): {error}"))?;
        let (Some(stdin), Some(stdout), Some(mut errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("cannot start bubblewrap (bwrap): no pipes".into());
        };
        let stderr = Arc::new(Mutex::new(Vec::new()));
        {
            let stderr = stderr.clone();
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                while let Ok(n @ 1..) = errors.read(&mut chunk).await {
                    let mut kept = stderr.lock().unwrap_or_else(PoisonError::into_inner);
                    if kept.len() < 16 * 1024 {
                        kept.extend_from_slice(&chunk[..n]);
                    }
                }
            });
        }
        let mut jail = Jail {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            stderr,
        };
        let line = format!("builtin printf '\\n%s %s\\n' '{}.0' 0\n", self.token);
        let marker = format!("{}.0 ", self.token);
        let answered = async {
            jail.stdin.write_all(line.as_bytes()).await.ok()?;
            status(&mut jail.stdout, &marker).await
        };
        match tokio::time::timeout(START_TIMEOUT, answered).await {
            Ok(Some(_)) => Ok(jail),
            Ok(None) => {
                let _ = tokio::time::timeout(Duration::from_secs(5), jail.child.wait()).await;
                // The stderr reader may still be copying bwrap's last words.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let text = String::from_utf8_lossy(
                    &jail.stderr.lock().unwrap_or_else(PoisonError::into_inner),
                )
                .into_owned();
                kill(&mut jail).await;
                Err(
                    match text.lines().map(str::trim).find(|line| !line.is_empty()) {
                        Some(line) => line.to_owned(),
                        None => "bubblewrap (bwrap) could not set up the jail".to_owned(),
                    },
                )
            }
            Err(_) => {
                kill(&mut jail).await;
                Err(format!(
                    "the jail's bash did not answer within {}s",
                    START_TIMEOUT.as_secs()
                ))
            }
        }
    }

    /// Read what command `n` wrote, and remove its files.
    fn take_output(&self, n: u64) -> (String, String) {
        let rpc = self.rpc();
        let read = |name: String| {
            let path = rpc.join(&name);
            let text = String::from_utf8_lossy(&read_capped(&path)).into_owned();
            let _ = std::fs::remove_file(&path);
            text
        };
        let _ = std::fs::remove_file(rpc.join(format!("cmd.{n}")));
        (read(format!("out.{n}")), read(format!("err.{n}")))
    }
}

/// Kill the jail and reap bwrap.
async fn kill(jail: &mut Jail) {
    let _ = jail.child.start_kill();
    let _ = jail.child.wait().await;
}

/// Read bash's stdout up to the status line starting with `marker`: its code,
/// or `None` at the end of the output.
async fn status(stdout: &mut BufReader<ChildStdout>, marker: &str) -> Option<i32> {
    let mut line = String::new();
    loop {
        line.clear();
        if stdout.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        if let Some(code) = line.trim_end().strip_prefix(marker) {
            return Some(code.trim().parse().unwrap_or(1));
        }
    }
}

/// The file at `path`, or its first and last [`STREAM_CAP`] bytes with a
/// marker between them. Empty when it is missing or a symlink.
fn read_capped(path: &Path) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    else {
        return Vec::new();
    };
    let len = file.metadata().map_or(0, |meta| meta.len());
    if len <= 2 * STREAM_CAP {
        return read_no_follow(path).unwrap_or_default();
    }
    let mut head = vec![0u8; STREAM_CAP as usize];
    let mut tail = vec![0u8; STREAM_CAP as usize];
    let read = file.read_exact(&mut head).is_ok()
        && file.seek(SeekFrom::End(-(STREAM_CAP as i64))).is_ok()
        && file.read_exact(&mut tail).is_ok();
    if !read {
        return Vec::new();
    }
    head.extend_from_slice(format!("\n[... {} bytes cut ...]\n", len - 2 * STREAM_CAP).as_bytes());
    head.extend_from_slice(&tail);
    head
}

/// The exit code of a process: its own, or 128 + the signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(signal) => 128 + signal,
        None => status.code().unwrap_or(1),
    }
}

#[async_trait]
impl Shell for BaselineShell {
    async fn run(&mut self, command: &str) -> CommandResult {
        let now = Instant::now();
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            return CommandResult::error("bash: the shell's time is up\n", TIMEOUT_EXIT_CODE);
        }
        let command_deadline = now.checked_add(self.timeout);
        let limit = [command_deadline, self.deadline]
            .into_iter()
            .flatten()
            .min();
        self.write_task_files();
        if self.jail.is_none() {
            match self.start_jail().await {
                Ok(jail) => self.jail = Some(jail),
                Err(reason) => {
                    note_failure(&self.failure, &reason);
                    return CommandResult::error(
                        format!("bash: the sandbox could not be restarted: {reason}\n"),
                        NO_JAIL_EXIT_CODE,
                    );
                }
            }
        }
        self.count += 1;
        let n = self.count;
        let mut text = command.to_owned();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        if let Err(error) = write_new(&self.rpc().join(format!("cmd.{n}")), text.as_bytes()) {
            return CommandResult::error(
                format!("bash: cannot hand the command to the sandbox: {error}\n"),
                NO_JAIL_EXIT_CODE,
            );
        }
        while self.ended.try_recv().is_ok() {}
        let line = format!(
            "{{ . {RPC}/cmd.{n}; }} </dev/null >{RPC}/out.{n} 2>{RPC}/err.{n}; \
             builtin printf '\\n%s %s\\n' '{token}.{n}' \"$?\"\n",
            token = self.token
        );
        let marker = format!("{}.{n} ", self.token);
        let Self { jail, ended, .. } = self;
        let Some(running) = jail.as_mut() else {
            return CommandResult::error("bash: no sandbox\n", NO_JAIL_EXIT_CODE);
        };
        let sleep = async {
            match limit {
                Some(limit) => tokio::time::sleep_until(limit.into()).await,
                None => std::future::pending().await,
            }
        };
        let outcome = if running.stdin.write_all(line.as_bytes()).await.is_err() {
            Ended::Exited
        } else {
            tokio::select! {
                code = status(&mut running.stdout, &marker) => match code {
                    Some(code) => Ended::Status(code),
                    None => Ended::Exited,
                },
                Some(code) = ended.recv() => Ended::Finished(code),
                () = sleep => Ended::OutOfTime,
            }
        };
        let (exit_code, note) = match outcome {
            Ended::Status(code) => (code, None),
            Ended::Finished(code) => {
                kill(running).await;
                *jail = None;
                (code, None)
            }
            Ended::Exited => {
                let code = tokio::time::timeout(Duration::from_secs(5), running.child.wait())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map_or(1, exit_code);
                kill(running).await;
                *jail = None;
                (code, Some(RESTART_NOTE.to_owned()))
            }
            Ended::OutOfTime => {
                kill(running).await;
                *jail = None;
                let why = if command_deadline.is_some_and(|d| Instant::now() >= d)
                    && limit == command_deadline
                {
                    format!(
                        "bash: the command ran past its {}s timeout and was killed\n",
                        self.timeout.as_secs()
                    )
                } else {
                    "bash: the shell's time is up\n".to_owned()
                };
                (TIMEOUT_EXIT_CODE, Some(why + RESTART_NOTE))
            }
        };
        let (stdout, mut stderr) = self.take_output(n);
        if let Some(note) = note {
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            stderr.push_str(&note);
        }
        cut_to_budget(
            CommandResult {
                stdout,
                stderr,
                exit_code,
            },
            self.output_budget,
        )
    }
}
