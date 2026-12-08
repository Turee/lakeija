//! `finish <done|ask|failed> <reason...>`, the host command that ends a run.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;

use crate::agent::Outcome;
use crate::shell::{CommandResult, HostCommand, HostCommandOutput};

const USAGE: &str = "usage: finish <done|ask|failed> <reason>\n";

/// Where `finish` leaves the outcome and reason for the loop to find.
#[derive(Debug, Clone, Default)]
pub(crate) struct FinishSlot(Arc<Mutex<Option<(Outcome, String)>>>);

impl FinishSlot {
    pub(crate) fn take(&self) -> Option<(Outcome, String)> {
        self.lock().take()
    }

    fn lock(&self) -> MutexGuard<'_, Option<(Outcome, String)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct Finish {
    slot: FinishSlot,
}

impl Finish {
    pub(crate) fn new(slot: FinishSlot) -> Self {
        Self { slot }
    }
}

#[async_trait]
impl HostCommand for Finish {
    fn name(&self) -> &str {
        "finish"
    }

    async fn run(&self, args: &[String], _stdin: Option<&str>) -> HostCommandOutput {
        let Some(finished) = parse(args) else {
            return CommandResult::error(USAGE, 2).into();
        };
        // In `$()` or a pipe the script goes on, so a second `finish` can
        // follow: the first one counts.
        self.slot.lock().get_or_insert(finished);
        HostCommandOutput::from(CommandResult::default()).and_end_script()
    }
}

fn parse(args: &[String]) -> Option<(Outcome, String)> {
    let (outcome, reason) = args.split_first()?;
    let outcome = match outcome.as_str() {
        "done" => Outcome::Done,
        "ask" => Outcome::Ask,
        "failed" => Outcome::Failed,
        _ => return None,
    };
    let reason = reason.join(" ");
    (!reason.trim().is_empty()).then_some((outcome, reason))
}
