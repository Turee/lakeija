//! `git`: the host's real git, run on the project inside a bubblewrap jail.
//!
//! git is itself a command runner (aliases with `!`, `-c`, filter and diff
//! drivers, `--upload-pack=`, ...), so the boundary is the operating system's,
//! not argument parsing. The jail holds the project read-only at `/work`, a
//! worktree's gitdir and common dir read-only, the system directories
//! read-only, a throwaway `/tmp` and a minimal `/dev`; it has no network, no
//! home and a clean environment. Whatever git runs runs in it too.
//!
//! The jail is Linux only. Elsewhere, and wherever it cannot be set up, the
//! command stays registered and every call exits 126 saying why. There is no
//! unjailed fallback.

#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;

use async_trait::async_trait;

use crate::shell::{CommandResult, HostCommand, HostCommandOutput, HostContext};

/// The exit code of every call when git is not available on this host.
const UNAVAILABLE_EXIT_CODE: i32 = 126;

/// What every refused call's stderr starts with.
const UNAVAILABLE: &str = "git: not available on this host:";

/// The `git` host command: the host's git inside a read-only jail.
pub struct GitCommand {
    #[cfg(target_os = "linux")]
    jail: jail::Jail,
}

impl GitCommand {
    /// git on the project at `project_dir`, with `git` and `bwrap` looked up
    /// on lakeija's own `PATH`, once, now.
    pub fn new(project_dir: impl Into<PathBuf>) -> Self {
        let project_dir = project_dir.into();
        #[cfg(target_os = "linux")]
        {
            Self {
                jail: jail::Jail::new(
                    project_dir,
                    find_program("git").ok_or_else(|| "git is not on the PATH".to_owned()),
                    find_program("bwrap")
                        .ok_or_else(|| "bubblewrap (bwrap) is not on the PATH".to_owned()),
                ),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = project_dir;
            Self {}
        }
    }

    /// git on the project at `project_dir`, with the given `git` and `bwrap`
    /// programs: for tests of a host that lacks one.
    #[doc(hidden)]
    pub fn with_programs(
        project_dir: impl Into<PathBuf>,
        git: impl Into<PathBuf>,
        bwrap: impl Into<PathBuf>,
    ) -> Self {
        let (project_dir, git, bwrap) = (project_dir.into(), git.into(), bwrap.into());
        #[cfg(target_os = "linux")]
        {
            let found = |path: PathBuf, what: &str| {
                if path.is_file() {
                    Ok(path)
                } else {
                    Err(format!("{what} not found at {}", path.display()))
                }
            };
            Self {
                jail: jail::Jail::new(
                    project_dir,
                    found(git, "git"),
                    found(bwrap, "bubblewrap (bwrap)"),
                ),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (project_dir, git, bwrap);
            Self {}
        }
    }

    async fn execute(&self, cwd: &str, args: &[String], stdin: Option<&str>) -> CommandResult {
        #[cfg(target_os = "linux")]
        {
            self.jail.run(cwd, args, stdin).await
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (cwd, args, stdin);
            CommandResult::error(
                format!(
                    "{UNAVAILABLE} git runs only on Linux for now (this host is {})\n",
                    std::env::consts::OS
                ),
                UNAVAILABLE_EXIT_CODE,
            )
        }
    }
}

#[async_trait]
impl HostCommand for GitCommand {
    fn name(&self) -> &str {
        "git"
    }

    async fn run(&self, args: &[String], stdin: Option<&str>) -> HostCommandOutput {
        self.execute("/work", args, stdin).await.into()
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        // `git apply` is lakeija's own patch engine: no jail, no host git.
        if args.first().map(String::as_str) == Some("apply") {
            return crate::apply_patch::git_apply(ctx, &args[1..], stdin)
                .await
                .into();
        }
        self.execute(ctx.cwd(), args, stdin).await.into()
    }
}

/// The answer of every call when git cannot run here, for `reason`.
#[cfg(target_os = "linux")]
fn unavailable(reason: &str) -> CommandResult {
    CommandResult::error(
        format!(
            "{UNAVAILABLE} {reason}; git needs Linux with bubblewrap (bwrap) and unprivileged \
             user namespaces\n"
        ),
        UNAVAILABLE_EXIT_CODE,
    )
}

/// `name` on lakeija's own `PATH`, resolved through its symlinks.
#[cfg(target_os = "linux")]
fn find_program(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .and_then(|found| std::fs::canonicalize(found).ok())
}

/// Lexically normalised `path`: `.` dropped and `..` applied, never above `/`.
#[cfg(target_os = "linux")]
fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// A directory outside the project that the jail binds read-only.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct Bind {
    /// Where it is on the host, canonical.
    host: PathBuf,
    /// Where git looks for it inside the jail.
    jail: PathBuf,
}

/// What the jail must bind for a project whose `.git` is a file (a worktree
/// or a submodule): its gitdir and common dir, each when it lies outside the
/// project and only when it is what it claims to be. The gitdir must be a
/// directory holding `HEAD`, the common dir a directory holding `objects/`.
/// A `.git` file pointing anywhere else gets nothing bound, and git then says
/// `not a git repository`.
#[cfg(target_os = "linux")]
fn worktree_binds(project: &Path) -> Vec<Bind> {
    let Ok(text) = std::fs::read_to_string(project.join(".git")) else {
        return Vec::new();
    };
    let Some(pointer) = text.lines().next().and_then(|l| l.strip_prefix("gitdir:")) else {
        return Vec::new();
    };
    let pointer = Path::new(pointer.trim());
    let Some((gitdir, gitdir_in_jail)) = resolve(project, Path::new("/work"), pointer, |dir| {
        dir.join("HEAD").is_file()
    }) else {
        return Vec::new();
    };
    let mut binds = Vec::new();
    let mut bind = |host: PathBuf, jail: PathBuf| {
        if !jail.starts_with("/work") {
            binds.push(Bind { host, jail });
        }
    };
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok();
    bind(gitdir.clone(), gitdir_in_jail.clone());
    if let Some(common) = common {
        let common = Path::new(common.trim());
        if let Some((host, jail)) = resolve(&gitdir, &gitdir_in_jail, common, |dir| {
            dir.join("objects").is_dir()
        }) {
            bind(host, jail);
        }
    }
    binds
}

/// `pointer`, absolute or relative to `base` on the host and `base_in_jail`
/// in the jail: its canonical host path and its path in the jail, when it is
/// a directory that passes `valid`.
#[cfg(target_os = "linux")]
fn resolve(
    base: &Path,
    base_in_jail: &Path,
    pointer: &Path,
    valid: impl Fn(&Path) -> bool,
) -> Option<(PathBuf, PathBuf)> {
    let host = std::fs::canonicalize(base.join(pointer)).ok()?;
    if !host.is_dir() || !valid(&host) {
        return None;
    }
    let in_jail = if pointer.is_absolute() {
        normalize(pointer)
    } else {
        normalize(&base_in_jail.join(pointer))
    };
    Some((host, in_jail))
}

#[cfg(target_os = "linux")]
mod jail {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::{ExitStatus, Stdio};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::OnceCell;

    use super::{normalize, unavailable, worktree_binds};
    use crate::shell::CommandResult;

    /// The system paths git and its helpers need, bound read-only when they
    /// exist. Of `/etc` only the loader's cache.
    const SYSTEM_PATHS: &[&str] = &[
        "/usr",
        "/bin",
        "/lib",
        "/lib64",
        "/nix/store",
        "/etc/ld.so.cache",
    ];

    /// Config with the weight of `-c`, overriding the repository's.
    const CONFIG: &[(&str, &str)] = &[
        ("core.hooksPath", "/dev/null"),
        ("core.fsmonitor", "false"),
        ("core.pager", "cat"),
        ("credential.helper", ""),
        ("protocol.allow", "never"),
        ("safe.directory", "*"),
    ];

    /// How much of the start and of the end of each of git's streams is kept.
    const STREAM_CAP: usize = 1024 * 1024;

    pub(super) struct Jail {
        /// The project directory on the host, canonical when it exists.
        project: PathBuf,
        git: Result<PathBuf, String>,
        bwrap: Result<PathBuf, String>,
        /// Whether the jail can be set up: probed on the first call.
        probe: OnceCell<Result<(), String>>,
    }

    /// What a jailed process gave back.
    struct Finished {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        status: ExitStatus,
    }

    impl Jail {
        pub(super) fn new(
            project: PathBuf,
            git: Result<PathBuf, String>,
            bwrap: Result<PathBuf, String>,
        ) -> Self {
            Self {
                project: std::fs::canonicalize(&project).unwrap_or(project),
                git,
                bwrap,
                probe: OnceCell::new(),
            }
        }

        pub(super) async fn run(
            &self,
            cwd: &str,
            args: &[String],
            stdin: Option<&str>,
        ) -> CommandResult {
            let (git, bwrap) = match (&self.git, &self.bwrap) {
                (Ok(git), Ok(bwrap)) => (git, bwrap),
                (Err(reason), _) | (_, Err(reason)) => return unavailable(reason),
            };
            let cwd = normalize(Path::new(cwd));
            if !cwd.starts_with("/work") {
                return CommandResult::error(
                    "fatal: git runs only on the project under /work\n",
                    128,
                );
            }
            let probe = self
                .probe
                .get_or_init(|| async {
                    let args = [OsString::from("--version")];
                    let jail = self.command_line(git, Path::new("/work"), &[], &args);
                    match spawn(bwrap, &jail, None).await {
                        Ok(done) if done.status.success() => Ok(()),
                        Ok(done) => Err(format!(
                            "{} (if user namespaces are refused: on Ubuntu, \
                             `sysctl kernel.apparmor_restrict_unprivileged_userns=0`)",
                            setup_failure(&done.stderr)
                        )),
                        Err(error) => Err(format!("cannot start bubblewrap (bwrap): {error}")),
                    }
                })
                .await;
            if let Err(reason) = probe {
                return unavailable(reason);
            }

            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let binds = worktree_binds(&self.project);
            let jail = self.command_line(git, &cwd, &binds, &args);
            match spawn(bwrap, &jail, stdin).await {
                Ok(done) if is_setup_failure(&done) => unavailable(&setup_failure(&done.stderr)),
                Ok(done) => CommandResult {
                    stdout: String::from_utf8_lossy(&done.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&done.stderr).into_owned(),
                    exit_code: exit_code(done.status),
                },
                Err(error) => unavailable(&format!("cannot start bubblewrap (bwrap): {error}")),
            }
        }

        /// bwrap's arguments for `git args` in `cwd` (a path under `/work`).
        fn command_line(
            &self,
            git: &Path,
            cwd: &Path,
            binds: &[super::Bind],
            args: &[OsString],
        ) -> Vec<OsString> {
            let mut line: Vec<OsString> = Vec::new();
            let mut push = |words: &[&dyn AsRef<std::ffi::OsStr>]| {
                line.extend(words.iter().map(|word| word.as_ref().to_owned()));
            };
            push(&[
                &"--unshare-all",
                &"--unshare-user",
                &"--die-with-parent",
                &"--new-session",
            ]);
            for path in SYSTEM_PATHS {
                push(&[&"--ro-bind-try", path, path]);
            }
            push(&[&"--dev", &"/dev", &"--tmpfs", &"/tmp"]);
            push(&[&"--ro-bind", &self.project, &"/work"]);
            for bind in binds {
                push(&[&"--ro-bind", &bind.host, &bind.jail]);
            }
            let git_dir = git.parent().unwrap_or(Path::new("/"));
            let mut path = git_dir.as_os_str().to_owned();
            path.push(":/usr/bin:/bin");
            push(&[&"--chdir", &cwd, &"--clearenv", &"--setenv", &"PATH", &path]);
            for (name, value) in [
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("HOME", "/nonexistent"),
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_PAGER", "cat"),
                ("PAGER", "cat"),
                ("GIT_TERMINAL_PROMPT", "0"),
            ] {
                push(&[&"--setenv", &name, &value]);
            }
            let count = CONFIG.len().to_string();
            push(&[&"--setenv", &"GIT_CONFIG_COUNT", &count]);
            for (n, (key, value)) in CONFIG.iter().enumerate() {
                let key_name = format!("GIT_CONFIG_KEY_{n}");
                let value_name = format!("GIT_CONFIG_VALUE_{n}");
                push(&[&"--setenv", &key_name, key]);
                push(&[&"--setenv", &value_name, value]);
            }
            push(&[&"--", &git]);
            line.extend(args.iter().cloned());
            line
        }
    }

    /// Run `bwrap` with `args` and `stdin`, to the end. Dropping the future
    /// (the shell's timeout) kills bwrap, and `--die-with-parent` takes
    /// everything in the jail with it.
    async fn spawn(
        bwrap: &Path,
        args: &[OsString],
        stdin: Option<&str>,
    ) -> std::io::Result<Finished> {
        let mut command = tokio::process::Command::new(bwrap);
        command
            .args(args)
            .env_clear()
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let input = child.stdin.take();
        let mut output = child.stdout.take();
        let mut errors = child.stderr.take();
        let write = async move {
            if let (Some(mut pipe), Some(text)) = (input, stdin) {
                // git may not read its stdin and close the pipe: not an error.
                let _ = pipe.write_all(text.as_bytes()).await;
            }
        };
        let read_out = async {
            match output.as_mut() {
                Some(pipe) => read_capped(pipe, STREAM_CAP).await,
                None => Vec::new(),
            }
        };
        let read_err = async {
            match errors.as_mut() {
                Some(pipe) => read_capped(pipe, STREAM_CAP).await,
                None => Vec::new(),
            }
        };
        let ((), stdout, stderr, status) = tokio::join!(write, read_out, read_err, child.wait());
        Ok(Finished {
            stdout,
            stderr,
            status: status?,
        })
    }

    /// All of `pipe`, but at most its first and last `cap` bytes, with a
    /// marker naming how many bytes were dropped between them. The pipe is
    /// always drained to its end, so git never blocks on a full pipe.
    pub(super) async fn read_capped(
        mut pipe: impl tokio::io::AsyncRead + Unpin,
        cap: usize,
    ) -> Vec<u8> {
        let mut head = Vec::new();
        let mut tail: Vec<u8> = Vec::new();
        let mut dropped = 0usize;
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut data = &chunk[..n];
            if head.len() < cap {
                let take = (cap - head.len()).min(data.len());
                head.extend_from_slice(&data[..take]);
                data = &data[take..];
            }
            tail.extend_from_slice(data);
            if tail.len() > 2 * cap {
                let excess = tail.len() - cap;
                tail.drain(..excess);
                dropped += excess;
            }
        }
        if tail.len() > cap {
            let excess = tail.len() - cap;
            tail.drain(..excess);
            dropped += excess;
        }
        if dropped > 0 {
            head.extend_from_slice(
                format!("\n[git: {dropped} bytes dropped from the middle]\n").as_bytes(),
            );
        }
        head.extend_from_slice(&tail);
        head
    }

    /// Whether bwrap failed to set the jail up, rather than git failing in it:
    /// bwrap's own error, and nothing from git.
    fn is_setup_failure(done: &Finished) -> bool {
        !done.status.success() && done.stdout.is_empty() && done.stderr.starts_with(b"bwrap: ")
    }

    /// The reason of a failed setup: bwrap's own first line.
    fn setup_failure(stderr: &[u8]) -> String {
        let stderr = String::from_utf8_lossy(stderr);
        match stderr.lines().next().map(str::trim) {
            Some(line) if !line.is_empty() => line.to_owned(),
            _ => "bubblewrap (bwrap) could not set up the jail".to_owned(),
        }
    }

    /// The exit code of a process: its own, or 128 + the signal that ended it.
    fn exit_code(status: ExitStatus) -> i32 {
        use std::os::unix::process::ExitStatusExt;
        match status.signal() {
            Some(signal) => 128 + signal,
            None => status.code().unwrap_or(1),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_capped_keeps_the_first_and_last_bytes_and_names_the_rest() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let kept = jail::read_capped(&data[..], 1000).await;
        let marker = b"\n[git: 98000 bytes dropped from the middle]\n";
        assert_eq!(kept.len(), 2000 + marker.len());
        assert_eq!(&kept[..1000], &data[..1000]);
        assert_eq!(&kept[1000..1000 + marker.len()], marker);
        assert_eq!(&kept[1000 + marker.len()..], &data[99_000..]);
    }

    #[tokio::test]
    async fn read_capped_leaves_small_output_alone() {
        let data = vec![7u8; 2000];
        assert_eq!(jail::read_capped(&data[..], 1000).await, data);
        let data = vec![7u8; 10];
        assert_eq!(jail::read_capped(&data[..], 1000).await, data);
    }

    #[test]
    fn normalize_applies_dots() {
        assert_eq!(normalize(Path::new("/work/../a/./b")), Path::new("/a/b"));
        assert_eq!(normalize(Path::new("/../..")), Path::new("/"));
        assert_eq!(normalize(Path::new("/work/src/")), Path::new("/work/src"));
    }

    fn dir() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(root.path()).unwrap();
        (root, path)
    }

    #[test]
    fn no_git_file_binds_nothing() {
        let (_root, root) = dir();
        assert_eq!(worktree_binds(&root), Vec::new());
        std::fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(worktree_binds(&root), Vec::new());
    }

    #[test]
    fn a_worktree_binds_its_gitdir_and_common_dir() {
        let (_root, root) = dir();
        let common = root.join("main/.git");
        let gitdir = common.join("worktrees/wt");
        std::fs::create_dir_all(common.join("objects")).unwrap();
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::write(gitdir.join("HEAD"), "ref: refs/heads/wt\n").unwrap();
        std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        let project = root.join("wt");
        std::fs::create_dir(&project).unwrap();

        std::fs::write(
            project.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        assert_eq!(
            worktree_binds(&project),
            vec![
                Bind {
                    host: gitdir.clone(),
                    jail: gitdir.clone()
                },
                Bind {
                    host: common.clone(),
                    jail: common.clone()
                },
            ]
        );

        std::fs::write(project.join(".git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        assert_eq!(
            worktree_binds(&project),
            vec![
                Bind {
                    host: gitdir.clone(),
                    jail: PathBuf::from("/main/.git/worktrees/wt")
                },
                Bind {
                    host: common.clone(),
                    jail: PathBuf::from("/main/.git")
                },
            ]
        );
    }

    #[test]
    fn a_gitdir_without_head_or_a_common_dir_without_objects_is_not_bound() {
        let (_root, root) = dir();
        let project = root.join("p");
        let outside = root.join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret"), "x").unwrap();
        std::fs::write(
            project.join(".git"),
            format!("gitdir: {}\n", outside.display()),
        )
        .unwrap();
        assert_eq!(worktree_binds(&project), Vec::new());

        std::fs::write(outside.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(outside.join("commondir"), "/etc\n").unwrap();
        assert_eq!(
            worktree_binds(&project),
            vec![Bind {
                host: outside.clone(),
                jail: outside.clone()
            }]
        );
    }

    #[test]
    fn a_gitdir_inside_the_project_is_reached_through_work() {
        let (_root, root) = dir();
        let gitdir = root.join("modules/x");
        std::fs::create_dir_all(gitdir.join("objects")).unwrap();
        std::fs::write(gitdir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(root.join(".git"), "gitdir: modules/x\n").unwrap();
        assert_eq!(worktree_binds(&root), Vec::new());
    }
}
