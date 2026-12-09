## MODIFIED Requirements

### Requirement: The system prompt and the brief

The loop SHALL start each run with a system prompt that tells the model: it works through one
tool, a virtual bash, on the project at `/work`; its brief is in `/task/brief.md` and its budgets
in `/task/budget`; there is no network, and no host process except the registered commands
listed in the prompt; `.git` is read-only and git writes are not allowed; and it ends the run
with `finish <done|ask|failed> <reason>`. The first user message SHALL hold the brief.

#### Scenario: First request

- **WHEN** a run starts with the brief `fix the typo`
- **THEN** the first request holds the system prompt naming `/work`, `/task/brief.md`, `/task/budget` and `finish`, then a user message containing `fix the typo`

#### Scenario: No registered commands

- **WHEN** a run has no registered commands
- **THEN** the system prompt says there is no host process and lists no commands

## REMOVED Requirements

### Requirement: Turn budget

**Reason:** All of a run's budgets now live in the `budgets` capability.

**Migration:** See `budgets`: "Running out ends the run" holds the turn budget with the same
default (1000) and outcome.
