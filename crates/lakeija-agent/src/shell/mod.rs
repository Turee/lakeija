//! The shell port: the only way the agent reaches a shell.
//!
//! The port speaks lakeija's own types: a command goes in as text and a
//! [`CommandResult`] comes back, whatever happened inside the shell. Host
//! commands are registered through [`HostCommand`]. The bashkit adapter,
//! [`BashkitShell`], is the only code that knows which shell runs underneath.

mod bashkit_shell;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

pub use self::bashkit_shell::BashkitShell;
pub(crate) use self::bashkit_shell::provided_command_names;

/// The default per-command timeout: 10 minutes.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The default output budget: the most bytes of stdout and stderr together
/// that one command passes on before its middle is cut.
pub const DEFAULT_OUTPUT_BUDGET: usize = 30_000;

/// What one command produced. Every command gets one, including commands the
/// shell rejected: those carry the reason on stderr and a non-zero exit code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl CommandResult {
    /// A successful result with `stdout`.
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            stdout: stdout.into(),
            stderr: String::new(),
            exit_code: 0,
        }
    }

    /// A failed result with `stderr` and `exit_code`.
    pub fn error(stderr: impl Into<String>, exit_code: i32) -> Self {
        Self {
            stdout: String::new(),
            stderr: stderr.into(),
            exit_code,
        }
    }
}

/// A shell the agent drives, one command at a time. State (working directory,
/// variables, functions, aliases) carries over from one call to the next.
#[async_trait]
pub trait Shell: Send {
    /// Run `command` and return its result. Never fails: a rejected command
    /// comes back as a result with stderr and a non-zero exit code.
    async fn run(&mut self, command: &str) -> CommandResult;
}

#[async_trait]
impl Shell for Box<dyn Shell> {
    async fn run(&mut self, command: &str) -> CommandResult {
        (**self).run(command).await
    }
}

/// Builds a run's shell, for a host that brings its own instead of the
/// bashkit shell. Set it in [`ShellOptions::shell`](crate::ShellOptions).
#[async_trait]
pub trait ShellFactory: Send + Sync {
    /// Build the shell from the settings the run computed: the project, the
    /// host commands (`finish`, `apply-patch`, `git`, registered ones) and
    /// the `/task` files.
    async fn create(&self, settings: ShellSettings) -> Result<Box<dyn Shell>, ShellSetupError>;

    /// What to call this shell in the system prompt, such as `a real bash in
    /// a sandbox without network`. `None` keeps the default wording.
    fn description(&self) -> Option<String> {
        None
    }
}

/// A command the host provides to the shell, such as `finish`.
///
/// It runs in-process, inside pipes, `&&` and `$()` like any other command.
#[async_trait]
pub trait HostCommand: Send + Sync {
    /// The name the shell knows the command by.
    fn name(&self) -> &str;

    /// Run the command with its arguments (without the name) and its stdin,
    /// if something was piped into it.
    async fn run(&self, args: &[String], stdin: Option<&str>) -> HostCommandOutput;

    /// Run the command as [`run`](Self::run) does, knowing the shell's state
    /// at the time of the call. The shell calls this one; by default it
    /// ignores `ctx` and calls `run`.
    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        let _ = ctx;
        self.run(args, stdin).await
    }
}

/// The shell's state when a host command is called.
#[derive(Clone, Copy)]
pub struct HostContext<'a> {
    cwd: &'a str,
    files: &'a dyn ShellFiles,
}

impl std::fmt::Debug for HostContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostContext")
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

impl<'a> HostContext<'a> {
    /// The context of a call made in the virtual directory `cwd`, with
    /// `files` as its view of the shell's files.
    pub fn new(cwd: &'a str, files: &'a dyn ShellFiles) -> Self {
        Self { cwd, files }
    }

    /// The shell's working directory, a virtual path such as `/work/src`.
    pub fn cwd(&self) -> &'a str {
        self.cwd
    }

    /// The shell's files, as the shell itself sees them: writes pass the same
    /// mounts and the `.git` guard as the model's own `>` and `mv`. Paths are
    /// absolute virtual paths such as `/work/src/a.txt`.
    pub fn files(&self) -> &'a dyn ShellFiles {
        self.files
    }
}

/// What a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    File,
    Dir,
}

/// Why a file operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileErrorKind {
    /// The path does not exist.
    NotFound,
    /// The shell refuses changes to the path (a read-only mount, `.git`).
    ReadOnly,
    /// Anything else.
    Other,
}

/// A failed file operation: a kind to act on and a message to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileError {
    kind: FileErrorKind,
    message: String,
}

impl FileError {
    pub fn new(kind: FileErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> FileErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FileError {}

/// The shell's files, for host commands. Paths are absolute virtual paths.
#[async_trait]
pub trait ShellFiles: Send + Sync {
    /// The whole content of the file at `path`.
    async fn read(&self, path: &str) -> Result<Vec<u8>, FileError>;
    /// Create or replace the file at `path`.
    async fn write(&self, path: &str, bytes: &[u8]) -> Result<(), FileError>;
    /// Remove the file or empty directory at `path`.
    async fn remove(&self, path: &str) -> Result<(), FileError>;
    /// Create the directory `path` and the ones above it that are missing.
    async fn create_dir_all(&self, path: &str) -> Result<(), FileError>;
    /// What `path` is, or `None` when it does not exist.
    async fn kind(&self, path: &str) -> Option<FileKind>;
}

/// What a host command returns: its result, and whether the rest of the
/// script must not run (as with `exit`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostCommandOutput {
    pub result: CommandResult,
    pub end_script: bool,
}

impl HostCommandOutput {
    /// End the script after this command. Output written before it is kept.
    pub fn and_end_script(mut self) -> Self {
        self.end_script = true;
        self
    }
}

impl From<CommandResult> for HostCommandOutput {
    fn from(result: CommandResult) -> Self {
        Self {
            result,
            end_script: false,
        }
    }
}

/// How to set up a shell for one run.
#[derive(Clone)]
pub struct ShellSettings {
    /// The project directory, mounted read-write at `/work`.
    pub project_dir: PathBuf,
    /// The run's brief, shown read-only at `/task/brief.md`.
    pub brief: String,
    /// The wall-clock limit of one command.
    pub timeout: Duration,
    /// When the shell's time is up: a command running then is stopped, and no
    /// further one runs.
    pub deadline: Option<Instant>,
    /// The most bytes of stdout and stderr together one command passes on.
    pub output_budget: usize,
    /// Commands the host provides.
    pub host_commands: Vec<Arc<dyn HostCommand>>,
    /// Further read-only files in `/task`, computed each time they are read.
    pub task_files: Vec<TaskFile>,
}

/// A read-only file in `/task` whose content is computed on every read.
#[derive(Clone)]
pub struct TaskFile {
    name: String,
    content: Arc<dyn Fn() -> String + Send + Sync>,
}

impl TaskFile {
    /// The file `/task/<name>`. `name` is a plain file name.
    pub fn new(
        name: impl Into<String>,
        content: impl Fn() -> String + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            content: Arc::new(content),
        }
    }

    /// The file's name in `/task`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The file's content as of now, for a shell that writes `/task` out
    /// before each command instead of computing it on each read.
    pub fn content(&self) -> String {
        (self.content)()
    }
}

impl ShellSettings {
    /// Settings with the default timeout and output budget and no host commands.
    pub fn new(project_dir: impl Into<PathBuf>, brief: impl Into<String>) -> Self {
        Self {
            project_dir: project_dir.into(),
            brief: brief.into(),
            timeout: DEFAULT_TIMEOUT,
            deadline: None,
            output_budget: DEFAULT_OUTPUT_BUDGET,
            host_commands: Vec::new(),
            task_files: Vec::new(),
        }
    }
}

/// Why a shell could not be set up.
#[derive(Debug)]
pub enum ShellSetupError {
    /// The project directory could not be opened.
    ProjectDir { path: PathBuf, message: String },
    /// A part of the virtual file system could not be put in place.
    Mount { path: String, message: String },
    /// A shell that is not bashkit could not be set up.
    Other(String),
}

impl std::fmt::Display for ShellSetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProjectDir { path, message } => {
                write!(
                    f,
                    "cannot open the project directory {}: {message}",
                    path.display()
                )
            }
            Self::Mount { path, message } => write!(f, "cannot mount {path}: {message}"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ShellSetupError {}

/// Cut `result` so its stdout and stderr together hold at most about
/// `budget` bytes. Each cut stream keeps its head (40%) and tail (60%) and
/// says in a marker how many bytes were left out. The exit code is kept.
pub fn cut_to_budget(result: CommandResult, budget: usize) -> CommandResult {
    let (out_len, err_len) = (result.stdout.len(), result.stderr.len());
    if out_len + err_len <= budget {
        return result;
    }
    // A short stream is kept whole and the long one gets the rest; two long
    // streams share the budget evenly.
    let half = budget / 2;
    let (out_budget, err_budget) = if err_len <= half {
        (budget - err_len, err_len)
    } else if out_len <= half {
        (out_len, budget - out_len)
    } else {
        (half, budget - half)
    };
    CommandResult {
        stdout: cut_text(&result.stdout, out_budget),
        stderr: cut_text(&result.stderr, err_budget),
        exit_code: result.exit_code,
    }
}

fn cut_text(text: &str, budget: usize) -> String {
    if text.len() <= budget {
        return text.to_owned();
    }
    let head_len = budget * 2 / 5;
    let tail_len = budget - head_len;
    let head_end = text.floor_char_boundary(head_len);
    let tail_start = text.ceil_char_boundary(text.len() - tail_len);
    let cut = tail_start - head_end;
    format!(
        "{}\n[... {cut} bytes cut ...]\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_output_is_kept_whole() {
        let result = CommandResult::ok("hello\n");
        assert_eq!(cut_to_budget(result.clone(), 100), result);
    }

    #[test]
    fn long_output_keeps_head_and_tail_and_names_the_cut() {
        let text: String = (0..1000).map(|i| format!("{i}\n")).collect();
        let result = cut_to_budget(CommandResult::ok(text.clone()), 1000);
        assert!(result.stdout.starts_with("0\n1\n"));
        assert!(result.stdout.ends_with("998\n999\n"));
        let cut = text.len() - 1000;
        assert!(
            result
                .stdout
                .contains(&format!("[... {cut} bytes cut ...]")),
            "{}",
            result.stdout
        );
        assert!(result.stdout.len() < 1000 + 40);
    }

    #[test]
    fn a_short_stderr_is_kept_next_to_a_long_stdout() {
        let result = CommandResult {
            stdout: "x".repeat(5000),
            stderr: "warning\n".into(),
            exit_code: 3,
        };
        let cut = cut_to_budget(result, 1000);
        assert_eq!(cut.stderr, "warning\n");
        assert_eq!(cut.exit_code, 3);
        assert!(cut.stdout.len() < 1000 + 40);
    }

    #[test]
    fn cuts_fall_on_character_boundaries() {
        let text = "é".repeat(2000);
        let cut = cut_to_budget(CommandResult::ok(text), 101);
        assert!(cut.stdout.contains("bytes cut"));
        assert!(cut.stdout.starts_with('é'));
        assert!(cut.stdout.ends_with('é'));
    }
}
