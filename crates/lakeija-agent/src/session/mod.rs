//! The session port: how a run's brief and transcript outlive the process.
//!
//! A [`SessionStore`] creates, opens and lists sessions. A [`Session`] is one
//! session held by its holder: it gives the brief, the transcript and the
//! [`SessionInfo`], and records the start, each message and the end of a run.
//! [`files::FileSessions`] keeps sessions on disk, [`memory::MemorySessions`]
//! in memory; they behave the same.
//!
//! The traits are synchronous: the writes are small appends.

pub mod files;
pub mod memory;
mod time;
mod transcript;

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agent::{Outcome, RunResult};
use crate::model::{Message, Usage};

/// Creates, opens and lists sessions.
pub trait SessionStore: Send + Sync {
    /// A new session for the project `project_dir` and the brief `brief`,
    /// held by the handle it returns.
    fn create(&self, project_dir: &Path, brief: &str) -> Result<Box<dyn Session>, SessionError>;

    /// The session `id`, held by the handle it returns. Fails with
    /// [`SessionError::InUse`] while another handle holds it.
    fn open(&self, id: &str) -> Result<Box<dyn Session>, SessionError>;

    /// Every session, newest first. A session that cannot be read is an
    /// `Err` entry. Takes no hold.
    fn list(&self) -> Result<Vec<Result<SessionInfo, SessionError>>, SessionError>;
}

/// One session, held exclusively until the handle is dropped.
pub trait Session: Send {
    fn info(&self) -> &SessionInfo;

    /// The brief, as given.
    fn brief(&self) -> &str;

    /// The transcript as stored, the system prompt included.
    fn transcript(&self) -> &[Message];

    /// A run starts (or resumes) from `conversation`: it replaces the
    /// transcript and sets the status to running.
    fn start(&mut self, conversation: &[Message]) -> Result<(), SessionError>;

    /// The loop added `message`.
    fn append(&mut self, message: &Message) -> Result<(), SessionError>;

    /// The run ended with `result`.
    fn end(&mut self, result: &RunResult) -> Result<(), SessionError>;
}

/// What `meta.json` holds, and what a listing shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    /// The canonical project directory the session belongs to.
    pub project_dir: PathBuf,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC.
    pub updated_at: String,
    pub status: Status,
    /// How the last invocation that ended did.
    pub outcome: Option<Outcome>,
    pub reason: Option<String>,
    /// How many times the session was started or resumed.
    pub invocations: u32,
    /// Model requests, summed over the invocations that ended.
    pub turns: u64,
    /// Tokens, summed over the invocations that ended.
    pub usage: Usage,
    /// A `running` session that no process holds any more: its run was
    /// killed. Worked out when the session is opened or listed, never stored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

impl SessionInfo {
    /// Whether the run of this session was killed.
    pub fn interrupted(&self) -> bool {
        self.interrupted
    }

    pub(crate) fn new(id: String, project_dir: PathBuf) -> Self {
        let now = time::now();
        Self {
            id,
            project_dir,
            created_at: now.clone(),
            updated_at: now,
            status: Status::Running,
            outcome: None,
            reason: None,
            invocations: 0,
            turns: 0,
            usage: Usage::default(),
            interrupted: false,
        }
    }

    /// A run starts.
    pub(crate) fn begin(&mut self) {
        self.status = Status::Running;
        self.invocations += 1;
        self.interrupted = false;
        self.updated_at = time::now();
    }

    /// A run ended with `result`.
    pub(crate) fn conclude(&mut self, result: &RunResult) {
        self.status = Status::Ended;
        self.outcome = Some(result.outcome);
        self.reason = Some(result.reason.clone());
        self.turns = self.turns.saturating_add(u64::from(result.turns));
        self.usage.input_tokens = self
            .usage
            .input_tokens
            .saturating_add(result.usage.input_tokens);
        self.usage.output_tokens = self
            .usage
            .output_tokens
            .saturating_add(result.usage.output_tokens);
        self.updated_at = time::now();
    }
}

/// Whether a session's run is going or over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Ended,
}

/// Why a session could not be created, opened, listed or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// The text is not a session id: a lowercase UUIDv7.
    NotASessionId(String),
    /// There is no such session.
    NotFound(String),
    /// Another handle holds the session.
    InUse(String),
    /// A file of the session is not what lakeija wrote. `line` is set for
    /// `messages.jsonl`.
    Corrupt {
        file: PathBuf,
        line: Option<usize>,
        message: String,
    },
    /// The file system failed.
    Io { path: PathBuf, message: String },
    /// A write was refused: the in-memory adapter's test switch.
    WriteFailed(String),
}

impl SessionError {
    pub(crate) fn io(path: &Path, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotASessionId(id) => {
                write!(f, "`{id}` is not a session id (a lowercase UUIDv7)")
            }
            Self::NotFound(id) => write!(f, "there is no session `{id}`"),
            Self::InUse(id) => write!(f, "session {id} is in use by another process"),
            Self::Corrupt {
                file,
                line: Some(line),
                message,
            } => write!(f, "{}: line {line}: {message}", file.display()),
            Self::Corrupt {
                file,
                line: None,
                message,
            } => write!(f, "{}: {message}", file.display()),
            Self::Io { path, message } => write!(f, "{}: {message}", path.display()),
            Self::WriteFailed(message) => write!(f, "cannot write the session: {message}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// Whether `id` is a lowercase hyphenated UUIDv7: 8-4-4-4-12 hex digits,
/// version nibble 7, variant 10xx. Checked before any path is built from it.
pub(crate) fn check_id(id: &str) -> Result<(), SessionError> {
    let bytes = id.as_bytes();
    let well_formed = bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
        && bytes[14] == b'7'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b');
    if well_formed {
        Ok(())
    } else {
        Err(SessionError::NotASessionId(id.to_owned()))
    }
}

/// A fresh session id.
pub(crate) fn new_id() -> String {
    uuid::Uuid::now_v7().hyphenated().to_string()
}

/// The canonical form of a project directory, or the path as given when it
/// cannot be made canonical.
pub(crate) fn canonical(project_dir: &Path) -> PathBuf {
    std::fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf())
}
