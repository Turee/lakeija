//! The in-memory adapter, for tests and for hosts that bring no disk.
//!
//! It behaves like the file adapter: one holder per session, the same
//! counts in [`SessionInfo`], newest first. It also has a switch that makes
//! writes fail.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::agent::RunResult;
use crate::model::Message;

use super::{
    Session, SessionError, SessionInfo, SessionStore, Status, canonical, check_id, new_id,
};

/// Sessions in memory. Clones share the same sessions.
#[derive(Debug, Clone, Default)]
pub struct MemorySessions {
    shared: Arc<Mutex<Shared>>,
}

#[derive(Debug, Default)]
struct Shared {
    sessions: BTreeMap<String, Stored>,
    fail_writes: bool,
}

#[derive(Debug)]
struct Stored {
    info: SessionInfo,
    brief: String,
    transcript: Vec<Message>,
    held: bool,
}

impl MemorySessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// While `fail` is true, `start`, `append` and `end` of every session
    /// fail with [`SessionError::WriteFailed`] and change nothing.
    pub fn fail_writes(&self, fail: bool) {
        self.lock().fail_writes = fail;
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn hold(&self, stored: &mut Stored) -> MemorySession {
        stored.held = true;
        MemorySession {
            store: self.clone(),
            info: stored.info.clone(),
            brief: stored.brief.clone(),
            transcript: stored.transcript.clone(),
        }
    }
}

impl SessionStore for MemorySessions {
    fn create(&self, project_dir: &Path, brief: &str) -> Result<Box<dyn Session>, SessionError> {
        let id = new_id();
        let mut stored = Stored {
            info: SessionInfo::new(id.clone(), canonical(project_dir)),
            brief: brief.to_owned(),
            transcript: Vec::new(),
            held: false,
        };
        let session = self.hold(&mut stored);
        self.lock().sessions.insert(id, stored);
        Ok(Box::new(session))
    }

    fn open(&self, id: &str) -> Result<Box<dyn Session>, SessionError> {
        check_id(id)?;
        let mut shared = self.lock();
        let stored = shared
            .sessions
            .get_mut(id)
            .ok_or_else(|| SessionError::NotFound(id.to_owned()))?;
        if stored.held {
            return Err(SessionError::InUse(id.to_owned()));
        }
        let mut session = self.hold(stored);
        session.info.interrupted = session.info.status == Status::Running;
        Ok(Box::new(session))
    }

    fn list(&self) -> Result<Vec<Result<SessionInfo, SessionError>>, SessionError> {
        let shared = self.lock();
        Ok(shared
            .sessions
            .values()
            .rev()
            .map(|stored| {
                let mut info = stored.info.clone();
                info.interrupted = info.status == Status::Running && !stored.held;
                Ok(info)
            })
            .collect())
    }
}

struct MemorySession {
    store: MemorySessions,
    info: SessionInfo,
    brief: String,
    transcript: Vec<Message>,
}

impl MemorySession {
    /// Check the switch, then apply `change` to this handle's copy and to the
    /// store's.
    fn write(
        &mut self,
        change: impl Fn(&mut SessionInfo, &mut Vec<Message>),
    ) -> Result<(), SessionError> {
        let mut shared = self.store.lock();
        if shared.fail_writes {
            return Err(SessionError::WriteFailed(
                "memory writes are switched off".into(),
            ));
        }
        change(&mut self.info, &mut self.transcript);
        if let Some(stored) = shared.sessions.get_mut(&self.info.id) {
            stored.info = self.info.clone();
            stored.transcript = self.transcript.clone();
        }
        Ok(())
    }
}

impl Session for MemorySession {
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
        self.write(|info, transcript| {
            info.begin();
            *transcript = conversation.to_vec();
        })
    }

    fn append(&mut self, message: &Message) -> Result<(), SessionError> {
        // Like the file adapter, the handle keeps the message even when the
        // write fails.
        self.transcript.push(message.clone());
        self.write(|_, _| {})
    }

    fn end(&mut self, result: &RunResult) -> Result<(), SessionError> {
        self.write(|info, _| info.conclude(result))
    }
}

impl Drop for MemorySession {
    fn drop(&mut self) {
        if let Some(stored) = self.store.lock().sessions.get_mut(&self.info.id) {
            stored.held = false;
        }
    }
}
