## Overview

Four slices, one after another. First the session store with the transcript format in
`lakeija-agent`, tested over temp directories. Then resume in the loop, with the message events
it needs, tested with the fake model. Then both wired into the CLI: every run is a session, and
`lakeija resume`. Last the README's parent protocol. Slices 1 and 2 touch different files and
could run in parallel, but they share `lib.rs` and the model types, so they run in order.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Session store and transcript format | TBD | AFK | medium | unit and integration tests over `tempfile` dirs, `Dirs` tests | - | `lakeija_agent::session` (create, open, lock, start, append, end), serde on messages, UUIDv7 ids, 0700/0600, `Dirs::sessions_dir` |
| 2 | Resume in the loop | TBD | AFK | medium | loop tests with `ScriptedModel` over the real shell | 1 | `Event::Conversation`/`Message`, `lakeija_agent::resume`, closed tool calls, resume note, rebuilt system prompt, `RunResult.session` |
| 3 | Sessions and resume in the CLI | TBD | AFK | medium | CLI end-to-end tests against `wiremock` with temp state and config homes | 2 | every `run` is a session, `session` in the JSON, `lakeija resume`, session errors exit 3 |
| 4 | README: parent protocol and sessions | TBD | AFK | easy | review against the shipped CLI | 3 | "Parent protocol" and "Sessions" sections with the shell loop example |

## 1. Session store and transcript format <a id="v1-session-store-and-transcript-format"></a>

- **Type:** AFK
- **Tier:** medium. File formats, atomic writes and a lock with clear seams. The choices left are the serde shape and the time formatting.
- **Verified with:** unit and integration tests in `lakeija-agent` over `tempfile` directories; `Dirs::from_env` tests in `lakeija-config`
- **Blocked by:** None
- **Issue:** TBD
- **Specs:** sessions: Where sessions live; Session ids; What a session holds; Writing a session; The transcript format; Reading a transcript; One process per session
- **Human step:** None

The message types get serde with lakeija's own JSON shape (`role`-tagged; `arguments` or
`arguments_raw`). A public `session` module holds a `SessionStore` over a sessions directory. It
creates sessions with UUIDv7 ids, private modes and `brief.md`, and opens them by a checked id
under an exclusive non-blocking lock. A `Session` handle replaces the transcript atomically at
start, appends and flushes one message at a time, and records the end in an atomically written
`session.json`. Reading drops a torn last line, and a bad line elsewhere is an error naming the
file and line. A session left `running` with no lock is reported as interrupted.
`lakeija-config::Dirs` gains `state_home` and `sessions_dir()`.

**Acceptance:**

- [ ] 1.1 Every scenario of the `sessions` spec except "Closing unanswered tool calls" and "Resuming a transcript" has a passing test. "Killed in the middle" and "After a kill" are simulated by dropping a `Session` without `end`.
- [ ] 1.2 A transcript with system, user, assistant (text only, tool calls only, both) and tool messages, and a call with invalid arguments, round-trips through `messages.jsonl` equal
- [ ] 1.3 `open` refuses `../../etc`, an uppercase UUID and a UUIDv4 before touching the file system; a second `open` of a held session fails with "in use"; the lock is free again after the first handle drops
- [ ] 1.4 On Unix, the session directory is 0700 and every file in it 0600; `messages.jsonl` and `session.json` are replaced by rename, with no temporary files left behind
- [ ] 1.5 `Dirs::sessions_dir` covers `XDG_STATE_HOME` set, empty and unset, and `HOME` unset
- [ ] 1.6 The choices left open in design.md (time formatting) are recorded there
- [ ] 1.7 The checks pass

## 2. Resume in the loop <a id="v2-resume-in-the-loop"></a>

- **Type:** AFK
- **Tier:** medium. It refactors the loop into a shared driver and repairs a transcript. The ordering rules are spelled out, but the wall-time path and the calls after `finish` need care.
- **Verified with:** loop tests in `lakeija-agent` with `ScriptedModel` and the real `BashkitShell` over a temp project
- **Blocked by:** 1
- **Issue:** TBD
- **Specs:** agent-loop: Message events; Resume a transcript. sessions: Closing unanswered tool calls; Resuming a transcript
- **Human step:** None

`run` and a new `resume` share one driver. Before the first request the driver reports the
conversation it starts from as `Event::Conversation`, then `Event::Message` for each message it
pushes. `resume` replaces the system prompt with the one the current settings give. It closes
every tool call without a result with a "not run" result placed after that message's other
results, adds the resume note and the parent's message as one user message, and serves the given
brief at `/task/brief.md`. Budgets start from zero. `RunResult` gains `session`, which is left out
of the JSON when unset.

**Acceptance:**

- [ ] 2.1 Every scenario of the `agent-loop` deltas, "Closing unanswered tool calls" and "Resuming a transcript" has a passing test
- [ ] 2.2 After a run that ended by wall time during a command, the transcript resumes and the cut call gets the "not run" result
- [ ] 2.3 The serialised `RunResult` has no `session` key unless one is set; the existing loop, budget and CLI tests pass unchanged
- [ ] 2.4 The checks pass

## 3. Sessions and resume in the CLI <a id="v3-sessions-and-resume-in-the-cli"></a>

- **Type:** AFK
- **Tier:** medium. It wires the store into `run` and adds a subcommand. The questions are the order of open, config load and errors, and where `session` appears in the JSON.
- **Verified with:** CLI end-to-end tests with the built binary against `wiremock`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` set to temp dirs
- **Blocked by:** 2
- **Issue:** TBD
- **Specs:** cli: Result on stdout; Every run is a session; lakeija resume; Session errors. sessions: What a session holds (end to end)
- **Human step:** None

`lakeija run` loads the config, creates a session, writes its id to stderr, persists the
transcript from the events, records the end, and puts `session` in the JSON. `lakeija resume
<SESSION>` takes the message as arguments or `--message <FILE|->`. It opens the session, loads
the config for the session's project directory, and runs `lakeija_agent::resume` with the same
output and exit codes. Session errors (no state dir, cannot create, unknown, malformed, in use,
project gone) give the JSON `error` result and exit 3 before any request. A missing message is a
usage error. A write failure during the run warns once on stderr and does not end the run.

**Acceptance:**

- [ ] 3.1 Every scenario of the `cli` deltas has a passing test, including "Answering an ask end to end" with the second request asserted whole
- [ ] 3.2 A `budget_exhausted` run resumed with `continue` gets a fresh turn budget, and `session.json` sums turns over both invocations with two invocations
- [ ] 3.3 `lakeija resume --help` and `lakeija run --help` describe the session and the exit codes
- [ ] 3.4 The existing CLI tests pass, run with a temp `XDG_STATE_HOME` so that no test writes to the real home
- [ ] 3.5 The checks pass

## 4. README: parent protocol and sessions <a id="v4-readme-parent-protocol-and-sessions"></a>

- **Type:** AFK
- **Tier:** easy. Prose against shipped behaviour.
- **Verified with:** review against the shipped CLI (`--help`, the JSON, the files in a session directory)
- **Blocked by:** 3
- **Issue:** TBD
- **Specs:** None (documents the `sessions` and `cli` requirements)
- **Human step:** None

The README gains a "Parent protocol" section and a "Sessions" section. The parent protocol
covers run, branch on the exit code, read `reason`, and `resume` with an answer or "continue",
with the shell loop from design.md and the exit-code table. Sessions covers where they live,
what each file holds, that a transcript may contain secrets the model read, that nothing deletes
them, and that the shell is new on resume. The "Ideas" list mentions sessions.

**Acceptance:**

- [ ] 4.1 Both sections exist; every command, flag, file name, JSON key and exit code in them matches the shipped CLI
- [ ] 4.2 The shell loop example is valid `bash -n` and uses only `lakeija`, `jq` and a placeholder `answer` function that the text names as the parent's own
- [ ] 4.3 The checks pass
