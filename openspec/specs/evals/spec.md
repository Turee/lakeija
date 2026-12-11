# evals Specification

## Purpose

The eval harness in `lakeija-evals`. It runs coding tasks through lakeija's virtual shell and
through a jailed real bash, with the same model and loop, and reports pass rates, costs, failing
commands and patch failures.

## Requirements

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

### Requirement: Loading the task set

The task set SHALL be every task directory under the tasks directory (default: the crate's
`tasks/`), in name order. A malformed task SHALL be an error naming the task and the problem, and
the run SHALL make no attempt. Malformed means a missing file, an unknown key, an unparsable
`task.json`, or `expect: done` without `solution.sh`.

#### Scenario: Tasks load in name order

- **WHEN** the tasks directory holds valid tasks `b-task` and `a-task`
- **THEN** the task set is `a-task`, then `b-task`

#### Scenario: A malformed task stops the run

- **WHEN** a task's `task.json` holds the key `expected`
- **THEN** `lakeija-evals run` exits 2 before any model request, and stderr names the task and the key `expected`

### Requirement: Every task proves itself

Every shipped task SHALL be checked without a model, as part of `cargo test`. For a task
expecting `done`, its check SHALL fail on the fixture after setup alone and pass after its
`solution.sh` has run there. For a task expecting `ask`, its check SHALL pass on the untouched
fixture. Each case is given the outcome the task expects.

#### Scenario: A solved task passes

- **WHEN** the self-test copies a `done` task, runs `setup.sh`, then `solution.sh`, then `check.sh` with outcome `done`
- **THEN** the check exits 0

#### Scenario: An unsolved task fails

- **WHEN** the self-test runs the same task's `check.sh` after `setup.sh` alone, with outcome `done`
- **THEN** the check exits non-zero

### Requirement: Each attempt runs on a fresh copy

Each attempt SHALL copy the task's `project/` to a new temporary directory, run `setup.sh` there
if the task has one, then run the agent with that copy as the project directory and `brief.md`
as the brief. `solution.sh`, `check.sh` and `task.json` SHALL never be in the copy. The copy
SHALL be removed after the check unless `--keep` is given. A failing setup SHALL make the attempt
a harness error naming the task and setup's stderr, with no model request.

#### Scenario: Attempts do not share files

- **WHEN** one attempt of a task writes `notes.txt` and a second attempt of the same task lists its project
- **THEN** the second attempt's project has no `notes.txt`

### Requirement: Reproducible setup

`setup.sh` SHALL run with the host's bash, in the copy, with a fixed git author, committer and
dates in its environment and `main` as the default branch, so that the commit ids are the same
on every attempt and host.

#### Scenario: Setup history is reproducible

- **WHEN** two attempts of a task whose setup makes three commits run `git log --format=%H`
- **THEN** both see the same three commit ids

### Requirement: The lakeija arm

The `lakeija` arm SHALL run each attempt through `lakeija_agent::run` as `lakeija run` does: with
the bashkit shell, and the registered commands and budgets of the copy's `lakeija.json`, loaded
with `lakeija-config`. The task's `budgets` SHALL override the budgets of the config files.

#### Scenario: A registered command is available

- **WHEN** a task's `lakeija.json` registers `tests` and a scripted model runs `tests` in the lakeija arm
- **THEN** the registered command runs in the copy and its output reaches the model

### Requirement: The baseline arm

The `baseline` arm SHALL run each attempt through the same `lakeija_agent::run`, with the same
model client, budgets and host commands as the lakeija arm. It SHALL supply a shell factory whose
shell is a real `bash` in a bubblewrap jail, started per attempt. The prompt's shell description
SHALL say it is a real bash in a sandbox with no network.

#### Scenario: Same commands in both arms

- **WHEN** a scripted model runs `apply-patch` with an Add File patch and then `finish done added`, once per arm
- **THEN** both attempts pass and the file exists in both copies

### Requirement: The baseline never runs unjailed

When the baseline arm is selected, explicitly or by default, `lakeija-evals run` SHALL first set
up a test jail. If that fails, it SHALL refuse with a plain message naming bwrap's error and exit
2, before any attempt of either arm. A jail that fails later, in one attempt, SHALL make that
attempt a harness error. The baseline SHALL never run a command outside the jail.

#### Scenario: No jail on this host

- **WHEN** `bwrap` cannot set up a jail and `lakeija-evals run --arm baseline` runs
- **THEN** it exits 2 with a message naming bwrap's error, and no task is set up

#### Scenario: The lakeija arm alone needs no jail

- **WHEN** `bwrap` cannot set up a jail and `lakeija-evals run --arm lakeija` runs
- **THEN** the attempts run as usual

### Requirement: What the baseline may do

The baseline shell SHALL start in `/work`, the attempt's copy, which it may read and write. It
SHALL have a private writable `/tmp`. It SHALL see read-only `/usr`, `/bin`, `/sbin`, `/lib`,
`/lib64`, `/etc` and, where they exist, `/nix/store` and `/run/current-system`. It may run any
program found there. `/task/brief.md` and `/task/budget` SHALL hold the same text as in the
lakeija arm, with `/task/budget` rewritten before each command.

#### Scenario: Writes reach the copy

- **WHEN** the baseline shell runs `cd src && printf 'a\n' > new.txt`
- **THEN** `src/new.txt` exists in the copy with content `a`

#### Scenario: The brief is there

- **WHEN** the baseline shell runs `cat /task/brief.md`
- **THEN** stdout is the task's brief

### Requirement: What the baseline may not do

The baseline shell SHALL NOT reach the network, see the home directory or other host paths, or
see host processes. It SHALL NOT write `/work/.git`, `/work/lakeija.json` or `/task`. Its
environment SHALL hold only `PATH`, `HOME=/tmp`, `LANG`, `TERM=dumb` and the bridge's own
variables, never the harness's. Nothing it starts SHALL outlive the attempt.

#### Scenario: No network, no home

- **WHEN** the baseline shell runs `ls` on the harness's home path written literally, and `bash -c 'exec 3<>/dev/tcp/1.1.1.1/80'`
- **THEN** both exit non-zero

#### Scenario: .git stays read-only

- **WHEN** the baseline shell runs `echo x >> .git/config` in a copy with a `.git` directory
- **THEN** the exit code is not 0 and `.git/config` in the copy is unchanged

#### Scenario: No key in the environment

- **WHEN** the harness runs with `LAKEIJA_API_KEY` set and the baseline shell runs `env`
- **THEN** stdout holds no `LAKEIJA_` variable

### Requirement: Baseline state persists

The baseline shell SHALL keep its working directory, variables and functions from one command to
the next. Each command SHALL run with stdin from `/dev/null`, with stdout and stderr kept apart
and cut to the output budget as in the lakeija arm.

#### Scenario: State persists

- **WHEN** the baseline shell runs `cd src; X=1`, then `echo "$PWD $X"`
- **THEN** the second command prints `/work/src 1`

### Requirement: A lost baseline shell restarts

A baseline shell is lost when a command runs past the command timeout or the deadline, or exits
the shell. Then the baseline SHALL kill the jail and everything in it. The command's answer SHALL
hold what it had written, with exit code 124 for a timeout and otherwise the shell's own code. A
stderr note SHALL say the shell was restarted in `/work` and its state lost. The next command
SHALL run in a new jail.

#### Scenario: A timeout restarts the shell

- **WHEN** the command timeout is 1 second and the baseline shell runs `X=1; sleep 30`, then `echo "${X:-unset} $PWD"`
- **THEN** the first returns within a few seconds with exit code 124 and the restart note on stderr
- **AND** the second prints `unset /work`

#### Scenario: exit restarts the shell

- **WHEN** the baseline shell runs `exit 3`, then `pwd`
- **THEN** the first returns exit code 3 with the restart note, and the second prints `/work`

### Requirement: The command bridge

In the baseline, each host command of the run SHALL be an executable first on the `PATH`. It
SHALL call that host command in the harness with its arguments, the caller's working directory,
the copy as its files (`.git` and `lakeija.json` read-only), and stdin when stdin is a pipe or a
regular file. It then writes the command's stdout and stderr and exits with its code.

#### Scenario: apply-patch through the bridge

- **WHEN** the baseline shell runs `cd src && apply-patch` with an Update File patch on `a.txt` in a here-doc
- **THEN** `src/a.txt` in the copy holds the change and the exit code is 0

#### Scenario: A registered command in a pipe

- **WHEN** a task registers `tests` printing `2 passed` and the baseline shell runs `tests | grep -c passed`
- **THEN** stdout is `1`

### Requirement: finish through the bridge

A host command that ends the script, such as `finish`, SHALL stop the rest of the model's command
in the baseline. The output written before it SHALL be kept.

#### Scenario: finish stops the script

- **WHEN** a scripted model in the baseline runs `echo before; finish done ok; echo after`
- **THEN** the run's outcome is `done` with reason `ok`, and the command's output holds `before` and not `after`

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

### Requirement: What an attempt measures

Each attempt SHALL record:
- the task, arm, attempt number, the model's name, outcome, reason, expected outcome and pass;
- the check's output;
- turns, input and output tokens, and wall time.

From the transcript it SHALL also record:
- the number of `bash` calls;
- the number that exited non-zero;
- the number that answered exit 127 or "command not found";
- for each failed call, its first word and the first line of its stderr.

#### Scenario: Not-found commands are counted

- **WHEN** a scripted model runs `rev x`, which answers `command not found` with exit 127, then `true`, then `finish done ok`
- **THEN** the record has 3 commands, 1 failed, 1 not found, and a failure `rev` with its stderr line

### Requirement: Patch failures and recoveries

In both arms the harness SHALL record each call of `apply-patch`, `apply_patch` or `git apply`:
its exit code, first stderr line on a failure, the files named (by apply-patch's parser), format
(`git-diff`, `envelope`, `none`), name, and fuzzy hunks (its `fuzzy` lines). A failed call SHALL
count as recovered when a later call succeeds on a file it named. Each attempt SHALL record
calls, failures, recoveries, fuzzy hunks and failure lines, in total and per format.

#### Scenario: A failed patch then a good one

- **WHEN** a scripted model's first `apply-patch` on `a.txt` names a context line that is not in the file, and its second on `a.txt` applies
- **THEN** the record has 2 patch calls, 1 failure, 1 recovered

#### Scenario: Formats and names are told apart

- **WHEN** a scripted model runs an envelope `apply-patch` on `a.txt` that fails, then `git apply` with a git diff on `a.txt` that applies
- **THEN** the record has 2 patch calls, 1 failure, 1 recovered; the first call is `envelope` via `apply-patch`, the second `git-diff` via `git apply`; and the per-format counts are 1 call and 1 failure for `envelope`, and 1 call for `git-diff`

#### Scenario: Fuzzy hunks are counted

- **WHEN** a scripted model's `apply-patch` applies a git diff with one hunk through the one-context-line-off tolerance
- **THEN** the record has 1 patch call with 1 fuzzy hunk, and the `git-diff` counts show 1 fuzzy hunk

#### Scenario: git apply in the baseline arm

- **WHEN** a scripted model in the baseline arm runs `git apply` with a git diff that applies, through the bridge
- **THEN** the record has 1 patch call, format `git-diff`, via `git apply`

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

### Requirement: The results directory

A run SHALL write `results.jsonl` to its output directory, one JSON object per attempt with the
fields of the two measurement requirements, appended as each attempt ends. It SHALL also write
`transcripts/<task>.<arm>.<n>.jsonl`, in lakeija's message format, and `summary.json` and
`summary.md` at the end. No endpoint, API key or header SHALL be written to any of these files.

#### Scenario: The key and the endpoint stay out

- **WHEN** a run's model has the API key `sk-test-123` and the base URL `http://fake-endpoint.invalid/v1`
- **THEN** no file in the output directory contains `sk-test-123` or `fake-endpoint.invalid`

### Requirement: The summary

The summary SHALL hold:
- passes over attempts, per task, model and arm;
- per model and arm:
  - the pass rate;
  - the mean turns, tokens and wall time;
  - patch calls, with the failure and recovery rates and fuzzy hunks, in total and per patch
    format;
  - not-found commands per attempt;
  - the ten most frequent failures by first word and stderr line.

`summary.md` SHALL show it as Markdown tables.

#### Scenario: Totals per arm

- **WHEN** a run of one model has two lakeija attempts, one passed, and two baseline attempts, both passed
- **THEN** the totals show a 50% pass rate for lakeija and 100% for baseline

#### Scenario: Patch numbers per format

- **WHEN** a run's attempts made 3 `git-diff` patch calls with 1 failure and 2 `envelope` calls with 2 failures, 1 recovered
- **THEN** the summary shows for `git-diff` 3 calls and a 33% failure rate, and for `envelope` 2 calls, a 100% failure rate and a 50% recovery rate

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

### Requirement: lakeija-evals report

`lakeija-evals report <dir>...` SHALL rebuild the summary from the `results.jsonl` of one or more
result directories and print it, and write it with `--out <dir>`, so that runs of different
models compare in one table.

#### Scenario: Two models in one table

- **WHEN** `lakeija-evals report` is given a directory of a run with model `small` and one with model `large`
- **THEN** the pass-rate table has rows or columns for both models and both arms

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
