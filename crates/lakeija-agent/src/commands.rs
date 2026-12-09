//! Registered commands: project commands the model calls by their own names
//! in the virtual shell, which run as real processes on the host; and the
//! names they must not take.

use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::shell::{
    CommandResult, HostCommand, HostCommandOutput, HostContext, cut_to_budget,
    provided_command_names,
};

/// A command of the project that the model calls by `name` and that runs
/// `argv`, with the call's arguments appended, as a process on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredCommand {
    /// The name the model calls it by. It must not shadow a name the model
    /// already knows: see [`shadowed`].
    pub name: String,
    /// The program and its first arguments. Never run through a shell.
    pub argv: Vec<String>,
    /// What it does, for the model. Without one the model sees the argv.
    pub description: Option<String>,
    /// How long one call may take; the shell's command timeout when `None`.
    pub timeout: Option<Duration>,
    /// The most bytes of stdout and stderr together one call passes on; the
    /// shell's output budget when `None`.
    pub output_budget: Option<usize>,
}

impl RegisteredCommand {
    /// A command `name` running `argv`, with no description and the shell's
    /// timeout and output budget.
    pub fn new(name: impl Into<String>, argv: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            name: name.into(),
            argv: argv.into_iter().map(Into::into).collect(),
            description: None,
            timeout: None,
            output_budget: None,
        }
    }
}

/// lakeija's own commands. `apply-patch`, `apply_patch` and `git` are reserved for commands
/// lakeija may provide.
const LAKEIJA_COMMANDS: &[&str] = &["finish", "apply-patch", "apply_patch", "git"];

/// The reserved words of bash.
const BASH_RESERVED_WORDS: &[&str] = &[
    "!", "[[", "]]", "{", "}", "case", "coproc", "do", "done", "elif", "else", "esac", "fi", "for",
    "function", "if", "in", "select", "then", "time", "until", "while",
];

/// The builtins of GNU bash.
const BASH_BUILTINS: &[&str] = &[
    ".",
    ":",
    "[",
    "alias",
    "bg",
    "bind",
    "break",
    "builtin",
    "caller",
    "cd",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "declare",
    "dirs",
    "disown",
    "echo",
    "enable",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fc",
    "fg",
    "getopts",
    "hash",
    "help",
    "history",
    "jobs",
    "kill",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "pwd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "source",
    "suspend",
    "test",
    "times",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
];

/// What a registered command named `name` would shadow, if anything: "a
/// lakeija command", "a bash reserved word", "a bash builtin" or "a command
/// the shell provides", the first that applies.
pub fn shadowed(name: &str) -> Option<String> {
    static PROVIDED: OnceLock<Vec<String>> = OnceLock::new();
    let what = if LAKEIJA_COMMANDS.contains(&name) {
        "a lakeija command"
    } else if BASH_RESERVED_WORDS.contains(&name) {
        "a bash reserved word"
    } else if BASH_BUILTINS.contains(&name) {
        "a bash builtin"
    } else if PROVIDED
        .get_or_init(provided_command_names)
        .iter()
        .any(|provided| provided == name)
    {
        "a command the shell provides"
    } else {
        return None;
    };
    Some(what.to_owned())
}

/// Why `commands` cannot be registered, if one of them shadows a name.
pub(crate) fn shadowing(commands: &[RegisteredCommand]) -> Option<String> {
    commands.iter().find_map(|command| {
        shadowed(&command.name)
            .map(|what| format!("the registered command `{}` shadows {what}", command.name))
    })
}

/// The exit code of a call that ran out of time, as with `timeout(1)`.
const TIMEOUT_EXIT_CODE: i32 = 124;

/// The exit code of a call whose program could not be started.
const CANNOT_START_EXIT_CODE: i32 = 127;

/// A [`RegisteredCommand`] as a host command of the shell.
pub(crate) struct HostProcess {
    command: RegisteredCommand,
    /// The project directory on the host, canonical.
    root: PathBuf,
    timeout: Duration,
    output_budget: usize,
}

impl HostProcess {
    /// `command` in the project `root`, with the shell's `timeout` and
    /// `output_budget` where the command has none of its own.
    pub(crate) fn new(
        command: RegisteredCommand,
        root: PathBuf,
        timeout: Duration,
        output_budget: usize,
    ) -> Self {
        Self {
            timeout: command.timeout.unwrap_or(timeout),
            output_budget: command.output_budget.unwrap_or(output_budget),
            command,
            root,
        }
    }

    /// The host directory of the shell's working directory `cwd`: the
    /// matching directory of the project when `cwd` is under `/work` and
    /// exists there, else the project directory.
    fn dir(&self, cwd: &str) -> PathBuf {
        let Ok(rel) = Path::new(cwd).strip_prefix("/work") else {
            return self.root.clone();
        };
        match std::fs::canonicalize(self.root.join(rel)) {
            Ok(dir) if dir.is_dir() && dir.starts_with(&self.root) => dir,
            _ => self.root.clone(),
        }
    }

    async fn execute(&self, dir: &Path, args: &[String], stdin: Option<&str>) -> CommandResult {
        let name = &self.command.name;
        let Some((program, fixed)) = self.command.argv.split_first() else {
            return CommandResult::error(
                format!("{name}: cannot start: the command has no argv\n"),
                CANNOT_START_EXIT_CODE,
            );
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(fixed)
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(
                std::env::vars_os()
                    .filter(|(key, _)| !key.as_encoded_bytes().starts_with(b"LAKEIJA_")),
            )
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return CommandResult::error(
                    format!("{name}: cannot start {program}: {error}\n"),
                    CANNOT_START_EXIT_CODE,
                );
            }
        };
        // Kills what is left of the group when the call ends, also when its
        // future is dropped (the shell's timeout, the wall-time budget).
        let group = ProcessGroup(child.id());

        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let input = child.stdin.take();
        let mut output = child.stdout.take();
        let mut errors = child.stderr.take();
        let io = async {
            let write = async move {
                if let (Some(mut pipe), Some(text)) = (input, stdin) {
                    // A process that does not read its stdin closes the pipe:
                    // not an error of the call.
                    let _ = pipe.write_all(text.as_bytes()).await;
                }
            };
            let read_out = async {
                if let Some(pipe) = output.as_mut() {
                    let _ = pipe.read_to_end(&mut stdout).await;
                }
            };
            let read_err = async {
                if let Some(pipe) = errors.as_mut() {
                    let _ = pipe.read_to_end(&mut stderr).await;
                }
            };
            let ((), (), (), status) = tokio::join!(write, read_out, read_err, child.wait());
            status
        };
        let status = tokio::time::timeout(self.timeout, io).await;

        let mut note = String::new();
        let exit_code = match status {
            Ok(Ok(status)) => exit_code(status),
            Ok(Err(error)) => {
                note = format!("{name}: {error}\n");
                1
            }
            Err(_) => {
                group.kill();
                let _ = child.start_kill();
                let _ = child.wait().await;
                note = format!("{name}: timed out after {} s\n", self.timeout.as_secs_f64());
                TIMEOUT_EXIT_CODE
            }
        };
        drop(group);
        let mut stderr = String::from_utf8_lossy(&stderr).into_owned();
        if !note.is_empty() {
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            stderr.push_str(&note);
        }
        let result = CommandResult {
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr,
            exit_code,
        };
        cut_to_budget(result, self.output_budget)
    }
}

#[async_trait]
impl HostCommand for HostProcess {
    fn name(&self) -> &str {
        &self.command.name
    }

    async fn run(&self, args: &[String], stdin: Option<&str>) -> HostCommandOutput {
        self.execute(&self.root, args, stdin).await.into()
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        self.execute(&self.dir(ctx.cwd()), args, stdin).await.into()
    }
}

/// The exit code of a process: its own, or 128 + the signal that ended it.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

/// The process group a call's process leads. Killed when dropped. Elsewhere
/// than on Unix only the direct child is killed (by `kill_on_drop`).
struct ProcessGroup(Option<u32>);

impl ProcessGroup {
    fn kill(&self) {
        #[cfg(unix)]
        if let Some(pgid) = self.0.and_then(|id| i32::try_from(id).ok()) {
            // SAFETY: `kill` has no memory effects; a group that is gone
            // gives ESRCH, which is fine.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The lines of the system prompt that list `commands`, sorted by name, or
/// nothing when there are none.
pub(crate) fn prompt_listing(commands: &[RegisteredCommand]) -> String {
    if commands.is_empty() {
        return String::new();
    }
    let mut sorted: Vec<_> = commands.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut text = String::from(
        "\n\nProject commands. Each runs as a real process on the host with the user's rights, \
         in the project directory (or the directory under /work you have cd'd to). Extra \
         arguments are passed on to it as they are:",
    );
    for command in sorted {
        let what = match &command.description {
            Some(description) => description.clone(),
            None => command
                .argv
                .iter()
                .map(|word| quote(word))
                .collect::<Vec<_>>()
                .join(" "),
        };
        text.push_str(&format!("\n- {} [args...]: {what}", command.name));
    }
    text
}

/// `word` as a shell word, quoted when it needs to be.
fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_quoted_when_needed() {
        assert_eq!(quote("cargo"), "cargo");
        assert_eq!(quote("--release"), "--release");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote(""), "''");
    }

    #[test]
    fn the_listing_is_sorted_and_empty_without_commands() {
        assert_eq!(prompt_listing(&[]), "");
        let listing = prompt_listing(&[
            RegisteredCommand::new("b", ["x"]),
            RegisteredCommand::new("a", ["y"]),
        ]);
        assert!(listing.find("- a ").unwrap() < listing.find("- b ").unwrap());
    }
}
