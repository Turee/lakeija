//! The copy as the bridged host commands see it: [`ShellFiles`] over the
//! host directories behind `/work` and `/task`, with the jail's rules.
//!
//! The harness writes with its own rights, so the rules the jail enforces by
//! its mounts are enforced here by hand:
//! - only `/work` and `/task` exist; `/task` is read-only;
//! - `.git` at any depth and `/work/lakeija.json` are read-only;
//! - symlinks are followed as the jail would follow them: an absolute target
//!   is a jail path, so `/work/...` stays in the copy and anything else is
//!   refused, never looked up on the host.
//!
//! A model's background process could swap a directory for a symlink between
//! the check and the write; the copy is thrown away after the attempt, and
//! the window is a single file operation.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use lakeija_agent::shell::{FileError, FileErrorKind, FileKind, ShellFiles};

use super::normalize;

/// The most symlinks one lookup follows, as Linux allows.
const MAX_LINKS: usize = 40;

const PROJECT_CONFIG: &str = "lakeija.json";

pub(crate) struct HostFiles {
    /// The copy behind `/work`, canonical.
    root: PathBuf,
    /// The harness's directory behind `/task`.
    task: PathBuf,
}

/// Where a jail path is on the host.
struct Located {
    host: PathBuf,
    /// Under `/work`: the path relative to the copy, links resolved.
    work: Option<PathBuf>,
}

impl HostFiles {
    pub(crate) fn new(root: PathBuf, task: PathBuf) -> Self {
        Self { root, task }
    }

    /// The host path of the jail path `path`. With `follow_last`, a symlink
    /// in the last place is followed too.
    fn locate(&self, path: &str, follow_last: bool) -> Result<Located, FileError> {
        let path = normalize(Path::new(path));
        if let Ok(rel) = path.strip_prefix("/task") {
            return Ok(Located {
                host: self.task.join(rel),
                work: None,
            });
        }
        let Ok(rel) = path.strip_prefix("/work") else {
            return Err(FileError::new(
                FileErrorKind::NotFound,
                format!("{}: only /work and /task are shared", path.display()),
            ));
        };
        let rel = self.resolve(rel, follow_last)?;
        Ok(Located {
            host: self.root.join(&rel),
            work: Some(rel),
        })
    }

    /// `rel` under `/work` with its symlinks resolved in the jail's terms.
    fn resolve(&self, rel: &Path, follow_last: bool) -> Result<PathBuf, FileError> {
        let outside = || {
            FileError::new(
                FileErrorKind::Other,
                format!("/work/{}: leads outside /work", rel.display()),
            )
        };
        let mut queue: VecDeque<OsString> = names(rel).collect();
        let mut done = PathBuf::new();
        let mut links = 0;
        while let Some(name) = queue.pop_front() {
            let candidate = done.join(&name);
            let last = queue.is_empty();
            let is_link = std::fs::symlink_metadata(self.root.join(&candidate))
                .is_ok_and(|meta| meta.file_type().is_symlink());
            if !is_link || (last && !follow_last) {
                done = candidate;
                continue;
            }
            links += 1;
            if links > MAX_LINKS {
                return Err(FileError::new(
                    FileErrorKind::Other,
                    format!("/work/{}: too many levels of symbolic links", rel.display()),
                ));
            }
            let target = std::fs::read_link(self.root.join(&candidate)).map_err(|error| {
                FileError::new(
                    FileErrorKind::Other,
                    format!("/work/{}: {error}", rel.display()),
                )
            })?;
            let jail_target = if target.is_absolute() {
                target
            } else {
                Path::new("/work").join(&done).join(target)
            };
            let jail_target = normalize(&jail_target);
            let Ok(inside) = jail_target.strip_prefix("/work") else {
                return Err(outside());
            };
            for (at, part) in names(inside).enumerate() {
                queue.insert(at, part);
            }
            done = PathBuf::new();
        }
        Ok(done)
    }

    /// The host path to change `path` at, refused for `/task`, `.git` and the
    /// project config.
    fn writable(&self, path: &str, follow_last: bool) -> Result<PathBuf, FileError> {
        let located = self.locate(path, follow_last)?;
        match located.work {
            Some(rel) if !is_protected(&rel) => Ok(located.host),
            _ => Err(FileError::new(
                FileErrorKind::ReadOnly,
                format!("{path}: read-only"),
            )),
        }
    }
}

/// The normal components of `path`.
fn names(path: &Path) -> impl Iterator<Item = OsString> + '_ {
    path.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_owned()),
        _ => None,
    })
}

/// Whether `rel`, relative to the copy, is or is inside a `.git`, or is the
/// project config; ignoring case, for case-insensitive file systems.
fn is_protected(rel: &Path) -> bool {
    let parts: Vec<OsString> = names(rel).collect();
    let config = parts.len() == 1 && parts[0].eq_ignore_ascii_case(PROJECT_CONFIG);
    config || parts.iter().any(|name| name.eq_ignore_ascii_case(".git"))
}

fn io_error(path: &str, error: std::io::Error) -> FileError {
    let kind = match error.kind() {
        ErrorKind::NotFound => FileErrorKind::NotFound,
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => FileErrorKind::ReadOnly,
        _ => FileErrorKind::Other,
    };
    FileError::new(kind, format!("{path}: {error}"))
}

#[async_trait]
impl ShellFiles for HostFiles {
    async fn read(&self, path: &str) -> Result<Vec<u8>, FileError> {
        let host = self.locate(path, true)?.host;
        std::fs::read(host).map_err(|error| io_error(path, error))
    }

    async fn write(&self, path: &str, bytes: &[u8]) -> Result<(), FileError> {
        let host = self.writable(path, true)?;
        std::fs::write(host, bytes).map_err(|error| io_error(path, error))
    }

    async fn remove(&self, path: &str) -> Result<(), FileError> {
        let host = self.writable(path, false)?;
        let meta = std::fs::symlink_metadata(&host).map_err(|error| io_error(path, error))?;
        if meta.is_dir() {
            std::fs::remove_dir(host)
        } else {
            std::fs::remove_file(host)
        }
        .map_err(|error| io_error(path, error))
    }

    async fn create_dir_all(&self, path: &str) -> Result<(), FileError> {
        let host = self.writable(path, true)?;
        std::fs::create_dir_all(host).map_err(|error| io_error(path, error))
    }

    async fn kind(&self, path: &str) -> Option<FileKind> {
        let host = self.locate(path, true).ok()?.host;
        let meta = std::fs::metadata(host).ok()?;
        Some(if meta.is_dir() {
            FileKind::Dir
        } else {
            FileKind::File
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> (tempfile::TempDir, HostFiles) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("work/src")).unwrap();
        std::fs::create_dir_all(root.join("work/.git")).unwrap();
        std::fs::create_dir_all(root.join("task")).unwrap();
        std::fs::write(root.join("secret"), "s").unwrap();
        std::fs::write(root.join("task/brief.md"), "b").unwrap();
        let files = HostFiles::new(root.join("work"), root.join("task"));
        (dir, files)
    }

    #[tokio::test]
    async fn writes_reach_the_copy_and_task_is_read_only() {
        let (dir, files) = files();
        files.write("/work/src/a.txt", b"a").await.unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("work/src/a.txt")).unwrap(),
            b"a"
        );
        assert_eq!(files.read("/task/brief.md").await.unwrap(), b"b");
        let refused = files.write("/task/brief.md", b"x").await.unwrap_err();
        assert_eq!(refused.kind(), FileErrorKind::ReadOnly);
    }

    #[tokio::test]
    async fn git_and_the_project_config_are_read_only() {
        let (_dir, files) = files();
        for path in [
            "/work/.git/config",
            "/work/src/.GIT/x",
            "/work/lakeija.json",
        ] {
            let refused = files.write(path, b"x").await.unwrap_err();
            assert_eq!(refused.kind(), FileErrorKind::ReadOnly, "{path}");
        }
        files.write("/work/src/lakeija.json", b"x").await.unwrap();
    }

    #[tokio::test]
    async fn symlinks_resolve_in_the_jail_and_never_leave_work() {
        let (dir, files) = files();
        let work = dir.path().join("work");
        // As the jail made them: absolute targets are jail paths.
        std::os::unix::fs::symlink("/work/src", work.join("abs")).unwrap();
        std::os::unix::fs::symlink("src", work.join("rel")).unwrap();
        std::os::unix::fs::symlink("/work/.git", work.join("g")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), work.join("host")).unwrap();
        std::os::unix::fs::symlink("../secret", work.join("up")).unwrap();

        files.write("/work/abs/b.txt", b"b").await.unwrap();
        files.write("/work/rel/c.txt", b"c").await.unwrap();
        assert!(work.join("src/b.txt").is_file() && work.join("src/c.txt").is_file());
        assert_eq!(
            files
                .write("/work/g/config", b"x")
                .await
                .unwrap_err()
                .kind(),
            FileErrorKind::ReadOnly
        );
        for path in ["/work/host", "/work/up"] {
            assert!(files.read(path).await.is_err(), "{path}");
            assert!(files.write(path, b"x").await.is_err(), "{path}");
        }
        assert_eq!(std::fs::read(dir.path().join("secret")).unwrap(), b"s");
        assert!(files.read("/etc/passwd").await.is_err());
        // Removing a link removes the link.
        files.remove("/work/abs").await.unwrap();
        assert!(work.join("src/b.txt").is_file());
    }
}
