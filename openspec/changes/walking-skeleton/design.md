## Approval

- **Plan approval:** Pending <!-- operator, YYYY-MM-DD, their words or the hawkeye item -->
- **Reviewed commit:** <!-- sha of the commit with proposal, specs, design and verticals -->

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. -->

## Context

lakeija is a small coding agent meant to run as a subagent. Its model gets one tool, `bash`, and
that bash is bashkit, a virtual shell written in Rust, running in-process. The repository holds
only the Nix dev shell (Rust 1.99.1) and the OpenSpec setup.

Settled by the operator on 2026-12-09 (memory): Rust on bashkit pinned exactly behind a thin
adapter; a hand-written OpenAI-style client behind a port; four crates (`lakeija-config`,
`lakeija-agent`, `lakeija-cli`, `lakeija-evals`); JSON config with a generated schema, models and
keys in `~/.config/lakeija/config.json`, `lakeija.json` in the project for registered commands
and budgets, env over both; real git later, with `.git` mounted read-only; sessions under
`~/.local/state/lakeija/sessions/<id>/`; generous budgets; MIT; no shadowing of bash builtins, so
the run ends with `finish`, not `exit`; `ask` is the outcome a subagent uses to ask its parent.

The bashkit spike (task `bashkit-spike`, bashkit 0.23.0) is the source for every bashkit fact
below. Its known bugs are issues #5-#9 and stay out of this change.

## Goals / Non-Goals

**Goals:**

- `lakeija run "<task>"` against any OpenAI-style endpoint edits the real project through the
  virtual shell and ends with a typed outcome on stdout.
- The crate and module boundaries later changes plug into: the model port, the shell adapter, the
  host-command registration, the run API with a progress callback.
- Checks a worker runs before each commit: `cargo fmt --check`, `cargo clippy --all-targets -- -D
  warnings`, `cargo test` (in `nix develop`).

**Non-Goals:**

- `lakeija.json` (registered commands, project budgets), sessions and resume, streaming,
  Anthropic-style API, host `git`, `apply-patch`, `/task` virtual files, `lakeija-evals`,
  static/musl release builds, CI.
- Fixing or working around bashkit issues #5-#9 beyond the general error mapping below.
- Prompt quality. The prompt is the minimum that lets a model finish a task; evals tune it later.

## Decisions

**Workspace layout.** `crates/lakeija-config`, `crates/lakeija-agent`, `crates/lakeija-cli`
(binary `lakeija`); shared versions in `[workspace.dependencies]`, `edition = "2024"`,
`rust-version = "1.96"` (bashkit's floor). `lakeija-evals` is not created as an empty crate; it
comes with evals. *Alternative:* all four crates now - an empty crate is noise to maintain.

**bashkit stays inside one module.** `lakeija-agent::shell` is the only code that names a
bashkit type. It exposes `Shell::new(project_dir, ShellSettings)`, `Shell::run(command) ->
CommandResult { stdout, stderr, exit_code }`, and a way to register host commands (used by
`finish` now, by `git` and `apply-patch` later). Pin `bashkit = "=0.23.0"`, default features plus
`realfs`; `git` off. No `Shell` trait yet: bashkit is in-process and fast, so tests use the real
shell over a temp directory. *Alternative:* a trait now - nothing needs a second implementation.

**Mounts.** `mount_real_readwrite_at(dir, "/work")`, cwd `/work`, then
`mount_real_readonly_at(dir/.git, "/work/.git")` when `.git` exists. The spike tested the
directory case; whether a read-only mount works on a single file (the `.git` file of a git
worktree, as in broodmother's own worktrees) is not known - the worker finds out, and if bashkit
cannot mount a file, wraps the rw mount in a small `FileSystem` that refuses writes to `/work/.git`.
Why it matters now, before host git exists: a model-written `.git/config` filter driver runs the
next time the *operator* runs git in that directory.

**Error mapping.** `exec()` returning `Err` becomes `CommandResult { stdout: "", stderr: "bash:
<message>", exit_code: 124 if timeout else 1 }`. The output printed before the error is lost in
this change (accepted, issue #9). Host commands never return `Err`; they turn failures into
stderr and an exit code. The writable-mount warning bashkit prints on the host's stderr is left
alone (stderr is the progress stream anyway).

**Limits.** `SessionLimits` unlimited exec calls; `max_commands` and `max_loop_iterations`
1,000,000; per-command timeout 10 minutes by default (`ShellSettings`); bashkit's own output cap
left at its default, lakeija's output budget (30,000 bytes, head 40% / tail 60%, marker `[...
N bytes cut ...]`) applied on the combined text sent to the model. The function depth cap of 16
is accepted.

**Tool result text.** stdout, then `[stderr]` and stderr when not empty, then `[exit N]` on its
own line. One plain-text format the model reads easily; no JSON in the tool result.

**finish.** A host command registered as `finish` that validates `<done|failed|blocked|ask>
<reason...>`, stores the outcome in a slot the loop owns, and returns `ControlFlow::Exit(0)` so
the rest of the script does not run (spike: output before it is kept). The loop checks the slot
after every command; when set, the run ends after the current command and the remaining tool
calls of that message are not run. A `finish` in a pipeline stage or `$()` is still recorded (as
the spike saw) and ends the run - accepted: the model's intent is clear.

**Model port.** In `lakeija-agent::model`: `trait ModelClient { async fn complete(&self,
request: &ModelRequest) -> Result<ModelReply, ModelError> }` with lakeija's own message, tool
and usage types. Adapter `lakeija-agent::model::openai::OpenAiChat` (reqwest + rustls,
non-streaming, request timeout 10 minutes). Retries in the adapter: 429/5xx/connect errors, 3
retries, 1 s / 4 s / 16 s or `Retry-After`. *Alternatives:* `async-openai` or `rig` - 0.x crates
with heavy churn, and the operator chose a hand-written client.

**Loop.** `lakeija_agent::run(task, &dyn ModelClient, RunSettings { project_dir, max_turns,
shell }, on_event) -> RunResult { outcome, reason, turns, usage }`. `Outcome` is `Done | Failed |
Blocked | Ask | BudgetExhausted | Error`. Events: `ModelText`, `Command { command }`,
`CommandResult { exit_code, .. }`. Default `max_turns` 200. A turn is one model request.

**Config.** `lakeija-config` owns serde types with `deny_unknown_fields` and `schemars`
derives, `load(path)`, and `resolve(file, env, cli_choice) -> ResolvedModel { base_url, model,
api_key }`. Env is passed in as a map, so tests never touch the process environment.
`lakeija.json` is not read yet.

**CLI.** `clap` with `run` and `config schema`. stdout carries only the final JSON
(`{"outcome","reason","turns","usage":{"input_tokens","output_tokens"}}`); progress goes to
stderr as `$ <command>` and `[exit N]` lines and the model's text. Exit codes: 0 done; 1 failed,
blocked, ask, budget_exhausted; 2 usage (clap's default); 3 error or config error.

## Test Seams

1. **Shell adapter** - `Shell` over a `tempfile` project directory: real bashkit, real files.
   Covers mounts, `.git`, state, error mapping, limits, output budget.
2. **Model port** - `ModelClient` implemented by a scripted fake (a queue of replies, recording
   requests). Drives the loop tests in `lakeija-agent`.
3. **OpenAI adapter over HTTP** - `wiremock` serving canned chat-completions replies on
   localhost: request shape, tool-call parsing, retries, errors.
4. **Config** - `load`/`resolve` with temp files and an env map.
5. **CLI end to end** - the built `lakeija` binary (`assert_cmd`-style, via
   `CARGO_BIN_EXE_lakeija`) with `XDG_CONFIG_HOME` pointing at a temp config whose model URL is a
   `wiremock` server; asserts stdout JSON, exit code, files in the temp project.
6. **A real model** - the operator, by hand (vertical 6).

## Risks / Trade-offs

- [bashkit 0.x churn, one maintainer] -> exact pin, every bashkit type inside `shell`, and the
  shell tests double as the regression suite for an upgrade.
- [Output lost when an exec fails] -> accepted for now; the model sees which limit hit. Issue #9
  covers recovering it (bashkit's streaming callback).
- [`finish` in `$()` or a pipe ends the run] -> accepted.
- [No partial-output streaming to the parent] -> progress on stderr is enough for a person;
  structured events come with sessions.
- [Non-streaming requests with long generations can hit proxy timeouts] -> 10-minute request
  timeout; streaming is a later change.
- [A model that never calls `finish` burns 200 turns] -> the turn budget is a flag; tokens and
  wall-time budgets come with `lakeija.json`.
- [The bashkit writable-mount warning on stderr] -> left as is.
