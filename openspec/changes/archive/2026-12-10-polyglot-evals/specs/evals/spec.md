## MODIFIED Requirements

### Requirement: A task is a directory

A task SHALL be a directory whose name is the task's name, holding:
- `task.json` with `expect` (`done` or `ask`, default `done`), optional `budgets`
  (`max_turns`, `max_tokens`, `max_wall_time_secs`, `command_timeout_secs`), optional
  `check_timeout_secs`, and no other key;
- `brief.md`;
- `project/`, the fixture, which may hold a `lakeija.json`;
- `check.sh`;
- `setup.sh`, optional;
- `solution.sh`, required when `expect` is `done`.

#### Scenario: A minimal task

- **WHEN** a directory `a-task` holds `task.json` `{}`, `brief.md`, `project/`, `check.sh` and `solution.sh`
- **THEN** it loads as task `a-task` expecting `done`, with no budgets of its own and a check timeout of 60 seconds

### Requirement: Pass or fail

After the run, the attempt SHALL run `check.sh` with the host's bash, in the copy, with the
task's check timeout and the variables `LAKEIJA_EVAL_OUTCOME`, `LAKEIJA_EVAL_REASON` and
`LAKEIJA_EVAL_TASK` (the task directory). An attempt SHALL pass only when the run's outcome
equals the task's `expect` and the check exits 0. The last 2000 bytes of the check's output SHALL
be kept in the record.

#### Scenario: Right tree, wrong outcome

- **WHEN** a `done` task's check would pass but the run ends with `failed`
- **THEN** the attempt does not pass

#### Scenario: An ask task

- **WHEN** a task expects `ask`, the run ends with `ask` and the project is unchanged
- **THEN** the attempt passes

### Requirement: lakeija-evals run options

`lakeija-evals run` SHALL take these options:
- `--tasks <dir>`;
- `--task <name>`, repeatable, where an unknown name exits 2;
- `--arm lakeija|baseline|parent|parent-alone`, repeatable, `lakeija` and `baseline` by default;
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

### Requirement: lakeija-evals run model and exit codes

`lakeija-evals run` SHALL load the model as `lakeija run` does, with env over the home config,
and `--model` replacing only the model's name. When a selected arm runs lakeija (`lakeija`,
`baseline` or `parent`), a missing model setting SHALL exit 2 before any attempt, naming what is
missing. The run SHALL exit 0 when every attempt ran, whether it passed or not, and 1 when any
attempt was a harness error (setup, jail, check timeout, parent CLI).

#### Scenario: No model configured

- **WHEN** `lakeija-evals run` runs with no model in the env or the home config
- **THEN** it exits 2 and stderr names the missing setting, before any task is set up

#### Scenario: parent-alone needs no lakeija model

- **WHEN** `lakeija-evals run --arm parent-alone` runs with no lakeija model configured and a fake `claude`
- **THEN** the attempts run

### Requirement: The summary says what it was made with

The summary, in both files, SHALL open with the arms, model names and repeats per task, and the
host's tools: `bash --version` first line, whether `python3` and `perl` are on the jail's `PATH`,
and `bwrap --version`. When a parent arm ran, it SHALL also name the parent model, the Claude
CLI's `--version`, the delegation limit and the budget overrides. It SHALL never contain a base
URL, key or host name.

#### Scenario: What it was made with

- **WHEN** a run with model `small`, both arms and `--repeat 2` ends
- **THEN** the summary names model `small`, arms `lakeija` and `baseline`, 2 repeats and the host's bash version

#### Scenario: A parent run says how it was made

- **WHEN** a run with `--arm parent --parent-model sonnet --max-delegations 3` ends with a fake `claude` whose `--version` prints `9.9.9 (Claude Code)`
- **THEN** the summary names `sonnet`, `9.9.9 (Claude Code)` and the limit 3

## ADDED Requirements

### Requirement: A task's check timeout and own files

A task's check timeout SHALL be its `check_timeout_secs`, a positive integer, or 60 seconds when
it has none. The self-test SHALL use the same timeout. A task directory MAY hold other files and
directories, for its scripts to use.

#### Scenario: A task with its own check timeout and files

- **WHEN** a task's `task.json` is `{"check_timeout_secs": 240}` and it also holds a directory `exercise/`
- **THEN** it loads with a check timeout of 240 seconds

#### Scenario: A slow check within its own timeout

- **WHEN** a task with `check_timeout_secs` 5 has a check that sleeps 2 seconds and exits 0 after a `done` run
- **THEN** the attempt passes and is not a harness error

### Requirement: Whose numbers a record holds

A record's model SHALL be lakeija's model in the arms that run lakeija, and the parent's model in
`parent-alone`. A record's turns, tokens, wall time and command numbers SHALL be lakeija's: in
`parent` summed over its invocations, and zero in `parent-alone`. In the parent arms the outcome
SHALL be the parent's.

#### Scenario: A parent-alone record

- **WHEN** a `parent-alone` attempt with parent model `sonnet` ends
- **THEN** its record names model `sonnet` and has zero lakeija turns and tokens

### Requirement: Older results still read

A `results.jsonl` line written before the parent arms existed SHALL still be read, with zero
parent numbers.

#### Scenario: An old line

- **WHEN** `lakeija-evals report` reads a `results.jsonl` line without parent fields
- **THEN** the line is read with zero parent numbers and counted in the summary

### Requirement: The summary of the parent arms

For the arms with a parent, the summary SHALL also hold, per model and arm:
- the parent's input, output, cache-read and cache-creation tokens and cost, in total and per
  attempt;
- the parent's mean turns and wall time, and the mean lakeija invocations;
- a token table with, for each side (parent and lakeija), the total, the mean per attempt and
  the mean per passed attempt;
- the passed attempts with no successful delegation, and the attempts where the parent changed
  the copy itself.

#### Scenario: Both sides' tokens

- **WHEN** a run has two `parent` attempts with parent input tokens 1000 and 3000, lakeija input tokens 500 and 700, cost 0.10 and 0.30, one passed
- **THEN** the summary shows for `parent` 4000 parent input tokens in total, 2000 per attempt and 4000 per passed attempt, a total cost of 0.40, and 1200 lakeija input tokens in total, 600 per attempt and 1200 per passed attempt

### Requirement: Budget overrides

`lakeija-evals run` SHALL take `--max-turns`, `--max-tokens`, `--max-wall-time-secs` and
`--command-timeout-secs`. Each SHALL replace the matching budget of every task, of the config
files and of the defaults, in every arm that runs lakeija. In the `parent` arm they SHALL reach
each lakeija invocation.

#### Scenario: A turn limit for every task

- **WHEN** a task's `task.json` sets `max_turns` 50 and `lakeija-evals run --max-turns 2` runs it with a scripted model that never finishes
- **THEN** the attempt ends `budget_exhausted` after 2 turns

### Requirement: Resuming a run

`lakeija-evals run --resume` SHALL require `--out <dir>` with a `results.jsonl`. It SHALL skip
every planned attempt (task, arm, attempt number) that the file already records, except a
harness error, which runs again. It SHALL append the new records, and build the summary from the
last record of each attempt. A plan whose model differs from the one the directory was started
with SHALL exit 2 naming both models.

#### Scenario: An interrupted run continues

- **WHEN** a run of 2 tasks with `--repeat 2` is stopped after 3 attempts were recorded, and the same command runs again with `--resume`
- **THEN** only the fourth attempt runs, and the summary counts 4 attempts

#### Scenario: A harness error runs again

- **WHEN** `results.jsonl` records attempt 1 of a task as a harness error and `--resume` runs
- **THEN** that attempt runs again, and the summary counts only its new record

### Requirement: Scripts can call the harness

`setup.sh`, `solution.sh` and `check.sh` SHALL get `LAKEIJA_EVALS_BIN`, the absolute path of
the `lakeija-evals` program running them, in their environment.

#### Scenario: The check finds the harness

- **WHEN** a task's `check.sh` runs `"$LAKEIJA_EVALS_BIN" --version`
- **THEN** it exits 0

### Requirement: lakeija-evals prove

`lakeija-evals prove [--tasks <dir>] [--task <name>]...` SHALL run the self-test of every
selected task, without a model. It SHALL print one line per task saying whether it proved itself,
and exit 0 when all did and 1 otherwise.

#### Scenario: A task whose check passes on the stub

- **WHEN** `prove` runs on a task whose `check.sh` is `exit 0`
- **THEN** its line says the check passes before the solution, and the command exits 1
