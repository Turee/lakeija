//! The baseline arm: a real bash in a bubblewrap jail, with the run's own
//! host commands (`finish`, `apply-patch`, `git`, registered ones) bridged in
//! as executables, so that the two arms differ only in the shell.
//!
//! The jail (one per shell, restarted after a timeout or an `exit`):
//! - no network, no host processes, a clean environment, no home;
//! - read-only system directories ([`SYSTEM_DIRS`]);
//! - the attempt's copy read-write at `/work`, with its `.git` and
//!   `lakeija.json` read-only;
//! - `/task` read-only, written out by the harness before each command;
//! - the bridge at `/run/lakeija`: `bin/` read-only, `rpc/` writable;
//! - a private `/tmp`.
//!
//! There is no unjailed fallback: where bwrap cannot set the jail up, the
//! factory fails with bwrap's own message.

mod bridge;
mod files;
mod jail;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use lakeija_agent::shell::{Shell, ShellFactory, ShellSettings, ShellSetupError};

pub use self::jail::BaselineShell;

/// What the baseline's shell is called in the system prompt: "You work
/// through one tool, `bash`: <this>. The project is at /work."
pub const DESCRIPTION: &str = "a real bash in a sandbox, with no network";

/// The host's system directories the jail sees read-only, where they exist.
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

/// The jail's `PATH` after the bridge's own directory, where they exist.
const SYSTEM_PATH: &[&str] = &["/usr/bin", "/bin", "/run/current-system/sw/bin"];

/// Where the bridge's executables are in the jail; first on its `PATH`.
pub const BRIDGE_BIN: &str = "/run/lakeija/bin";

/// The directories on the jail's `PATH` after [`BRIDGE_BIN`]: the system ones
/// that exist on this host. They are the same paths inside the jail.
pub fn system_path() -> Vec<PathBuf> {
    SYSTEM_PATH
        .iter()
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .collect()
}

/// The programs the jail needs, found on the harness's `PATH`.
#[derive(Debug, Clone)]
pub(crate) struct Programs {
    pub bwrap: PathBuf,
    pub bash: PathBuf,
}

/// Builds the baseline's shell for one attempt, and remembers whether its
/// jail ever failed, so the attempt can count as a harness error.
pub struct BaselineFactory {
    programs: Result<Programs, String>,
    failure: Arc<Mutex<Option<String>>>,
}

impl BaselineFactory {
    /// A factory whose `bwrap` and `bash` are looked up on `path` (a `PATH`
    /// value), once, now.
    pub fn from_path(path: Option<&OsStr>) -> Self {
        let find = |name: &str, what: &str| {
            path.and_then(|path| find_program(path, name))
                .ok_or_else(|| format!("{what} is not on the PATH"))
        };
        let programs = find("bwrap", "bubblewrap (bwrap)").and_then(|bwrap| {
            Ok(Programs {
                bwrap,
                bash: find("bash", "bash")?,
            })
        });
        Self {
            programs,
            failure: Arc::default(),
        }
    }

    /// A factory with the given programs.
    pub fn with_programs(bwrap: impl Into<PathBuf>, bash: impl Into<PathBuf>) -> Self {
        Self {
            programs: Ok(Programs {
                bwrap: bwrap.into(),
                bash: bash.into(),
            }),
            failure: Arc::default(),
        }
    }

    /// Set up a jail over an empty project and take it down again: whether
    /// the baseline can run on this host, and bwrap's message if not.
    pub async fn probe(&self) -> Result<(), String> {
        let programs = self.programs.clone()?;
        let dir = tempfile::tempdir()
            .map_err(|error| format!("cannot make a temporary directory: {error}"))?;
        let shell =
            BaselineShell::start(programs, ShellSettings::new(dir.path(), ""), Arc::default())
                .await?;
        drop(shell);
        Ok(())
    }

    /// The first jail failure of the shells this factory built, if any.
    pub fn failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The shell [`create`](ShellFactory::create) makes, as its own type.
    /// Fails with bwrap's message, which is also kept as the
    /// [`failure`](Self::failure).
    pub async fn create_shell(&self, settings: ShellSettings) -> Result<BaselineShell, String> {
        let started = match self.programs.clone() {
            Ok(programs) => BaselineShell::start(programs, settings, self.failure.clone()).await,
            Err(reason) => Err(reason),
        };
        started.inspect_err(|reason| note_failure(&self.failure, reason))
    }
}

#[async_trait]
impl ShellFactory for BaselineFactory {
    async fn create(&self, settings: ShellSettings) -> Result<Box<dyn Shell>, ShellSetupError> {
        match self.create_shell(settings).await {
            Ok(shell) => Ok(Box::new(shell)),
            Err(reason) => Err(ShellSetupError::Other(reason)),
        }
    }

    fn description(&self) -> Option<String> {
        Some(DESCRIPTION.to_owned())
    }
}

/// Keep the first failure.
pub(crate) fn note_failure(slot: &Mutex<Option<String>>, reason: &str) {
    slot.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(|| reason.to_owned());
}

/// `name` on `path`, resolved through its symlinks.
fn find_program(path: &OsStr, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .and_then(|found| std::fs::canonicalize(found).ok())
}

/// Lexically normalised absolute `path`: `.` dropped and `..` applied, never
/// above `/`.
pub(crate) fn normalize(path: &Path) -> PathBuf {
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
