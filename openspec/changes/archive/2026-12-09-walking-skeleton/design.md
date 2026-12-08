## Approval

- **Plan approval:** Approved by the project orchestrator of lakeija in the operator's place
  (operator 2026-12-09: "you review them"), 2026-12-09: "approved with four amendments" -
  turn budget 1000, one exit code per outcome, the LICENSE copyright line, CI permissions and
  pinned actions; all four are in the reviewed commit.
- **Reviewed commit:** 2ab2abe (review of 54f05dd plus the four amendments)

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. In this project the
     project orchestrator reviews and approves plans in the operator's place (operator, 2026-12-09). -->

## Context

lakeija is a small coding agent meant to run as a subagent. Its model gets one tool, `bash`, and
that bash is bashkit, a virtual shell written in Rust, running in-process: only what the host
registers can run. The repository holds only the Nix dev shell (Rust 1.99.1) and the OpenSpec
setup.

Settled by the operator (2026-12-09): Rust on bashkit pinned exactly behind a thin adapter; a
hand-written OpenAI-style client behind a port; four crates (`lakeija-config`, `lakeija-agent`,
`lakeija-cli`, `lakeija-evals`); no shadowing of bash builtins, so the run ends with `finish`,
not `exit`; `ask` is the outcome a subagent uses to ask its parent; generous budgets; MIT. The
repository is public: everything here is written fresh.

The bashkit facts below come from the project's bashkit spike (bashkit 0.23.0). Its known bugs
are issues #5-#9.

## Goals / Non-Goals

**Goals:**

- `lakeija run --dir <project> <brief>` against an OpenAI-style endpoint edits the real project
  through the virtual shell and prints a typed outcome as JSON.
- The seams later changes plug into: the shell port, host-command registration, the model port,
  the run function with its progress callback, `lakeija-config`.
- Checks green locally and in CI on every vertical.

**Non-Goals:**

- JSON config files and schema, registered project commands, budgets configuration,
  `apply-patch`, git, sessions and resume, the parent protocol beyond the JSON outcome, an event
  stream, evals (`lakeija-evals` is a stub), streaming, Anthropic-style API, release builds.
- bashkit issues #6 (`rm -f` on read-only exits 0), #7 (`http` exits 0 without network), #8
  (overlay seeds), and recovering the output lost in #9. #5 (`tee` onto a read-only file) and the
  lost call of #9 are covered by the error mapping: the model gets an error and an exit code.
- Prompt quality: the prompt is the minimum that lets a model finish a task; evals tune it later.

## Decisions

**Workspace.** `crates/lakeija-config`, `crates/lakeija-agent`, `crates/lakeija-cli` (binary
`lakeija`), `crates/lakeija-evals` (`publish = false`, a lib with a doc comment only). Shared
versions in `[workspace.dependencies]`, `edition = "2024"`, `rust-version = "1.96"` (bashkit's
floor), `license = "MIT"` in every crate. `LICENSE` is the MIT text with
`Copyright (c) 2026 The lakeija authors`.

**Checks and CI.** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace`. `.github/workflows/ci.yml` runs them on pushes and pull
requests inside the repository's own dev shell (`nix develop -c ...`, Nix installed by a
maintained installer action), so CI and local runs use the same toolchain. The repository is
public: the workflow sets `permissions: contents: read` at the top and pins every third-party
action to a release version. The commands are
written into the `context` of `openspec/config.yaml`, which every agent sees.
*Alternative:* `dtolnay/rust-toolchain` stable - faster to set up, but a second toolchain that
can drift from the dev shell.

**Shell port.** `lakeija_agent::shell::Shell` - a small trait: `async fn run(&mut self, command:
&str) -> CommandResult { stdout, stderr, exit_code }`. The adapter `BashkitShell` is the only code
that names a bashkit type; it takes `ShellSettings { project_dir, brief, timeout, host_commands }`
where a host command is lakeija's own trait (`name`, `run(args, stdin) -> HostCommandOutput {
result: CommandResult, end_script }`), turned into a bashkit `Builtin` inside the adapter. A host
command can also end the script (needed by `finish`). `ShellSettings` also holds the output
budget, which the adapter applies to every result (`shell::cut_to_budget`). Pin `bashkit = "=0.23.0"`, default features plus `realfs`; `git` off.

**Mounts.** `/work` = the project directory read-write, cwd `/work`. `.git`: read-only mount on
top (`mount_real_readonly_at(dir/.git, "/work/.git")`) - tested by the spike for a directory. For a
`.git` *file* (a git worktree) a read-only file mount is untested; the worker checks, and if
bashkit cannot do it, wraps the rw mount in a small `FileSystem` that refuses writes to
`/work/.git`, and records which it took in this section. Why it matters before git exists: a
model-written `.git/config` filter driver would run the next time a person runs git there.
`/task/brief.md`: `mount_readonly_text` with the brief.

*Taken (vertical 2):* the wrapping `FileSystem`, `GitGuardFs`, for both forms of `.git`; no
read-only mount. bashkit 0.23.0's `RealFs` opens only directories, so a `.git` file cannot be
mounted, and a mount would not hold anyway: `RealFs` follows symlinks inside the project itself,
so `ln -s .git g && echo x >> g/config` reaches the `.git` below a mount through the rw `/work`
file system. `GitGuardFs` wraps `/work` and refuses every change (write, append, mkdir, remove,
rename from or to, copy to, symlink, chmod, mtime, mkfifo) whose path starts with `.git`, checked
on the path as given and again with its parent directory resolved on the host, so links into
`.git` are refused too; it also stops `rm`, `mv` and re-creation of the `.git` entry itself. The
refusal is the error bashkit's `ReadOnlyFs` gives ("filesystem is read-only"). Accepted: a race
between that check and the write by a background job that swaps a symlink in between.
The mounts are added with `Bash::mount` after `build()`, not with the builder's `mount_*`
methods: the builder puts its text files (`mount_readonly_text`) in an in-memory overlay above
the real mounts, so every write to `/work` would stay in memory. `/work` is a `RealFs` opened
by the adapter on the canonical project path; `/task` is a `ReadOnlyFs` over an `InMemoryFs`
holding `brief.md`. The builder's sensitive-path refusal (`/home`, `/etc`, ...) does not apply:
the project directory is the user's choice.

**Error mapping.** `exec()` returning `Err` becomes `CommandResult { stdout: "", stderr: "bash:
<message>", exit_code: 124 if timeout else 1 }`; the shell stays usable. Host commands never
return `Err`. (Without the builder's real mounts bashkit prints no writable-mount warning.)

**Limits.** Session exec calls unlimited; `max_commands` and `max_loop_iterations` 1,000,000;
per-command timeout 10 minutes (an adapter setting, not user configuration yet). The function
depth cap of 16 is accepted. Output budget 30,000 bytes on the combined text sent to the model:
head 40%, tail 60%, marker `[... N bytes cut ...]`.

**Tool result text.** stdout, then `[stderr]` and stderr when not empty, then `[exit N]` on its
own line. Plain text the model reads easily.

**finish.** A host command `finish <done|ask|failed> <reason...>` that stores the outcome in a
slot the loop owns and ends the script (bashkit `ControlFlow::Exit(0)`; the spike showed output
before it is kept and the rest of the script does not run). The loop checks the slot after every
command; when set, the run ends and the remaining tool calls of that message are not run. A
`finish` in a pipeline stage or `$()` is still recorded and ends the run - accepted.

**Outcomes.** `done | ask | failed` from the model, `budget_exhausted | error` from the harness,
serialised in snake_case.

**Model port.** `lakeija_agent::model::ModelClient` - `async fn complete(&self, &ModelRequest)
-> Result<ModelReply, ModelError>` over lakeija's own message, tool-call and usage types.
Adapters: `model::openai::OpenAiChat` (reqwest + rustls, non-streaming, request timeout 10
minutes, retries on 429/5xx/connect: 3 retries, 1 s / 4 s / 16 s or `Retry-After`, delays
injectable for tests) and `model::fake::ScriptedModel` (public, so hosts and later evals can use
it). *Alternative:* `async-openai` or `rig` - 0.x crates with heavy churn; the operator chose a
hand-written client.

**Loop.** `lakeija_agent::run(brief, &dyn ModelClient, RunSettings { project_dir, max_turns,
shell }, on_event) -> RunResult { outcome, reason, turns, usage }` (`Serialize`). Events:
`ModelText`, `Command`, `CommandDone { exit_code }`. Default `max_turns` 1000 (generous: a small local model may work for an hour); a turn is one model
request. The first user message holds the brief; the system prompt points at `/task/brief.md` too.

**Config.** `lakeija-config::resolve_model(env: &HashMap<String,String>) -> Result<ModelSettings>`
reading `LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`, `LAKEIJA_API_KEY`. The JSON config files come later
and slot in before the env.

**CLI.** `clap`, one subcommand `run` with `--dir`, `--brief <file|->` or the brief as trailing
arguments. stdout carries only the final JSON; stderr carries `$ <command>`, `[exit N]` and the
model's text. Exit codes, one per outcome: 0 done, 1 failed, 2 usage, 3 error (model failure or missing
settings), 4 ask, 5 budget_exhausted.

## Test Seams

1. **Shell port over a temp project** - `BashkitShell` on a `tempfile` directory: real bashkit,
   real files. Covers every `shell` scenario.
2. **Model port** - `ScriptedModel` drives the loop tests in `lakeija-agent`, together with the
   real `BashkitShell` over a temp project. The whole-loop acceptance test lives here: brief read
   from `/task/brief.md`, a file edited through `bash`, `finish done`, the result's JSON asserted.
3. **OpenAI adapter over HTTP** - `wiremock` on localhost: request shape, tool-call parsing,
   retries, errors.
4. **Config** - `resolve_model` with a hand-built env map.
5. **CLI end to end** - the built `lakeija` binary (`CARGO_BIN_EXE_lakeija`) with
   `LAKEIJA_BASE_URL` pointing at a `wiremock` server: stdout JSON, exit code, files in the temp
   project, progress on stderr.

## Risks / Trade-offs

- [bashkit 0.x churn, one maintainer] -> exact pin, every bashkit type inside one adapter behind
  the shell port, and the shell tests double as the regression suite for an upgrade.
- [Output lost when an exec fails] -> accepted; the model still sees which limit hit. #9.
- [`finish` in `$()` or a pipe ends the run] -> accepted.
- [Non-streaming requests with long generations can hit proxy timeouts] -> 10-minute request
  timeout; streaming is a later change.
- [A model that never calls `finish` burns 1000 turns] -> turn budget; token and time budgets come
  with budgets configuration.
- [CI through Nix is slower to start] -> accepted for one toolchain; cache later if it hurts.
- [No run against a real model in this change] -> every seam is tested with fakes; a real run is
  the first thing the evals change does. Anyone can try it with the README's example.
