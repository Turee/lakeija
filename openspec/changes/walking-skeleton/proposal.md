## Why

lakeija has its build decided (Rust on bashkit, OpenAI-style model client behind a port) but no
code yet. A walking skeleton - the thinnest run that goes from the command line through the model
and the virtual shell to a typed outcome - proves the pieces fit and gives every later change
(config files, registered commands, git, apply-patch, sessions, evals) a place to plug in.

## What Changes

- A Cargo workspace of four crates: `lakeija-config`, `lakeija-agent` (a library a Rust host can
  embed), `lakeija-cli` (the `lakeija` binary) and `lakeija-evals` (a stub). MIT licence.
- Checks - `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` - in a
  GitHub Actions workflow and in the context of `openspec/config.yaml`.
- A shell port and its bashkit adapter (bashkit pinned `=0.23.0`): the project directory
  mounted read-write at `/work`, its `.git` read-only, the task brief as the read-only file
  `/task/brief.md`, shell state kept between commands, limits raised to agent-sized values, every
  failed exec turned into a shell error with an exit code, long output cut to a budget.
- A model port with two adapters: OpenAI-style chat completions (hand-written, non-streaming,
  tool calls, retries) and a scripted fake for tests.
- The agent loop: system prompt, one tool (`bash`), the `finish <outcome> <reason>` command that
  ends the run with a typed outcome (`done`, `ask`, `failed`), a turn budget set by the harness,
  and a JSON-serialisable result.
- Model settings from environment variables (`LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`,
  `LAKEIJA_API_KEY`).
- The CLI: `lakeija run` takes the project directory and the brief, runs to the end, prints the
  outcome as JSON on stdout and progress on stderr.
- A README: what lakeija is and why, its ideas, how to run it.

## Capabilities

### New Capabilities

- `shell`: the virtual bash the model drives - the port, mounts, the brief file, state between
  calls, limits, how failures and long output reach the model.
- `model-client`: the model port, the OpenAI-style chat completions adapter and the fake.
- `agent-loop`: one run - system prompt, the bash tool, the `finish` command and its outcomes,
  the turn budget, text-only answers, the run result.
- `config`: model settings resolved from the environment.
- `cli`: the `lakeija run` command - its inputs, JSON result, progress and exit codes.

### Modified Capabilities

None (no specs exist yet).

## Impact

- New: `Cargo.toml` (workspace), `crates/lakeija-{config,agent,cli,evals}`, `LICENSE`,
  `.github/workflows/ci.yml`, `README.md` rewritten, `openspec/config.yaml` context gains the
  check commands.
- Dependencies: `bashkit =0.23.0` (feature `realfs`; `git` off), `tokio`, `reqwest` with rustls
  (no OpenSSL), `serde`/`serde_json`, `clap`, `thiserror`/`anyhow`; dev: `wiremock`, `tempfile`.
- Runtime: reads `LAKEIJA_*` from the environment and calls the model endpoint over HTTP(S).
  Writes only inside the project directory.
- Later changes, not here: JSON config files and schema, registered project commands, budgets
  configuration, `apply-patch`, git, sessions and resume, the parent protocol beyond the JSON
  outcome, an event stream, evals; bashkit issues #6, #7, #8 and the output recovery of #9.
