## Why

A run that ends with `ask` cannot go on: the model's question reaches the parent, but nothing
can carry the answer back, and the transcript dies with the process. The same holds for a run
that ran out of budget, or whose endpoint failed in the middle. lakeija is built to be a
subagent, so it needs a way for its parent to answer and continue. This completes the parent
protocol that the walking skeleton started with the typed outcome.

## What Changes

- **Every run is a session.** `lakeija run` creates a session with a random, time-ordered id
  (UUIDv7) in `$XDG_STATE_HOME/lakeija/sessions/<id>/` (`~/.local/state/lakeija/...` when
  `XDG_STATE_HOME` is unset). It holds three files. `meta.json` has the project directory, times,
  status, last outcome and reason, and totals. `brief.md` has the brief. `messages.jsonl` has the
  transcript, one message per line, appended as the run goes. The directory is private to the
  user (0700, files 0600), and no setting from the config (the API key above all) is written
  into it.
- **The result names its session.** The JSON on stdout gains `"session":"<id>"`, and stderr
  shows the id when the run starts.
- **`lakeija resume <session> <message>`.** It continues a session that has ended, whatever the
  outcome: it answers an `ask`, gives more budget after `budget_exhausted`, retries after an
  `error`, or gives a follow-up after `done`. The run goes on with the transcript so far, then
  the parent's message. It prints the same JSON with the same exit codes.
  - It must run for the session's project directory: `--dir`, or the current directory, as for
    `run`. Another directory is refused.
  - Budgets count per invocation.
  - Config is loaded again, so the model, budgets and registered commands are the current ones.
  - The shell is new, and the message tells the model so.
- **Safe to resume.** One process at a time holds a session, and a second gets an `error`
  result. A run that was killed can be resumed. A torn last line in `messages.jsonl` is dropped.
  Tool calls that never got a result (the calls after `finish`, a call cut by the wall time, a
  crash) get a "not run" result, so the transcript stays valid for the endpoint.
- **Progress for a parent.** `--progress jsonl` turns the stderr progress into one JSON object
  per line, the session id first. The default stays text, and stdout stays the one JSON result.
- **`lakeija sessions list`** prints the sessions as JSON lines, newest first, and `--dir`
  narrows the list to one project.
- **The library.** Session storage is a port in `lakeija-agent`, with a file adapter (the
  layout above) and an in-memory adapter. `run_in` and `resume` run a session through the port.
  `run` without a session stays as it is.
- **README.** A "Parent protocol" section: run, branch on the exit code, read the reason, and
  `resume` with an answer. Also where sessions live, what they hold, and that nothing deletes
  them.
- **BREAKING (library only):** `RunResult` and `Event` gain a field and a variant. The CLI's JSON
  only gains a key.

## Capabilities

### New Capabilities

- `sessions`: the session port and its adapters, where sessions live, ids, files and the
  transcript format, the lock, crash handling, one project per session, and what resuming does
  to a transcript.

### Modified Capabilities

- `agent-loop`: new requirements only: a run can be run in a session and persists into it, and a
  session can be resumed with a parent's message.
- `cli`: the result names its session. New requirements: every run is a session, the `resume`
  subcommand, session errors (exit 3), JSON-lines progress, and `sessions list`.

## Impact

- `crates/lakeija-agent`: serde on the message types (lakeija's own JSON shape, not a provider's),
  a `session` module (port, file adapter, in-memory adapter), `run_in` and `resume` beside `run`,
  `RunResult.session`, and `Event::Warning`. New dep: `uuid` (v7). The lock uses std's
  `File::try_lock` (Rust 1.89, below the 1.96 floor). bashkit is not touched.
- `crates/lakeija-config`: `Dirs` gains `state_home` (`XDG_STATE_HOME`) and the sessions
  directory.
- `crates/lakeija-cli`: wires the file adapter, adds the `resume` and `sessions list`
  subcommands, the `--progress` flag, and `session` in the JSON.
- `README.md`.
- Disk: transcripts accumulate under the state directory. No cleanup in this change.
