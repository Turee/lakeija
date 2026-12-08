## Overview

The skeleton is built inside out: the workspace with the shell adapter first (the riskiest part,
bashkit), then the model port and its OpenAI adapter, then the loop with `finish` on top of both,
then config, then the CLI that wires them into `lakeija run`, and last a run against a real
model by the operator. Each vertical leaves the workspace green under fmt, clippy and test.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Workspace and shell adapter | TBD | AFK | hard | integration tests on a temp project | - | `Shell` over bashkit: mounts, read-only `.git`, state, errors, limits, output budget |
| 2 | Model port and OpenAI adapter | TBD | AFK | medium | unit tests, wiremock | 1 | `ModelClient` port and `OpenAiChat` with tool calls and retries |
| 3 | Agent loop and finish | TBD | AFK | medium | loop tests with a scripted model and the real shell | 1, 2 | `run()` with prompt, bash tool, `finish` outcomes, turn budget, events |
| 4 | Config | TBD | AFK | easy | unit tests with temp files and an env map | 1 | `config.json` loading, env overrides, JSON Schema |
| 5 | CLI | TBD | AFK | medium | end-to-end tests of the binary against wiremock | 3, 4 | `lakeija run` and `lakeija config schema`, JSON result, exit codes |
| 6 | Run against a real model | TBD | HITL | easy | needs human | 5 | the operator sees a real model finish a task in a scratch project |

## 1. Workspace and shell adapter <a id="v1-workspace-and-shell-adapter"></a>

- **Type:** AFK
- **Tier:** hard - bashkit's mount, limit and error APIs need checking against 0.23.0's source, and the read-only `.git` file case is untested.
- **Verified with:** integration tests in `lakeija-agent` over `tempfile` project directories
- **Blocked by:** None
- **Issue:** TBD
- **Specs:** shell: Project mounted at /work; .git is read-only; State persists between commands; Failures become shell errors; Limits sized for an agent; No network and no host processes; Output cut to a budget
- **Human step:** None

Creates the Cargo workspace (`lakeija-config`, `lakeija-agent`, `lakeija-cli` as crates; config
and cli may hold only a stub until their verticals), the MIT `LICENSE`, the README's development
section with the check commands. In `lakeija-agent`, the `shell`
module wraps bashkit `=0.23.0`: a `Shell` over a project directory that runs commands and returns
stdout, stderr and an exit code, never an error, and registers host commands for later verticals.

**Acceptance:**

- [ ] 1.1 `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass in `nix develop`, and README names these commands
- [ ] 1.2 Every scenario of the `shell` spec has a passing test
- [ ] 1.3 No bashkit type appears outside `lakeija-agent::shell`'s private items; `bashkit` is pinned `=0.23.0` with `git` off
- [ ] 1.4 Both `.git` forms (directory, file) are read-only from the shell, with the result recorded in the design if a fallback was needed
- [ ] 1.5 `LICENSE` holds the MIT licence and every crate declares `license = "MIT"`

## 2. Model port and OpenAI adapter <a id="v2-model-port-and-openai-adapter"></a>

- **Type:** AFK
- **Tier:** medium - a known wire format; the choices are the shape of lakeija's own message types and the retry loop.
- **Verified with:** unit tests and `wiremock` HTTP tests in `lakeija-agent`
- **Blocked by:** 1
- **Issue:** TBD
- **Specs:** model-client: A provider-neutral model port; OpenAI-style chat completions adapter; Retries on passing failures
- **Human step:** None

The `ModelClient` port with lakeija's own request, message, tool-call and usage types, and the
`OpenAiChat` adapter that speaks `/chat/completions` over reqwest with rustls, with retries and
clear errors. Retry delays are injectable so tests do not sleep for seconds.

**Acceptance:**

- [ ] 2.1 Every scenario of the `model-client` spec has a passing test against `wiremock`
- [ ] 2.2 No OpenAI wire type appears in the port's public types
- [ ] 2.3 `cargo tree` shows no `openssl-sys`
- [ ] 2.4 fmt, clippy and test pass

## 3. Agent loop and finish <a id="v3-agent-loop-and-finish"></a>

- **Type:** AFK
- **Tier:** medium - the loop is straightforward; the care is in `finish` ending the run at the right point and the tool results the model sees.
- **Verified with:** tests in `lakeija-agent` with a scripted `ModelClient` and the real shell over a temp project
- **Blocked by:** 1, 2
- **Issue:** TBD
- **Specs:** agent-loop: One tool, bash; The system prompt; finish ends the run; finish misuse and exit; Turn budget; Answers without a tool call; Model errors end the run; Embeddable run API
- **Human step:** None

`lakeija_agent::run`: the system prompt, the `bash` tool, the `finish` host command and its
outcomes, the turn budget, the reminder for text-only answers, model errors as outcome `error`,
token usage summed, and progress events through the host's callback.

**Acceptance:**

- [ ] 3.1 Every scenario of the `agent-loop` spec has a passing test
- [ ] 3.2 A test runs a scripted multi-step task (write a file, read it back, `finish done`) and checks the file on disk and the result
- [ ] 3.3 The library prints nothing to stdout or stderr itself
- [ ] 3.4 fmt, clippy and test pass

## 4. Config <a id="v4-config"></a>

- **Type:** AFK
- **Tier:** easy - serde types, a lookup order and a schema derive.
- **Verified with:** unit tests in `lakeija-config` with temp files and an env map
- **Blocked by:** 1
- **Issue:** TBD
- **Specs:** config: Models in the user's config file; Environment over the file; Generated JSON Schema
- **Human step:** None

`lakeija-config`: the `config.json` types with a generated JSON Schema, loading from the XDG
path, and resolving the model from file, environment and a command-line choice.

**Acceptance:**

- [ ] 4.1 Every scenario of the `config` spec has a passing test
- [ ] 4.2 Tests pass the environment as a map and never set process variables
- [ ] 4.3 fmt, clippy and test pass

## 5. CLI <a id="v5-cli"></a>

- **Type:** AFK
- **Tier:** medium - wiring, output discipline and exit codes; end-to-end tests need a mock endpoint and a temp config home.
- **Verified with:** end-to-end tests of the `lakeija` binary against `wiremock`
- **Blocked by:** 3, 4
- **Issue:** TBD
- **Specs:** cli: lakeija run; Result on stdout; Progress on stderr; Exit codes; lakeija config schema
- **Human step:** None

`lakeija-cli`: `lakeija run` builds the model client from the resolved config and runs the loop
on the project directory, printing progress on stderr and the JSON result on stdout;
`lakeija config schema` prints the schema. README gains a short "Usage" section with a
config example.

**Acceptance:**

- [ ] 5.1 Every scenario of the `cli` spec has a passing end-to-end test
- [ ] 5.2 README shows a `config.json` example and a `lakeija run` example
- [ ] 5.3 fmt, clippy and test pass

## 6. Run against a real model <a id="v6-run-against-a-real-model"></a>

- **Type:** HITL
- **Tier:** easy - no code unless the run shows a bug, which goes back to the vertical that owns it.
- **Verified with:** needs human
- **Blocked by:** 5
- **Issue:** TBD
- **Specs:** None (checks the cli and agent-loop specs against a real endpoint)
- **Human step:** The operator configures a real OpenAI-style model (their key or a local endpoint), runs `lakeija run` on a scratch project with a small task, and says whether it worked.

The change orchestrator prepares the scratch project and the exact commands; the operator runs
them and reports the JSON result and anything odd in the progress.

**Acceptance:**

- [ ] 6.1 A real model edits the scratch project through the shell and ends with `finish done`, exit 0
- [ ] 6.2 The operator has seen the progress on stderr and the JSON on stdout and accepts them, or the problems are fixed
