## Overview

The work is five verticals in a line.
- Vertical 1 builds the model relay on its own. It is the riskiest new piece and can be tested
  in a jail without any agent.
- Vertical 2 is the agent attempt: the adapter contract, the jail, budgets, outcome and
  record. It is driven by a fake adapter through the library seam, and it proves that a task
  can be solved inside the jail.
- Vertical 3 wires agent arms into `lakeija-evals run`: options, the probe, the summary and
  resume. It also documents the contract.
- Vertical 4 ships the pi adapter.
- Vertical 5 is one real pi attempt, by hand.

Each vertical leaves `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings` and `cargo test --workspace` green in `nix develop`.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | The model relay | #69 | AFK | hard | new `tests/agent_relay.rs` (fake model server, bash `/dev/tcp` client in a bwrap jail) | - | hidden `agent-relay` subcommand; host-side proxy over a Unix socket: path prefix, key added outside, streaming, POST count and turn limit |
| 2 | The agent attempt and the adapter contract | #70 | AFK | hard | new `tests/agent_arm.rs` with the fake adapter and the fake model server; record round-trip unit tests | 1 | adapter loading, `locate`/`run`/`usage`, the agent jail with python3, pytest and `test-python`, budgets, outcome, transcripts, `Arm::Agent`; the solvability test |
| 3 | Agent arms in `lakeija-evals run` | #71 | AFK | medium | `tests/cli.rs` and `tests/agent_arm.rs` through the CLI; summary unit tests; review of `ADAPTERS.md` | 2 | `--agent`, `--arm <name>`, the probe and its exit-2 errors, model requirement, summary "made with", resume and report with agent arms, `ADAPTERS.md`, README |
| 4 | The pi adapter | #72 | AFK | medium | new `tests/pi_arm.rs` with a fake `pi` install tree | 3 | embedded `agents/pi/` (`locate`, `run`, `usage`), `--arm pi`, a clear error without `pi`, numbers from pi's JSON events, README section |
| 5 | One real pi attempt | #73 | HITL | medium | needs human: the project orchestrator runs it when the PR is green | 4 | one real `--arm pi --arm lakeija --repeat 1` on one imported polyglot task; flags, relay compat and token parsing confirmed; numbers stay off the repository |

## 1. The model relay <a id="v1-the-model-relay"></a>

- **Type:** AFK
- **Tier:** hard. Real HTTP proxying with streaming bodies, a Unix-socket bridge into a
  network namespace, and the key held only in memory. Worker: `--model opus --effort high`.
- **Verified with:** new `crates/lakeija-evals/tests/agent_relay.rs`. A fake model server
  (`tests/common`) runs on the host. A bwrap jail runs `lakeija-evals agent-relay` with a bash
  `/dev/tcp` client as its child: a POST, a GET outside the prefix, a streamed answer, the
  turn limit, `1.1.1.1:80`, and a dump of the jail's environment and command lines.
- **Blocked by:** None
- **Issue:** #69
- **Specs:** agent-arms: The model relay; What the relay forwards; Budgets of an agent arm (the
  turn-limit part); The key stays out (the relay part)
- **Human step:** None

The hidden `lakeija-evals agent-relay --listen <addr> --socket <path> -- <cmd>...` copies
each TCP connection in the jail to the Unix socket, runs `<cmd>` as its child, and exits with
its code. The host side is a library API: it serves one attempt's socket with a hyper
HTTP/1.1 proxy to the real base URL through `reqwest` (stream feature). It enforces the path
prefix, replaces the auth headers, counts POSTs, and answers 429 past a turn limit. It also
reports the count and whether it refused. `hyper` and `hyper-util` become direct dependencies,
at the versions already in `Cargo.lock`.

**Acceptance:**

- [x] 1.1 A POST from the jail to `$BASE/chat/completions` with `Authorization: Bearer placeholder` reaches the fake server at its own base path with `Authorization: Bearer sk-test`, and the answer returns to the client.
- [x] 1.2 A request outside the base path gets 403 and never reaches the server. A connection to `1.1.1.1:80` from the jail fails.
- [x] 1.3 An SSE answer sent in three chunks a second apart reaches the client chunk by chunk. The first chunk is read before the last is sent.
- [x] 1.4 With a turn limit of 2, the third POST gets 429 and is not forwarded. The host side reports 2 forwarded and a refusal.
- [x] 1.5 The jail's environment, its processes' command lines and its files hold neither `sk-test` nor the server's address with its port.
- [x] 1.6 `agent-relay` exits with its child's exit code, and leaves no process behind when the child ends or the jail is killed.
- [x] 1.7 There is one relay per attempt. Four attempts' relays at once (as with `--jobs 4`), and one agent holding several connections at once, each get only their own answers. The turn count stays per attempt.
- [x] 1.8 There is no short timeout: a fake server that waits 70 s before its first byte, then streams slowly, still reaches the client. The only limit is the attempt's wall time.
- [x] 1.9 Whatever the relay logs or reports holds neither the base URL nor the key, and no request or response body is stored.

## 2. The agent attempt and the adapter contract <a id="v2-the-agent-attempt-and-the-adapter-contract"></a>

- **Type:** AFK
- **Tier:** hard. Process lifetime and isolation: composing the jail, the kill at the wall
  time, what is bound and what is kept out, and a jail in which a task can really be solved.
  Worker: `--model opus --effort high`.
- **Verified with:** new `crates/lakeija-evals/tests/agent_arm.rs`, through the library's
  attempt runner with an injected model, the fake adapter (`tests/fixtures/agents/fake/` with a
  per-test `scenario.sh`), the fake model server, and the polyglot fixture. Unit tests for
  adapter loading and for record round-trips, old lines included.
- **Blocked by:** 1
- **Issue:** #70
- **Specs:**
  - agent-arms: An adapter is a directory; A malformed adapter (loading); locate; The agent jail;
    Nothing else of the host; The jail's PATH; A jail that fails in an attempt; What run is
    given; The agent arms' prompt; test-python in the jail; Budgets of an agent arm; usage; A
    broken usage; The outcome of an agent attempt; An agent record (the record); What is kept of
    an agent attempt; The key stays out;
  - evals: Whose numbers a record holds.
- **Human step:** None

`Arm` gets `Agent(name)` and serializes as the plain name. An agent attempt:
1. copies the task and runs setup, as the other arms do;
2. writes the prompt;
3. composes the jail as design decision 2 says;
4. starts the relay host side with the attempt's turn budget;
5. kills the jail at the wall-time budget;
6. runs `usage`;
7. maps the outcome;
8. keeps `.agent.out` and `.agent.err`;
9. fills the record, including `agent_requests` and `agent_version`.

`test-python` in `/eval/bin` runs pytest in place with the `sandbox-test` command line and
limit.

**Acceptance:**

- [x] 2.1 Adapter loading accepts the minimal adapter, and rejects each malformation in the spec with a message naming the directory and the problem.
- [x] 2.2 `locate` runs without any `LAKEIJA_` variable. Its `binds` are mounted read-only and its `path` and `env` reach `run`. A failing `locate`, a relative path and an `AGENT_` variable name are each an error naming the arm.
- [x] 2.3 Inside the jail, `run`:
  - is in `/work`, with `HOME=/home/agent` and `TMPDIR=/tmp`, both writable;
  - can run `python3 -c 'import pytest'`, `git --version`, `sed` and `grep`;
  - cannot see the harness's home directory;
  - gets the prompt on stdin and in `AGENT_PROMPT_FILE`, with `AGENT_MODEL`, the relay URL and the placeholder key.
- [x] 2.4 Writes to `/work` stay in the copy. Writes to `$HOME` and `/tmp` reach no host path outside the attempt's own directories.
- [x] 2.5 Turn and wall-time budgets, each ending `budget_exhausted` and never `failed` or a harness error:
  - `--max-turns 2` with three POSTs ends `budget_exhausted` naming the turn limit;
  - a sleeping `run` past a 1-second wall time ends `budget_exhausted` within a few seconds with no jail process left;
  - the check runs in both cases.
- [x] 2.6 **The solvability test.** On an imported polyglot fixture task:
  1. the fake `run` sees `test-python` fail;
  2. it fixes the solution file with `sed`;
  3. it sees `test-python` pass, through the real python3 and pytest in the jail;
  4. the attempt's grade passes.
- [x] 2.7 `usage`'s line fills turns, tokens and commands. `not json`, or a non-zero exit, makes a harness error naming the arm and `usage`. `failed` keeps its reason.
- [x] 2.8 `.agent.out` and `.agent.err` are kept and capped. The record holds `agent_requests` and `agent_version`. The attempt's home directory goes with the copy unless `--keep` is given.
- [x] 2.9 No file of the output directory, and nothing the fake `run` saved, holds the key `sk-test-123` or the fake server's address with its port.
- [x] 2.10 A `results.jsonl` line without the new fields still reads, and an agent record round-trips with its arm name.

## 3. Agent arms in `lakeija-evals run` <a id="v3-agent-arms-in-lakeija-evals-run"></a>

- **Type:** AFK
- **Tier:** medium. The flags, the probe and the summary follow the parent arms' pattern. The
  contract document must match what vertical 2 built. Worker: `--model sonnet --effort high`.
- **Verified with:** `tests/cli.rs` and `tests/agent_arm.rs` through `lakeija-evals run` with
  the fake adapter, the fake model server and `common::failing_bwrap`. Summary unit tests.
  The change orchestrator reviews `ADAPTERS.md` against the code.
- **Blocked by:** 2
- **Issue:** #71
- **Specs:**
  - agent-arms: Choosing an agent arm; A malformed adapter (exit 2); A failing locate; Agent
    arms never run unjailed; An agent record (the summary);
  - evals: lakeija-evals run options; lakeija-evals run model and exit codes; The summary says
    what it was made with.
- **Human step:** None

`--agent <dir>` is repeatable. `--arm` accepts the built-in names, shipped adapters and loaded
adapters. Before any task, the run probes each selected agent arm:
1. `locate`;
2. the jail;
3. pytest;
4. `run` in probe mode.

Any failure exits 2 naming the arm and the problem. Resume and report treat agent arms like any
arm. `crates/lakeija-evals/ADAPTERS.md` documents the contract:
- the files;
- each script's place, input, environment and output;
- the jail's layout;
- the relay;
- budgets and outcome;
- what the harness guarantees and what it does not;
- a minimal adapter.

The README's evals section gains the agent arms, with a link to it.

**Acceptance:**

- [ ] 3.1 `--agent <dir> --arm fake --repeat 1` runs one attempt with arm `fake`. Without `--arm fake`, no adapter script runs. An unknown `--arm` name, or two adapters with one name, exit 2.
- [ ] 3.2 Each of these exits 2 before any task is set up, naming the arm and the problem:
  - a bwrap that cannot set up a jail;
  - a jail without pytest;
  - a failing probe;
  - a failing `locate`.
- [ ] 3.3 An agent arm without a configured model exits 2 naming the missing setting, and no adapter script runs.
- [ ] 3.4 The summary names `fake` with the probe's version. An agent row shows turns and tokens in the lakeija columns and `-` for patch numbers.
- [ ] 3.5 `--resume` skips recorded agent attempts and reruns harness errors. `report` merges a run with agent arms and one without.
- [ ] 3.6 `ADAPTERS.md` matches the code. The fake adapter in `tests/fixtures/agents/fake/` follows it. Nothing in the repository names an outside agent other than pi.
- [ ] 3.7 `ADAPTERS.md` is enough to write an adapter for a Python-based agent without reading the harness source. It states exactly:
  - what `locate` may bind (absolute existing paths, read-only, at the same path), with a Python virtualenv or interpreter as the example;
  - every variable `run` gets, and the jail's layout and `PATH`;
  - the JSON schema of `usage`'s line, with an example;
  - the exit codes and errors.

## 4. The pi adapter <a id="v4-the-pi-adapter"></a>

- **Type:** AFK
- **Tier:** medium. The contract and the jail exist. What is left is pi's flags and event
  parsing, which the research notes in design decision 7 pin down. Worker: `--model sonnet
  --effort high`.
- **Verified with:** new `crates/lakeija-evals/tests/pi_arm.rs` with a fake `pi` install tree
  (`node_modules/.bin/pi` → `pkg/dist/bundle/cli.js`, a bash script) on the test's `PATH`,
  the fake model server, and canned event files for the parsing cases
- **Blocked by:** 3
- **Issue:** #72
- **Specs:** agent-arms: The pi adapter; pi's configuration; How pi is started; pi's numbers;
  pi's outcome
- **Human step:** None

`crates/lakeija-evals/agents/pi/` holds `agent.json`, `locate`, `run` and `usage`, embedded in
the program and written out per run. It works as design decision 7 says. The README gets a
short section on the `pi` arm: what it runs, what pi sees in the jail, and what is not
compared.

**Acceptance:**

- [ ] 4.1 `--arm pi` with the fake `pi`:
  - its arguments hold `--mode json`, `--no-session`, `--agent-dir /home/agent/...`, every `--no-` flag of the spec, `--no-approve`, `--offline`, `--tools read,bash,edit,write` and `--model lakeija-evals/<model>`;
  - stdin ends with the brief;
  - the saved `models.json` holds the relay URL and the literal `$AGENT_API_KEY`;
  - `settings.json` names the jail's bash.
- [ ] 4.2 The fake `pi`'s probe prints a version, and the summary shows it.
- [ ] 4.3 Without `pi` on the `PATH`, `--arm pi` exits 2 naming `pi`, and no task is set up.
- [ ] 4.4 These event files give the spec's numbers and outcomes:
  - two turns with cache tokens;
  - a final `error` with a message;
  - a final `length`;
  - no assistant message;
  - a non-zero exit.
- [ ] 4.5 A fake `pi` that edits the solution and runs `test-python` in the jail gets a passing grade.
- [ ] 4.6 Nothing the fake `pi` saved, and no output file, holds the real key or the fake server's address with its port. The operator's `~/.pi` is not bound: the fake `pi` lists `$HOME` and finds only the attempt's files.

## 5. One real pi attempt <a id="v5-one-real-pi-attempt"></a>

- **Type:** HITL
- **Tier:** medium. A by-hand run by the project orchestrator, once the PR is green. No
  worker reads the key file.
- **Verified with:** needs human. The project orchestrator runs it with the endpoint on the
  runner and looks at the result.
- **Blocked by:** 4
- **Issue:** #73
- **Specs:** agent-arms: How pi is started; pi's numbers; pi's outcome (confirmed live)
- **Human step:** the project orchestrator runs the attempt and reports back

The change orchestrator tells the project orchestrator when the PR is green. The project
orchestrator runs `lakeija-evals polyglot import`, then `lakeija-evals run --tasks <dir> --task <one>
--arm pi --arm lakeija --repeat 1`, with the real pi. What the live run shows, such as
`compat` fields in `models.json` or event shapes, comes back to the change orchestrator over the
bus. A worker fixes it, with a test for each fix and without the key. The numbers stay with the
project orchestrator, and never go in the public issue, a commit or the PR.

**Acceptance:**

- [ ] 5.1 The real pi starts in the jail, reaches the model through the relay, and ends with outcome `done` or `failed`, not a harness error.
- [ ] 5.2 The record's turns equal the relay's `agent_requests`, or the difference is explained, and its token counts are non-zero.
- [ ] 5.3 The transcript shows pi's bash tool ran in `/work`, and `test-python` ran in the jail.
- [ ] 5.4 The repository, the issue and the PR hold no endpoint, host name, key or measurement.
