## Approval

- **Plan approval:** project orchestrator (in the operator's place), 2026-12-10: "plan APPROVED
  at 10f6cfd by the project orchestrator (2026-12-10), all five verticals, tiers and models as
  you set them". Choices (b) and (c) were accepted. On (a), patch numbers are kept, with a
  cheap improvement: count patch calls and failures from the transcripts. On (d), the vertical 4
  worker may make one real `parent-alone` attempt, and the vertical 5 worker one real `parent`
  attempt only if a lakeija endpoint is available. The PR body says what was confirmed live.
  Two notes were folded in without a second review: the Tokens table shows each side's total,
  mean per attempt and mean per passed attempt; and an attempt where the parent did the work
  itself is visible (decision 12).
- **Reviewed commit:** 10f6cfd

## Context

`lakeija-evals` (archived changes `evals` and `apply-git-diffs`) runs task directories
(`task.json`, `brief.md`, `project/`, `check.sh`, `solution.sh`, `setup.sh`) through
`lakeija_agent::run` in two arms:
- `lakeija`, the bashkit shell;
- `baseline`, a persistent real bash in a bubblewrap jail, with lakeija's commands bridged in.

Each attempt records a `Record` line in `results.jsonl`, and `summary.{json,md}` is built from
those lines. Registered commands from the project's `lakeija.json` run as host processes in the
project directory. `lakeija run` and `lakeija resume` print one JSON result per invocation. That
result counts the invocation's own turns and usage. Sessions live under
`$XDG_STATE_HOME/lakeija/sessions/<id>/` with `messages.jsonl` and `meta.json`.

The project orchestrator's brief (2026-12-10) carries the operator's decision: the Aider
polyglot benchmark, Python first, with Claude Sonnet as the parent that delegates to lakeija on a
small local model. Both sides' tokens are measured. The brief adds the `lakeija-alone` and
`parent-alone` arms, confinement of the tests, resumable runs, budgets from the command line,
and testing with `ScriptedModel` and a fake `claude`.

Facts checked while planning:
- The benchmark has 34 Python exercises under `python/exercises/practice/`. Each has
  `.docs/instructions.md` (sometimes `instructions.append.md`) and `.meta/config.json`, whose
  `files.solution`, `files.test` and `files.example` name the stub, the tests and the reference
  solution. The repository declares no licence. Its HEAD on 2026-12-10 is
  `7e0611e77b54e2dea774cdc0aa00cf9f7ed6144f`, which becomes the pin.
- `claude` 2.1.341 has the flags `-p`, `--output-format json|stream-json`, `--model`,
  `--tools`, `--allowedTools`, `--permission-mode dontAsk`, `--permission-prompts none`,
  `--restricted`, `--safe-mode`, `--setting-sources`, `--strict-mcp-config`,
  `--no-session-persistence` and `--max-budget-usd`.
- The final JSON result of `claude -p` holds `subtype`, `is_error`, `num_turns`, `result`,
  `total_cost_usd`, and `usage` with `input_tokens`, `output_tokens`,
  `cache_read_input_tokens` and `cache_creation_input_tokens`. It also holds `modelUsage`, per
  model, with `inputTokens`, `outputTokens`, `cacheReadInputTokens`,
  `cacheCreationInputTokens` and `costUSD`, and `permission_denials`. With `stream-json` this
  object is the last event, `type: "result"`.

## Goals / Non-Goals

**Goals:**

- Python polyglot exercises run in every arm with no exercise text in the repository.
- Model-written Python runs only jailed: no network, and only a temporary copy of the files.
- The `parent` arm measures lakeija as it is meant to be used, and the other arms give the
  numbers something to compare against.
- Both sides' tokens and cost per attempt, per arm and per passed attempt.
- A long run on a slow local model survives an interruption.

**Non-Goals:**

- Go, Rust and the other languages, beyond a mapping that can take them.
- Aider's own protocol (two tries with test output fed back), or numbers comparable with its
  leaderboard.
- Patch numbers for lakeija inside the `parent` arm (see decision 8).
- Changes to `lakeija-agent`, `lakeija-cli` or `lakeija-config`.
- The real run and committing its summary. The project orchestrator does that after the merge.

## Decisions

### 1. Imported exercises are ordinary tasks

The importer writes task directories in today's format. The loader, the attempt flow, the
self-test, `results.jsonl`, the summary and `report` all work on them unchanged. Only two
things are added to the format:
- `check_timeout_secs` in `task.json`, because pytest with a 180 s limit does not fit the fixed
  60 s check;
- leave to keep other files in the task directory. The grader uses `exercise/`, and the loader
  already ignores extra files.

- *Alternative: a separate polyglot runner.* It would duplicate the attempt flow, the
  records and the summary for no gain.

### 2. Fetching with host git at a pinned commit

The import runs `git init`, `git fetch --depth 1 <url> <sha>` and `git checkout FETCH_HEAD`
into `<cache>/polyglot/<sha>/source.partial`. It renames that to `source` only after success,
so an interrupted fetch never looks finished. `--source <dir>` takes a local checkout and skips
the network. `git` is already in the dev shell.

- *Alternative: download a tarball over HTTP.* This needs an HTTP and TLS dependency in
  `lakeija-evals`, which has none today.

### 3. A language table

A `Language` value holds:
- its directory in the benchmark (`python`);
- the test command's name (`test-python`);
- the program and arguments run in the jail (`python3 -m pytest -q -p no:cacheprovider`);
- its brief rules.

The importer and `sandbox-test` take it by name, and only `python` is in the table. Go and Rust
add a row and their toolchains, plus a jail if their tests need one.

### 4. `sandbox-test`: a one-shot jail over a copy

`lakeija-evals sandbox-test python` copies its working directory to a temporary directory. It
then runs one `bwrap` with:
- `--unshare-all --die-with-parent --new-session`;
- the baseline's read-only system directories (`SYSTEM_DIRS`, `/nix/store`,
  `/run/current-system`);
- the copy bound at `/work`, a private `/tmp`, `/proc` and `/dev`;
- `--clearenv` with `PATH` from `system_path()`, `HOME=/tmp`, `LANG` and
  `PYTHONDONTWRITEBYTECODE=1`.

It reuses the baseline's `Programs`, `system_path()` and probe code, moved to a shared
`jail` module. That module is not the persistent shell: a test run needs no state between
calls. The process group is killed after 180 s. The copy keeps the model's edits out of the
real tree, as the brief asks. The jail keeps out the network, the home directory and the host's
processes.

- The registered `test-python` has no `timeout_secs` of its own. `sandbox-test` keeps its own
  limit, so the command-timeout budget (600 s by default) stays the outer bound. A
  `--command-timeout-secs` below 180 cuts tests short, and the README says so.
- `lakeija.json` registers `test-python` by the absolute path of the `lakeija-evals` that
  imported the tasks, with a description, so the prompt shows the description and not the path.
  Moving the binary needs a new import. The path is in the cache, not in the repository.
- `flake.nix` gets `(python3.withPackages (ps: [ ps.pytest ]))` on every system. bwrap stays
  Linux only, so `sandbox-test` and the grader work only on Linux. Elsewhere they exit 126, as
  `git` does.

### 5. The grader rebuilds the exercise from the solution files

`check.sh` is one line: `exec "$LAKEIJA_EVALS_BIN" polyglot grade "$LAKEIJA_EVAL_TASK"`.
`polyglot grade` builds a new directory from `exercise/` (without `.meta/` and `.docs/`), copies
in only `files.solution` from the attempt, and runs `sandbox-test` once. The original tests
come back this way, and a stray `conftest.py` or an edited test has no effect. The check timeout
is 240 s, the test limit plus room for the copies. `solution.sh` copies the example over the
solution, which proves each imported task: the stub fails, the example passes.

### 6. The parent is headless Claude Code with enforced tools

For each attempt of a parent arm the harness runs:

```text
claude -p --output-format stream-json --verbose --model <parent-model>
       --no-session-persistence --restricted --safe-mode --strict-mcp-config
       --permission-mode dontAsk --permission-prompts none
       --tools <arm's tools> --allowedTools <arm's rules>
       [--max-budget-usd <x>]
```

The prompt goes on stdin. The `parent` arm gets the tools `Bash,Read,Glob,Grep`, with the rules
`Bash(lakeija run:*)`, `Bash(lakeija resume:*)`, `Bash(test-python:*)`, `Read`, `Glob` and
`Grep`. `parent-alone` gets `Bash,Read,Edit,Write,Glob,Grep`, with `Bash(test-python:*)` and
the file tools.
- `--restricted` confines the file tools to the copy. The parent therefore cannot read the
  task's `solution.sh`, `exercise/.meta/example.py` or the shim's settings file.
- `--safe-mode` leaves out the operator's `CLAUDE.md`, skills, hooks and plugins, so runs do not
  depend on the host's setup.
- Authentication is whatever the CLI is logged in with, so `--bare` is not used: it reads only
  `ANTHROPIC_API_KEY`.
- The worker checks each flag against the installed `claude --help`. If a flag is missing, it
  reports that and does not guess.

**Enforced, not only instructed.** If the parent may edit files, Sonnet will often write the
solution itself, and the arm would no longer measure delegation. Denied tool calls are counted
(`permission_denials`), so attempts to go around the rule show in the record.

**Delegation rounds.** At most 5 lakeija calls per attempt (`--max-delegations`), `run` and
`resume` counted alike, enforced by the shim. That is one run and up to four resumes or fresh
runs. It is generous for a 34-exercise suite, and it bounds a parent that loops. The parent's
own turns are not capped beyond its money budget and the 3600 s time limit.

- *Alternative: a parent loop written in Rust over an Anthropic-style API.* This gives exact
  control, but it is not "lakeija as it is meant to be used", and the operator's setup named
  Claude Code.
- *Alternative: `--output-format json` only.* The parent's transcript would then be lost.
  `stream-json` ends with the same result object and also gives the transcript, of which the
  `assistant`, `user` and `result` events are kept. The `system` events, which carry host
  details, are dropped.

### 7. The delegation shim keeps the key out of Claude's environment

The attempt's root holds:
- `work/`, the copy, which is the parent's working directory;
- `bin/`, first on the parent's `PATH`;
- `state/`, mode 0700, with `delegate.env` (mode 0600: the harness's `LAKEIJA_` variables
  and the budget overrides as `LAKEIJA_MAX_*`), `delegations.jsonl` and `xdg-state/`.

`bin/lakeija` is a two-line sh script:
`exec '<lakeija-evals>' delegate --state '<state>' --work '<work>' -- "$@"`.
`bin/test-python` execs `<lakeija-evals> sandbox-test python "$@"`. The hidden subcommand
`delegate`:
- checks the subcommand (`run` or `resume`) and `--dir`;
- counts the calls already in the log;
- runs the real `lakeija`, with stdin, stdout and stderr passed through and stdout also kept;
- appends `{kind, exit_code, wall_secs, result}` to the log.

The Claude CLI's environment has no `LAKEIJA_` variable. `--restricted` keeps `Read` off
`state/`, and `Bash` can run nothing but the three commands. The key therefore has no path into
the parent's context.

- *Alternative: pass `LAKEIJA_` through Claude's environment.* Simpler, but every Claude tool
  would inherit the key. The shim exists anyway to count the calls.

### 8. lakeija's side under a parent comes from the log and the sessions

- Tokens, turns and outcome are summed from the per-call results in `delegations.jsonl`.
  `resume` reports its own turns and usage, as the CLI documents.
- Wall time is the shim's timing.
- Command numbers come from `command_stats` over each session's final `messages.jsonl`, which
  holds the whole conversation after a resume.

Exact patch numbers need `RecordingPatch` inside lakeija's process, and the CLI does not offer
that. As the approval asked, the `parent` arm counts only patch calls (a `bash` command starting
`apply-patch`, `apply_patch` or `git apply`) and failed ones (a non-zero exit) from the same
transcripts. Recoveries, fuzzy hunks and formats show "-". The `lakeija` arm still measures all
of them on the same tasks.

### 9. Record and summary

`Record` gets `#[serde(default)]` fields, so older `results.jsonl` lines still read:
- `parent_models`, `parent_input_tokens`, `parent_output_tokens`,
  `parent_cache_read_tokens`, `parent_cache_creation_tokens`, `parent_cost_usd`,
  `parent_turns`, `parent_wall_time_secs` and `parent_permission_denials`;
- `lakeija_invocations`, `lakeija_refused` and `lakeija_last_outcome`.

The existing `turns`, `input_tokens`, `output_tokens` and `wall_time_secs` stay lakeija's
numbers in every arm. `model` is lakeija's model, or the parent's model in `parent-alone`, and
summary columns stay keyed by (model, arm). The summary adds:
- a "Parent" table for the arms with a parent;
- a "Tokens" table with, for each side, the total, the mean per attempt and the mean per passed
  attempt, and the cost. Tokens per solved task is the number the operator wants;
- the count of passed attempts with no successful delegation, and of attempts where the parent
  changed the copy itself.

Using parent tokens per passed attempt as the headline comparison (`parent` against
`parent-alone`) is the question "does delegating save parent tokens".

### 10. Arm names and defaults

The arms are `lakeija` (this is "lakeija-alone"; the name is kept so that older results and
specs stay valid), `baseline`, `parent` and `parent-alone`. The default stays `lakeija` and
`baseline`. The parent arms spend the operator's Claude budget, so they run only when `--arm`
names them. A polyglot run is
`--tasks <dir> --arm parent --arm lakeija --arm parent-alone`.

### 11. Resuming and budgets

- `--resume` reads `results.jsonl` in `--out`. It skips the (task, arm, attempt) keys it holds,
  unless their record is a harness error. It appends new records, and the summary keeps the
  last record per key.
- The run's `run.json` records the model. A resume with another model exits 2, so one
  directory never mixes runs by accident.
- The budget overrides go into `RunSettings` over the task's and the config's budgets. In the
  `parent` arm they reach lakeija as `LAKEIJA_MAX_TURNS`, `LAKEIJA_MAX_TOKENS`,
  `LAKEIJA_MAX_WALL_TIME_SECS` and `LAKEIJA_COMMAND_TIMEOUT_SECS` in `delegate.env`, which are
  the variables lakeija already reads.

### 12. Seeing a parent that did the work itself

The `parent` arm cannot edit, but this must be visible in the record, not only assumed. The
record holds:
- `lakeija_invocations`;
- `lakeija_successful`, the calls whose lakeija outcome was `done`;
- `parent_permission_denials`;
- `parent_changed_files`.

The shim hashes the copy's files (paths and contents, in sorted order) before and after each
lakeija call, into the delegation log. The harness hashes the copy before the CLI starts and
after it ends. A change between one lakeija call and the next, or between a call and the start
or end of the run, is a change by the parent, and `parent_changed_files` is then true.
`test-python` cannot cause such a change, because it works on a copy. The tests use the fake
`claude` for both cases: a denial (a canned `permission_denials` entry for `Write`) and a write
that gets around the rules (the fake writes the file itself). The real check that a `Write`
is denied happens in the one real attempt, when there is one.

## Test Seams

Existing seams first:
- `ModelSource` / `ScriptedModel` drive the `lakeija` and `baseline` arms in `cargo test`.
- `run_cli(args, env, build_models)` is the program as a function.
- `prove_task` is the self-test.
- `HostTools::detect`.

New seams:
- **A benchmark fixture** under `crates/lakeija-evals/tests/fixtures/polyglot/`, written fresh
  for these tests. It is laid out like the benchmark: `python/exercises/practice/<name>/` with
  `.docs`, `.meta/config.json`, a stub, a test and an example. It has two tiny exercises (for
  example `add-two`, and one with `instructions.append.md`) and one broken exercise. Nothing is
  copied from Exercism.
- **`sandbox-test` against small pytest directories**, written in the tests: passing,
  failing, network, writes and timeout. It needs `python3` with pytest and bwrap, which CI gets
  from `nix develop` and its userns sysctl. Tests skip with a note only where the existing
  baseline tests already skip, and CI never skips.
- **`--claude-bin <fake>`**: a shell script written by each test. It records its argv, cwd,
  stdin and environment to files, and may run commands such as `lakeija run ...` or
  `test-python`. It then prints canned stream-json events ending in a `result` event.
- **`--lakeija-bin <fake>`**: a script that records its argv and environment, makes a
  session directory under `$XDG_STATE_HOME/lakeija/sessions/<id>/` with a canned
  `messages.jsonl`, and prints a canned result JSON. With these two, the shim, the log, the
  sums and the key's path are all tested without a network.
- **The `lakeija` arm on an imported fixture task with `ScriptedModel`.** The scripted model
  writes the solution with `apply-patch`, runs `test-python` (the real registered command, so
  the jail runs) and calls `finish done`. The grader then passes it.
- **The importer's fetch path** is tested with `--source` and with a local bare repository
  as the URL, through a hidden `--url` option. No test uses the network.

## Risks / Trade-offs

- [The Claude CLI's flags or JSON change between versions] -> The summary records
  `claude --version`. The parser reads only the result fields listed above and treats a missing
  `modelUsage` as zero tokens with a warning. The real run is a human step.
- [`--restricted` or `--safe-mode` behaves differently from its help text, for example it
  blocks the OAuth login] -> The project orchestrator's first real run on one task finds out.
  The fix is a flag change in one place.
- [The parent finds a way round the rules, for example a `test-python` argument that runs
  code] -> `sandbox-test` passes arguments to pytest only, inside the jail, over a copy. The
  worst case is code run in the jail, which pytest does anyway.
- [Imported tasks hold an absolute path to `lakeija-evals`] -> A rebuilt binary at the same path
  is fine. A moved binary needs a re-import, and `prove` shows the failure at once.
- [A slow local model makes a 34 × 3 × 3 run take many hours] -> `--resume`, `--task`,
  `--repeat` and the budget overrides. Attempts run one at a time by default.
- [The benchmark repository has no licence] -> Nothing from it is committed, and results name
  exercises only by their names.
- [lakeija's patch numbers are missing in the `parent` arm] -> Accepted (decision 8). The
  `lakeija` arm measures them on the same tasks.
- [A pass on a parent arm counts the parent's work] -> In `parent` the parent cannot edit. It can
  still hand lakeija the whole solution in a brief. Its briefs are kept in the parent
  transcript for a human to judge. This is not prevented.

## Open Questions

- May a worker spend a few cents of the operator's Claude budget on one real `parent-alone`
  attempt on one fixture task, to confirm the flags in decision 6 on the installed CLI?
  Recommended: yes, once, in vertical 3. Without it, the first real check happens in the
  project orchestrator's run.
