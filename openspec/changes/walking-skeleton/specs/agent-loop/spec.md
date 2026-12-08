## Purpose

One run of the agent: the model gets a task and one tool, bash, works in the virtual shell until
it calls `finish`, and the run ends with a typed outcome a parent agent can act on.

## ADDED Requirements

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

### Requirement: The system prompt

The loop SHALL start each run with a system prompt that tells the model: it works through one
tool, a virtual bash, on the project at `/work`; there is no network and no host process; `.git`
is read-only and git writes are not allowed; and it ends the run with
`finish <done|failed|blocked|ask> <reason>`. The task SHALL follow as the first user message.

#### Scenario: Prompt content

- **WHEN** a run starts with the task `fix the typo`
- **THEN** the first request holds the system prompt naming `/work` and `finish`, then a user message `fix the typo`

### Requirement: finish ends the run

The shell SHALL provide a `finish` command taking an outcome (`done`, `failed`, `blocked` or
`ask`) and a reason (the remaining arguments). After the command that called it completes, the
run SHALL end with that outcome and reason, with no further model request. The output printed
before `finish` SHALL be kept in the run's transcript.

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

### Requirement: Turn budget

The loop SHALL end the run with outcome `budget_exhausted` when the number of model requests
reaches the turn budget (default 200, configurable per run), with a reason naming the budget.

#### Scenario: Out of turns

- **WHEN** the turn budget is 3 and the model never calls `finish`
- **THEN** exactly 3 requests are made and the run ends with `budget_exhausted`

### Requirement: Answers without a tool call

When the model answers with text and no tool call, the loop SHALL reply with a user message
reminding it to use the `bash` tool and to end with `finish`, and the turn SHALL count against
the budget.

#### Scenario: A chatty model

- **WHEN** the model answers `I think I'm done.` with no tool call
- **THEN** the next request ends with the reminder message

### Requirement: Model errors end the run

When the model port returns an error after its retries, the run SHALL end with outcome `error`
and the error's message as the reason.

#### Scenario: Endpoint down

- **WHEN** the model port fails with a connection error on every retry
- **THEN** the run ends with outcome `error` and a reason naming the failure

### Requirement: Embeddable run API

The agent library SHALL expose a run function that takes the task, the model port, the project
directory and the run settings, and returns the outcome, reason, number of turns and token usage.
It SHALL report progress (each command, its exit code, the model's text) through a callback the
host provides, so the library itself prints nothing.

#### Scenario: A host embeds the library

- **WHEN** a Rust program calls the run function with a scripted model that finishes at once
- **THEN** it gets back outcome `done`, 1 turn, and the progress callback saw the `finish` command
