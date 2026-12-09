# cli Specification

## Purpose

The `lakeija` command: runs the agent on a project for a person or a parent agent, with the typed
outcome as JSON on stdout and progress on stderr.

## Requirements

### Requirement: lakeija run

`lakeija run` SHALL run the agent loop on the project directory given by `--dir <path>` (the
current directory when omitted) with the brief given as `--brief <file>`, read from stdin with
`--brief -`, or given as the remaining arguments.

#### Scenario: A task end to end

- **WHEN** a scripted OpenAI-style endpoint first asks for `bash` with `echo hi > x.txt` and then `finish done wrote x.txt`, and `lakeija run --dir <project> write x.txt` runs with `LAKEIJA_BASE_URL` pointing at it
- **THEN** `x.txt` exists in the project with `hi`, and the command exits 0

#### Scenario: Brief from stdin

- **WHEN** `echo "write x.txt" | lakeija run --brief -` runs
- **THEN** the first user message sent to the model contains `write x.txt`

#### Scenario: No brief

- **WHEN** `lakeija run` gets no brief
- **THEN** it exits 2 with a usage message

### Requirement: Result on stdout

When the run ends, the CLI SHALL print exactly one JSON object on stdout - the run result with
`outcome`, `reason`, `turns`, `usage` and `session` (the session's id) - and nothing else on
stdout. `session` SHALL be left out only when the command failed before a session existed.

#### Scenario: Result shape

- **WHEN** a run ends with `finish failed tests do not compile`
- **THEN** stdout is one JSON object with `"outcome":"failed"`, `"reason":"tests do not compile"` and a `"session"` id

### Requirement: Progress on stderr

The CLI SHALL write progress to stderr while the run goes on: each command the model runs, its
exit code, and the model's text.

#### Scenario: Following a run

- **WHEN** the model runs `ls`
- **THEN** stderr shows the command `ls` and its exit code

### Requirement: Exit codes

The CLI SHALL exit with one code per outcome, so a shell parent can branch without parsing the
JSON: 0 for `done`, 1 for `failed`, 2 for a usage error, 3 for `error` (a model failure, missing
model settings, or a config error), 4 for `ask` and 5 for `budget_exhausted` (any budget).
Missing model settings and config errors SHALL still print a JSON result with outcome `error` on
stdout.

#### Scenario: Asking

- **WHEN** a run ends with `finish ask which branch?`
- **THEN** the command exits 4 and stdout has `"outcome":"ask"`

#### Scenario: Failed and out of turns

- **WHEN** one run ends with `finish failed cannot build` and another exhausts its turn budget
- **THEN** the first exits 1 and the second exits 5

#### Scenario: Not configured

- **WHEN** `LAKEIJA_BASE_URL` is unset and no home config sets `model.base_url`
- **THEN** the command exits 3, stdout has `"outcome":"error"`, and stderr names the missing variable and key

### Requirement: Config from files

`lakeija run` SHALL load the home config and the project directory's `lakeija.json` with the
process's environment, and run with the resulting model, budgets and registered commands. A
config error SHALL end the command before any model request, with exit code 3, a JSON result
with outcome `error` whose reason is the error, and the error on stderr.

#### Scenario: A registered command end to end

- **WHEN** the project's `lakeija.json` registers `greet` with argv `["echo", "hello from the host"]`, and a scripted OpenAI-style endpoint asks for `bash` with `greet` and then `finish done greeted`
- **THEN** the second request to the endpoint carries a tool result with `hello from the host`, and the command exits 0

#### Scenario: A shadowing name

- **WHEN** the project's `lakeija.json` registers `ls`
- **THEN** the command exits 3 without calling the endpoint, and stderr names `lakeija.json`, `commands.ls` and what it shadows

#### Scenario: Budget from the project file

- **WHEN** `lakeija.json` sets `budgets.max_turns` to 2 and the endpoint never calls `finish`
- **THEN** the endpoint gets 2 requests and the command exits 5

### Requirement: lakeija schema

`lakeija schema home` and `lakeija schema project` SHALL print the JSON Schema of the home config
and of `lakeija.json` on stdout and exit 0.

#### Scenario: Printing a schema

- **WHEN** `lakeija schema project` runs
- **THEN** stdout is a JSON Schema whose properties include `commands` and `budgets`, and the exit code is 0

### Requirement: Every run is a session

`lakeija run` SHALL create a session in the state directory after the config has loaded and
before the first model request, report the session's id on stderr, and run the brief in that
session.

#### Scenario: The session on disk

- **WHEN** `lakeija run` runs with `XDG_STATE_HOME` set to a temp directory, and the endpoint answers with `finish done ok`
- **THEN** stdout's `session` names a directory under `$XDG_STATE_HOME/lakeija/sessions/` whose `meta.json` has outcome `done`, and stderr shows the id

### Requirement: lakeija resume

`lakeija resume <session>` SHALL resume that session with a message given as the remaining
arguments, as `--message <file>`, or read from stdin with `--message -`. Its project directory
is `--dir`, the current directory when omitted, as for `run`. It SHALL load the config for that
directory, and print its result and exit with the same codes as `lakeija run`. A missing message
SHALL be a usage error (exit 2).

#### Scenario: Answering an ask end to end

- **WHEN** `lakeija run --dir P` ends with `finish ask which port?` (exit 4), and `lakeija resume --dir P <session> use 8080` runs against an endpoint that then answers `finish done using 8080`
- **THEN** the resume's request holds the first run's conversation and a last user message containing `use 8080`, the resume exits 0, and its stdout has the same `session`

#### Scenario: No message

- **WHEN** `lakeija resume <session>` runs without a message
- **THEN** it exits 2 with a usage message

### Requirement: Session errors

A session that cannot be created, an unknown or malformed session id, a session in use, and a
resume for another project directory SHALL end `run` or `resume` before any model request, with
exit code 3, a JSON result with outcome `error` whose reason names the problem, and the reason on
stderr.

#### Scenario: Unknown session

- **WHEN** `lakeija resume` gets an id with no session
- **THEN** it exits 3, stdout has `"outcome":"error"`, and the reason names the id

#### Scenario: State directory not writable

- **WHEN** `lakeija run` runs with `XDG_STATE_HOME` pointing at a read-only directory
- **THEN** it exits 3 with outcome `error`, a reason naming the directory, and no request to the endpoint

#### Scenario: Resume from another project

- **WHEN** a session of project `P` is resumed with `--dir Q`
- **THEN** it exits 3 and the reason names both directories

### Requirement: Progress as JSON lines

`lakeija run` and `lakeija resume` SHALL take `--progress <text|jsonl>`, `text` by default. With
`jsonl`, stderr SHALL carry one JSON object per line and nothing else: `{"event":"session","id"}`
first, then `model_text` with `text`, `command` with `command`, `command_done` with `exit_code`,
and `warning` with `message`. Stdout SHALL stay the one JSON result.

#### Scenario: A parent following a run

- **WHEN** `lakeija run --progress jsonl` runs a model that runs `ls` and then `finish done ok`
- **THEN** every stderr line parses as JSON, the first is the `session` event with the id that stdout's result names, and a `command` event for `ls` is followed by its `command_done`

### Requirement: lakeija sessions list

`lakeija sessions list` SHALL print one JSON object per session on stdout, newest first, holding
the session's metadata (id, project directory, times, status, last outcome and reason,
invocations, turns and usage), and exit 0. With `--dir <path>` it SHALL list only that project's
sessions. A session whose metadata cannot be read SHALL be skipped, with a warning on stderr.

#### Scenario: Two projects

- **WHEN** one session exists for project `A` and two for project `B`, and `lakeija sessions list --dir B` runs
- **THEN** stdout has two lines, the newer session first, both naming `B`
