## Approval

- **Plan approval:** Pending <!-- operator, YYYY-MM-DD, their words or the hawkeye item -->
- **Reviewed commit:** <!-- sha of the commit with proposal, specs, design and verticals -->

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. In this project the
     project orchestrator reviews and approves plans in the operator's place (operator, 2026-12-09). -->

## Context

lakeija runs as a subagent. Its parent learns how a run ended from the exit code and the JSON
outcome (`done | ask | failed | budget_exhausted | error`), but nothing can follow: an `ask` has
no way to receive its answer, and the transcript lives only in the process's memory
(`RunResult.transcript`, not serialised).

Earlier decisions this builds on. The operator leaned toward sessions under the user's home,
with a random id per session, messages as JSONL and maybe a JSON metadata file (2026-12-08). The
architecture names `~/.local/state/lakeija/sessions/<id>/` (2026-12-09). The orchestrator
recommended that the parent protocol be "an `ask` outcome plus session resume", and the operator
has not answered that. This plan takes that recommendation. The loop already keeps every message
in `ModelRequest.messages`. The model types (`Message`, `ToolCall`, `ToolArguments`) have no serde
yet. `lakeija-config::Dirs` knows `XDG_CONFIG_HOME` and `HOME`.

## Goals / Non-Goals

**Goals:**

- A parent can answer an `ask`, extend a run that ran out of budget, retry after an `error`, or
  follow up after `done`, all with one command: `lakeija resume <session> <message>`.
- The transcript survives the process, including a kill, and stays valid for the endpoint when
  resumed.
- Hosts that embed `lakeija-agent` get the same: `resume`, message events, and the session store.

**Non-Goals:**

- A live channel to the parent: a JSON-lines protocol on stdin and stdout, or an `ask` that
  blocks until an answer arrives. Resume covers the need while keeping one process per answer and
  no protocol state.
- An event stream for the parent (`--events jsonl`), listing sessions (`lakeija sessions`),
  showing or deleting them, retention or cleanup, id prefixes or `last`.
- Restoring shell state (cwd, variables, functions) on resume. The model is told it is gone.
- Compacting or summarising long transcripts. A resumed conversation that is too long for the
  model's context fails at the endpoint like any other request.
- Moving a session to another project directory (`--dir` on resume).
- Signal handling (SIGINT/SIGTERM). A killed run leaves an interrupted session that can be
  resumed, and that is enough for now.

## Decisions

**The parent protocol is run, branch, resume.** A parent runs `lakeija run` and branches on the
exit code. Then it either stops or calls `lakeija resume <session> <message>` and branches again.
The message is the answer to an `ask`, "continue" after `budget_exhausted`, or anything else. Each
call is one short-lived process, as before, so a parent written in shell can do it.
*Alternative:* a long-lived process speaking JSON lines, where `finish ask` waits for an answer on
stdin. That needs no disk, but the parent must hold a pipe open for hours, and a crash loses
everything. It may come later on top of sessions.

**Any ended outcome can be resumed.** This covers `ask`, `budget_exhausted`, `error` and `failed`,
`done`, and an interrupted run (status `running` with no lock held). Refusing some outcomes would
make the parent guess. The message is always required, because a resume with nothing new to say
is a loop the parent should own.

**Budgets count per invocation.** Each `run` and `resume` starts with the budgets the config gives
now. `session.json` sums turns and usage over the invocations, so a parent can enforce a total
itself. `/task/budget` shows this invocation's budget. *Alternative:* cumulative budgets. Then
"give it more budget" would need a budget flag on `resume`, and a parent cannot know what limit
the first run had.

**Config is loaded again on resume.** The environment, the home config and the session project's
`lakeija.json` are loaded again. The model, budgets and registered commands are whatever they
are now, so the system prompt is rebuilt from the current commands and replaces message 0.
*Alternative:* freeze the settings in the session. That is safer against drift, but a parent
could not switch to a stronger model for the retry, and the key would have to be kept out of the
frozen copy.

**The resume message.** One user message:

```
[lakeija] The run was resumed. The shell is new: the working directory is /work, and variables and functions are gone.

<the parent's message>
```

The resume note and the parent's text are in one message, so that no two user messages sit side
by side. That is legal for OpenAI-style endpoints, but some templates handle it badly.

**Closing unanswered tool calls.** The resume function walks the transcript. Every assistant
message's tool call that has no `Tool` message with its id gets
`Message::Tool { call_id, content: "[not run: the run ended before this call]" }`. That result
goes after the last existing result of that assistant message. This covers the calls after
`finish`, the call cut by the wall-time budget, and a kill between the reply and its results. It
is done on resume, not at the end of a run: a kill bypasses run's end anyway, and one place is
enough.

**Library API (lakeija-agent).**

- `Message`, `ToolCall` and `ToolArguments` get `Serialize`/`Deserialize` with the shape of the
  sessions spec (`#[serde(tag = "role", rename_all = "snake_case")]`). `ToolArguments::Json`
  is stored as `arguments` and `ToolArguments::Invalid(raw)` as `arguments_raw`, one or the
  other, so the two can't be confused whatever the model sent.
- `Event` gains `Conversation(Vec<Message>)`, sent once before the first request, and
  `Message(Message)`, sent after each push onto the conversation. `Event` loses `Eq` if needed
  (`PartialEq` stays).
- `run(brief, model, settings, on_event)` keeps its signature. A new
  `resume(brief, transcript: Vec<Message>, message: &str, model, settings, on_event)` prepares the
  conversation (new system prompt, closed calls, resume message) and enters the same loop. Both
  share one private `drive(conversation, ...)`.
- `RunResult` gains `session: Option<String>`, `#[serde(skip_serializing_if = "Option::is_none")]`.
  The library never sets it. The CLI does.
- `lakeija_agent::session`, public: `SessionStore::new(sessions_dir)`,
  `create(project_dir, brief) -> Session`, `open(id) -> Session` (validates the id, takes the
  lock, reads `session.json`, `brief.md` and `messages.jsonl`). `Session` has `id()`, `brief()`,
  `project_dir()`, `transcript()` and `interrupted()`. Its writers are `start(&[Message])` (atomic
  rewrite of `messages.jsonl`, status `running`, invocations + 1), `append(&Message)` (write a
  line and flush), and `end(&RunResult)` (status `ended`, outcome, reason, totals, atomic
  `session.json`). The lock is an open `File` on `<dir>/lock` with std's `File::try_lock`. It is
  released on drop or on process exit. Write errors after `start` are collected, not fatal (see
  Risks).
- Ids: the `uuid` crate with the `v7` feature. A check before any path is built: 36 characters,
  lowercase hex and hyphens in the 8-4-4-4-12 layout, version nibble 7.
- Times: RFC 3339 UTC from `std::time::SystemTime`, formatted by a small function (no `chrono`
  or `time`) or by `humantime::format_rfc3339`. The worker picks one and records it here.
- Modes: `DirBuilder::mode(0o700)` and `OpenOptions::mode(0o600)` under `cfg(unix)`. The parent
  directories `lakeija/sessions` are created 0700 too.

**lakeija-config.** `Dirs` gains `state_home` (`XDG_STATE_HOME`, empty treated as unset) and
`sessions_dir()`: `$XDG_STATE_HOME/lakeija/sessions`, else `$HOME/.local/state/lakeija/sessions`,
else `None`. `None` becomes a session error naming both variables.

**CLI.**

- `run`: load the config, then `store.create(dir, brief)`, write `lakeija: session <id>` to
  stderr, and run with an `on_event` that shows progress and persists
  (`Conversation` → `start`, `Message` → `append`). At the end, `end(&result)` and set
  `result.session`.
- `resume <SESSION> [MESSAGE...] [--message <FILE|->]`: `store.open(id)` first, which gives the
  session's project dir. Then load the config for that dir, and call `lakeija_agent::resume` with
  the session's brief and transcript. A config error after the open still records nothing in the
  session but prints the JSON with `session`.
- The JSON is `{"outcome","reason","turns","usage","session"}`. The exit codes are unchanged and
  shared.

**README.** A "Parent protocol" section has the loop in shell:

```sh
out=$(lakeija run --dir . "$brief"); code=$?
while [ "$code" = 4 ]; do
  session=$(jq -r .session <<<"$out"); question=$(jq -r .reason <<<"$out")
  out=$(lakeija resume "$session" "$(answer "$question")"); code=$?
done
```

It also has a "Sessions" section: where they live, what is in them, that they may hold secrets
the model saw, and that nothing deletes them.

## Test Seams

1. **Session store over a temp dir.** `SessionStore` on a `tempfile` directory: create, append,
   end, open, round trip, torn last line, a bad line in the middle, id validation, modes, lock
   held by a second handle in the same process (std's `try_lock` conflicts across file
   descriptions on Linux, so two `open`s in one test process are enough). The kill scenario is
   simulated by dropping a `Session` without `end`.
2. **Loop with the fake model.** `ScriptedModel` plus the real `BashkitShell` over a temp project
   (as `tests/agent_loop.rs` does): event order equals the transcript; `resume` after `ask`, after
   the calls following `finish`, and after `budget_exhausted`; the rebuilt system prompt; the
   brief kept in `/task/brief.md`. The fake records requests, so the first request after resume
   is asserted whole.
3. **Config.** `Dirs::from_env` with hand-built env maps for `XDG_STATE_HOME` set, empty and
   unset.
4. **CLI end to end.** The built binary against `wiremock`, with `XDG_STATE_HOME` and
   `XDG_CONFIG_HOME` set to temp dirs: run → ask (exit 4) → resume (exit 0) with the second
   request asserted; session files on disk; unknown id; missing message; read-only state dir.
   "In use" is tested at seam 1, not here.

## Risks / Trade-offs

- [Transcripts hold whatever the model read, secrets included] → 0700/0600 on Unix, the README
  says so, and the API key is never part of a message. On non-Unix the modes are the platform
  default. That is accepted, since lakeija's git jail is Linux-only anyway.
- [Disk grows without bound] → accepted for now. The README names the directory, and cleanup is a
  later change.
- [A write to the session fails mid-run (disk full)] → the run goes on, and the first write error
  is reported on stderr once. If `end` fails, the reason stays as it was and a warning goes to
  stderr. Ending a long run because of a log write would be worse. If `create` or `start` fails,
  the command does end, since without them there is nothing to resume.
- [Config drift between run and resume, e.g. a registered command removed] → the system prompt
  is rebuilt, so the model sees the current commands. Old tool results may mention a command
  that no longer exists. That is accepted.
- [A resumed transcript is too long for the model's context] → the endpoint's error ends the
  resume with `error`. Compaction is a non-goal.
- [Two processes on one session] → exclusive non-blocking lock; the second gets `error`
  (exit 3).
- [Lock files on NFS] → `flock` semantics on network file systems vary. The state directory is
  normally local. Accepted.
