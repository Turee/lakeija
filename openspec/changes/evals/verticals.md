## Overview

Seven slices in this order:
1. The shell seam in the agent library.
2. The runner with the lakeija arm, end to end on a test task.
3. The measurements and the reports.
4. The baseline arm.
5. The ten tasks with their self-test.
6. The README.
7. The first real run, which is the operator's.

1 and 2 are independent. 3 and 5 can run side by side after 2. 4 needs the seam and the
measured runner. Every slice is tested with `ScriptedModel` only.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Shell seam in the agent | #44 | AFK | easy | agent-loop tests with a recording fake shell | - | `ShellFactory`, `ShellOptions.shell`, the prompt description, `ShellSetupError::Other` |
| 2 | Runner and the lakeija arm | #45 | AFK | medium | `run_suite` and CLI tests over a test tasks dir with scripted models | - | task format, fresh copies, fixed-identity setup, lakeija arm, checks, `results.jsonl`, transcripts, `lakeija-evals run` |
| 3 | Measurements, summary and report | #46 | AFK | medium | unit tests over hand-written transcripts and results; `run_suite` tests | 2 | command failures, not-found, `RecordingPatch`, recoveries, `summary.json`/`.md`, `lakeija-evals report` |
| 4 | Baseline arm: jailed bash and the bridge | #47 | AFK | hard | adapter tests through the `Shell` port with bwrap; `run_suite` in both arms | 1, 3 | the jailed persistent bash, restarts, the command bridge, `--arm baseline` |
| 5 | The ten tasks | #48 | AFK | medium | the task self-test in `cargo test` | 2 | ten fresh tasks with checks and solutions, self-test |
| 6 | README: evals | #49 | AFK | easy | review against the shipped CLI | 4, 5 | an "Evals" section |
| 7 | First real run (moved to #51) | #50 | HITL | easy | needs human | 6 | moved out of this change to #51 (scope change approved 2026-12-09) |

## 1. Shell seam in the agent <a id="v1-shell-seam-in-the-agent"></a>

- **Type:** AFK
- **Tier:** easy. It is a trait and one call site in `drive`, plus a prompt parameter; the shape is in design D1.
- **Verified with:** integration tests in `crates/lakeija-agent/tests/` with `ScriptedModel` and a recording fake shell; the existing suite unchanged
- **Blocked by:** None
- **Issue:** #44
- **Specs:** agent-loop: A host can supply the shell; A supplied shell describes itself in the prompt
- **Human step:** None

`lakeija_agent::shell` gains `ShellFactory` (`create`, optional `description`) and
`ShellSetupError::Other(String)`. `ShellOptions` gains `shell: Option<Arc<dyn ShellFactory>>`,
`None` by default. `drive` builds the shell through the factory when there is one, and
`system_prompt` uses its description in place of the "virtual bash" sentence and the
host-process line. No behaviour changes without a factory.

**Acceptance:**

- [x] 1.1 Every scenario of "A host can supply the shell" and "A supplied shell describes itself in the prompt" has a passing test
- [x] 1.2 The existing agent and CLI tests pass unchanged, and the system prompt without a factory is byte-for-byte the same as before (a test pins it)
- [x] 1.3 `ShellFactory` and the new field are documented on the public API

## 2. Runner and the lakeija arm <a id="v2-runner-and-the-lakeija-arm"></a>

- **Type:** AFK
- **Tier:** medium. The design fixes the formats. The choices left are the runner's structure, the concurrency with `--jobs`, and the config wiring shared with the CLI.
- **Verified with:** `lakeija-evals` integration tests over a test-only tasks directory (`crates/lakeija-evals/tests/fixtures/tasks/`) with a `ModelSource` of scripted models; CLI tests running the binary with a clean env
- **Blocked by:** None
- **Issue:** #45
- **Specs:** evals: A task is a directory; Loading the task set; Each attempt runs on a fresh copy; Reproducible setup; The lakeija arm; Pass or fail; lakeija-evals run options (lakeija arm); lakeija-evals run model and exit codes; The results directory (`results.jsonl` and transcripts)
- **Human step:** None

The library loads and validates tasks. `run_suite` runs task x arm x repeat with `--jobs`. Each
attempt does these steps:
1. Copy `project/` to a temp dir.
2. Run `setup.sh` with the fixed git identity and dates.
3. Load config over the copy as `lakeija run` does, with the task's budgets on top.
4. Run `lakeija_agent::run`.
5. Run `check.sh` with `LAKEIJA_EVAL_*` and a 60 s timeout.
6. Append the record: task, arm, attempt, model, outcome, reason, expect, pass, check output,
   turns, tokens and wall time.
7. Write the transcript.

Harness errors are recorded as `harness_error`. The `lakeija-evals run` binary takes the options
of the spec (`--arm baseline` is refused as "not built yet" until vertical 4), and builds the
OpenAI client from the config with the `--model` override. `evals-out/` is added to
`.gitignore`.

**Acceptance:**

- [x] 2.1 Every scenario of A task is a directory, Loading the task set, Each attempt runs on a fresh copy, Reproducible setup, The lakeija arm, and Pass or fail has a passing test
- [x] 2.2 "One task, one arm" and "No model configured" pass; an unknown `--task` exits 2 naming it; a harness error makes the exit code 1
- [x] 2.3 With `--jobs 3` and `--repeat 3` on two test tasks, `results.jsonl` holds six lines, each parsable, with distinct (task, attempt) pairs
- [x] 2.4 "The key and the endpoint stay out" passes over the whole output directory, with a fake key and a fake base URL
- [x] 2.5 A setup that exits 1 gives a `harness_error` record naming its stderr, no model request, and exit code 1; other attempts still run

## 3. Measurements, summary and report <a id="v3-measurements-summary-and-report"></a>

- **Type:** AFK
- **Tier:** medium. Transcript parsing, a recording wrapper and table rendering are all specified. The choices left are in the normalisation of patch paths and the table layout.
- **Verified with:** unit tests over hand-written transcripts and `results.jsonl` files; `RecordingPatch` tests over a temp `ShellFiles`; `run_suite` tests with scripted models
- **Blocked by:** 2
- **Issue:** #46
- **Specs:** evals: What an attempt measures; Patch failures and recoveries; The results directory (`summary.json`, `summary.md`); The summary; The summary says what it was made with; lakeija-evals report
- **Human step:** None

The command counts, failures and not-found come from the transcript (design D5). `RecordingPatch`
wraps `ApplyPatch` under both names through `ShellOptions.host_commands`, and records calls,
failures with their first stderr line, named files and recoveries. The summary computes the D8
tables, opened by what it was made with (arms, models, repeats, host tools; design D8), and
writes `summary.json` and `summary.md` at the end of `run`, also printing them. `lakeija-evals
report <dir>... [--out <dir>]` rebuilds the summary from results files.

**Acceptance:**

- [x] 3.1 Every scenario of What an attempt measures, Patch failures and recoveries, The summary, The summary says what it was made with, and lakeija-evals report has a passing test
- [x] 3.2 A patch whose `Update File` path is relative, run from `/work/src`, and a later good patch on the same file named from `/work`, count as one recovery
- [x] 3.3 `report` over a `results.jsonl` with a torn last line summarises the complete lines and says one line was skipped
- [x] 3.4 `summary.md` of a two-task, one-model run is pinned by a snapshot test, including its "made with" header (arms, model, repeats, host tools)
- [x] 3.5 A `run_suite` with a fake key and a fake base URL leaves neither in `summary.json` or `summary.md`

## 4. Baseline arm: jailed bash and the bridge <a id="v4-baseline-arm-jailed-bash-and-the-bridge"></a>

- **Type:** AFK
- **Tier:** hard. It manages processes in a jail (a persistent bash, FIFOs, timeouts, killing a PID namespace), plus a two-sided protocol, `finish` stopping a running script, and restart semantics. The work is about concurrency and lifecycle.
- **Verified with:** adapter tests through the `Shell` port over temp dirs, never skipped (bwrap in `nix develop` and CI); bridge tests with fake host commands; `run_suite` tests in both arms with scripted models
- **Blocked by:** 1, 3
- **Issue:** #47
- **Specs:** evals: The baseline arm; The baseline never runs unjailed; What the baseline may do; What the baseline may not do; Baseline state persists; A lost baseline shell restarts; The command bridge; finish through the bridge; lakeija-evals run options (`--arm baseline`)
- **Human step:** None

A `ShellFactory` in `lakeija-evals` builds the jail of design D2, the persistent bash of D4 and
the bridge of D3. It gives the baseline's description to the prompt. A setup failure becomes
`ShellSetupError::Other` with bwrap's message, which surfaces as a `harness_error` attempt.
`--arm baseline` is enabled and both arms become the default. When the baseline is selected,
`run` first sets up a test jail and refuses with exit 2 if it cannot, so it never runs unjailed.

**Acceptance:**

- [x] 4.1 Every scenario of The baseline arm, What the baseline may do, What the baseline may not do, Baseline state persists, A lost baseline shell restarts, The command bridge, and finish through the bridge has a passing test
- [x] 4.2 After a timeout restart and after an `exit 3`, no process of the old jail is left (checked by pid)
- [x] 4.3 A model command that writes 1 MB to stdout comes back cut to the output budget, like the lakeija arm's
- [x] 4.4 `git log --oneline` through the bridge in the baseline prints the setup's commits
- [x] 4.5 Every scenario of The baseline never runs unjailed has a passing test, with a `bwrap` that fails; a jail that fails in one attempt makes that attempt a `harness_error`
- [x] 4.6 A two-arm `run_suite` over the test tasks with scripted models passes in both arms, and their records differ only in arm, timings and the shell description seen in the transcript
- [ ] 4.7 The CI workflow is green on the pushed branch with the baseline tests run, not skipped

## 5. The ten tasks <a id="v5-the-ten-tasks"></a>

- **Type:** AFK
- **Tier:** medium. Ten tasks need careful briefs and checks that accept every correct solution and reject the fixture. They also need fixed git identities, and setup for the large tree.
- **Verified with:** the task self-test as an integration test over `crates/lakeija-evals/tasks/`
- **Blocked by:** 2
- **Issue:** #48
- **Specs:** evals: Every task proves itself
- **Human step:** None

The ten tasks of design D6 are written fresh for this repository, each with `task.json`,
`brief.md`, `project/`, `check.sh`, an optional `setup.sh` and `solution.sh`. The self-test runs
each one without a model.

**Acceptance:**

- [x] 5.1 Both scenarios of Every task proves itself pass for all ten tasks, and the `ask` task's check passes on the untouched fixture with outcome `ask` and fails with outcome `done`
- [x] 5.2 Each check accepts a second, differently written correct solution (kept in the test, not in the task), for at least `rename-helper`, `log-report` and `new-script`
- [x] 5.3 No brief names `apply-patch`, `finish` or a solution step; each brief and task is written fresh (nothing copied from another repository or benchmark)
- [x] 5.4 Every task loads through the loader of vertical 2, and its budgets are modest (at most 80 turns and 30 minutes)

## 6. README: evals <a id="v6-readme-evals"></a>

- **Type:** AFK
- **Tier:** easy. It documents what is shipped.
- **Verified with:** review against the shipped CLI: every command in the section runs as written with a scripted model or `--help`
- **Blocked by:** 4, 5
- **Issue:** #49
- **Specs:** None (documents the evals spec)
- **Human step:** None

The section covers:
- what the harness answers;
- the two arms, and plainly what the baseline may and may not do;
- the task format and how to add one;
- `run` and `report` with their options;
- the output directory;
- that real runs cost money and never run in CI;
- the host needs.

It contains no endpoint, host name or key.

**Acceptance:**

- [x] 6.1 The README has an "Evals" section that covers the points above
- [x] 6.2 `cargo run -p lakeija-evals -- run --help` and `report --help` match the options the README names

## 7. First real run <a id="v7-first-real-run"></a>

> **Moved out of this change** to #51, with the project orchestrator's approval of 2026-12-09
> (design.md, Approval). #50 is closed as moved; its acceptance below is tracked on #51.

- **Type:** HITL
- **Tier:** easy. It is a command to run once the operator has given the endpoint.
- **Verified with:** needs human
- **Blocked by:** 6
- **Issue:** #50
- **Specs:** None
- **Human step:** The operator provides the endpoint and models (Open Question 1), then runs or lets the orchestrator run `lakeija-evals run` for a small and a large model, and sees the first summary. Only after the operator has seen it is `summary.md` committed: model names, no endpoints, no transcripts (Open Question 2, decided by the project orchestrator). This vertical is not part of the change's acceptance if the endpoint is not available before the PR. It then moves to a follow-up issue.

**Acceptance:**

- [ ] 7.1 One run per model has finished, and `lakeija-evals report` over both gives a two-model table
- [ ] 7.2 After the operator has seen it, the first `summary.md` is committed under `crates/lakeija-evals/results/`, with model names and no endpoint, key or transcript
- [ ] 7.3 Findings worth acting on (bashkit gaps, patch failures) are filed as issues or noted in the PR
