## MODIFIED Requirements

### Requirement: The system prompt and the brief

The loop SHALL start each run with a system prompt that tells the model: it works through one
tool, a virtual bash, on the project at `/work`; its brief is in `/task/brief.md` and its budgets
in `/task/budget`; there is no network, and no host process except `git` and the registered
commands listed in the prompt; `.git` is read-only and git writes are not allowed; and it ends
the run with `finish <done|ask|failed> <reason>`. The first user message SHALL hold the brief.

#### Scenario: First request

- **WHEN** a run starts with the brief `fix the typo`
- **THEN** the first request holds the system prompt naming `/work`, `/task/brief.md`, `/task/budget`, `apply-patch`, `git` and `finish`, then a user message containing `fix the typo`

#### Scenario: No registered commands

- **WHEN** a run has no registered commands
- **THEN** the system prompt says there is no host process except `git` and lists no commands

## ADDED Requirements

### Requirement: The run's own commands

The run SHALL register `apply-patch` (with its second name `apply_patch`) and `git` in its
shell besides `finish`, and its system prompt SHALL show `apply-patch` with a short example and
name `git` as the real git for reading history. A host command of the same name given by the embedding host SHALL
replace them; `finish` SHALL still replace any host command of its name.

#### Scenario: The run's shell has the commands

- **WHEN** a scripted model runs `apply-patch` with an Add File patch and then `finish done added`
- **THEN** the file exists in the project and the outcome is `done`

#### Scenario: A host's git replaces the run's

- **WHEN** the embedding host registers its own command named `git` and the model runs `git status`
- **THEN** the host's command answers
