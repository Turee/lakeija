## Purpose

The `lakeija` command: runs the agent on the current project for a person or a parent agent,
with a machine-readable result on stdout and progress on stderr.

## ADDED Requirements

### Requirement: lakeija run

`lakeija run <task>` SHALL run the agent loop on the current directory (or `--dir <path>`) with
the task given as arguments, or read from stdin when the task is `-`. `--model <name>` SHALL
choose the configured model and `--max-turns <n>` SHALL set the turn budget.

#### Scenario: A task end to end

- **WHEN** a scripted OpenAI-style endpoint first asks for `bash` with `echo hi > x.txt` and then `finish done wrote x.txt`, and `lakeija run "write x.txt"` runs in a project directory
- **THEN** `x.txt` exists in the project with `hi`, and the command exits 0

#### Scenario: Task from stdin

- **WHEN** `echo "write x.txt" | lakeija run -` runs
- **THEN** the first user message sent to the model is `write x.txt`

### Requirement: Result on stdout

When the run ends, the CLI SHALL print exactly one JSON object on stdout with `outcome`,
`reason`, `turns` and `usage` (input and output tokens), and nothing else on stdout.

#### Scenario: Result shape

- **WHEN** a run ends with `finish blocked need credentials`
- **THEN** stdout is one JSON object with `"outcome":"blocked"` and `"reason":"need credentials"`

### Requirement: Progress on stderr

The CLI SHALL write progress to stderr while the run goes on: each command the model runs, its
exit code, and the model's text.

#### Scenario: Following a run

- **WHEN** the model runs `ls`
- **THEN** stderr shows the command `ls` and its exit code

### Requirement: Exit codes

The CLI SHALL exit 0 for outcome `done`; 1 for `failed`, `blocked`, `ask` and
`budget_exhausted`; 2 for a usage error; and 3 for outcome `error` or a configuration error.
A configuration error SHALL still print a JSON result with outcome `error` on stdout.

#### Scenario: Not done

- **WHEN** a run ends with `finish ask which branch?`
- **THEN** the command exits 1 and stdout has `"outcome":"ask"`

#### Scenario: Not configured

- **WHEN** no model is configured
- **THEN** the command exits 3, stdout has `"outcome":"error"`, and stderr says how to configure a model

### Requirement: lakeija config schema

`lakeija config schema` SHALL print the JSON Schema of `config.json` on stdout.

#### Scenario: Print the schema

- **WHEN** `lakeija config schema` runs
- **THEN** stdout is a JSON Schema document and the command exits 0
