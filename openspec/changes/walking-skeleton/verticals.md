## Overview

The skeleton is built inside out, one commit per vertical, each leaving fmt, clippy and test green:
first the workspace with its checks and CI, then the shell port over bashkit (the riskiest part),
the model port with its OpenAI and fake adapters, the loop with `finish` on top of both (holding
the whole-loop test), the CLI with env config that wires them into `lakeija run`, and last the
README.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Workspace, checks and CI | #11 | AFK | easy | the checks locally and the CI run on the pushed branch | - | four crates, MIT, CI workflow, check commands in `openspec/config.yaml` |
| 2 | Shell port and bashkit adapter | #12 | AFK | hard | integration tests on temp projects | 1 | `Shell` port, `BashkitShell`: mounts, read-only `.git`, `/task/brief.md`, state, errors, limits, output budget |
| 3 | Model port, OpenAI adapter and fake | #13 | AFK | medium | unit tests, wiremock | 1 | `ModelClient`, `OpenAiChat` with tool calls and retries, `ScriptedModel` |
| 4 | Agent loop and finish | #14 | AFK | medium | loop tests with the fake model and the real shell, incl. the whole-loop test | 2, 3 | `run()` with prompt, bash tool, `finish`, outcomes, turn budget, JSON result |
| 5 | Env config and CLI | #15 | AFK | medium | unit tests, end-to-end tests of the binary against wiremock | 4 | `lakeija run`, model settings from env, JSON on stdout, exit codes |
| 6 | README | #16 | AFK | easy | review of the text against the shipped CLI | 5 | what lakeija is and why, its ideas, how to run it |

## 1. Workspace, checks and CI <a id="v1-workspace-checks-and-ci"></a>

- **Type:** AFK
- **Tier:** easy - standard Cargo workspace and a CI workflow; the only choice is running CI in the Nix dev shell.
- **Verified with:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` in `nix develop`; the CI run on the pushed `change/walking-skeleton` branch
- **Blocked by:** None
- **Issue:** #11
- **Specs:** None (structure and tooling; the specs land in later verticals)
- **Human step:** None

The Cargo workspace with the four crates (`lakeija-config`, `lakeija-agent` and `lakeija-cli`
with minimal content and one passing test each, `lakeija-evals` a stub), `bashkit = "=0.23.0"`
declared for `lakeija-agent`, the MIT `LICENSE`, `.github/workflows/ci.yml`, and the check
commands in the `context` of `openspec/config.yaml`.

**Acceptance:**

- [x] 1.1 The three checks pass in `nix develop`
- [x] 1.2 The CI workflow runs the same three checks in the dev shell and is green on the pushed branch
- [x] 1.3 `openspec/config.yaml`'s context names the three check commands
- [x] 1.4 `LICENSE` holds the MIT licence with `Copyright (c) 2026 The lakeija authors`, and every crate declares `license = "MIT"`
- [x] 1.5 The workflow sets `permissions: contents: read` at the top and pins every third-party action to a release version

## 2. Shell port and bashkit adapter <a id="v2-shell-port-and-bashkit-adapter"></a>

- **Type:** AFK
- **Tier:** hard - bashkit's mount, limit and error APIs need checking against 0.23.0's source, the read-only `.git` file case is untested, and the host-command bridge must never let a builtin return `Err`.
- **Verified with:** integration tests in `lakeija-agent` over `tempfile` project directories
- **Blocked by:** 1
- **Issue:** #12
- **Specs:** shell: A shell port; Project mounted at /work; .git is read-only; The brief at /task/brief.md; State persists between commands; Failures become shell errors; Limits sized for an agent; No network and no host processes; Output cut to a budget
- **Human step:** None

The `Shell` port and lakeija's host-command trait, and `BashkitShell`: a project directory at
`/work`, `.git` read-only, the brief at `/task/brief.md`, state kept between calls, every exec
error turned into stderr and an exit code, limits raised, output cut to the budget.

**Acceptance:**

- [x] 2.1 Every scenario of the `shell` spec has a passing test
- [x] 2.2 No bashkit type appears in the port, in the host-command trait, or outside the adapter module; `git` is off
- [x] 2.3 Both `.git` forms (directory, file) are read-only from the shell, and design.md records the mechanism used for the file
- [x] 2.4 A host command registered through the port runs in pipes and `&&`, and a failing one gives an exit code, not a lost call
- [x] 2.5 The checks pass

## 3. Model port, OpenAI adapter and fake <a id="v3-model-port-openai-adapter-and-fake"></a>

- **Type:** AFK
- **Tier:** medium - a known wire format; the choices are the shape of lakeija's own message types and the retry loop.
- **Verified with:** unit tests and `wiremock` HTTP tests in `lakeija-agent`
- **Blocked by:** 1
- **Issue:** #13
- **Specs:** model-client: A provider-neutral model port; A scripted fake model; OpenAI-style chat completions adapter; Retries on passing failures
- **Human step:** None

The `ModelClient` port with lakeija's own request, message, tool-call and usage types; the
`OpenAiChat` adapter over reqwest with rustls, with retries and clear errors; the public
`ScriptedModel` fake.

**Acceptance:**

- [x] 3.1 Every scenario of the `model-client` spec has a passing test
- [x] 3.2 No OpenAI wire type appears in the port's public types
- [x] 3.3 `cargo tree` shows no `openssl-sys`; retry tests do not sleep for real seconds
- [x] 3.4 The checks pass

## 4. Agent loop and finish <a id="v4-agent-loop-and-finish"></a>

- **Type:** AFK
- **Tier:** medium - the loop is straightforward; the care is in `finish` ending the run at the right point and the tool results the model sees.
- **Verified with:** tests in `lakeija-agent` with `ScriptedModel` and the real `BashkitShell` over a temp project
- **Blocked by:** 2, 3
- **Issue:** #14
- **Specs:** agent-loop: One tool, bash; The system prompt and the brief; finish ends the run; finish misuse and exit; Turn budget; Answers without a tool call; Model errors end the run; Embeddable run with a JSON result
- **Human step:** None

`lakeija_agent::run`: the system prompt, the brief as the first user message, the `bash` tool,
the `finish` host command and its outcomes, the turn budget, the reminder for text-only answers,
model errors as outcome `error`, summed token usage, progress through the host's callback, and
a `RunResult` that serialises to JSON.

**Acceptance:**

- [x] 4.1 Every scenario of the `agent-loop` spec has a passing test
- [x] 4.2 The whole-loop test: the fake model reads `/task/brief.md`, edits a file through `bash`, calls `finish done`; the test checks the file on disk and the result's JSON
- [x] 4.3 The library prints nothing to stdout or stderr itself
- [x] 4.4 The checks pass

## 5. Env config and CLI <a id="v5-env-config-and-cli"></a>

- **Type:** AFK
- **Tier:** medium - wiring, output discipline and exit codes; end-to-end tests need a mock endpoint.
- **Verified with:** unit tests in `lakeija-config`; end-to-end tests of the `lakeija` binary against `wiremock`
- **Blocked by:** 4
- **Issue:** #15
- **Specs:** config: Model settings from the environment; cli: lakeija run; Result on stdout; Progress on stderr; Exit codes
- **Human step:** None

`lakeija-config` resolves the model from `LAKEIJA_*`; `lakeija run` builds the OpenAI client from
it, runs the loop on the project directory with the brief, prints progress on stderr and the JSON
result on stdout, and exits with the outcome's code (0 done, 1 failed, 2 usage, 3 error, 4
ask, 5 budget_exhausted).

**Acceptance:**

- [ ] 5.1 Every scenario of the `config` and `cli` specs has a passing test
- [ ] 5.2 `lakeija-config` tests pass the environment as a map and never set process variables
- [ ] 5.3 The checks pass

## 6. README <a id="v6-readme"></a>

- **Type:** AFK
- **Tier:** easy - writing, against code that exists by then.
- **Verified with:** the change orchestrator checks every command and flag in it against the CLI
- **Blocked by:** 5
- **Issue:** #16
- **Specs:** None (documentation)
- **Human step:** None

`README.md`: what lakeija is and why (a subagent whose model gets one tool, a virtual bash); its
ideas (one tool, registered project commands, the `finish` command, virtual files such as
`/task/brief.md`, text work in-process); how to build and run it (`LAKEIJA_*`, `lakeija run`,
the JSON result and the exit codes 0 done, 1 failed, 2 usage, 3 error, 4 ask, 5
budget_exhausted); a short note that registered commands will run unsandboxed
unless the user wraps them (sandbox opt-in, a stub until the config change); the check commands;
the licence.

**Acceptance:**

- [ ] 6.1 Every command, flag, variable and exit code in the README matches the CLI
- [ ] 6.2 The README covers what and why, the ideas, how to run, the unsandboxed-commands note, the checks and the licence
- [ ] 6.3 Written fresh, with nothing taken from private sources (hostnames, keys, measurements)
