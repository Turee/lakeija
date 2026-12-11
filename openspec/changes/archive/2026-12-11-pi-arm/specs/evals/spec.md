## MODIFIED Requirements

### Requirement: lakeija-evals run options

`lakeija-evals run` SHALL take these options:
- `--tasks <dir>`;
- `--task <name>`, repeatable, where an unknown name exits 2;
- `--arm <name>`, repeatable, `lakeija` and `baseline` by default, where an unknown name
  exits 2;
- `--agent <dir>`, repeatable;
- `--repeat <n>`, default 3;
- `--jobs <n>`, default 1;
- `--model <name>`;
- `--out <dir>`, default `evals-out/<UTC time>`;
- `--keep`.

It SHALL print one line per finished attempt to stderr, and the summary to stdout.

#### Scenario: One task, one arm

- **WHEN** a test runs `lakeija-evals run --task a-task --arm lakeija --repeat 2` with the model injected as a scripted fake
- **THEN** two attempts run, `results.jsonl` holds two lines with arm `lakeija`, and the exit code is 0

#### Scenario: The parent arms are opt-in

- **WHEN** `lakeija-evals run` runs without `--arm`
- **THEN** only the `lakeija` and `baseline` arms run, and the Claude CLI is never started

#### Scenario: The agent arms are opt-in

- **WHEN** `lakeija-evals run --agent <dir>` runs without `--arm`
- **THEN** only the `lakeija` and `baseline` arms run, and no adapter script runs

#### Scenario: An unknown arm

- **WHEN** `lakeija-evals run --arm nosuch` runs
- **THEN** it exits 2 naming `nosuch`, before any task is set up

### Requirement: lakeija-evals run model and exit codes

`lakeija-evals run` SHALL load the model as `lakeija run` does, with env over the home config,
and `--model` replacing only the model's name. When a selected arm runs lakeija (`lakeija`,
`baseline` or `parent`) or is an agent arm, a missing model setting SHALL exit 2 before any
attempt, naming what is missing. The run SHALL exit 0 when every attempt ran, whether it passed
or not, and 1 when any attempt was a harness error (setup, jail, check timeout, parent CLI,
adapter).

#### Scenario: No model configured

- **WHEN** `lakeija-evals run` runs with no model in the env or the home config
- **THEN** it exits 2 and stderr names the missing setting, before any task is set up

#### Scenario: parent-alone needs no lakeija model

- **WHEN** `lakeija-evals run --arm parent-alone` runs with no lakeija model configured and a fake `claude`
- **THEN** the attempts run

#### Scenario: An agent arm needs the model

- **WHEN** `lakeija-evals run --arm pi` runs with no model in the env or the home config
- **THEN** it exits 2 naming the missing setting, and no adapter script runs

### Requirement: Whose numbers a record holds

A record's model SHALL be lakeija's model in the arms that run lakeija and in the agent arms,
and the parent's model in `parent-alone`. A record's turns, tokens, wall time and command
numbers SHALL be lakeija's: in `parent` summed over its invocations, and zero in
`parent-alone`. In an agent arm they SHALL be the outside agent's. In the parent arms the
outcome SHALL be the parent's.

#### Scenario: A parent-alone record

- **WHEN** a `parent-alone` attempt with parent model `sonnet` ends
- **THEN** its record names model `sonnet` and has zero lakeija turns and tokens

#### Scenario: An agent record

- **WHEN** a `pi` attempt with model `small` ends and its `usage` reports 3 turns and 900/120 tokens
- **THEN** its record names arm `pi` and model `small`, with 3 turns, 900 input and 120 output tokens

### Requirement: The summary says what it was made with

The summary, in both files, SHALL open with the arms, model names and repeats per task, and the
host's tools: `bash --version` first line, whether `python3` and `perl` are on the jail's `PATH`,
and `bwrap --version`. When a parent arm ran, it SHALL also name the parent model, the Claude
CLI's `--version`, the delegation limit and the budget overrides. For an agent arm it SHALL
name the version its probe printed. It SHALL never contain a base URL, key or host name.

#### Scenario: What it was made with

- **WHEN** a run with model `small`, both arms and `--repeat 2` ends
- **THEN** the summary names model `small`, arms `lakeija` and `baseline`, 2 repeats and the host's bash version

#### Scenario: A parent run says how it was made

- **WHEN** a run with `--arm parent --parent-model sonnet --max-delegations 3` ends with a fake `claude` whose `--version` prints `9.9.9 (Claude Code)`
- **THEN** the summary names `sonnet`, `9.9.9 (Claude Code)` and the limit 3

#### Scenario: An agent run says how it was made

- **WHEN** a run with `--arm fake` ends and the fake adapter's probe prints `fake-agent 0.1.0`
- **THEN** the summary names the arm `fake` with `fake-agent 0.1.0`
