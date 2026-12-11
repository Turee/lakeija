## Approval

- **Plan approval:** project orchestrator (for the operator), 2026-12-11: "pi-arm plan 84e0e2e:
  approved, with these points to carry into the verticals." The points:
  1. vertical 5 is run by the project orchestrator once the PR is green, and no worker reads the
     key file;
  2. one relay per attempt, safe with `--jobs 4` and several connections at once, with no short
     timeouts, and a turn-limit or wall-time stop recorded as `budget_exhausted`;
  3. nothing the relay logs or the record stores holds the base URL or the key, and bodies are
     not stored;
  4. `ADAPTERS.md` is enough to write a private adapter for a Python-based agent without reading
     the harness source;
  5. the summary's made-with section names each agent's version.
- **Reviewed commit:** 84e0e2e

## Context

`lakeija-evals` runs tasks in four arms: `lakeija`, `baseline` (lakeija's loop with a real bash
in a bubblewrap jail), and the opt-in parent arms (headless Claude Code with and without
lakeija). The jail pieces live in `src/jail.rs` (shared bwrap arguments and system
directories), `src/baseline/` (persistent jailed bash, command bridge) and `src/sandbox.rs`
(one-shot pytest jail for `test-python`). The parent arms (`src/parent.rs`, `src/delegate.rs`)
show how an outside CLI is started, timed out, parsed and measured.

The operator wants lakeija compared with outside coding agents on the same tasks and the same
model. The first is pi (the `pi` CLI, 1.7.0 here). A second one follows, and it must not be
named anywhere in this public repository. Requirements from the operator, through the project
orchestrator:
- every outside agent runs in a bubblewrap jail, with no unjailed fallback;
- the jail must let the agent actually solve a task, with a writable copy, `HOME` and `/tmp`,
  python3 with pytest, the usual shell tools, its own runtime, and reach to the model;
- the key never goes on a command line, into results or into logs;
- agent arms are opt-in;
- tests use fakes, with no network in CI.

Facts about pi 1.7.0, read from its docs and source and not yet seen live:
- `--mode json` prints JSONL events and exits with 0 even when the model call failed.
- Usage is on each assistant `message_end` (`input`, `output`, `cacheRead`, `cacheWrite`).
- A custom provider goes in `<agent-dir>/models.json`. Its `apiKey` may be `$NAME`.
- There is no max-turns option.
- The bash tool runs `/bin/bash`, or `bash` found with `which`, unless the `shellPath` setting
  says otherwise.
- `--offline` stops the startup network calls.

## Goals / Non-Goals

**Goals:**

- One generic agent arm. The harness owns the copy, setup, jail, relay, key, budgets, check and
  record. A small adapter, which can live outside the repository, owns finding, starting and
  reading the agent.
- A documented, tested adapter contract (`crates/lakeija-evals/ADAPTERS.md`). The pi adapter is
  its worked example.
- The same tasks, brief, model, check, turn and wall-time budgets, and result columns as the
  `lakeija` arm.
- A jail in which a task can be solved, with the network limited to the model endpoint.

**Non-Goals:**

- Naming or shipping the second agent's adapter. The project orchestrator writes it privately.
- Anthropic-style endpoints or other auth headers. The relay sends `Authorization: Bearer`
  only.
- CPU, memory or disk limits (no cgroups).
- Token and command-timeout budgets for outside agents.
- Patch measurements for outside agents.
- Committing any real run's numbers. That stays the operator's call after the merge, as before.

## Decisions

### 1. A generic arm with script adapters

An agent arm is `Arm::Agent(name)`, and the name comes from the adapter. An adapter is a
directory: `agent.json` (`contract`, `name`) and three executables.

| Script | Where it runs | What it does |
|--------|---------------|--------------|
| `locate` | host, once per run | finds the agent and prints `{binds, path, env}` |
| `run` | in the jail, once per probe and per attempt | starts the agent headless |
| `usage` | host, after each attempt | reads `run`'s stdout and prints one JSON line with the outcome, turns, tokens and commands |

Alternatives:
- A pi-only arm in Rust: simplest for pi, but a second agent would need code in this repository
  that names it.
- A declarative adapter (argv templates and JSON paths): too rigid for token parsing that
  differs between agents.

Scripts keep the contract small. The adapter can use any language, and the harness keeps every
safety-relevant part.

`locate` runs on the host because it must find paths before a jail can exist. The contract says
it only looks for paths and must not run the agent. `usage` runs on the host because it is the
adapter's own trusted code reading data. The agent's own code runs only in the jail, and the
version probe also runs in the jail. Adapter scripts get the harness's environment without any
`LAKEIJA_` variable.

`--agent <dir>` loads an adapter from any path. `--arm <name>` selects it. Shipped adapters
(only `pi`) are embedded with `include_str!` and written to a temporary directory at the start
of the run, so the program works from any directory. `Arm` stops being `Copy` and serializes as
its plain name, so `results.jsonl`, `--resume` and `report` keep working unchanged for the old
arms.

### 2. The agent jail

The jail starts from `jail::base_args()`: every namespace is unshared, the jail dies with the
harness, it runs in a new session, and the system directories are read-only. On top of that:

| Inside | What | Mode |
|--------|------|------|
| `/work` | the attempt's copy, the working directory | rw |
| `/home/agent` | a fresh per-attempt directory, as `HOME` | rw |
| `/tmp` | tmpfs, as `TMPDIR` | rw |
| `/eval/adapter` | the adapter directory | ro |
| `/eval/prompt.md` | the prompt | ro |
| `/eval/bin` | `test-python` | ro |
| `/eval/lakeija-evals` | this program, for the in-jail relay | ro |
| `/eval/model.sock` | the relay's Unix socket | socket |
| `locate`'s `binds` | the agent's runtime, at the same paths | ro |
| `/proc`, `/dev` | as in the baseline | |

`PATH` is `/eval/bin`, then `locate`'s `path`, then the harness's own `PATH` entries that are
absolute and lie under the system directories, then the system path. In `nix develop` that
brings the dev shell's `python3` with pytest, git, coreutils, grep and sed. On a distribution it
brings `/usr/bin`. Entries under the operator's home are dropped, so `~/.local/bin` never
leaks in.

The environment is cleared and set to:
- `PATH`, `HOME`, `TMPDIR`, `LANG` and `PYTHONDONTWRITEBYTECODE=1`;
- `AGENT_MODE`, `AGENT_MODEL`, `AGENT_BASE_URL`, `AGENT_API_KEY` (placeholder) and
  `AGENT_PROMPT_FILE`;
- `locate`'s `env`.

The probe before the run sets up this jail once per agent arm over an empty copy. It checks
`python3 -c 'import pytest'` and then `run` with `AGENT_MODE=probe`, whose first stdout line is
the version. Any failure exits 2 before any task, as the baseline does.

The operator's requirement is met by the jail table above and the `PATH` rule. Acceptance 2.6
proves it with a test: inside the jail, the fake agent edits a polyglot fixture solution with
`sed`, runs `test-python` green, and the grade passes.

### 3. Tests in the jail: python3 with pytest, and a test-python wrapper

The brief and instructions name `test-python`. In the agent jail it is a small script that runs
the same command line as `sandbox-test python` (`python3 -m pytest -q -p no:cacheprovider
"$@"`) under the same 180-second limit, in place in `/work`. The agent can also run `python3`
and pytest directly, which the operator asked for.

Alternatives:
- Bridge `test-python` out to the host's `sandbox-test`, as the baseline bridges its commands.
  That gives the identical jail, but the agent would still have no python of its own, and the
  operator asked for one.
- A bwrap nested in the jail. This is fragile, and it is not needed: the whole agent is already
  jailed.

Why this is fair:
- Same command, same arguments, same output and same limit as lakeija's `test-python`.
- Grading copies only the solution files into the pristine exercise, so an agent that changes
  the tests, or leaves pytest debris, gains nothing.
- The difference is stated in the README: the outside agent's shell is a real shell with
  python, while lakeija's virtual shell reaches python only through `test-python`. That is the
  very difference the comparison measures.

### 4. The model relay: the only route out, and the key stays outside

The jail keeps its own empty network namespace, where bwrap brings up the loopback. The harness
starts the jail as follows:

`/eval/lakeija-evals agent-relay --listen 127.0.0.1:<port> --socket /eval/model.sock -- /eval/adapter/run`

That hidden subcommand accepts TCP connections in the jail and copies each one to the Unix
socket. Then it starts `run` as its child and exits with `run`'s code.

On the host, the harness serves that socket with a small HTTP/1.1 proxy (`hyper` server,
`reqwest` client with streaming), one per attempt:
- It forwards only requests under the real base URL's path. Other paths get 403.
- It strips `Authorization`, `x-api-key`, `Host` and the hop-by-hop headers.
- It adds `Authorization: Bearer <key>` when a key is set.
- It streams both bodies, so server-sent events arrive as they are sent.
- It counts the `POST` requests.

`AGENT_BASE_URL` is `http://127.0.0.1:<port>` plus the real base URL's path. So the real host
name, port, scheme and key never enter the jail, and the agent only ever sees a placeholder key.

Alternatives:
- `--share-net`. This is simple, but it gives the agent the whole host network (LAN, the
  internet, the host's loopback services), and the key would have to enter the jail.
- `HTTPS_PROXY` with a filtering CONNECT proxy. It still needs a network route, Node does not
  honour it by default, and the key would sit in the jail.
- `slirp4netns` or `pasta`. A new host dependency, and still the whole internet unless it is
  filtered.

The relay meets the brief's need more strictly than the parent arm's 0600 key file. That file
exists because Claude's shim must start lakeija with the key. Here nothing in the jail needs
the key, so it stays in the harness's memory.

What the jail cannot guarantee:
- The agent may send anything it can read (the copy, the system directories, its own runtime)
  to the model endpoint, and call any path under the base URL. The endpoint is trusted.
- There is no limit on CPU, memory, processes or `/tmp` size, which is RAM. A runaway agent
  slows the host until the wall-time kill.
- A kernel or bwrap flaw is out of scope, as for the baseline.
- Agents that need other hosts (web search, package downloads, telemetry) will fail at those.
  That is intended.

### 5. Budgets and outcome

An agent attempt gets the same turn and wall-time budgets that a `lakeija` attempt of the task
would get: lakeija's defaults, the copy's `lakeija.json`, the task's `budgets`, then the run's
overrides. This is the existing `RunSettings` resolution, reused.

The relay enforces the turn budget. Each forwarded `POST` is a model request, and the one past
the budget gets 429 without being forwarded. This works for pi, which has no turn limit, and
for any agent.

The harness kills the jail's process group at the wall-time budget. pid-namespace death takes
the rest.

The outcome:
- `budget_exhausted` (time) when the harness killed the jail;
- `budget_exhausted` (turns) when the relay refused a request;
- otherwise `usage`'s `done` or `failed`.

Agents have no `ask`, so `ask` tasks are left to the lakeija arms. The token and
command-timeout budgets do not apply to agent arms, and the README says so.

### 6. Numbers

The record's `turns`, `input_tokens` and `output_tokens` come from `usage`.
- `input_tokens` counts every prompt token the endpoint reported, cached ones included, so the
  number compares with lakeija's.
- `commands` and `failed_commands` are optional.
- The relay's forwarded request count is kept as `agent_requests`. It cross-checks `turns`, and
  it catches retries and compaction calls that an agent's own events may not show.
- Patch fields stay zero and show `-`.
- The record's model is the run's lakeija model, so a `pi` row and a `lakeija` row of the same
  model sit side by side in the existing tables.
- The probe's version goes into the record (`agent_version`) and the summary's "made with".

New record fields use `#[serde(default)]`, so older `results.jsonl` lines still read.

Alternative: measure the tokens in the relay from the endpoint's own `usage` fields. This would
be agent-independent, but it needs SSE parsing, and the agent must have asked for streaming
usage. It is left as a possible follow-up. The request count is the cheap part of it, and it
is kept.

### 7. The pi adapter

The adapter lives at `crates/lakeija-evals/agents/pi/`. It is bash, plus python3 (stdlib only)
for `usage`.

`locate`:
- `pi` on the `PATH` is required. When it is missing, it fails naming `pi`.
- It resolves `pi` through its symlinks to the CLI script, and binds the install root, which is
  the directory above the outermost `node_modules` on that path.
- It adds the directories of `node` and `bash` to `path`.
- It sets `env`: `PI_CLI` (the resolved script) and `PI_BASH`.

`run`:
1. Writes `$HOME/.pi-agent/models.json`:
   `{"providers":{"lakeija-evals":{"baseUrl":"$AGENT_BASE_URL","api":"openai-completions","apiKey":"$AGENT_API_KEY","models":[{"id":"$AGENT_MODEL"}]}}}`
   The URL and model are substituted, and `apiKey` stays the literal `$AGENT_API_KEY` for pi
   to resolve.
2. Writes `settings.json` with `shellPath` set to `$PI_BASH`, because NixOS has no `/bin/bash`.
3. Sets `PI_OFFLINE=1` and `PI_CODING_AGENT_DIR`.
4. Probe mode: execs `pi --version`.
5. Attempt mode: execs `"$PI_CLI"` with the prompt on stdin and:
   `--mode json --no-session --agent-dir "$HOME/.pi-agent" --no-extensions --no-skills --no-prompt-templates --no-themes --no-context-files --no-mcp --no-approve --offline --tools read,bash,edit,write --model lakeija-evals/$AGENT_MODEL`

pi's retry setting stays at its default, as a user would run it. The relay counts the retries.
Thinking stays at the model entry's default (no reasoning).

`usage` reads the events as in the spec "pi's numbers". `done` needs a last assistant
`stopReason` of `stop` and exit code 0, because pi's JSON mode exits 0 even on a model error.

The operator's `~/.pi` is never bound, and `HOME` is the attempt's own directory, so it is
neither read nor changed.

### 8. The prompt

The prompt is the instructions, then `---`, then `brief.md`, as in the parent arms. The
instructions are the `parent-alone` text without its tool names and "no other commands": do the
task yourself in the current directory, check with `test-python`, and stop when the tests pass.
The same brief and check as every arm.

## Test Seams

- **A fake adapter**, `tests/fixtures/agents/fake/`. Its `run` sources a per-test
  `scenario.sh` that the test writes into a copy of the adapter directory, so one adapter
  covers:
  - recording the environment, the prompt, `/proc/*/cmdline` and `/eval`;
  - HTTP calls through the relay, made with bash `/dev/tcp`, so no client program is needed;
  - edits and `test-python`;
  - sleeping.
  Its `usage` prints a canned line, or `not json`.
- **A fake model server** in `tests/common`: a tokio HTTP/1.1 server on `127.0.0.1:0`. It
  records method, path and headers, and answers with canned JSON or SSE chunks with delays.
  It runs on the host, outside the jail, so the relay is exercised for real.
- **A fake `pi`**: a fake install tree `node_modules/.bin/pi -> ../pkg/dist/bundle/cli.js`,
  where the script is bash. It saves its argv, stdin, env and the agent directory's files into
  `/work`, and prints canned JSON events. No node is needed in CI.
- **The library seam**: the attempt runner with an injected model (base URL and key), as the
  CLI tests inject the scripted model today. The relay alone is unit-tested by its host-side
  proxy against the fake server.
- **The polyglot fixture** (`tests/fixtures/polyglot/`), imported, for the solvability test.
- **bwrap**: like `tests/baseline.rs`, the jail tests need bwrap and user namespaces and are
  never skipped. A failing-bwrap fake (`common::failing_bwrap`) covers the no-jail errors.
- **Not in CI**: a real pi against a real endpoint. That is vertical 5, done by hand, and
  nothing of it is committed.

## Risks / Trade-offs

- [pi guesses `openai-completions` compat settings from the URL, and `127.0.0.1` may get other
  defaults than the real host] → Vertical 5 checks it live. The adapter can pin `compat` fields
  in `models.json` if needed.
- [pi's install layout or flags change in a later version] → `locate` binds the install root,
  not specific files. The probe fails loudly. The fake-`pi` test pins the flags we rely on.
- [The relay's HTTP handling breaks an agent's client (chunked bodies, keep-alive,
  `Expect: 100-continue`)] → Use hyper on both sides of the host proxy, not a hand parser. The
  streaming test and vertical 5 cover the common path.
- [`usage` miscounts, for example compaction calls outside `message_end`] → `agent_requests` from
  the relay sits next to `turns` in the record.
- [No cgroup limits: a runaway agent can eat RAM through `/tmp` or processes] → Accepted, and
  bounded by the wall-time kill, as for the baseline.
- [Host `PATH` entries under the system directories may differ between hosts, so the jail's
  tools differ] → The summary already notes `python3`/`perl` on the jail `PATH`. The probe
  requires pytest.
- [The adapter's host-side scripts are trusted code] → Accepted. They come from this repository
  or from the operator. Only the agent itself is untrusted, and it runs only in the jail.

## Open Questions

- None left. Vertical 5 stays, and the project orchestrator runs it (approval point 1).
