## Purpose

Sessions keep each run's brief and transcript on disk under the user's state directory, so that
a parent can resume a run that has ended. That covers answering an `ask`, continuing after a
budget ran out, or retrying after an error.

## ADDED Requirements

### Requirement: Where sessions live

Sessions SHALL live in `$XDG_STATE_HOME/lakeija/sessions/`, or in
`~/.local/state/lakeija/sessions/` when `XDG_STATE_HOME` is unset or empty, with one directory
per session named by its id. The directories SHALL be created as needed. On Unix, a session's
directory SHALL have mode 0700 and its files mode 0600. lakeija SHALL NOT delete sessions.

#### Scenario: State home set

- **WHEN** a session is created with `XDG_STATE_HOME` set to a temp directory `S`
- **THEN** its directory is `S/lakeija/sessions/<id>/`, with mode 0700 on Unix

#### Scenario: State home unset

- **WHEN** `XDG_STATE_HOME` is unset and `HOME` is `H`
- **THEN** sessions live in `H/.local/state/lakeija/sessions/`

### Requirement: Session ids

A session id SHALL be a UUIDv7 in its lowercase hyphenated text form, so that ids are random and
sort by creation time. An id given to open a session SHALL be checked to be of that form before
any path is built from it.

#### Scenario: Two sessions

- **WHEN** two sessions are created one after the other
- **THEN** both ids are UUIDv7 text and the second sorts after the first

#### Scenario: A path as an id

- **WHEN** a session is opened with the id `../../etc`
- **THEN** opening fails with an error saying the id is not a session id, and no file is read

### Requirement: What a session holds

A session directory SHALL hold `brief.md` (the brief, as given), `messages.jsonl` (the
transcript, the system prompt included) and `session.json`. `session.json` SHALL hold the format
version, the id, the canonical project directory, the creation and update times in RFC 3339,
the status (`running` or `ended`), the last outcome and reason, the number of invocations, and
the turns and token usage summed over them.

#### Scenario: A finished run on disk

- **WHEN** a run with brief `fix the typo` ends with `finish done fixed`
- **THEN** `brief.md` holds `fix the typo`, `messages.jsonl` holds the system prompt, the brief, every assistant message and tool result, and `session.json` has status `ended`, outcome `done`, reason `fixed` and one invocation

### Requirement: Writing a session

When a run starts or resumes, `messages.jsonl` SHALL be replaced with the conversation it starts
from, and the status set to `running`. After that, each message SHALL be appended and flushed as
the loop adds it, so a killed run keeps what it did. `messages.jsonl` and `session.json` SHALL
be replaced atomically: written to a temporary file in the same directory, then renamed.

#### Scenario: Killed in the middle

- **WHEN** the process is killed after the model's second reply
- **THEN** `messages.jsonl` holds every message up to that reply, and `session.json` still says `running`

### Requirement: The transcript format

Each line of `messages.jsonl` SHALL be lakeija's own JSON for one message, keyed by `role`:
`{"role":"system","content"}`, `{"role":"user","content"}`,
`{"role":"assistant","text","tool_calls":[{"id","name","arguments"}]}` and
`{"role":"tool","call_id","content"}`. Arguments that were not valid JSON SHALL be stored as
their raw text under `arguments_raw` in place of `arguments`.

#### Scenario: Round trip

- **WHEN** a transcript with every kind of message, including a tool call with invalid arguments, is written and read back
- **THEN** the messages read equal the messages written

### Requirement: Reading a transcript

Reading `messages.jsonl` SHALL drop a last line that does not parse (a write cut by a kill). A
line anywhere else that does not parse SHALL be an error naming the file and the line number.

#### Scenario: Torn last line

- **WHEN** `messages.jsonl` ends with half a JSON object
- **THEN** reading it gives the messages before that line

#### Scenario: A bad line in the middle

- **WHEN** the second of five lines is not JSON
- **THEN** reading fails with an error naming `messages.jsonl` and line 2

### Requirement: One process per session

A process that creates or resumes a session SHALL hold an exclusive lock on it until its run
ends, taken without waiting. Opening a session that another process holds SHALL fail with an
error saying the session is in use. A lock SHALL go with the process that held it, so a killed
run does not leave its session locked.

#### Scenario: Resume while running

- **WHEN** one process holds a session and another tries to open it
- **THEN** the second gets an error saying the session is in use, and the transcript is unchanged

#### Scenario: After a kill

- **WHEN** the process that held a session was killed
- **THEN** the session can be opened, and its status `running` is reported as interrupted

### Requirement: Closing unanswered tool calls

Before a transcript is resumed, every tool call of an assistant message that has no tool result
SHALL get one saying it was not run, placed after that message's other results.

#### Scenario: Calls after finish

- **WHEN** a session ended on an assistant message with three tool calls whose second ran `finish ask which port?`, and it is resumed
- **THEN** the third call has a tool result saying it was not run, right after the second call's result

### Requirement: Resuming a transcript

Resuming SHALL continue a session's transcript whatever its last outcome, and also when it was
interrupted. The parent's message SHALL be added as one user message: a note that the run was
resumed and the shell is new (working directory `/work`, variables and functions gone), then the
parent's text. The system prompt SHALL be replaced by the one the current settings give. The
brief in `/task/brief.md` SHALL be the session's brief.

#### Scenario: The answer follows the closed calls

- **WHEN** the session of "Calls after finish" is resumed with `8080`
- **THEN** after the closed call comes one user message holding the resume note and `8080`

#### Scenario: The brief stays

- **WHEN** a session is resumed and the model runs `cat /task/brief.md`
- **THEN** the tool result holds the session's original brief
