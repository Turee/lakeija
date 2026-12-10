## Overview

Five verticals in a line, because each one touches `cli.rs` and the attempt flow that the next
builds on.
- Vertical 1 is the jail that runs model-written Python.
- Vertical 2 turns the benchmark into tasks and grades them, so polyglot exercises run end to
  end in the existing `lakeija` arm.
- Vertical 3 makes long runs practical: budget overrides and `--resume`.
- Vertical 4 adds headless Claude Code as a parent that works alone (`parent-alone`), with the
  parent's numbers in the records and the summary.
- Vertical 5 adds the `parent` arm: the delegation shim, lakeija's side under a parent, and the
  README.

The real run is the project orchestrator's step after the merge, not a vertical. Each vertical
leaves `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace` green in `nix develop`.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Jailed Python tests | #61 | AFK | hard | `tests/sandbox_test.rs`; existing baseline tests after the jail code moves | - | `lakeija-evals sandbox-test python`: pytest on a copy in a bwrap jail, no network, 180 s limit, 126 without a jail; Python and pytest in `flake.nix` |
| 2 | Polyglot import and grading | #62 | AFK | medium | `tests/polyglot.rs` on a fresh benchmark fixture; `tests/tasks.rs`; a `lakeija`-arm end-to-end test with `ScriptedModel` | 1 | `polyglot import` (local source, pinned fetch, cache), exercise-to-task mapping, `polyglot grade` on solution files only, `check_timeout_secs`, `LAKEIJA_EVALS_BIN`, `lakeija-evals prove` |
| 3 | Budget overrides and resumable runs | #63 | AFK | easy | `tests/cli.rs`, `tests/suite.rs`, summary unit tests | 2 | `--max-turns`, `--max-tokens`, `--max-wall-time-secs`, `--command-timeout-secs`; `--resume` that skips recorded attempts, reruns harness errors, refuses another model |
| 4 | The parent-alone arm | #64 | AFK | medium | `tests/parent.rs` with a fake `claude`; summary unit tests; one real `parent-alone` attempt if the open question is answered yes | 3 | headless Claude Code in the copy with enforced tools and `test-python`, outcome mapping, parent tokens and cost in records and the summary, the CLI probe, opt-in parent arms |
| 5 | The parent arm and the delegation shim | #65 | AFK | hard | `tests/parent.rs` with a fake `claude` and a fake `lakeija`; summary unit tests; README review | 4 | `parent` arm: only `lakeija run`, `lakeija resume` and `test-python`; the `delegate` shim (limit, log, key kept out of Claude); lakeija's side summed; README |

## 1. Jailed Python tests <a id="v1-jailed-python-tests"></a>

- **Type:** AFK
- **Tier:** hard. It runs model-written code: the jail must hold (no network, no home, no
  host processes, nothing written back), the timeout must take the whole process group, and
  moving the shared jail code must not break the baseline. Worker: `--model opus --effort high`.
- **Verified with:** new `crates/lakeija-evals/tests/sandbox_test.rs` (pass, fail, network,
  writes, timeout, extra arguments, no-jail with a bwrap that fails); the existing
  `tests/baseline.rs` and `tests/arms.rs` unchanged and green
- **Blocked by:** None
- **Issue:** #61
- **Specs:** polyglot-tasks: The test jail; The working directory stays as it was; Test output
  and exit code; Test time limit; No jail, no tests
- **Human step:** None

`flake.nix` gets Python 3 with pytest. The baseline's programs, system directories, PATH and
probe move to a shared jail module. `lakeija-evals sandbox-test python [<arg>...]` copies the
working directory and runs `python3 -m pytest -q -p no:cacheprovider <arg>...` once in a
one-shot bwrap jail over the copy, as design decision 4 says.

**Acceptance:**

- [x] 1.1 `nix develop -c python3 -m pytest --version` works on Linux and Darwin (bwrap stays Linux only)
- [x] 1.2 `sandbox-test python` exits 0 on passing tests and 1 on a failing one, with pytest's report on stdout, and appends extra arguments (for example `-k name`)
- [x] 1.3 a test that connects to `1.1.1.1:80` fails, a test that reads the harness's home path fails, and a test's writes never reach the working directory
- [x] 1.4 `--timeout-secs 1` on a sleeping test exits 124 within a few seconds, names the limit, and leaves no python process
- [x] 1.5 a bwrap that cannot set up a jail gives exit 126 with bwrap's error, and pytest never runs
- [x] 1.6 the baseline arm's tests pass unchanged on the moved jail code

## 2. Polyglot import and grading <a id="v2-polyglot-import-and-grading"></a>

- **Type:** AFK
- **Tier:** medium. The format and mapping are fixed by the spec. The choices left are the
  cache layout, the brief's wording and the fixture. Worker: `--model sonnet --effort high`.
- **Verified with:** new `crates/lakeija-evals/tests/polyglot.rs` on a benchmark fixture
  written for it (`tests/fixtures/polyglot/`, two exercises and one broken one, nothing copied
  from Exercism): import from `--source`, a fetch from a local bare repository through the
  hidden `--url`, mapping, skipping, re-import, grading (edited tests, a stray `conftest.py`, a
  missing solution), and `prove` on the imported tasks; `tests/tasks.rs` for
  `check_timeout_secs` and extra files; a `lakeija`-arm test with `ScriptedModel` that writes
  the solution, runs `test-python` and finishes, then passes the grader
- **Blocked by:** 1
- **Issue:** #62
- **Specs:**
  - polyglot-tasks: Importing from a local source; Fetching at a pinned commit; No exercise in
    the repository; Where the tasks go; The task files of an exercise; The brief of an
    exercise; The test command is registered; Exercises that cannot be mapped; Grading uses
    only the solution files;
  - evals: A task is a directory; Pass or fail; A task's check timeout and own files; Scripts
    can call the harness; lakeija-evals prove.
- **Human step:** None

The language table (design decision 3) holds only Python. `polyglot import` maps each exercise
as the spec says. It pins commit `7e0611e77b54e2dea774cdc0aa00cf9f7ed6144f` and fetches as
design decision 2 says. `check.sh` is the one-line call of `polyglot grade`.

**Acceptance:**

- [ ] 2.1 `polyglot import --source <fixture> --out <dir>` writes the two good tasks, skips the broken one with a warning naming it, prints `<dir>`, and makes no network request
- [ ] 2.2 a fetch from a local bare repository at a given commit lands in the cache, and is reused; a failing fetch exits 1, names git's error, and leaves no finished-looking source
- [ ] 2.3 each task holds `exercise/`, `project/` without `.meta`/`.docs` but with `lakeija.json` registering `test-python`, a brief with the instructions, the append file and the rules naming the solution files, `task.json` with `check_timeout_secs` 240, `solution.sh` and `check.sh`
- [ ] 2.4 `lakeija-evals prove --tasks <dir>` proves every imported task and exits 0; on a task whose check passes on the stub it exits 1 and names it
- [ ] 2.5 the grade passes a correct solution, and fails an unsolved stub with rewritten tests; a stray `conftest.py` has no effect
- [ ] 2.6 a `lakeija`-arm attempt with `ScriptedModel` on an imported task passes, having run the real `test-python` in the jail
- [ ] 2.7 no file under the repository holds exercise text from the benchmark (the fixture is original)

## 3. Budget overrides and resumable runs <a id="v3-budget-overrides-and-resumable-runs"></a>

- **Type:** AFK
- **Tier:** easy. Options that feed `RunSettings`, and a filter over keys already in
  `results.jsonl`. Worker: `--model sonnet --effort medium`.
- **Verified with:** `tests/cli.rs` and `tests/suite.rs` with `ScriptedModel`; summary unit
  tests for last-record-per-key
- **Blocked by:** 2
- **Issue:** #63
- **Specs:** evals: Budget overrides; Resuming a run
- **Human step:** None

**Acceptance:**

- [ ] 3.1 `--max-turns 2` ends an attempt of a task whose `task.json` says 50 after 2 turns with `budget_exhausted`; the other three options reach `RunSettings` the same way
- [ ] 3.2 `--resume` on a directory with 3 of 4 attempts recorded runs only the fourth, and the summary counts 4
- [ ] 3.3 a recorded harness error runs again, and the summary counts only its new record
- [ ] 3.4 `--resume` without `--out`, without a `results.jsonl`, or with another model exits 2 naming the problem

## 4. The parent-alone arm <a id="v4-the-parent-alone-arm"></a>

- **Type:** AFK
- **Tier:** medium. Starting, killing and parsing a child CLI, with known flags and a known
  result shape. The new record and summary fields follow the existing pattern. Worker:
  `--model sonnet --effort high`.
- **Verified with:** new `crates/lakeija-evals/tests/parent.rs` with a fake `claude` (argv,
  cwd, stdin and env recorded; canned stream-json; a hanging one; garbage output);
  `report` on an older `results.jsonl` line; summary unit tests; and, if the open question is
  answered yes, one real `parent-alone` attempt on a fixture task, reported in the sub-issue
- **Blocked by:** 3
- **Issue:** #64
- **Specs:**
  - parent-arms: Starting the parent; The parent runs clean; The parent's environment and time
    limit; The parent-alone arm; The parent's commands (`test-python`); The parent's outcome;
    What is measured from the parent; The parent's transcript; Parent options (all but
    `--max-delegations` and `--lakeija-bin`); The parent arms need the CLI (the `claude` probe);
  - evals: lakeija-evals run options; lakeija-evals run model and exit codes; The summary says
    what it was made with; Whose numbers a record holds; Older results still read; The summary
    of the parent arms.
- **Human step:** None

The attempt's root gets `work/`, `bin/` and `state/` (design decision 7). The CLI is run as
design decision 6 says, with the flags checked against `claude --help`. The record gets the
parent's fields with `serde(default)`. The summary gets the "Parent" and "Tokens" tables.

**Acceptance:**

- [ ] 4.1 the fake `claude` is run in the copy with print mode, stream-json, `--model sonnet` (or `--parent-model`), the restricted and safe settings, denied prompts, the `parent-alone` tools with `Bash` allowed only for `test-python`, and the brief at the end of stdin; its environment has no `LAKEIJA_` variable
- [ ] 4.2 `test-python` from `bin/` works for the fake, and `lakeija` is not found
- [ ] 4.3 outcomes: success -> `done`, money budget -> `budget_exhausted`, a timeout kill -> `budget_exhausted` with no process left, other errors -> `failed`; garbage or a missing CLI -> harness error
- [ ] 4.4 the record holds the parent's tokens summed over models, cost, turns, denials and wall time; the transcript keeps only `assistant`, `user` and `result` events
- [ ] 4.5 without `--arm` no parent arm runs and `claude` is never started; `--arm parent-alone` runs with no lakeija model configured; a missing `claude` exits 2 before any setup
- [ ] 4.6 the summary shows the Parent table and the Tokens table, the Tokens table with each side's total, mean per attempt and mean per passed attempt; it opens with the parent model and `claude --version`; an older `results.jsonl` line reads with zero parent numbers
- [ ] 4.7 at most one real `parent-alone` attempt on a fixture task confirms the flags on the installed `claude`; the result goes into the sub-issue for the PR body

## 5. The parent arm and the delegation shim <a id="v5-the-parent-arm-and-the-delegation-shim"></a>

- **Type:** AFK
- **Tier:** hard. A secret must reach lakeija and never reach the parent, the shim must pass
  stdio and exit codes through faithfully while logging, and the sums must not double-count a
  resumed session. Worker: `--model opus --effort high`.
- **Verified with:** `tests/parent.rs` with a fake `claude` that runs `lakeija run` and
  `lakeija resume` through the shim, and a fake `lakeija` (`--lakeija-bin`) that records
  arguments and environment, writes a session with a canned `messages.jsonl`, and prints canned
  results; summary unit tests; a review of the README section
- **Blocked by:** 4
- **Issue:** #65
- **Specs:**
  - parent-arms: The parent arm's tools; The parent arm's instructions; The parent's commands
    (`lakeija`); The shim runs lakeija; What lakeija gets through the shim; The delegation
    limit; The delegation log; What is measured from lakeija under a parent; lakeija's
    transcripts under a parent; Patch numbers under a parent; Did the parent do the work
    itself; Parent options (`--max-delegations`, `--lakeija-bin`); The
    parent arms need the CLI (the `lakeija` probe);
  - evals: Budget overrides (in the parent arm).
- **Human step:** None

**Acceptance:**

- [ ] 5.1 the `parent` arm's CLI gets the tools `Bash`, `Read`, `Glob` and `Grep`, with `Bash` allowed only for `lakeija run`, `lakeija resume` and `test-python`, and instructions that name the delegation limit
- [ ] 5.2 through the shim, the fake lakeija gets the harness's `LAKEIJA_` settings, the budget overrides and an attempt-private `XDG_STATE_HOME`; the fake `claude`'s environment and every output file hold no key or base URL
- [ ] 5.3 a call over `--max-delegations` exits 5 with a `budget_exhausted` JSON result naming the limit and does not start lakeija; other subcommands, and a `--dir` outside the copy, exit 2
- [ ] 5.4 the record sums lakeija's invocations, refusals, turns, tokens and wall time from the delegation log, takes command numbers from each session's final transcript, and keeps those transcripts
- [ ] 5.5 patch calls and failed patch calls are counted from those transcripts (`apply-patch`, `apply_patch`, `git apply` and their exit codes); recoveries, fuzzy hunks and formats show "-" for this arm
- [ ] 5.6 the record holds the successful delegations and whether the parent changed the copy outside every lakeija call (digests before and after each call); a fake `claude` that writes the solution file itself is marked, and a canned denied `Write` is counted; the summary counts passed attempts with no successful delegation and attempts with a parent change
- [ ] 5.7 a missing real `lakeija` exits 2 before any setup when `parent` is selected
- [ ] 5.8 the README says how to import, prove and run the polyglot tasks in the three arms, what the parent may do, how to resume, that `--command-timeout-secs` below 180 cuts tests short, and that the numbers are not comparable with Aider's leaderboard
- [ ] 5.9 if a lakeija endpoint is in the environment, at most one real `parent` attempt on a fixture task, reported in the sub-issue; otherwise this is skipped and the sub-issue says so
