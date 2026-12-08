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
`outcome`, `reason`, `turns` and `usage` - and nothing else on stdout.

#### Scenario: Result shape

- **WHEN** a run ends with `finish failed tests do not compile`
- **THEN** stdout is one JSON object with `"outcome":"failed"` and `"reason":"tests do not compile"`

### Requirement: Progress on stderr

The CLI SHALL write progress to stderr while the run goes on: each command the model runs, its
exit code, and the model's text.

#### Scenario: Following a run

- **WHEN** the model runs `ls`
- **THEN** stderr shows the command `ls` and its exit code

### Requirement: Exit codes

The CLI SHALL exit with one code per outcome, so a shell parent can branch without parsing the
JSON: 0 for `done`, 1 for `failed`, 2 for a usage error, 3 for `error` (a model failure or
missing model settings), 4 for `ask` and 5 for `budget_exhausted`. Missing model settings SHALL
still print a JSON result with outcome `error` on stdout.

#### Scenario: Asking

- **WHEN** a run ends with `finish ask which branch?`
- **THEN** the command exits 4 and stdout has `"outcome":"ask"`

#### Scenario: Failed and out of turns

- **WHEN** one run ends with `finish failed cannot build` and another exhausts its turn budget
- **THEN** the first exits 1 and the second exits 5

#### Scenario: Not configured

- **WHEN** `LAKEIJA_BASE_URL` is unset
- **THEN** the command exits 3, stdout has `"outcome":"error"`, and stderr names the missing variable
