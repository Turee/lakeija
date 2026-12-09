//! The bashkit adapter: the only module that names a bashkit type.
//!
//! The virtual file system of a run:
//! - `/work` is the project directory, read-write, and the starting directory.
//!   It is a bashkit `RealFs`, which keeps `..` and symlinks inside the
//!   project; [`GitGuardFs`] on top refuses every change to a `.git` at any depth of `/work`,
//!   for a `.git` directory and a `.git` file alike, and to the project
//!   config `/work/lakeija.json`.
//! - `/task` is [`TaskFs`], read-only: `brief.md` is the brief, and the
//!   computed files of the settings are made anew on every read.
//! - Everything else is bashkit's in-memory default.
//!
//! The mounts are added to the built interpreter's outermost mount table, not
//! through the builder's `mount_*` methods: the builder puts its text files in
//! an in-memory overlay above the real mounts, which would keep every write to
//! `/work` in memory.
//!
//! bashkit's execution timeout is a tokio timer, which cannot fire while a
//! script never yields. A [`Watchdog`] thread covers that: at the deadline it
//! sets bashkit's cancellation token, which ends the script at its next
//! command.

use std::io::{Error as IoError, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bashkit::{
    Bash, Builtin, BuiltinContext, ControlFlow, DirEntry, DirListing, ExecResult, ExecutionLimits,
    FileSystem, FileSystemExt, FsLimits, FsUsage, InMemoryFs, LimitExceeded, Metadata, PosixFs,
    ReadCharge, ReadOnlyFs, RealFs, RealFsMode, SearchCapable, SessionLimits, VfsSnapshot,
    WalkOptions, time::SystemTime,
};

use super::{
    CommandResult, FileError, FileErrorKind, FileKind, HostCommand, HostCommandOutput, HostContext,
    Shell, ShellFiles, ShellSettings, ShellSetupError, TaskFile, cut_to_budget,
};

const WORK: &str = "/work";
const TASK: &str = "/task";
const BRIEF_FILE: &str = "brief.md";
/// The project config at the project root, read-only like `.git`: a run must
/// not register a host command for a later run.
const PROJECT_CONFIG: &str = "lakeija.json";

/// Per-command limits on commands and loop iterations.
const MAX_COMMANDS: usize = 1_000_000;
const MAX_LOOP_ITERATIONS: usize = 1_000_000;

/// The exit code of a command that ran out of time, as with `timeout(1)`.
const TIMEOUT_EXIT_CODE: i32 = 124;

/// A [`Shell`] over bashkit, a virtual bash running in-process.
pub struct BashkitShell {
    bash: Bash,
    timeout: Duration,
    deadline: Option<Instant>,
    output_budget: usize,
}

impl BashkitShell {
    /// Set up a shell for one run: mounts, the brief, limits, host commands.
    pub async fn new(settings: ShellSettings) -> Result<Self, ShellSetupError> {
        let setup_error = |e: std::io::Error| ShellSetupError::ProjectDir {
            path: settings.project_dir.clone(),
            message: e.to_string(),
        };
        let root = std::fs::canonicalize(&settings.project_dir).map_err(setup_error)?;
        let project = RealFs::open(&root, RealFsMode::ReadWrite)
            .await
            .map_err(setup_error)?;
        let work: Arc<dyn FileSystem> = Arc::new(GitGuardFs {
            inner: Arc::new(PosixFs::new(project)),
            root,
        });

        let brief = settings.brief.clone();
        let mut files = vec![TaskFile::new(BRIEF_FILE, move || brief.clone())];
        files.extend(settings.task_files);
        let task: Arc<dyn FileSystem> = Arc::new(TaskFs { files });

        let mut builder = builder(settings.timeout);
        for command in settings.host_commands {
            let name = command.name().to_owned();
            builder = builder.builtin(name, Box::new(HostBridge { command }));
        }
        let bash = builder.build();
        bash.mount(WORK, work).map_err(|e| mount_error(WORK, e))?;
        bash.mount(TASK, task).map_err(|e| mount_error(TASK, e))?;

        Ok(Self {
            bash,
            timeout: settings.timeout,
            deadline: settings.deadline,
            output_budget: settings.output_budget,
        })
    }
}

/// The builder of a run's interpreter, before the host commands are added.
fn builder(timeout: Duration) -> bashkit::BashBuilder {
    let limits = ExecutionLimits::new()
        .max_commands(MAX_COMMANDS)
        .max_loop_iterations(MAX_LOOP_ITERATIONS)
        .max_total_loop_iterations(MAX_LOOP_ITERATIONS)
        .timeout(timeout);
    Bash::builder()
        .cwd(WORK)
        .limits(limits)
        .session_limits(SessionLimits::unlimited())
}

/// Every name the shell itself dispatches as a command (its builtins and the
/// interpreter's own), without host commands: the names a registered command
/// must not take.
pub(crate) fn provided_command_names() -> Vec<String> {
    builder(super::DEFAULT_TIMEOUT).build().builtin_names()
}

/// The result of a command that bashkit ended with `error`.
fn failure(error: &bashkit::Error) -> CommandResult {
    let exit_code = match error {
        bashkit::Error::ResourceLimit(LimitExceeded::Timeout(_)) => TIMEOUT_EXIT_CODE,
        _ => 1,
    };
    CommandResult::error(format!("bash: {error}\n"), exit_code)
}

/// The result of a command the shell's deadline stopped or kept from running.
fn out_of_time() -> CommandResult {
    CommandResult::error(
        "bash: the shell's time is up\n".to_owned(),
        TIMEOUT_EXIT_CODE,
    )
}

/// A thread that sets `cancel` at its deadline, unless dropped before that. A
/// thread and not a tokio task: a script that never yields would starve the
/// task on a current-thread runtime.
struct Watchdog {
    disarm: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    fn start(cancel: Arc<AtomicBool>, deadline: Instant) -> Self {
        let (disarm, disarmed) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let left = deadline.saturating_duration_since(Instant::now());
            if disarmed.recv_timeout(left) == Err(RecvTimeoutError::Timeout) {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        Self {
            disarm: Some(disarm),
            thread: Some(thread),
        }
    }
}

impl Drop for Watchdog {
    /// Waits for the thread, so it cannot cancel a later command.
    fn drop(&mut self) {
        drop(self.disarm.take());
        if let Some(thread) = self.thread.take() {
            // The thread cannot panic.
            let _ = thread.join();
        }
    }
}

fn mount_error(path: &str, error: impl std::fmt::Display) -> ShellSetupError {
    ShellSetupError::Mount {
        path: path.to_owned(),
        message: error.to_string(),
    }
}

#[async_trait]
impl Shell for BashkitShell {
    async fn run(&mut self, command: &str) -> CommandResult {
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return out_of_time();
        }
        let command_deadline = Instant::now().checked_add(self.timeout);
        let cancel = self.bash.cancellation_token();
        cancel.store(false, Ordering::Relaxed);
        let _watchdog = [command_deadline, self.deadline]
            .into_iter()
            .flatten()
            .min()
            .map(|deadline| Watchdog::start(cancel, deadline));
        let result = match self.bash.exec(command).await {
            Ok(result) => CommandResult {
                stdout: result.stdout.text_lossy().into_owned(),
                stderr: result.stderr.text_lossy().into_owned(),
                exit_code: result.exit_code,
            },
            // Only the watchdog cancels: for the command's timeout, or else
            // for the shell's deadline.
            Err(bashkit::Error::Cancelled) => {
                if command_deadline.is_some_and(|d| Instant::now() >= d) {
                    failure(&bashkit::Error::ResourceLimit(LimitExceeded::Timeout(
                        self.timeout,
                    )))
                } else {
                    out_of_time()
                }
            }
            Err(error) => failure(&error),
        };
        cut_to_budget(result, self.output_budget)
    }
}

/// Runs a lakeija [`HostCommand`] as a bashkit builtin. It never returns
/// `Err`: bashkit would abort the whole script and lose its output.
struct HostBridge {
    command: Arc<dyn HostCommand>,
}

#[async_trait]
impl Builtin for HostBridge {
    async fn execute(&self, ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        let stdin = ctx.stdin.map(|data| data.text_lossy());
        let cwd = ctx.cwd.to_string_lossy();
        let files = BridgeFiles {
            fs: Arc::clone(&ctx.fs),
        };
        let HostCommandOutput { result, end_script } = self
            .command
            .run_in(HostContext::new(&cwd, &files), ctx.args, stdin.as_deref())
            .await;
        Ok(ExecResult {
            stdout: result.stdout.into(),
            stderr: result.stderr.into(),
            exit_code: result.exit_code,
            control_flow: if end_script {
                ControlFlow::Exit(result.exit_code)
            } else {
                ControlFlow::None
            },
            ..Default::default()
        })
    }
}

/// [`ShellFiles`] over the builtin's view of the virtual file system, so a host
/// command's writes pass the mounts and [`GitGuardFs`].
struct BridgeFiles {
    fs: Arc<dyn FileSystem>,
}

fn file_error(error: bashkit::Error) -> FileError {
    let kind = match &error {
        bashkit::Error::Io(io) => match io.kind() {
            ErrorKind::NotFound => FileErrorKind::NotFound,
            ErrorKind::PermissionDenied => FileErrorKind::ReadOnly,
            _ if io.to_string().contains("read-only") => FileErrorKind::ReadOnly,
            _ => FileErrorKind::Other,
        },
        _ => FileErrorKind::Other,
    };
    let message = match &error {
        bashkit::Error::Io(io) => io.to_string(),
        other => other.to_string(),
    };
    FileError::new(kind, message)
}

#[async_trait]
impl ShellFiles for BridgeFiles {
    async fn read(&self, path: &str) -> Result<Vec<u8>, FileError> {
        self.fs.read_file(Path::new(path)).await.map_err(file_error)
    }

    async fn write(&self, path: &str, bytes: &[u8]) -> Result<(), FileError> {
        self.fs
            .write_file(Path::new(path), bytes)
            .await
            .map_err(file_error)
    }

    async fn remove(&self, path: &str) -> Result<(), FileError> {
        self.fs
            .remove(Path::new(path), false)
            .await
            .map_err(file_error)
    }

    async fn create_dir_all(&self, path: &str) -> Result<(), FileError> {
        self.fs
            .mkdir(Path::new(path), true)
            .await
            .map_err(file_error)
    }

    async fn kind(&self, path: &str) -> Option<FileKind> {
        let meta = self.fs.stat(Path::new(path)).await.ok()?;
        Some(if meta.file_type.is_dir() {
            FileKind::Dir
        } else {
            FileKind::File
        })
    }
}

/// The `/task` directory. Every operation works on a fresh read-only snapshot
/// of the files, so each read sees the content of that moment and every change
/// is refused.
struct TaskFs {
    files: Vec<TaskFile>,
}

impl TaskFs {
    async fn snapshot(&self) -> bashkit::Result<ReadOnlyFs> {
        let snapshot = InMemoryFs::new();
        // The directories a new in-memory file system starts with.
        for entry in snapshot.read_dir(Path::new("/")).await? {
            let path = Path::new("/").join(entry.name);
            snapshot.remove(&path, true).await?;
        }
        for file in &self.files {
            let path = Path::new("/").join(&file.name);
            snapshot
                .write_file(&path, (file.content)().as_bytes())
                .await?;
            snapshot.chmod(&path, 0o444).await?;
        }
        Ok(ReadOnlyFs::new(Arc::new(snapshot)))
    }
}

#[async_trait]
impl FileSystem for TaskFs {
    async fn read_file(&self, path: &Path) -> bashkit::Result<Vec<u8>> {
        self.snapshot().await?.read_file(path).await
    }

    async fn read_file_bounded(
        &self,
        path: &Path,
        charge: ReadCharge<'_>,
    ) -> bashkit::Result<Vec<u8>> {
        self.snapshot().await?.read_file_bounded(path, charge).await
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.snapshot().await?.write_file(path, content).await
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.snapshot().await?.append_file(path, content).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.snapshot().await?.mkdir(path, recursive).await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.snapshot().await?.remove(path, recursive).await
    }

    async fn stat(&self, path: &Path) -> bashkit::Result<Metadata> {
        self.snapshot().await?.stat(path).await
    }

    async fn lstat(&self, path: &Path) -> bashkit::Result<Metadata> {
        self.snapshot().await?.lstat(path).await
    }

    async fn read_dir(&self, path: &Path) -> bashkit::Result<Vec<DirEntry>> {
        self.snapshot().await?.read_dir(path).await
    }

    async fn read_dir_limited(
        &self,
        path: &Path,
        max_entries: usize,
    ) -> bashkit::Result<Vec<DirEntry>> {
        self.snapshot()
            .await?
            .read_dir_limited(path, max_entries)
            .await
    }

    async fn read_dir_bounded(
        &self,
        path: &Path,
        charge: ReadCharge<'_>,
    ) -> bashkit::Result<Vec<DirEntry>> {
        self.snapshot().await?.read_dir_bounded(path, charge).await
    }

    async fn exists(&self, path: &Path) -> bashkit::Result<bool> {
        self.snapshot().await?.exists(path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> bashkit::Result<()> {
        self.snapshot().await?.rename(from, to).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> bashkit::Result<()> {
        self.snapshot().await?.copy(from, to).await
    }

    async fn symlink(&self, target: &Path, link: &Path) -> bashkit::Result<()> {
        self.snapshot().await?.symlink(target, link).await
    }

    async fn read_link(&self, path: &Path) -> bashkit::Result<PathBuf> {
        self.snapshot().await?.read_link(path).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> bashkit::Result<()> {
        self.snapshot().await?.chmod(path, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> bashkit::Result<()> {
        self.snapshot().await?.set_modified_time(path, time).await
    }
}

#[async_trait]
impl FileSystemExt for TaskFs {
    fn backend_kind(&self) -> &'static str {
        "readonly"
    }
}

/// Wraps the project's file system and refuses every change to `.git` at any
/// depth, nested repositories included, whether `.git` is a directory or a file (a git worktree's pointer),
/// or does not exist yet, and to `lakeija.json` at its root. Reads pass
/// through.
///
/// Paths arrive relative to the `/work` mount, normalised. The check is made
/// twice: on the path as given, and on the host path with its parent
/// directory resolved, because `RealFs` follows symlinks inside the project
/// itself, so `ln -s .git g` would otherwise make `g/config` writable.
struct GitGuardFs {
    inner: Arc<dyn FileSystem>,
    /// The project directory on the host, canonical.
    root: PathBuf,
}

impl GitGuardFs {
    fn check(&self, path: &Path) -> bashkit::Result<()> {
        if is_protected(path) || self.resolves_into_git(path) {
            return Err(
                IoError::new(ErrorKind::PermissionDenied, "filesystem is read-only").into(),
            );
        }
        Ok(())
    }

    /// Whether `path`, with the symlinks of its parent resolved on the host,
    /// lands in the project's `.git` or on its config. The last component is not resolved: an
    /// operation on a link acts on the link, and `RealFs` refuses to write
    /// through one.
    fn resolves_into_git(&self, path: &Path) -> bool {
        let host = self.root.join(path.strip_prefix("/").unwrap_or(path));
        let (Some(parent), Some(name)) = (host.parent(), host.file_name()) else {
            return false;
        };
        let resolved = canonicalize_existing(parent).join(name);
        resolved.strip_prefix(&self.root).is_ok_and(is_protected)
    }
}

/// Whether `path`, relative to the project root, is or is inside a `.git`, or
/// is the project config.
fn is_protected(path: &Path) -> bool {
    has_git_component(path) || is_project_config(path)
}

/// Whether `path` is `lakeija.json` at the project root, ignoring case for
/// case-insensitive host file systems.
fn is_project_config(path: &Path) -> bool {
    let mut names = path.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name),
        _ => None,
    });
    names
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case(PROJECT_CONFIG))
        && names.next().is_none()
}

/// Whether any normal component of `path` is `.git`, at any depth, ignoring
/// case for case-insensitive host file systems.
fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(name) => name.eq_ignore_ascii_case(".git"),
        _ => false,
    })
}

/// `path` with its longest existing ancestor canonicalised and the rest kept.
fn canonicalize_existing(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(current) {
            return rest
                .iter()
                .rev()
                .fold(canonical, |acc, part| acc.join(part));
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                current = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

#[async_trait]
impl FileSystem for GitGuardFs {
    async fn read_file(&self, path: &Path) -> bashkit::Result<Vec<u8>> {
        self.inner.read_file(path).await
    }

    async fn read_file_bounded(
        &self,
        path: &Path,
        charge: ReadCharge<'_>,
    ) -> bashkit::Result<Vec<u8>> {
        self.inner.read_file_bounded(path, charge).await
    }

    async fn write_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.write_file(path, content).await
    }

    async fn append_file(&self, path: &Path, content: &[u8]) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.append_file(path, content).await
    }

    async fn mkdir(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.mkdir(path, recursive).await
    }

    async fn remove(&self, path: &Path, recursive: bool) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.remove(path, recursive).await
    }

    async fn stat(&self, path: &Path) -> bashkit::Result<Metadata> {
        self.inner.stat(path).await
    }

    async fn lstat(&self, path: &Path) -> bashkit::Result<Metadata> {
        self.inner.lstat(path).await
    }

    async fn read_dir(&self, path: &Path) -> bashkit::Result<Vec<DirEntry>> {
        self.inner.read_dir(path).await
    }

    async fn read_dir_limited(
        &self,
        path: &Path,
        max_entries: usize,
    ) -> bashkit::Result<Vec<DirEntry>> {
        self.inner.read_dir_limited(path, max_entries).await
    }

    async fn read_dir_bounded(
        &self,
        path: &Path,
        charge: ReadCharge<'_>,
    ) -> bashkit::Result<Vec<DirEntry>> {
        self.inner.read_dir_bounded(path, charge).await
    }

    async fn exists(&self, path: &Path) -> bashkit::Result<bool> {
        self.inner.exists(path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> bashkit::Result<()> {
        self.check(from)?;
        self.check(to)?;
        self.inner.rename(from, to).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> bashkit::Result<()> {
        self.check(to)?;
        self.inner.copy(from, to).await
    }

    async fn symlink(&self, target: &Path, link: &Path) -> bashkit::Result<()> {
        self.check(link)?;
        self.inner.symlink(target, link).await
    }

    async fn read_link(&self, path: &Path) -> bashkit::Result<PathBuf> {
        self.inner.read_link(path).await
    }

    async fn chmod(&self, path: &Path, mode: u32) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.chmod(path, mode).await
    }

    async fn set_modified_time(&self, path: &Path, time: SystemTime) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.set_modified_time(path, time).await
    }

    fn as_search_capable(&self) -> Option<&dyn SearchCapable> {
        self.inner.as_search_capable()
    }

    async fn walk(&self, root: &Path, opts: WalkOptions) -> bashkit::Result<Vec<DirListing>> {
        self.inner.walk(root, opts).await
    }
}

#[async_trait]
impl FileSystemExt for GitGuardFs {
    fn usage(&self) -> FsUsage {
        self.inner.usage()
    }

    async fn mkfifo(&self, path: &Path, mode: u32) -> bashkit::Result<()> {
        self.check(path)?;
        self.inner.mkfifo(path, mode).await
    }

    fn limits(&self) -> FsLimits {
        self.inner.limits()
    }

    fn vfs_snapshot(&self) -> Option<VfsSnapshot> {
        self.inner.vfs_snapshot()
    }

    fn vfs_restore(&self, _snapshot: &VfsSnapshot) -> bashkit::Result<()> {
        Err(IoError::new(ErrorKind::Unsupported, "vfs_restore not supported").into())
    }

    fn backend_kind(&self) -> &'static str {
        self.inner.backend_kind()
    }
}
