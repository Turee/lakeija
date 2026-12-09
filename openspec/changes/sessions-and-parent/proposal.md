## Why

A run that ends with `ask` cannot go on: the model's question reaches the parent, but nothing
can carry the answer back, and the transcript dies with the process. The same holds for a run
that ran out of budget, or whose endpoint failed in the middle. lakeija is built to be a
subagent, so it needs a way for its parent to answer and continue. This completes the parent
protocol that the walking skeleton started with the typed outcome.

## What Changes

- **Every run is a session.** `lakeija run` creates a session with a random, time-ordered id
  (UUIDv7) in `$XDG_STATE_HOME/lakeija/sessions/<id>/` (`~/.local/state/lakeija/...` when
  `XDG_STATE_HOME` is unset). It holds `session.json` (metadata: project directory, times,
  status, last outcome and reason, totals), `brief.md`, and `messages.jsonl`, the transcript
  with one message per line, appended as the run goes. The directory is private to the user
  (0700, files 0600).
- **The result names its session.** The JSON on stdout gains `"session":"<id>"`, and stderr
  shows the id when the run starts.
- **`lakeija resume <session> <message>`.** It continues a session that has ended, whatever the
  outcome: it answers an `ask`, gives more budget after `budget_exhausted`, retries after an
  `error`, or gives a follow-up after `done`. The message is given the same ways as `run`'s brief
  (arguments, `--message <file>`, `--message -`). The run goes on in the session's project with
  the transcript so far, then the parent's message. It prints the same JSON with the same exit
  codes. Budgets count per invocation. Config is loaded again, so the model, budgets and
  registered commands are the current ones. The shell is new, and the message tells the model so.
- **Safe to resume.** One lakeija process at a time holds a session, and a second gets an
  `error` result. A run that was killed can be resumed. A torn last line in `messages.jsonl` is
  dropped. Tool calls that never got a result (the calls after `finish`, a call cut by the wall
  time, a crash) get a "not run" result, so the transcript stays valid for the endpoint.
- **The library.** `lakeija_agent::resume` continues a transcript. Every message the loop adds is
  reported as an event, so a host can persist it. The session store is a public module that
  other hosts can use too.
- **README.** A "Parent protocol" section: run, branch on the exit code, read the reason,
  `resume` with an answer. Also where sessions live and that nothing deletes them.
- **BREAKING (library only):** `Event` gains a variant and `RunResult` gains an optional field.
  The CLI's JSON only gains a key.

## Capabilities

### New Capabilities

- `sessions`: where sessions live, what a session holds, ids, the transcript format, the
  exclusive lock, crash handling, and what resuming does to a transcript.

### Modified Capabilities

- `agent-loop`: new requirements only: the run reports the conversation it starts from and each
  message it adds, and a transcript can be resumed with a new user message, a fresh system prompt
  and unanswered tool calls closed.
- `cli`: the result names its session; new requirements for every run being a session, the
  `resume` subcommand (same exit codes), and session errors (exit 3).

## Impact

- `crates/lakeija-agent`: serde on the message types (lakeija's own JSON shape, not a provider's),
  a `session` module (store, lock, JSONL, repair), `resume` next to `run`, `Event::Message`, and
  `RunResult.session`. New dep: `uuid` (v7); RFC 3339 times by a small formatter or
  `humantime`. The lock uses std's `File::try_lock` (Rust 1.89, below the 1.96 floor).
- `crates/lakeija-config`: `Dirs` gains `state_home` (`XDG_STATE_HOME`) and the sessions
  directory.
- `crates/lakeija-cli`: creates or opens the session, persists messages from the events,
  `resume` subcommand, `session` in the JSON.
- `README.md`.
- Disk: transcripts accumulate under the state directory. No cleanup in this change.
