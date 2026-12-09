# budgets Specification

## Purpose

The limits of one run - turns, tokens, wall time, and the timeout and output of each command -
with generous defaults for long runs by small models, how running out ends a run, and the
`/task/budget` file that shows the model what is left.

## Requirements

### Requirement: The budgets and their defaults

A run SHALL have five budgets, each configurable (see the `config` capability) and with these
defaults: turns 1000 (model requests), tokens 20,000,000 (input plus output tokens summed over
the run's replies), wall time 14,400 seconds (4 hours, from the start of the run), command
timeout 600 seconds (one shell call), and command output 30,000 bytes (one shell call's result).

#### Scenario: Defaults

- **WHEN** nothing sets a budget
- **THEN** the run uses 1000 turns, 20,000,000 tokens, 14,400 s of wall time, a 600 s command timeout and a 30,000-byte command output budget

### Requirement: Running out ends the run

Before each model request the loop SHALL check the turn and token budgets; when one is used up
the run SHALL end with outcome `budget_exhausted` and a reason naming that budget, its limit and
what was used. When the wall-time budget runs out the run SHALL end the same way at once, even
during a model request or a command: the request is dropped, and a running registered command's
processes are killed. A `finish` run before a budget is checked SHALL win. Only the harness sets
this outcome.

#### Scenario: Out of turns

- **WHEN** the turn budget is 3 and the model never calls `finish`
- **THEN** exactly 3 requests are made and the run ends with `budget_exhausted` and a reason naming the turn budget of 3

#### Scenario: Out of tokens

- **WHEN** the token budget is 1000 and each scripted reply reports 400 input and 200 output tokens
- **THEN** the run ends with `budget_exhausted` after the second request, with a reason naming the token budget, 1000 and 1200 used

#### Scenario: Out of wall time during a command

- **WHEN** the wall-time budget is 1 second and the model runs a registered command that sleeps 30 seconds
- **THEN** the run ends after about one second with `budget_exhausted`, a reason naming the wall-time budget, and the command's process is gone

#### Scenario: Out of wall time during a model request

- **WHEN** the wall-time budget is 1 second and the model takes 30 seconds to answer
- **THEN** the run ends after about one second with `budget_exhausted` naming the wall-time budget

#### Scenario: finish wins

- **WHEN** the turn budget is 1 and the first reply runs `finish done ok`
- **THEN** the run ends `done`

### Requirement: Command timeout and output budgets apply to every call

The command timeout budget SHALL be the virtual shell's per-call timeout, and the command output
budget SHALL be the size the shell cuts each call's result to. A registered command's own
`timeout_secs` and `output_budget_bytes` SHALL apply to its process inside that call.

#### Scenario: Shell timeout from config

- **WHEN** the command timeout budget is 1 second and the model runs `sleep 5`
- **THEN** the call returns exit code 124 and the run goes on

#### Scenario: Shell output from config

- **WHEN** the command output budget is 1000 bytes and the model runs `seq 1 100000`
- **THEN** the tool result is at most about 1,000 bytes and names the bytes cut

### Requirement: /task/budget

The shell SHALL show the read-only file `/task/budget`, computed each time it is read, with one
line per budget giving its limit, what is used and what is left at that moment: turns, tokens,
wall time (in seconds), and the command timeout and output budget (limits only). Writing to it
SHALL fail with a shell error and an exit code.

#### Scenario: Reading the budget

- **WHEN** the turn budget is 10 and the model runs `cat /task/budget` in its third turn
- **THEN** the turns line says 10 in all, 3 used and 7 left, and every other budget has a line

#### Scenario: It changes between reads

- **WHEN** the model reads `/task/budget`, waits a second with `sleep 1`, and reads it again
- **THEN** the second read shows more wall time used than the first

#### Scenario: Read-only

- **WHEN** the model runs `echo x > /task/budget`
- **THEN** the result has a non-zero exit code and stderr saying the file system is read-only
