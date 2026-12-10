# parent-arms Specification

## Purpose

The arms where headless Claude Code is the parent agent: `parent`, which must get the work done
by delegating to lakeija, and `parent-alone`, which does the work itself. This covers how the
parent is started, what it may do, the shim between the parent and lakeija, and what is measured
on both sides.

## Requirements

### Requirement: Starting the parent

For an attempt of a parent arm, the harness SHALL copy the task and run its setup as for the
other arms. It SHALL then run the Claude CLI (`--claude-bin`, default `claude` on the `PATH`)
in the attempt's copy, in print mode with streamed JSON output and the model from
`--parent-model` (default `sonnet`). The prompt SHALL go on stdin: the arm's instructions, then
the task's brief.

#### Scenario: What the CLI is given

- **WHEN** a parent-arm attempt runs with a fake `claude` that records its arguments, working directory and stdin, and prints a canned result
- **THEN** the arguments hold print mode, the streamed JSON output and the model `sonnet`, the working directory is the attempt's copy, and stdin ends with the brief

### Requirement: The parent runs clean

The CLI SHALL run with:
- no session persistence;
- no user, project or local settings files, MCP servers, plugins, hooks, skills or `CLAUDE.md`;
- file tools confined to the copy;
- every permission prompt denied, not asked;
- `--max-budget-usd` when `--parent-max-budget-usd` is given.

#### Scenario: Clean settings

- **WHEN** a parent attempt runs with the recording fake `claude` and `--parent-max-budget-usd 0.5`
- **THEN** its arguments turn off session persistence, settings files and MCP servers, confine the file tools, deny prompts, and pass a money budget of 0.5

### Requirement: The parent's environment and time limit

The CLI's environment SHALL be the harness's without any `LAKEIJA_` variable, with the attempt's
own `bin/` first on the `PATH`. The harness SHALL kill the CLI and everything it started after
`--parent-timeout-secs` (default 3600).

#### Scenario: No lakeija settings for the parent

- **WHEN** the harness runs with `LAKEIJA_API_KEY=sk-test` and the recording fake `claude` saves its environment
- **THEN** the saved environment holds no `LAKEIJA_` variable and no `sk-test`

#### Scenario: A parent that hangs

- **WHEN** the fake `claude` sleeps past a `--parent-timeout-secs` of 1
- **THEN** the attempt ends within a few seconds with outcome `budget_exhausted` and a reason naming the parent's time limit, the check still runs, and the fake's process is gone

### Requirement: The parent arm's tools

In the `parent` arm the CLI SHALL be given only the tools `Bash`, `Read`, `Glob` and `Grep`,
with `Bash` allowed only for commands starting `lakeija run`, `lakeija resume` and `test-python`.

#### Scenario: The parent's tools

- **WHEN** a `parent` attempt runs with the recording fake `claude`
- **THEN** its arguments name the tools `Bash`, `Read`, `Glob` and `Grep` and no edit or write tool, and allow `Bash` only for `lakeija run`, `lakeija resume` and `test-python`

### Requirement: The parent arm's instructions

In the `parent` arm the instructions SHALL tell the parent to:
- get the work done by delegating it to lakeija with `lakeija run --dir . <brief>`, and not to
  write the solution itself;
- check the result with `test-python`;
- use `lakeija resume <session> <message>` to answer an `ask`, or to send lakeija back when the
  result is not good enough;
- stay within the delegation limit, which the instructions state.

#### Scenario: The limit is in the instructions

- **WHEN** a `parent` attempt runs with `--max-delegations 3` and the recording fake `claude`
- **THEN** its stdin names `lakeija run`, `lakeija resume`, `test-python` and the limit 3 before the brief

### Requirement: The parent-alone arm

In the `parent-alone` arm, the CLI SHALL be given the tools `Bash`, `Read`, `Edit`, `Write`,
`Glob` and `Grep`, with `Bash` allowed only for commands starting `test-python`, and no `lakeija`
on the `PATH`. The instructions SHALL tell it to do the work itself and check it with
`test-python`.

#### Scenario: No lakeija for parent-alone

- **WHEN** a `parent-alone` attempt runs with the recording fake `claude`, which runs `lakeija run --dir . hi`
- **THEN** that command is not found, and the arguments name the `Edit` and `Write` tools

### Requirement: The parent's commands

The attempt's `bin/` SHALL hold `test-python` in both parent arms. It runs `lakeija-evals
sandbox-test python` with the caller's arguments in the caller's working directory. In the
`parent` arm, `bin/` SHALL also hold `lakeija`, the delegation shim.

#### Scenario: test-python for the parent

- **WHEN** the fake `claude` runs `test-python` in a copy whose tests pass
- **THEN** it exits 0 with pytest's report

### Requirement: The shim runs lakeija

The shim SHALL accept only `lakeija run` and `lakeija resume`, and exit 2 with a usage message
for anything else, or for a `--dir` outside the attempt's copy. It SHALL run the real `lakeija`
(`--lakeija-bin`, default the `lakeija` next to the `lakeija-evals` program, else the one on the
`PATH`). It SHALL pass on the caller's arguments, stdin and working directory, and pass back
lakeija's stdout, stderr and exit code.

#### Scenario: Not a delegation

- **WHEN** the fake `claude` runs `lakeija sessions list`
- **THEN** the shim exits 2 and lakeija does not run

### Requirement: What lakeija gets through the shim

The shim SHALL run lakeija with:
- the harness's `LAKEIJA_` model settings, which reach the shim through a file that only the
  harness's user can read and that is outside the copy;
- the run's budget overrides, as lakeija's budget variables;
- `XDG_STATE_HOME` set to a directory of the attempt, so that the attempt's sessions are kept
  apart.

#### Scenario: Run, then resume through the shim

- **WHEN** in a parent attempt with `LAKEIJA_MODEL=small` and `LAKEIJA_API_KEY=sk-test` in the harness's environment, a fake `claude` runs `lakeija run --dir . write x.txt` and then `lakeija resume <session> again`, with `--lakeija-bin` a fake that records its arguments and environment and prints a canned result
- **THEN** the fake lakeija ran twice, with `run` and then `resume`
- **AND** both times it had `LAKEIJA_MODEL=small`, `LAKEIJA_API_KEY=sk-test` and an `XDG_STATE_HOME` under the attempt's state directory

### Requirement: The delegation limit

The shim SHALL count the calls. Once `--max-delegations` calls (default 5) have run, a further
call SHALL not start lakeija. It SHALL print a JSON result with outcome `budget_exhausted` and a
reason naming the limit, and exit 5.

#### Scenario: Over the limit

- **WHEN** `--max-delegations 1` is given and the fake `claude` runs `lakeija run` twice
- **THEN** the second call exits 5 with outcome `budget_exhausted` naming the limit, and lakeija ran once

### Requirement: The delegation log

Each call of the shim SHALL append to the attempt's delegation log:
- its kind (`run` or `resume`);
- its exit code;
- its wall time;
- lakeija's JSON result.

#### Scenario: The log of two calls

- **WHEN** the fake `claude` runs `lakeija run` and then `lakeija resume` through the shim
- **THEN** the delegation log has a `run` and a `resume` line, each with its exit code, wall time and the fake's canned result

### Requirement: The parent's outcome

The attempt's outcome SHALL come from the CLI's final `result` event:
- `done` on success with no error, with the start of the parent's final text as the reason;
- `budget_exhausted` when the CLI stopped at its money budget, or the harness killed it at the
  time limit;
- `failed` otherwise, with the CLI's error kind as the reason.

A CLI that cannot be started, or that has no parsable `result` event, SHALL make the attempt a
harness error naming the problem.

#### Scenario: A successful parent

- **WHEN** the fake `claude` prints a `result` event with subtype `success` and `is_error` false, and the check passes
- **THEN** the attempt's outcome is `done` and it passes

#### Scenario: Garbage output

- **WHEN** the fake `claude` prints `not json` and exits 0
- **THEN** the attempt is a harness error naming the parent's output

### Requirement: What is measured from the parent

A parent-arm attempt's record SHALL hold the parent's side, taken from the final `result` event:
- the model names in its per-model usage;
- input, output, cache-read and cache-creation tokens, summed over those models;
- the cost in USD, the parent's turns and the number of permission denials.

It SHALL also hold the parent's wall time, as the harness measured it.

#### Scenario: Canned usage

- **WHEN** the fake `claude`'s result reports two models with 10 and 5 input tokens, 3 and 2 output tokens, 100 cache-read and 50 cache-creation tokens in all, and a cost of 0.25
- **THEN** the record has parent input 15, output 5, cache read 100, cache creation 50 and cost 0.25

### Requirement: The parent's transcript

The attempt SHALL keep the CLI's `assistant`, `user` and `result` events as
`transcripts/<task>.<arm>.<n>.parent.jsonl`, and drop every other event.

#### Scenario: System events are dropped

- **WHEN** the fake `claude` prints a `system` event, an `assistant` event and a `result` event
- **THEN** the parent transcript holds the `assistant` and `result` events and no `system` event

### Requirement: What is measured from lakeija under a parent

In the `parent` arm the record's lakeija side SHALL be summed over every call in the delegation
log that ran lakeija: invocations, refused calls, turns, input and output tokens, and wall time.
It SHALL also hold the last lakeija outcome. The command numbers SHALL come from the final
`messages.jsonl` of each session the attempt made. In `parent-alone` the lakeija side SHALL be
zero.

#### Scenario: Two delegations summed

- **WHEN** a parent attempt makes a `run` that reports 2 turns and 100/20 tokens and a `resume` that reports 1 turn and 150/10 tokens
- **THEN** the record has 2 invocations, 3 turns, 250 input and 30 output lakeija tokens

### Requirement: Patch numbers under a parent

In the `parent` arm the record SHALL count lakeija's patch calls and failed patch calls from the
same transcripts. A patch call is a `bash` call whose command starts with `apply-patch`,
`apply_patch` or `git apply`, and it failed when its exit code is not 0. Recoveries, fuzzy hunks
and formats SHALL be left out for this arm, and the summary SHALL show them as `-`.

#### Scenario: Patch calls from a transcript

- **WHEN** a session's transcript holds an `apply-patch` call that exited 1, a `git apply` call that exited 0, and an `echo apply-patch` call
- **THEN** the record has 2 patch calls and 1 failed patch call, and no recoveries or fuzzy numbers

### Requirement: Did the parent do the work itself

In the `parent` arm the record SHALL hold the number of delegations that ended with lakeija's
outcome `done`. It SHALL also say whether the copy changed outside every lakeija call. For that,
the shim SHALL record a digest of the copy's files before and after each call, and the harness
SHALL compare these digests with the copy at the start and at the end of the parent's run. The
number of permission denials SHALL be kept, as for every parent arm.

#### Scenario: A write by the parent is seen

- **WHEN** a fake `claude` makes one delegation that changes nothing, then writes the solution file itself, and its result reports one denied `Write`
- **THEN** the record has 1 delegation, 0 successful delegations, the parent's change marked, and 1 permission denial

#### Scenario: Only lakeija wrote

- **WHEN** the fake `claude` runs `lakeija run` through the shim and the fake lakeija writes the solution file
- **THEN** the record has 1 successful delegation and no change by the parent

### Requirement: lakeija's transcripts under a parent

The final `messages.jsonl` of each session a `parent` attempt made SHALL be kept as
`transcripts/<task>.parent.<n>.lakeija.<k>.jsonl`, numbered in the order the sessions were made.

#### Scenario: One session kept

- **WHEN** a parent attempt's only session ends with a canned `messages.jsonl`
- **THEN** `transcripts/<task>.parent.1.lakeija.1.jsonl` holds that file's lines

### Requirement: Parent options

`lakeija-evals run` SHALL take:
- `--parent-model <name>`, default `sonnet`;
- `--max-delegations <n>`, default 5;
- `--parent-timeout-secs <n>`, default 3600;
- `--parent-max-budget-usd <x>`, none by default;
- `--claude-bin <path>`;
- `--lakeija-bin <path>`.

#### Scenario: Another parent model

- **WHEN** `--arm parent-alone --parent-model opus` runs with the recording fake `claude`
- **THEN** the fake gets the model `opus`

### Requirement: The parent arms need the CLI

When a parent arm is selected, `lakeija-evals run` SHALL first run the Claude CLI with
`--version`. If that fails, it SHALL exit 2 naming the problem before any attempt. When the
`parent` arm is selected, the real `lakeija` SHALL also be found first, or the run exits 2
naming it.

#### Scenario: No claude

- **WHEN** `--arm parent-alone` is given and `--claude-bin` names a program that does not exist
- **THEN** the run exits 2 naming it, and no task is set up
