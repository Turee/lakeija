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

`lakeija run` SHALL create a session after the config has loaded and before the first model
request, write the session's id to stderr, persist the transcript as the run goes, and record
the outcome in the session when the run ends.

#### Scenario: The session on disk

- **WHEN** `lakeija run` runs with `XDG_STATE_HOME` set to a temp directory, and the endpoint answers with `finish done ok`
- **THEN** stdout's `session` names a directory under `$XDG_STATE_HOME/lakeija/sessions/` whose `session.json` has outcome `done`, and stderr shows the id

### Requirement: lakeija resume

`lakeija resume <session>` SHALL resume that session with a message given as the remaining
arguments, as `--message <file>`, or read from stdin with `--message -`. It SHALL run in the
session's project directory with the config loaded again, and print its result and exit with the
same codes as `lakeija run`. A missing message SHALL be a usage error (exit 2).

#### Scenario: Answering an ask end to end

- **WHEN** `lakeija run` ends with `finish ask which port?` (exit 4), and `lakeija resume <session> use 8080` runs against an endpoint that then answers `finish done using 8080`
- **THEN** the resume's request holds the first run's conversation and a last user message containing `use 8080`, the resume exits 0, and its stdout has the same `session`

#### Scenario: No message

- **WHEN** `lakeija resume <session>` runs without a message
- **THEN** it exits 2 with a usage message

### Requirement: Session errors

A session that cannot be created, an unknown or malformed session id, a session in use, and a
session whose project directory no longer exists SHALL end `run` or `resume` before any model
request, with exit code 3, a JSON result with outcome `error` whose reason names the problem,
and the reason on stderr.

#### Scenario: Unknown session

- **WHEN** `lakeija resume` gets an id with no session
- **THEN** it exits 3, stdout has `"outcome":"error"`, and the reason names the id

#### Scenario: State directory not writable

- **WHEN** `lakeija run` runs with `XDG_STATE_HOME` pointing at a read-only directory
- **THEN** it exits 3 with outcome `error`, a reason naming the directory, and no request to the endpoint
