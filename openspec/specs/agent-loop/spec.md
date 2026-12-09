# agent-loop Specification

## Purpose

One run of the agent: the model gets a brief and one tool, bash, works in the virtual shell until
it calls `finish`, and the run ends with a typed outcome a parent agent can act on.

## Requirements

### Requirement: One tool, bash

The loop SHALL offer the model exactly one tool, `bash`, taking a `command` string. Each call
SHALL run the command in the run's shell and return to the model a result holding stdout, stderr
and the exit code. Tool calls of one assistant message SHALL run in order.

#### Scenario: A command and its result

- **WHEN** the model calls `bash` with `echo hi; echo oops >&2; exit 3`
- **THEN** the next request carries a tool result with `hi`, `oops` and exit code 3

#### Scenario: Unknown tool or bad arguments

- **WHEN** the model calls a tool other than `bash`, or `bash` without a valid `command`
- **THEN** the tool result tells the model what was wrong and the run goes on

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

### Requirement: finish ends the run

The shell SHALL provide a `finish` command taking an outcome (`done`, `ask` or `failed`) and a
reason (the remaining arguments). After the command that called it completes, the run SHALL end
with that outcome and reason, with no further model request. The output printed before `finish`
SHALL be kept in the run's transcript.

#### Scenario: Done

- **WHEN** the model calls `bash` with `echo before; finish done all tests pass; echo after`
- **THEN** the run ends with outcome `done` and reason `all tests pass`
- **AND** `before` is in the transcript and `after` is not printed

#### Scenario: Asking the parent

- **WHEN** the model runs `finish ask which database should I use?`
- **THEN** the run ends with outcome `ask` and that question as the reason

### Requirement: finish misuse and exit

A `finish` with a missing or unknown outcome or an empty reason SHALL print its usage on stderr
with exit code 2, and the run SHALL go on. `finish` SHALL NOT shadow a bash builtin or a
standard command; `exit` keeps its bash meaning.

#### Scenario: Bad outcome

- **WHEN** the model runs `finish maybe whatever`
- **THEN** the tool result has exit code 2 and the usage, and the loop sends the next request

#### Scenario: exit is still bash

- **WHEN** the model runs `exit 0`
- **THEN** that command ends with exit code 0 and the run goes on

### Requirement: Answers without a tool call

When the model answers with text and no tool call, the loop SHALL reply with a user message
reminding it to use the `bash` tool and to end with `finish`, and the turn SHALL count against
the budget.

#### Scenario: A chatty model

- **WHEN** the model answers `I think I'm done.` with no tool call
- **THEN** the next request ends with the reminder message

### Requirement: Model errors end the run

When the model port returns an error, the run SHALL end with outcome `error` and the error's
message as the reason. Only the harness sets this outcome.

#### Scenario: Endpoint down

- **WHEN** the model port fails
- **THEN** the run ends with outcome `error` and a reason naming the failure

### Requirement: Embeddable run with a JSON result

The agent library SHALL expose a run function that takes the brief, the model port, the project
directory and the run settings, and returns a result with the outcome, reason, number of turns
and token usage that serialises to JSON (`{"outcome","reason","turns","usage"}`). It SHALL report
progress (each command, its exit code, the model's text) through a callback the host provides,
and print nothing itself.

#### Scenario: The whole loop with the fake model

- **WHEN** a test runs the loop over a temp project with the fake model scripted to `cat /task/brief.md`, then edit a file through `bash`, then `finish done edited`
- **THEN** the file on disk has the edit, the fake saw the brief's text in the first tool result
- **AND** the result's JSON is `{"outcome":"done","reason":"edited","turns":3,...}`

### Requirement: The run's own commands

The run SHALL register `apply-patch` (with its second name `apply_patch`) and `git` in its
shell besides `finish`. Its system prompt SHALL teach `apply-patch` with a short git diff
example and no envelope, mention `git apply`, and name `git` as the real git for reading
history. A host command of the same name given by the embedding host SHALL replace them;
`finish` SHALL still replace any host command of its name.

#### Scenario: The run's shell has the commands

- **WHEN** a scripted model runs `apply-patch` with a git diff adding a file and then `finish done added`
- **THEN** the file exists in the project and the outcome is `done`

#### Scenario: The prompt teaches git diffs

- **WHEN** a run starts
- **THEN** the first request's system prompt holds `apply-patch <<'EOF'`, `diff --git a/`, `--- a/`, `+++ b/`, `@@ -`, `/dev/null` and `git apply`, says line numbers may be approximate, and does not hold `*** Begin Patch`

#### Scenario: A host's git replaces the run's

- **WHEN** the embedding host registers its own command named `git` and the model runs `git status`
- **THEN** the host's command answers

### Requirement: Run in a session

The agent library SHALL run a new session's brief through the session port. It SHALL record the
conversation it starts from before the first model request, each message as the loop adds it,
and the result when the run ends. The result SHALL carry the session's id. A failure to record a
message or the end SHALL NOT end the run: it is reported once as a warning event.

#### Scenario: The transcript is the session's

- **WHEN** a run in an in-memory session ends after one `bash` call and a `finish`
- **THEN** the session's transcript equals the result's transcript, and the result's `session` is the session's id

#### Scenario: A store that fails to write

- **WHEN** the session's append fails on every message
- **THEN** the run still ends with the model's outcome, and exactly one warning event was reported

### Requirement: Resume a session

The agent library SHALL expose a resume function that takes a session, a message from the parent,
the model port and the run settings, and continues the session's transcript as the sessions
capability says. The run then goes on like a new run, with budgets counted from zero, and is
recorded in the session like a new run.

#### Scenario: Answering an ask

- **WHEN** a session that ended with `finish ask which port?` is resumed with `8080`, and the fake model then runs `finish done using 8080`
- **THEN** the first request holds the earlier conversation and a last user message containing `8080`, and the result is `done` with turns 1

#### Scenario: More budget

- **WHEN** a session ended `budget_exhausted` after 2 turns with `max_turns` 2, and it is resumed with `continue` and `max_turns` 2
- **THEN** the model gets up to 2 more requests, and `/task/budget` shows 2 turns as the limit

#### Scenario: Current commands in the prompt

- **WHEN** a session is resumed with settings that register a command the first run did not have
- **THEN** the first request's system prompt lists that command, and no other system message is in the request

### Requirement: A host can supply the shell

`ShellOptions` SHALL accept an optional shell factory. When one is given, the run SHALL build
its shell through it from the `ShellSettings` the run computes, with the run's own host commands
(`finish`, `apply-patch`, `git`), the registered and the host's commands, and the `/task` files.
A factory that fails SHALL end the run with outcome `error` and its message, before the first
model request. Without a factory, the run SHALL use the bashkit shell as before.

#### Scenario: A supplied shell runs the commands

- **WHEN** a host gives a factory whose shell records each command and answers `ok`, and a scripted model runs `ls` and then `finish done listed`
- **THEN** the factory's shell received `ls`
- **AND** its settings held host commands named `finish`, `apply-patch` and `git`, and the outcome is `done`

#### Scenario: A failing factory

- **WHEN** the factory returns an error `bwrap missing`
- **THEN** the run ends with outcome `error`, its reason holds `bwrap missing`, and no model request was made

#### Scenario: No factory

- **WHEN** a run is given no factory
- **THEN** its shell is the bashkit shell

### Requirement: A supplied shell describes itself in the prompt

A shell factory MAY give a description of its shell. The system prompt SHALL then use it in
place of two parts: the sentence that calls the tool a virtual bash, and the line about the
network and host processes. The rest of the prompt SHALL stay the same. Without a description,
the prompt SHALL be the one of "The system prompt and the brief".

#### Scenario: The description replaces the shell lines

- **WHEN** a factory describes its shell as `a real bash in a sandbox without network`
- **THEN** the first request's system prompt holds that text and not `a virtual bash`
- **AND** it still names `/task/brief.md`, `apply-patch` and `finish`

#### Scenario: No description

- **WHEN** a run has no factory, or a factory without a description
- **THEN** the system prompt is byte-for-byte the one a run without a factory gets
