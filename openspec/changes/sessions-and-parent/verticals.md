## Overview

Five thin slices, one after another. First the session port with its two adapters and the
transcript format, tested on their own. Then running and resuming in the loop through the port,
tested with the fake model. Then the CLI's `run` and `resume` on the file adapter. Then the
parent's conveniences: JSON-lines progress and `sessions list`. Last the README. Each slice
builds on the code of the one before.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Session port and adapters | #37 | AFK | medium | adapter tests over `tempfile` dirs and in memory, `Dirs` tests | - | `session` port, `FileSessions`, `MemorySessions`, message serde, UUIDv7 ids, lock, 0700/0600, `Dirs::sessions_dir` |
| 2 | Run and resume in a session | #38 | AFK | medium | loop tests with `ScriptedModel` over the real shell, in both adapters | 1 | `run_in`, `resume`, closed tool calls, resume note, rebuilt prompt, project check, `Event::Warning`, `RunResult.session` |
| 3 | Sessions in the CLI | #39 | AFK | medium | CLI end-to-end tests against `wiremock` with temp state and config homes | 2 | every `run` is a session, `session` in the JSON, `lakeija resume`, session errors exit 3 |
| 4 | JSON-lines progress and sessions list | #40 | AFK | easy | CLI end-to-end tests | 3 | `--progress jsonl`, `lakeija sessions list [--dir]` |
| 5 | README: parent protocol and sessions | #41 | AFK | easy | review against the shipped CLI | 4 | "Parent protocol" and "Sessions" sections with the shell loop example |

## 1. Session port and adapters <a id="v1-session-port-and-adapters"></a>

- **Type:** AFK
- **Tier:** medium. File formats, atomic writes and a lock with clear seams. The choices left are the trait details and the time formatting.
- **Verified with:** unit and integration tests in `lakeija-agent` over `tempfile` directories and on the in-memory adapter; `Dirs::from_env` tests in `lakeija-config`
- **Blocked by:** None
- **Issue:** #37
- **Specs:** sessions: Session storage is a port (adapter half); Where sessions live; Session ids; What a session holds; Writing a session; The transcript format; Reading a transcript; One process per session
- **Human step:** None

`lakeija_agent::session` defines the `SessionStore` and `Session` traits, `SessionInfo` and
`SessionError`. The message types get serde in lakeija's own shape (`role`-tagged; `arguments`
or `arguments_raw`).
- **`FileSessions`:**
  - It creates sessions with UUIDv7 ids, private modes, `brief.md` and `meta.json`.
  - It opens them by a checked id under an exclusive non-blocking lock.
  - It replaces `messages.jsonl` atomically at start, then appends and flushes one message at
    a time.
  - It records the end in an atomically written `meta.json`.
  - It lists sessions newest first.
  - Reading drops a torn last line, and a bad line elsewhere is an error naming the file and
    line. A `running` session with no lock is reported as interrupted.
- **`MemorySessions`** behaves the same, and has a switch that makes writes fail, for tests.

`lakeija-config::Dirs` gains `state_home` and `sessions_dir()`.

**Acceptance:**

- [x] 1.1 Every scenario of these `sessions` requirements has a passing test: Where sessions live, Session ids, What a session holds, Writing a session, The transcript format, Reading a transcript, One process per session. "Killed in the middle" and "After a kill" are simulated by dropping a handle without `end`.
- [x] 1.2 A transcript with system, user, assistant (text only, tool calls only, both) and tool messages, and a call with invalid arguments, round-trips equal through `messages.jsonl`
- [x] 1.3 `open` refuses `../../etc`, an uppercase UUID and a UUIDv4 before touching the file system; a second `open` of a held session fails with "in use", in both adapters; the hold is free again after the first handle drops
- [x] 1.4 On Unix, the session directory is 0700 and every file in it 0600; replacing `messages.jsonl` and `meta.json` leaves no temporary files behind
- [x] 1.5 `Dirs::sessions_dir` covers `XDG_STATE_HOME` set, empty and unset, and `HOME` unset
- [x] 1.6 The time formatting choice is recorded in design.md
- [x] 1.7 The checks pass

## 2. Run and resume in a session <a id="v2-run-and-resume-in-a-session"></a>

- **Type:** AFK
- **Tier:** medium. It refactors the loop into a shared driver and repairs a transcript. The ordering rules are spelled out, but the wall-time path and the calls after `finish` need care.
- **Verified with:** loop tests in `lakeija-agent` with `ScriptedModel` and the real `BashkitShell` over a temp project, mostly on `MemorySessions`, one on `FileSessions`
- **Blocked by:** 1
- **Issue:** #38
- **Specs:** agent-loop: Run in a session; Resume a session. sessions: Session storage is a port (loop half); No config in a session (library half); One project per session; Closing unanswered tool calls; Resuming a transcript; No two user messages in a row
- **Human step:** None

`run`, `run_in` and `resume` share one driver, which records the start, each message and the end
through the port. A write failure becomes one `Event::Warning`, and the run goes on. `resume`
works in this order:
1. It refuses another project directory.
2. It replaces the system prompt with the current one.
3. It closes the unanswered tool calls.
4. It adds the resume note with the parent's message.
5. It serves the session's brief at `/task/brief.md`, with budgets from zero.

`RunResult` gains `session`, which is left out of the JSON when unset.

**Acceptance:**

- [x] 2.1 Every scenario of the `agent-loop` deltas and of the `sessions` requirements listed above has a passing test
- [x] 2.2 A session that ended by wall time during a command resumes, and the cut call gets the "not run" result
- [x] 2.3 The same `run_in` then `resume` test passes on `MemorySessions` and on `FileSessions`
- [x] 2.4 Without a session, the serialised `RunResult` has no `session` key; the existing loop, budget and CLI tests pass unchanged
- [x] 2.5 The checks pass

## 3. Sessions in the CLI <a id="v3-sessions-in-the-cli"></a>

- **Type:** AFK
- **Tier:** medium. It wires the file adapter into `run` and adds a subcommand. The questions are the order of open, config load and errors, and where `session` appears in the JSON.
- **Verified with:** CLI end-to-end tests with the built binary against `wiremock`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` set to temp dirs
- **Blocked by:** 2
- **Issue:** #39
- **Specs:** cli: Result on stdout; Every run is a session; lakeija resume; Session errors. sessions: What a session holds and No config in a session (end to end)
- **Human step:** None

`lakeija run` loads the config, creates a session with `FileSessions` in the state directory,
reports its id on stderr, and runs the brief in it. `lakeija resume <SESSION>` takes the message
as arguments or `--message <FILE|->`, and `--dir` as `run` does. It opens the session, loads the
config, and resumes, with the same output and exit codes.
- **Session errors** give the JSON `error` result and exit 3 before any request: no state dir,
  cannot create, unknown, malformed, in use, another project.
- **A missing message** is a usage error.
- **Warnings** show on stderr.

**Acceptance:**

- [ ] 3.1 Every scenario of the `cli` requirements listed above has a passing test, including "Answering an ask end to end" with the second request asserted whole
- [ ] 3.2 A run with `LAKEIJA_API_KEY=sk-test-secret` leaves no file in its session containing it
- [ ] 3.3 A `budget_exhausted` run resumed with `continue` gets a fresh turn budget, and `meta.json` shows two invocations with the turns of both summed
- [ ] 3.4 `lakeija resume --help` and `lakeija run --help` describe the session and the exit codes
- [ ] 3.5 Every CLI test runs with a temp `XDG_STATE_HOME`, and the existing CLI tests pass
- [ ] 3.6 The checks pass

## 4. JSON-lines progress and sessions list <a id="v4-json-lines-progress-and-sessions-list"></a>

- **Type:** AFK
- **Tier:** easy. It maps existing events to JSON and lists through the port; both follow patterns already in the CLI.
- **Verified with:** CLI end-to-end tests against `wiremock`
- **Blocked by:** 3
- **Issue:** #40
- **Specs:** cli: Progress as JSON lines; lakeija sessions list
- **Human step:** None

`--progress text|jsonl` on `run` and `resume`. With `jsonl`, stderr is one JSON object per
line: `session`, `model_text`, `command`, `command_done` and `warning`. That includes the error
reason of a run that fails before its first request. `lakeija sessions list [--dir <PATH>]`
prints each session's metadata as a JSON line, newest first. It skips unreadable ones with a
warning on stderr.

**Acceptance:**

- [ ] 4.1 Every scenario of both requirements has a passing test
- [ ] 4.2 With `--progress jsonl`, a config error and a session error still leave stderr as JSON lines only
- [ ] 4.3 `sessions list` with no sessions directory yet prints nothing and exits 0
- [ ] 4.4 The checks pass

## 5. README: parent protocol and sessions <a id="v5-readme-parent-protocol-and-sessions"></a>

- **Type:** AFK
- **Tier:** easy. Prose against shipped behaviour.
- **Verified with:** review against the shipped CLI (`--help`, the JSON, the files in a session directory)
- **Blocked by:** 4
- **Issue:** #41
- **Specs:** None (documents the `sessions` and `cli` requirements)
- **Human step:** None

The README gains a "Parent protocol" section:
- run, branch on the exit code, read `reason`, and `resume` with an answer or "continue";
- the shell loop from design.md;
- `--progress jsonl`;
- the exit-code table.

It also gains a "Sessions" section:
- where sessions live and what each file holds;
- that a transcript may contain secrets the model read;
- that nothing deletes sessions, and `sessions list`;
- what a resume keeps: files under `/work`, not the shell or `/tmp`.

The "Ideas" list mentions sessions.

**Acceptance:**

- [ ] 5.1 Both sections exist; every command, flag, file name, JSON key and exit code in them matches the shipped CLI
- [ ] 5.2 The shell loop example passes `bash -n` and uses only `lakeija`, `jq` and an `answer` function that the text names as the parent's own
- [ ] 5.3 The checks pass
