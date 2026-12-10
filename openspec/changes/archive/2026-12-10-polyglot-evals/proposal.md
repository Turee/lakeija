## Why

The operator decided (2026-12-10) that the first public eval set is the Aider polyglot benchmark
(Exercism exercises), Python first (34 exercises, graded by pytest). The setup to measure is how
lakeija is meant to be used: Claude Sonnet is the parent agent and delegates the work to lakeija,
which runs a small local model through an OpenAI-style gateway. The eval must report the tokens
both models spend, as well as the pass rate. Today's harness runs only hand-written tasks, with
lakeija talking straight to the model and no parent.

## What Changes

- `lakeija-evals polyglot import` fetches the benchmark at a pinned commit into a cache outside
  the repository, or takes a local checkout with `--source`. It writes one task per Python
  exercise in the existing task format. The brief is the exercise's instructions plus our rules.
  `project/` holds the stub and the tests. `solution.sh` copies in the reference solution, so the
  self-test proves every imported task. `check.sh` grades the attempt. No exercise is committed
  to this repository. A per-language table keeps Go and Rust open; only Python is built.
- `lakeija-evals sandbox-test python`: pytest on a temporary copy of the exercise, in a
  bubblewrap jail with no network and a 180 s limit. It never runs unjailed. The model calls it
  as the registered command `test-python`. The parent arms get it as an executable on the `PATH`.
- The grader (`check.sh`) uses only the attempt's solution files. It puts them into a clean
  copy of the exercise with the original tests and runs the jailed pytest once.
- New arms:
  - `parent`: headless Claude Code on Sonnet, in the attempt's copy. Its tools are limited to
    `lakeija run`, `lakeija resume`, `test-python` and reading files, so it cannot write the
    solution itself. Each `lakeija` call goes through a shim that counts and limits the calls,
    times them and logs their results. The shim also gives lakeija its model settings, so they
    stay out of Claude's environment.
  - `parent-alone`: the same Claude Code with the file tools (read, edit, write) and
    `test-python`, but no lakeija.
  - The existing `lakeija` arm is the third arm, "lakeija alone".

  The parent arms run only when `--arm` names them.
- Records and the summary get the parent's side: input, output, cache-read and cache-write
  tokens, cost, turns and wall time, as the Claude CLI's JSON result reports them. They also get
  lakeija's side summed over every `run` and `resume` of the attempt: invocations, turns,
  tokens, wall time, and command numbers from the session transcripts.
- `lakeija-evals run` gets:
  - budget overrides: `--max-turns`, `--max-tokens`, `--max-wall-time-secs` and
    `--command-timeout-secs`, applied over each task's own budgets;
  - parent options: `--parent-model` (default `sonnet`), `--max-delegations` (default 5),
    `--parent-timeout-secs` and `--parent-max-budget-usd`;
  - `--resume`, which continues a run in an existing `--out` directory and skips the attempts
    that are already recorded.
- `flake.nix` gets Python 3 with pytest.

## Capabilities

### New Capabilities

- `polyglot-tasks`: importing the Aider polyglot benchmark (pinned source, cache, mapping an
  exercise to a task), the jailed test command, and grading on the solution files only.
- `parent-arms`: running Claude Code as the parent agent, with and without lakeija: how it is
  started, what it may do, the delegation shim, and what is measured from it.

### Modified Capabilities

- `evals`:
  - the arms are now `lakeija`, `baseline`, `parent` and `parent-alone`, and the parent arms
    run only on request;
  - an attempt records the parent's numbers and lakeija's summed numbers;
  - the summary shows both sides' tokens and cost;
  - `run` takes budget overrides, parent options and `--resume`;
  - check and setup scripts get the path of the `lakeija-evals` program.

## Impact

- Code: `crates/lakeija-evals` only, with new modules for polyglot, sandbox-test, the parent
  arms and the delegation shim, and changes to the attempt, suite, summary and CLI modules. No
  change to `lakeija-agent`, `lakeija-cli` or `lakeija-config`.
- Dependencies: no new crates expected, since fetching uses the host's `git`. The dev shell
  gets `python3` with `pytest`. Real runs need the `claude` CLI, logged in on the host.
- Data: tasks and results live outside the repository (the cache, then `evals-out/`). A
  committed summary needs the operator's OK, as today.
- CI: no real model and no network. Tests use `ScriptedModel`, a fake `claude` executable that
  prints canned JSON, and a small benchmark fixture written for these tests.
- Results are not comparable with Aider's leaderboard. The agents may run the tests, and there
  is no fixed two-try protocol. The README says so.
