//! A model that follows a script, for tests of the loop and of hosts.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;

use super::{ModelClient, ModelError, ModelReply, ModelRequest};

/// Returns its scripted replies in order and records every request.
#[derive(Debug, Default)]
pub struct ScriptedModel {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    replies: VecDeque<ModelReply>,
    requests: Vec<ModelRequest>,
}

impl ScriptedModel {
    /// A model that answers with `replies`, one per request.
    pub fn new(replies: impl IntoIterator<Item = ModelReply>) -> Self {
        Self {
            state: Mutex::new(State {
                replies: replies.into_iter().collect(),
                requests: Vec::new(),
            }),
        }
    }

    /// Every request received so far, oldest first, including those the
    /// script had no reply for.
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.state().requests.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl ModelClient for ScriptedModel {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply, ModelError> {
        let mut state = self.state();
        state.requests.push(request.clone());
        state.replies.pop_front().ok_or(ModelError::ScriptExhausted)
    }
}
