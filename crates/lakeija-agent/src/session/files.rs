//! The file adapter: a session is a directory under the sessions directory.
//!
//! ```text
//! <sessions dir>/<id>/
//!     brief.md        the brief, as given
//!     messages.jsonl  the transcript, one message per line
//!     meta.json       the SessionInfo, with a format version
//!     lock            held (flock) by the process that holds the session
//! ```
//!
//! On Unix the directories are 0700 and the files 0600. `messages.jsonl` and
//! `meta.json` are replaced by writing a temporary file and renaming it.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agent::RunResult;
use crate::model::Message;

use super::{
    Session, SessionError, SessionInfo, SessionStore, Status, canonical, check_id, new_id,
    transcript,
};

const BRIEF: &str = "brief.md";
const MESSAGES: &str = "messages.jsonl";
const META: &str = "meta.json";
const LOCK: &str = "lock";

/// The version of the layout above.
const FORMAT: u32 = 1;

/// Sessions on disk, under one directory.
#[derive(Debug, Clone)]
pub struct FileSessions {
    dir: PathBuf,
}

impl FileSessions {
    /// Sessions kept in `sessions_dir`, which is created when the first
    /// session is.
    pub fn new(sessions_dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: sessions_dir.into(),
        }
    }
}

/// `meta.json`.
#[derive(Serialize, Deserialize)]
struct Meta {
    format: u32,
    #[serde(flatten)]
    info: SessionInfo,
}

impl SessionStore for FileSessions {
    fn create(&self, project_dir: &Path, brief: &str) -> Result<Box<dyn Session>, SessionError> {
        make_dir(&self.dir, true)?;
        let id = new_id();
        let dir = self.dir.join(&id);
        make_dir(&dir, false)?;
        let made = (|| {
            let lock = lock_file(&dir)?;
            lock_exclusive(&lock, &dir, &id)?;
            let session = FileSession {
                info: SessionInfo::new(id.clone(), canonical(project_dir)),
                dir: dir.clone(),
                brief: brief.to_owned(),
                transcript: Vec::new(),
                out: None,
                _lock: lock,
            };
            replace(&dir, BRIEF, brief.as_bytes())?;
            replace(&dir, MESSAGES, b"")?;
            session.write_meta()?;
            Ok(session)
        })();
        match made {
            Ok(session) => Ok(Box::new(session)),
            Err(error) => {
                // A session that could not be set up is not one.
                let _ = fs::remove_dir_all(&dir);
                Err(error)
            }
        }
    }

    fn open(&self, id: &str) -> Result<Box<dyn Session>, SessionError> {
        check_id(id)?;
        let dir = self.dir.join(id);
        if !dir.is_dir() {
            return Err(SessionError::NotFound(id.to_owned()));
        }
        let lock = lock_file(&dir)?;
        lock_exclusive(&lock, &dir, id)?;
        let mut info = read_meta(&dir)?;
        let brief_path = dir.join(BRIEF);
        let brief =
            fs::read_to_string(&brief_path).map_err(|e| SessionError::io(&brief_path, &e))?;
        let messages_path = dir.join(MESSAGES);
        let text =
            fs::read_to_string(&messages_path).map_err(|e| SessionError::io(&messages_path, &e))?;
        let transcript = transcript::decode(&text, &messages_path)?;
        // Nobody else held the lock, so a run that says it is going was killed.
        info.interrupted = info.status == Status::Running;
        Ok(Box::new(FileSession {
            info,
            dir,
            brief,
            transcript,
            out: None,
            _lock: lock,
        }))
    }

    fn list(&self) -> Result<Vec<Result<SessionInfo, SessionError>>, SessionError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(SessionError::io(&self.dir, &error)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| SessionError::io(&self.dir, &e))?;
            if let Some(id) = entry.file_name().to_str()
                && check_id(id).is_ok()
                && entry.path().is_dir()
            {
                ids.push(id.to_owned());
            }
        }
        ids.sort_unstable_by(|a, b| b.cmp(a));
        Ok(ids
            .into_iter()
            .map(|id| {
                let dir = self.dir.join(&id);
                let mut info = read_meta(&dir)?;
                info.interrupted = info.status == Status::Running && !is_held(&dir);
                Ok(info)
            })
            .collect())
    }
}

struct FileSession {
    info: SessionInfo,
    dir: PathBuf,
    brief: String,
    transcript: Vec<Message>,
    /// `messages.jsonl`, open for appending, once the run has started.
    out: Option<File>,
    /// The hold: the OS releases the lock when this is dropped, or when the
    /// process dies.
    _lock: File,
}

impl FileSession {
    fn write_meta(&self) -> Result<(), SessionError> {
        let meta = Meta {
            format: FORMAT,
            info: self.info.clone(),
        };
        let mut json = serde_json::to_string_pretty(&meta).expect("meta is serialisable");
        json.push('\n');
        replace(&self.dir, META, json.as_bytes())
    }

    fn appender(&mut self) -> Result<&mut File, SessionError> {
        if self.out.is_none() {
            let path = self.dir.join(MESSAGES);
            let mut options = OpenOptions::new();
            options.append(true).create(true);
            private(&mut options);
            let file = options
                .open(&path)
                .map_err(|e| SessionError::io(&path, &e))?;
            self.out = Some(file);
        }
        Ok(self.out.as_mut().expect("just opened"))
    }
}

impl Session for FileSession {
    fn info(&self) -> &SessionInfo {
        &self.info
    }

    fn brief(&self) -> &str {
        &self.brief
    }

    fn transcript(&self) -> &[Message] {
        &self.transcript
    }

    fn start(&mut self, conversation: &[Message]) -> Result<(), SessionError> {
        self.info.begin();
        self.transcript = conversation.to_vec();
        // The handle of the old file would append to a file that is gone.
        self.out = None;
        replace(
            &self.dir,
            MESSAGES,
            transcript::encode(conversation).as_bytes(),
        )?;
        self.write_meta()
    }

    fn append(&mut self, message: &Message) -> Result<(), SessionError> {
        self.transcript.push(message.clone());
        let line = transcript::line(message);
        let path = self.dir.join(MESSAGES);
        let file = self.appender()?;
        file.write_all(line.as_bytes())
            .and_then(|()| file.flush())
            .map_err(|e| SessionError::io(&path, &e))
    }

    fn end(&mut self, result: &RunResult) -> Result<(), SessionError> {
        self.info.conclude(result);
        self.write_meta()
    }
}

fn read_meta(dir: &Path) -> Result<SessionInfo, SessionError> {
    let path = dir.join(META);
    let text = fs::read_to_string(&path).map_err(|e| SessionError::io(&path, &e))?;
    let corrupt = |message: String| SessionError::Corrupt {
        file: path.clone(),
        line: None,
        message,
    };
    let meta: Meta = serde_json::from_str(&text).map_err(|e| corrupt(e.to_string()))?;
    if meta.format != FORMAT {
        return Err(corrupt(format!(
            "format {} is not one this lakeija reads (it reads {FORMAT})",
            meta.format
        )));
    }
    Ok(meta.info)
}

/// Create `dir` (and, with `parents`, its parents), private on Unix.
fn make_dir(dir: &Path, parents: bool) -> Result<(), SessionError> {
    let mut builder = DirBuilder::new();
    builder.recursive(parents);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(|e| SessionError::io(dir, &e))
}

/// Make new files private on Unix.
fn private(options: &mut OpenOptions) {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    #[cfg(not(unix))]
    let _ = options;
}

fn lock_file(dir: &Path) -> Result<File, SessionError> {
    let path = dir.join(LOCK);
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    private(&mut options);
    options.open(&path).map_err(|e| SessionError::io(&path, &e))
}

/// Take the hold without waiting.
fn lock_exclusive(lock: &File, dir: &Path, id: &str) -> Result<(), SessionError> {
    match lock.try_lock() {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(SessionError::InUse(id.to_owned())),
        Err(TryLockError::Error(error)) => Err(SessionError::io(&dir.join(LOCK), &error)),
    }
}

/// Whether a process holds the session in `dir`.
fn is_held(dir: &Path) -> bool {
    match OpenOptions::new().write(true).open(dir.join(LOCK)) {
        Ok(lock) => matches!(lock.try_lock(), Err(TryLockError::WouldBlock)),
        Err(_) => false,
    }
}

/// Replace `dir/name` with `bytes`: write a temporary file in `dir`, then
/// rename it over the old one.
fn replace(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), SessionError> {
    let temporary = dir.join(format!(".{name}.tmp"));
    let target = dir.join(name);
    let written = (|| {
        match fs::remove_file(&temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        private(&mut options);
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, &target)
    })();
    written.map_err(|error| {
        let _ = fs::remove_file(&temporary);
        SessionError::io(&target, &error)
    })
}
