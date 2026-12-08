## Why

lakeija has its build decided (Rust on bashkit, OpenAI-style model client behind a port) but no
code yet. A walking skeleton - the thinnest run that goes from the command line through the model
and the virtual shell to a typed outcome - proves the pieces fit and gives every later change
(sessions, registered commands, host git, apply-patch, evals) a place to plug in.

## What Changes

- A Cargo workspace with three crates: `lakeija-config`, `lakeija-agent` (an embeddable library)
  and `lakeija-cli` (the `lakeija` binary). `lakeija-evals` waits for the change that brings evals.
- MIT licence, and the check commands (`cargo fmt --check`, `cargo clippy -- -D warnings`,
  `cargo test`) written in the README.
- A shell adapter over bashkit, pinned exactly (`=0.23.0`): the project directory mounted
  read-write at `/work`, its `.git` mounted read-only, shell state kept between commands,
  bashkit's limits raised, every failed exec turned into a shell error with an exit code, long
  output cut to a budget.
- A model port and its first adapter: OpenAI-style chat completions, non-streaming, with tool
  calls and retries on rate limits and server errors.
- The agent loop: system prompt, one tool (`bash`), the `finish <outcome> <reason>` command that
  ends the run with a typed outcome (`done`, `failed`, `blocked`, `ask`), a turn budget, and a
  reminder when the model answers without calling the tool.
- Config: models and keys from `~/.config/lakeija/config.json`, environment variables over it,
  and a JSON Schema generated from the types.
- The CLI: `lakeija run <task>` runs the loop on the current directory, shows progress on stderr
  and prints one JSON result on stdout, with an exit code a parent agent can act on.

## Capabilities

### New Capabilities

- `shell`: the virtual bash the model drives - mounts, state between calls, limits, how failures
  and long output reach the model.
- `model-client`: the model port and the OpenAI-style chat completions adapter - request, tool
  calls, errors and retries.
- `agent-loop`: one run - system prompt, the bash tool, the `finish` command and its outcomes,
  the turn budget, text-only answers.
- `config`: where models and keys come from, environment overrides, the generated JSON Schema.
- `cli`: the `lakeija` command - `run`, its result on stdout, progress on stderr, exit codes.

### Modified Capabilities

None (no specs exist yet).

## Impact

- New code: `Cargo.toml` (workspace), `crates/lakeija-config`, `crates/lakeija-agent`,
  `crates/lakeija-cli`, `LICENSE`, README.
- Dependencies: `bashkit =0.23.0` (features `realfs`; `git` off), `tokio`, `reqwest` with rustls
  (no OpenSSL, keeps a static build possible), `serde`/`serde_json`, `schemars`, `clap`,
  `thiserror`/`anyhow`; dev: a local HTTP mock (`wiremock`), `tempfile`.
- Runtime: the CLI reads `$XDG_CONFIG_HOME/lakeija/config.json` (default `~/.config`) and calls the
  configured model endpoint over HTTPS. Nothing else is written outside the project directory.
- Later changes, not here: `lakeija.json` (registered commands, budgets), sessions, streaming,
  Anthropic-style API, host git, `apply-patch`, `/task` files, evals, bashkit issues #5-#9.
