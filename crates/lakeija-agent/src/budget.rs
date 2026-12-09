//! The budgets of one run and what is used of them: the loop updates the meter
//! and `/task/budget` reads it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::agent::RunSettings;
use crate::model::Usage;

#[derive(Debug, Clone)]
pub(crate) struct BudgetMeter {
    max_turns: u32,
    max_tokens: u64,
    max_wall_time: Duration,
    command_timeout: Duration,
    output_budget: usize,
    start: Instant,
    used: Arc<Mutex<Used>>,
}

#[derive(Debug, Default)]
struct Used {
    turns: u32,
    tokens: u64,
}

impl BudgetMeter {
    /// A meter for a run that starts now.
    pub(crate) fn new(settings: &RunSettings) -> Self {
        Self {
            max_turns: settings.max_turns,
            max_tokens: settings.max_tokens,
            max_wall_time: settings.max_wall_time,
            command_timeout: settings.shell.timeout,
            output_budget: settings.shell.output_budget,
            start: Instant::now(),
            used: Arc::default(),
        }
    }

    /// When the wall-time budget runs out; `None` if that is too far off to
    /// name.
    pub(crate) fn deadline(&self) -> Option<std::time::Instant> {
        self.start
            .checked_add(self.max_wall_time)
            .map(Instant::into_std)
    }

    /// Count one model request.
    pub(crate) fn start_turn(&self) {
        let mut used = self.used();
        used.turns = used.turns.saturating_add(1);
    }

    /// Count the tokens of one reply.
    pub(crate) fn spend(&self, usage: Usage) {
        let mut used = self.used();
        used.tokens = used
            .tokens
            .saturating_add(usage.input_tokens)
            .saturating_add(usage.output_tokens);
    }

    /// Why no further request may be made, if a budget is used up. The wall
    /// time is checked here too: a loop that never waits is never interrupted.
    pub(crate) fn exhausted(&self) -> Option<String> {
        let used = self.used();
        if used.turns >= self.max_turns {
            Some(format!(
                "the turn budget of {} turns ran out",
                self.max_turns
            ))
        } else if used.tokens >= self.max_tokens {
            Some(format!(
                "the token budget of {} tokens ran out ({} used)",
                self.max_tokens, used.tokens
            ))
        } else {
            (self.start.elapsed() >= self.max_wall_time).then(|| self.out_of_wall_time())
        }
    }

    pub(crate) fn out_of_wall_time(&self) -> String {
        format!(
            "the wall-time budget of {} s ran out",
            self.max_wall_time.as_secs()
        )
    }

    /// The text of `/task/budget` at this moment.
    pub(crate) fn report(&self) -> String {
        let used = self.used();
        let wall_time = self.max_wall_time.as_secs();
        let elapsed = self.start.elapsed().as_secs();
        format!(
            "turns: {} used, {} left of {}\n\
             tokens: {} used, {} left of {}\n\
             wall time: {elapsed} s used, {} s left of {wall_time} s\n\
             command timeout: {} s\n\
             command output: {} bytes\n",
            used.turns,
            self.max_turns.saturating_sub(used.turns),
            self.max_turns,
            used.tokens,
            self.max_tokens.saturating_sub(used.tokens),
            self.max_tokens,
            wall_time.saturating_sub(elapsed),
            self.command_timeout.as_secs(),
            self.output_budget,
        )
    }

    fn used(&self) -> MutexGuard<'_, Used> {
        self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
