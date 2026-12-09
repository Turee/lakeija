## Why

lakeija gives the model a virtual bash (bashkit, in-process) with `apply-patch` and a jailed
`git`, instead of a real shell. That is the bet the project rests on, and nothing has measured
it: no run against a real model has been made yet. The design left four questions for evals:

1. Does a model do coding tasks as well through lakeija's shell as through a plain real bash?
2. How do a small and a large model compare? The aim is that small local models can do serious
   work and run for an hour.
3. Is the `*** Begin Patch` format right for the models? This is measured by how often patches
   fail to apply and whether the model recovers.
4. Where does the virtual shell trip models? Examples are commands bashkit lacks or runs
   differently; the known gaps are issues #5-#9.

`lakeija-evals` is a stub. This change makes it a harness that answers these with numbers.

## What Changes

- **Tasks.** A task is a directory in `crates/lakeija-evals/tasks/<name>/`. It holds:
  - `task.json`: the expected outcome (`done` or `ask`) and optional budgets.
  - `brief.md`.
  - A fixture project in `project/`, which may have a `lakeija.json` with registered commands.
  - An optional `setup.sh` that builds git history in the copy.
  - A `check.sh` that decides pass or fail on the finished tree, given the run's outcome and
    reason.
  - A `solution.sh` that the agent never sees, so the task can be tested without a model.

  There are ten tasks, written fresh for this repository. They cover a single-file fix
  through a registered test command, multi-file changes, searching (a small and a large tree),
  text processing, a new script, reading git history (two tasks), and one task that cannot be
  done without asking.
- **Two arms.** The agent loop, prompt, model client, budgets and commands are the same in
  both. Only the shell differs.
  - **lakeija:** the shell `lakeija run` uses (bashkit).
  - **baseline:** a real `bash`, kept alive across commands like the virtual shell. It runs in
    a bubblewrap jail over the attempt's copy at `/work`, with:
    - no network, no home directory and a clean environment;
    - the host's system directories read-only, so whatever the host has installed can run;
    - `.git` and `lakeija.json` read-only;
    - `/task` read-only.

    `finish`, `apply-patch`, `git` and the registered commands are the same host commands as
    in the lakeija arm. They are reached from the jail through small programs on the `PATH` that
    call back into the harness. A command that times out or exits the shell restarts it, and
    the model is told that state was lost. Linux only, like `git`.
- **A shell seam in the library.** `ShellOptions` can carry a shell factory. It builds the run's
  `Shell` from the `ShellSettings` the run computes, and can give the prompt's description of
  the shell. Without one, a run uses bashkit exactly as today.
- **`lakeija-evals run`.** It runs the chosen tasks and arms, a number of times each (default
  3), with parallel jobs. It reads the model from the same config and env as `lakeija`
  (`LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`, `LAKEIJA_API_KEY`, the home config), and `--model`
  overrides the model's name. Each attempt runs on a fresh temporary copy of its task.
- **Measurements per attempt:**
  - outcome and pass, turns, tokens and wall time;
  - commands run and commands failed, with "not found" counted apart;
  - `apply-patch` calls, failures and recoveries (a failure followed by a successful patch to
    the same file).
- **Results.** An output directory holds `results.jsonl` (one line per attempt), each
  attempt's transcript, `summary.json` and `summary.md`, and the summary is printed too. The
  summary has a pass-rate table per task, model and arm, totals per model and arm, patch
  failure and recovery rates, and the most frequent failing commands per arm. `lakeija-evals
  report <dir>...` rebuilds it from one or more result directories, so a small and a large
  model's runs land in one table.
- **Never in CI against a real model.** `cargo test` exercises the harness with
  `ScriptedModel` only, and every task is checked with its own solution. A real run is an
  explicit command, and the first one is a human step at the end of the change.
- **README:** an "Evals" section.

Not in this change:
- A second patch format to compare `apply-patch` against. Question 3 is answered from failure
  and recovery rates.
- Prompt tuning.
- Model-graded checks.
- Committing any endpoint, host name or key.

## Capabilities

### New Capabilities

- `evals`:
  - the task format and the task self-test;
  - the two arms, and what the baseline may and may not do;
  - the command bridge;
  - `lakeija-evals run` and `report`;
  - attempt isolation, measurements, and the results format.

### Modified Capabilities

- `agent-loop`: one new requirement: a host can supply the run's shell, and the prompt's
  description of it. bashkit stays the default.

## Impact

- `crates/lakeija-agent`:
  - a `ShellFactory` trait in `shell` and an optional factory in `ShellOptions`;
  - `drive` builds the shell through it, and `system_prompt` takes the factory's description;
  - additive, library only, and `BashkitShell` is untouched.
- `crates/lakeija-evals`: grows from a stub to a library and a `lakeija-evals` binary. It holds:
  - the task loader and runner;
  - the baseline `Shell` adapter and the bridge;
  - the measurements and reports;
  - the ten tasks.

  Its dependencies come from the workspace: tokio, serde, clap, tempfile, lakeija-config,
  lakeija-agent and libc. No new external crate is planned.
- Hosts: the baseline arm needs `bash` and `bwrap` with unprivileged user namespaces, as `git`
  does. Task setups and checks need `bash`, `git` and coreutils on the host. CI has them.
- Cost: a full run is 10 tasks x 2 arms x 3 repeats = 60 agent runs per model.
- `.gitignore`: the default output directory.

## Outcome

Verticals 1-6 shipped in PR #52 (sub-issues #44-#49). Vertical 7, the first real run against a
real model, was moved out of this change before the PR with the project orchestrator's approval
(2026-12-09, design.md): it needs the operator's endpoint and models, and is tracked in #51. It
has no spec of its own, so every delta of this change shipped.
