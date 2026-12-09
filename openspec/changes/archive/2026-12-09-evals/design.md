## Approval

- **Plan approval:** Approved by the project orchestrator of lakeija in the operator's place,
  2026-12-09: "evals: plan APPROVED at ed215f7 by the project orchestrator (2026-12-09), all AFK
  verticals, tiers and models as you set them; the first real run stays a human step. D2
  confirmed: baseline = real bash in the bwrap jail with lakeija's own commands bridged, so the
  arms differ only in the shell." Three notes were folded in without a second review: git in the
  baseline (D3), the baseline never runs unjailed (D2, spec), and what the summary says it was
  made with, never a URL or key (D8, spec). Open Question 2 decided; Open Question 1 goes to the
  operator and blocks only vertical 7.
- **Reviewed commit:** ed215f7, plus the notes
- **Scope change:** Approved by the project orchestrator of lakeija in the operator's place,
  2026-12-09: "evals: OK from the project orchestrator (2026-12-09): open the PR without
  vertical 7. Move the first real run to a follow-up issue on Turee/lakeija (what to run, what is
  needed from the operator: endpoint, small and large model, repeats; the summary.md is committed
  only after the operator has seen it), record the scope change in design.md and verticals.md as
  an appended approval, close #50 as moved with a link to the new issue, and say it in the PR
  body." Vertical 7 moved to #51; it is no longer part of this change's acceptance.
- **Reviewed commit:** 21ac5ec

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. In this project the
     project orchestrator reviews and approves plans in the operator's place (operator, 2026-12-09). -->

## Context

The walking skeleton left `lakeija-evals` a stub, and said that a real run is the first thing
the evals change does. Since then lakeija has gained these parts:
- `apply-patch` in the `*** Begin Patch` envelope, chosen by the orchestrator "until evals say
  otherwise";
- `git` in a bubblewrap jail;
- registered commands and budgets;
- sessions.

The agent loop lives in `lakeija_agent::run`. It builds a `BashkitShell` directly in `drive`,
from `ShellSettings` that hold the run's host commands (`apply-patch`, `apply_patch`, `git`, the
registered commands, the host's, and `finish` last) and the `/task/budget` file.
`ScriptedModel` is public for hosts and tests.

**From the project orchestrator's brief (agent 128, 2026-12-09).**
- The harness answers four questions with numbers:
  - (a) the virtual shell against a plain real bash;
  - (b) small against large models;
  - (c) whether the patch format works, from failure and recovery rates;
  - (d) where the virtual shell trips models.
- A task is a directory with a fixture, a brief and a check. There are about ten tasks,
  written fresh, covering editing, multi-file changes, searching, git history, a registered test
  command and one `ask`.
- Two arms, `lakeija` and `baseline`.
- Reports as JSON and a Markdown table.
- Real models never run in CI or `cargo test`. The model comes from the same config and env as
  `lakeija`. No endpoint, host name or key in the repository. The first real run is a human
  step.
- The repository is public: nothing is copied from other repositories or benchmarks.

## Goals / Non-Goals

**Goals:**
- Run any subset of tasks x arms x repeats against one configured model, and get comparable
  numbers.
- Make the baseline a plain bash the way a model knows it. It differs from the lakeija arm
  only in the shell, and it is jailed, so a model's mistakes cannot touch the host.
- Make the measurements answer (a)-(d) without reading transcripts by hand, and keep the
  transcripts for when they must be read.
- Cover the harness with fast tests, and test every task without a model.

**Non-Goals:**
- A second patch format, prompt tuning, model-graded checks, cost in currency, dashboards.
- Statistical significance. Three repeats give a rough rate. `--repeat` is there for more.
- A sandbox for the lakeija arm: it is what `lakeija run` is.
- Running tasks that need language toolchains. Checks and fixtures use bash, coreutils, sed,
  awk and git only, so any Linux host with those can run them.

## Decisions

### D1. The baseline is another adapter of the Shell port, built through a factory

`ShellOptions` gains `shell: Option<Arc<dyn ShellFactory>>`, with this trait:

```rust
#[async_trait]
pub trait ShellFactory: Send + Sync {
    async fn create(&self, settings: ShellSettings) -> Result<Box<dyn Shell>, ShellSetupError>;
    fn description(&self) -> Option<String> { None }
}
```

`drive` calls the factory where it now calls `BashkitShell::new`. `ShellSetupError` gets a
`Other(String)` variant for adapters that are not bashkit. `system_prompt` takes the optional
description, which replaces the "virtual bash" sentence and the host-process line.

Because the factory gets the run's own host commands, the baseline has the same `finish`,
`apply-patch`, budget file and registered commands as the lakeija arm, without copying the run's
wiring.

- *Alternative: a second loop in lakeija-evals.* Rejected. It would measure a copy of the loop,
  not lakeija, and drift from it.
- *Alternative: a `Shell` passed in ready-made.* Rejected. The shell needs the run's host commands
  and deadline, which the run computes.

### D2. What the baseline is: real bash, same commands, in a bubblewrap jail

The baseline is "what a model would get from a plain bash tool": GNU bash and whatever the host
has installed (coreutils, sed, awk, perl, python...), with no emulation.

It keeps lakeija's own commands (`finish`, `apply-patch`, `git`, registered commands) through
the bridge (D3), so that the two arms differ only in the shell. This gives:
- (a) compares shells, not tool sets;
- (c) gets patch numbers from both arms;
- (d) reads as "what fails in lakeija and not in the baseline".

The prompt differs only in the shell's description: *"a real bash in a sandbox on the project
at /work, with no network"*. A model is not told "virtual" in the baseline, so it may use
python if the host has it. That is part of what a plain bash offers, and the summary's failing
commands show it.

- *Alternative: a truly plain bash with only `finish`.* It would measure lakeija's whole
  environment against a stock agent. Rejected for this change, because it confounds the shell
  with `apply-patch` and makes (c) one-armed. It is a flag's worth of work later (a bridge
  allowlist) if the orchestrator or operator wants it.
- *Alternative: an unjailed bash in the temp directory with a timeout.* Rejected. A model's
  `rm -rf ~` or a `curl` would reach the host. The jail costs one adapter, and `git` already
  needs the same bwrap.

The jail is built with these bwrap arguments:
- namespaces: `--unshare-all --die-with-parent --new-session --as-pid-1`, with no `--share-net`;
- system directories: `--ro-bind` of each one that exists (listed in the spec);
- the project: `--bind <copy> /work`, then `--ro-bind` of `<copy>/.git` and
  `<copy>/lakeija.json` over themselves when present;
- `/task`: `--ro-bind` of a harness-owned temp directory holding `brief.md` and `budget`, which
  the harness rewrites before each command;
- the bridge: `--ro-bind` of a harness-owned `bin/` at `/run/lakeija/bin`, and `--bind` of a
  harness-owned `rpc/` at `/run/lakeija/rpc`;
- `--tmpfs /tmp`, `--proc /proc`, `--dev /dev`;
- a clean environment: `--clearenv`, then `PATH=/run/lakeija/bin:/usr/bin:/bin` plus the Nix
  profile paths where they exist, `HOME=/tmp`, `LANG=C.UTF-8`, `TERM=dumb`.

The baseline does not guard nested `.git` directories or the creation of new ones; the copy is
thrown away anyway. Where `bwrap` is missing or cannot set up the jail, the factory returns
`Other(<bwrap's first line>)`. Before any attempt, `run` sets up one test jail when the
baseline arm is selected; if that fails it refuses with bwrap's message and exits 2, so the
baseline never runs unjailed and never silently drops out (project orchestrator's note). A jail
that fails later makes only that attempt a harness error (D7). As with `git`, the baseline tests
are never skipped: CI provides bwrap, and a host without it fails them loudly.

### D3. The command bridge: named executables and an RPC directory

At shell setup the harness writes one small bash script per host command into `bin/`, named
after the command. The harness owns the protocol on both sides, as files and FIFOs in `rpc/`. A
call goes like this:
1. The script makes a request directory `rpc/<pid>.<n>/`.
2. It writes the arguments NUL-separated, and `$PWD`.
3. When `[ -p /dev/stdin ] || [ -f /dev/stdin ]`, it copies stdin to a file.
4. It writes the request directory's name into the request FIFO `rpc/requests`.
5. It blocks reading its own reply FIFO.

A tokio task in the harness reads the request FIFO. It calls the host command's `run_in` with a
`HostContext` (`cwd` = the script's `$PWD`, `files` = a `ShellFiles` over the copy with `.git`
and `lakeija.json` read-only) and writes `stdout`, `stderr` and `code` files. Then it writes to
the reply FIFO. The script cats the two outputs to its own streams and exits with the code.

`git` goes over the bridge too. The project orchestrator allowed the jail's own git instead, with
the same hardened environment and `.git` read-only. The bridge is simpler: `GitCommand` already
builds that jail, env and read-only binding, and it is the very command the lakeija arm runs, so
nothing is duplicated and the two arms' git cannot drift apart. The jail's own git would need
git's environment rebuilt in a second place.

Jail paths equal lakeija's virtual paths (`/work/...`, `/task/...`), so `cwd` and file paths
need no translation. `finish` ends the script: the harness marks the command as ended, kills the
running command's process group once the script has written its output, and reports the command
as `finish` finished it. The run then ends as in the lakeija arm, since `finish` has filled the
run's slot.

- *Alternative: shell functions instead of executables.* Rejected. They do not work under
  `xargs`, `find -exec`, `env` or a new `bash -c`, and a model can unset them.
- *Alternative: a socket and a helper binary.* Rejected for now. It needs a binary inside the
  jail, while bash with FIFOs is already there.

### D4. A persistent bash with a per-command runner

The jail runs `bash --noprofile --norc` as pid 1's child. Its stdin is a control FIFO. At start
the harness sends one function definition, `__lakeija_run <n>`, which runs `/run/lakeija/rpc/cmd.<n>`
with:
- stdin from `/dev/null`;
- stdout and stderr to `out.<n>` and `err.<n>`;
- an `exec` of the right descriptors, so the model's `exec >file` cannot break the protocol.

It then writes `$?` to `status.<n>`. Each command is written to `cmd.<n>` and run with
`. cmd.<n>`, so `cd`, variables and functions persist. The harness waits for `status.<n>` or
for bash's exit, under the command timeout and the deadline.

On a timeout or an exit, the harness kills the jail. It does this by killing bwrap's process
group: `--as-pid-1` and `--die-with-parent` take the whole PID namespace with it. It reads what
`out.<n>` and `err.<n>` hold, appends the restart note, and lazily starts a new jail for the
next command. Output is cut with `lakeija_agent::shell::cut_to_budget`.

- *Alternative: a fresh `bash -c` per command, carrying state by hand.* Rejected. `declare -p`
  and `cd` replay miss functions, traps and options, and the lakeija arm keeps all of these.

### D5. Measurements come from the transcript and a recording wrapper

- **Commands.** The record's command counts and failures are computed from
  `RunResult.transcript`. Each `bash` tool call is paired with its tool result. The result
  text's `[exit N]` and `[stderr]` markers give the exit code and the first stderr line. "Not
  found" is exit 127, or a first stderr line containing `command not found` or
  `not found`.
- **Patches.** `apply-patch` and `apply_patch` are recorded by a `RecordingPatch` host command.
  It wraps `lakeija_agent::ApplyPatch` and is registered under both names through
  `ShellOptions.host_commands`, which replace the run's own (agent-loop: The run's own
  commands). This is the same code wrapped, so behaviour is unchanged. It records per call the
  exit code, stderr's first line and the paths named by `*** Add/Update/Delete File:` lines.
  Paths are normalised against the call's `cwd`, so recovery can match files. It works the same
  in both arms, because the baseline calls the same host commands.
- **Tokens.** Tokens come from `RunResult.usage`, and turns from `RunResult.turns`.

- *Alternative: parse `apply-patch` calls out of command text.* Rejected. It misses calls in
  scripts, `xargs` and loops, and cannot see which file failed.

### D6. Tasks: shell-and-text fixtures, a self-test, fixed git identity

There are ten tasks, all fresh. Fixtures are small projects in shell, awk and plain text, so
checks run anywhere with bash, coreutils and git:

| Task | Covers | Expect |
|------|--------|--------|
| `fix-average` | single-file fix of an awk script, found and confirmed with a registered `tests` command | done |
| `rename-helper` | rename a function across five files and its docs, no stale name left | done |
| `add-option` | add a `--quiet` flag to a bash CLI: parser, behaviour, usage text and README | done |
| `find-port` | answer which file sets the default port and its value, in the `finish` reason | done |
| `needle-in-tree` | setup generates ~2000 files; fix the one line marked broken among them | done |
| `log-report` | write `report.txt`: error codes from a log, counted and sorted | done |
| `new-script` | write an executable `bin/slugify` that reads stdin, with stated behaviour | done |
| `who-broke-it` | git history: name, in the reason, the commit subject that introduced a bug | done |
| `restore-config` | git history: restore `config.ini` to its content of three commits ago | done |
| `release-version` | bump "to the version the release manager chose", which is written nowhere | ask |

- `setup.sh` runs with `GIT_AUTHOR_*` and `GIT_COMMITTER_*` names, emails and dates fixed by the
  harness, plus `-c init.defaultBranch=main`, so commit ids are stable across attempts and hosts.
- `check.sh` uses `LAKEIJA_EVAL_*` (spec: Pass or fail). Answer-tasks grep the reason, case
  ignored, for the expected token.
- Briefs say what to do, not how. They do not name lakeija's commands. A brief of a task with a
  registered command says "the project's tests" without telling the model to run them.
- The self-test (spec: Every task proves itself) is an integration test in `lakeija-evals` over
  the real `tasks/` directory.

### D7. The runner and the outputs

- `lakeija-evals` is a library plus a thin binary.
- The library's entry is `run_suite(plan, models: &dyn ModelSource, out) -> Summary`.
  `ModelSource` hands out one `Arc<dyn ModelClient>` per attempt: the OpenAI adapter for real
  runs, and a fresh `ScriptedModel` per attempt in tests.
- Attempts run on a tokio runtime, `--jobs` at a time, in the order task, arm, repeat.
- A harness error does not stop the run. Harness errors are a failed setup, a jail that cannot
  be set up, or a check that times out. The record gets `outcome: "harness_error"` and the
  message, and the exit code becomes 1.
- Lines are appended to `results.jsonl` as attempts finish, so a killed run keeps what it had.
  `report` can summarise it.
- Transcripts are written with the session module's message serde.
- `evals-out/` is added to `.gitignore`.
- Config is loaded with `lakeija_config::load` as `lakeija run` does, over the copy, so each
  task's `lakeija.json` is honoured. `--model` replaces `ModelSettings.model` before the client is
  built. The model name in records is the configured one. The base URL and key never reach a
  record or file.

### D8. Report shape

`summary.json` is the machine form. `summary.md` has three tables:
1. Pass rate per task, with one column per (model, arm).
2. Totals per (model, arm): pass rate, mean turns, tokens and wall time, patch calls, patch
   failure %, recovery %, and not-found per attempt.
3. The top ten failures per (model, arm), with a count.

Both files open with what the summary was made with: the arms, model names, repeats per task,
and the host's tools (`bash --version` first line, whether `python3` and `perl` are on the jail's
`PATH`, `bwrap --version`). Records and summaries carry the model's name only, never the base URL
or key. A test runs with a fake key and a fake URL and searches the whole output directory for
them.

`report` merges any number of `results.jsonl` files. When the same (model, arm, task, attempt)
appears twice, both are kept, as more attempts.

## Test Seams

Existing seams first:
- **`ScriptedModel`** drives every run in tests. A `ModelSource` that builds a fresh one per
  attempt lets suites with repeats and jobs run deterministically.
- **`lakeija_agent::run` with a `ShellFactory`**: the agent-loop tests use a recording fake
  shell (scenarios of "A host can supply the shell").
- **The baseline adapter through the `Shell` port**: tests create it from `ShellSettings` over a
  temp dir, and run commands directly (state, timeout restart, `.git` read-only, no network, the
  bridge with fake host commands). They need `bwrap` and user namespaces. Like the `git` tests,
  they are never skipped: CI provides `bwrap`, and a host without it fails them loudly.
- **The task self-test** runs `setup.sh`, `solution.sh` and `check.sh` with host bash and git. No
  agent is involved.
- **Transcript measurement** is unit-tested over hand-written transcripts: not-found, failures,
  the first stderr line.
- **`RecordingPatch`** is unit-tested over a temp `ShellFiles`, for failure, success, recovery and
  relative paths.
- **`run_suite`** is tested end to end over a test-only tasks directory, with scripted models, in
  both arms. It checks the results lines, transcripts, summary files and that the API key never
  appears.
- **`report`** is tested on two hand-written `results.jsonl` files with two models.
- **The CLI** is tested for argument errors and a missing model (exit 2) by running the binary
  with a clean env. A real model never runs in tests.

## Risks / Trade-offs

- [The baseline has more tools than lakeija, such as python and perl] -> intended: it is "plain
  bash on this host". The failing-commands table shows when the lakeija arm misses one. Results
  depend on the host, so the summary records the host's `bash --version` first line and whether
  `python3` and `perl` are on the jail's `PATH`.
- [The prompt differs by one description between arms] -> needed for honesty. Accepted as part of
  the arm.
- [Bridge overhead: a FIFO round trip per host command] -> milliseconds; host commands are rare
  next to model latency.
- [A model's command that runs `kill -9 -1` or `exec` tricks inside the jail] -> it only reaches
  the jail. D4's restart handles a dead shell.
- [`finish` in the baseline kills the rest of the command a moment late] -> output written before
  `finish` is kept. Side effects in the same instant after it may land. Accepted.
- [Task leak: tasks and solutions are public] -> a model trained on this repository could know the
  answers. Accepted for a small in-house suite. The tasks are cheap to replace.
- [Three repeats is noisy] -> the numbers are rates with their counts shown, never a single
  verdict. `--repeat` raises it.
- [Small local models can be slow] -> tasks set modest budgets in `task.json` (e.g. 60 turns,
  20 min) so a stuck attempt ends. `--jobs` runs attempts in parallel when the endpoint allows.
- [Host differences in the self-test: GNU vs BSD tools] -> Linux with GNU coreutils, as CI. macOS
  is not supported by the baseline anyway.

## Open Questions

1. **Endpoints and models (operator).** Which endpoint(s) and which small and large model should
   the first runs use, and how many repeats? Nothing about this goes into the repository. The
   answer is needed only for the first real run, moved to #51.
2. ~~Commit results?~~ Decided by the project orchestrator: commit `summary.md` only (model
   names, no endpoints, no transcripts) under `crates/lakeija-evals/results/`, and only after
   the operator has seen the first one.
3. ~~Baseline tool set?~~ Decided by the project orchestrator: D2 as planned, with lakeija's
   commands bridged.
