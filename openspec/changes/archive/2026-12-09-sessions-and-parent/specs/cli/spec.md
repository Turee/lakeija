## MODIFIED Requirements

### Requirement: Result on stdout

When the run ends, the CLI SHALL print exactly one JSON object on stdout - the run result with
`outcome`, `reason`, `turns`, `usage` and `session` (the session's id) - and nothing else on
stdout. `session` SHALL be left out only when the command failed before a session existed.

#### Scenario: Result shape

- **WHEN** a run ends with `finish failed tests do not compile`
- **THEN** stdout is one JSON object with `"outcome":"failed"`, `"reason":"tests do not compile"` and a `"session"` id

## ADDED Requirements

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
