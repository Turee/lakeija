## Approval

- **Plan approval:** Approved by the project orchestrator of lakeija in the operator's place,
  2026-12-09: "The revised plan at 7158994 is the one that counts and it is APPROVED ... all
  five verticals, tiers and models as you set them." There was one amendment, folded in without
  a second review: when the transcript ends with a user message, resume appends the note and the
  parent's text to that message (sessions: No two user messages in a row). The parent protocol
  stays open to the operator's objection, which does not block the work.
- **Reviewed commit:** 7158994, plus the amendment

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. In this project the
     project orchestrator reviews and approves plans in the operator's place (operator, 2026-12-09). -->

## Context

lakeija runs as a subagent. Its parent learns how a run ended from the exit code and the JSON
outcome (`done | ask | failed | budget_exhausted | error`), but nothing can follow: an `ask` has
no way to receive its answer, and the transcript lives only in the process's memory
(`RunResult.transcript`, not serialised).

**Decided by the operator.**
- Sessions live in the user's state directory: `$XDG_STATE_HOME/lakeija/sessions/<random id>/`,
  default `~/.local/state`.
- Messages are plain JSONL (`messages.jsonl`), and the metadata is JSON (`meta.json`).
- The outcomes and exit codes stay as they are.

**From the project orchestrator's brief.**
- The parent protocol is "resume with the session id and an answer". This is a recommendation
  the operator has not confirmed; see Open Questions.
- Session storage sits behind a port, and the CLI wires the file adapter.
- A session belongs to one project directory.
- One process holds a session at a time.
- No API key goes into session files.

**The code today.**
- The loop keeps every message in `ModelRequest.messages`.
- The model types (`Message`, `ToolCall`, `ToolArguments`) have no serde yet.
- `lakeija-config::Dirs` knows `XDG_CONFIG_HOME` and `HOME`.
- The shell's root file system is bashkit's in-memory one, with `/work` (the real project) and
  `/task` mounted on it, so `/tmp` lives in memory.

## Goals / Non-Goals

**Goals:**

- A parent can do each of these with one command, `lakeija resume <session> <message>`:
  - answer an `ask`;
  - extend a run that ran out of budget;
  - retry after an `error`;
  - follow up after `done`.
- The transcript survives the process, including a kill, and stays valid for the endpoint when
  resumed.
- A parent can follow a run as it happens in a form it can parse.
- `lakeija-agent` stays embeddable. Storage is a port, and hosts can bring their own store or use
  the file or in-memory adapter.

**Non-Goals:**

- Restoring shell state on resume (see Decisions).
- A long-lived process or socket for the parent (see Open Questions).
- Deleting sessions, retention, `sessions show`, id prefixes or `last`.
- Compacting or summarising long transcripts. A resumed conversation that is too long for the
  model's context fails at the endpoint like any other request.
- Signal handling (SIGINT/SIGTERM). A killed run leaves an interrupted session that can be
  resumed, and that is enough for now.
- #34 and #35, unless a vertical trips over them.

## Decisions

**Resume restores the transcript, not the shell.** bashkit 0.23 can serialise its shell state:
`Bash::shell_state()` and `restore_shell_state()` cover cwd, variables, arrays, functions,
aliases and traps. A full `snapshot()` adds the virtual file system. We do not use either. A
resumed run gets a fresh shell in `/work`, and the resume note tells the model what is gone.
- **Files under `/work`** are the real project, so they persist by themselves.
- **What is lost:**
  - the working directory, if the model had `cd`'d;
  - variables, functions and aliases the model defined;
  - everything the model wrote outside `/work`, which means `/tmp` and any other path on the
    in-memory root. bashkit could snapshot that, but a VFS snapshot would walk the mounts, and
    `/work` is the whole real project.

Why not snapshot the shell state alone:
- It ties the session format to the serde shape of a pinned 0.x crate, so a bashkit upgrade
  could make old sessions unresumable.
- It needs a fallback for that case anyway, and the fallback is the fresh shell.
- It adds a method to the shell port and a file to the session.
- Models re-establish a cwd in one command. Restoring stale state after a timeout cut a command
  in half is worse than starting clean.

If evals show models stumbling after resume, the snapshot can come later: a `shell.json` beside
the transcript, behind the shell port, with no change to the session format.

**Budgets count per invocation.** Each `run` and each `resume` starts with the budgets the config
gives now.
- `/task/budget` shows those limits and this invocation's use, so it stays truthful: what it says
  is what will stop this run.
- `meta.json` sums turns and usage over the invocations, so a parent can enforce a total itself,
  and `sessions list` shows the sums.
- *Alternative:* per-session budgets. A resume after `budget_exhausted` would then need a
  "raise the budget" flag. It would also have to explain to the model why the limit moved, and
  the parent could not tell which config's limit applied in the first run.

**Config is loaded again on resume.** The environment, the home config and the project's
`lakeija.json` are loaded again. The model, budgets and registered commands are whatever they
are now, so the system prompt is rebuilt from the current commands and replaces message 0. A
parent can switch to a stronger model for a retry. *Alternative:* freeze the settings in the
session. That guards against drift, but it would need the model settings stored, and those are
exactly what must stay out of the session.

**The resume message.** One user message:

```
[lakeija] The run was resumed with a new shell: the working directory is /work, variables and functions are gone, and only files under /work were kept.

<the parent's message>
```

The note and the parent's text go in one message, so that no two user messages sit side by
side. That is legal for OpenAI-style endpoints, but some chat templates handle it badly. When the
prepared transcript already ends with a user message, the note and the text are appended to that
message after a blank line. That happens when the last message is the brief (a run killed or
failed before its first reply), the reminder after a text-only answer, or an earlier resume
message. After the unanswered calls are closed, the transcript ends either with a tool result or
with such a user message, so this rule covers every case.

**Closing unanswered tool calls.** On resume, every tool call that has no `Tool` message with its
id gets `Message::Tool { call_id, content: "[not run: the run ended before this call]" }`. The
result goes after the last existing result of that assistant message. This covers the calls
after `finish`, the call cut by the wall-time budget, and a kill between a reply and its results.
It is done on resume, not when a run ends: a kill bypasses the end anyway, and one place is
enough.

**The session port (`lakeija_agent::session`).**

```rust
pub trait SessionStore: Send + Sync {
    fn create(&self, project_dir: &Path, brief: &str) -> Result<Box<dyn Session>, SessionError>;
    fn open(&self, id: &str) -> Result<Box<dyn Session>, SessionError>;
    fn list(&self) -> Result<Vec<Result<SessionInfo, SessionError>>, SessionError>;
}
pub trait Session: Send {
    fn info(&self) -> &SessionInfo;          // id, project_dir, times, status, outcome, reason,
                                             // invocations, turns, usage; interrupted()
    fn brief(&self) -> &str;
    fn transcript(&self) -> &[Message];
    fn start(&mut self, conversation: &[Message]) -> Result<(), SessionError>;
    fn append(&mut self, message: &Message) -> Result<(), SessionError>;
    fn end(&mut self, result: &RunResult) -> Result<(), SessionError>;
}
```

- **The traits are synchronous.** The writes are small appends, and a sync trait keeps adapters
  simple. The file adapter does plain `std::fs` I/O inside the async loop. That is accepted, as
  for the `/task/budget` file.
- **The hold.** A `Session` holds the session exclusively until it is dropped. `open` and
  `create` fail with `SessionError::InUse` otherwise.
- **`files::FileSessions::new(sessions_dir)`.**
  - It uses the layout in the sessions spec. The lock is an open `File` on `<dir>/lock`, taken
    with std's `File::try_lock`. The OS releases it when the process dies.
  - `messages.jsonl` and `meta.json` are replaced by writing a temporary file in the same
    directory and renaming it.
  - It sets modes with `DirBuilder::mode(0o700)` and `OpenOptions::mode(0o600)` under
    `cfg(unix)`; `lakeija/` and `sessions/` are made 0700 too.
  - It checks the id before building any path: 36 characters, lowercase hex and hyphens in
    8-4-4-4-12, version nibble 7.
  - `uuid` with the `v7` feature makes the ids.
  - Times are RFC 3339 UTC, to the second (`2026-12-09T12:34:56Z`). **Decided in vertical 1:**
    a 20-line formatter over `SystemTime` (days since the epoch to a civil date, Howard
    Hinnant's algorithm) in `session/time.rs`, with a unit test on known instants. No time crate
    or `humantime`: the only need is to write the time, never to parse it, and a dependency
    would not pay for that. Ordering never relies on the text, since the ids sort by time.
  - **Decided in vertical 1:** `SessionInfo` has `created_at` and `updated_at` for the times, and
    `turns: u64`. `interrupted` is worked out when a session is opened or listed (a `running`
    status with no holder) and is never stored in `meta.json`; `SessionInfo::interrupted()` reads
    it. `meta.json` also has `format: 1`, and a different number is an error naming the file.
    `invocations` counts at `start`, so a killed invocation counts, while turns and tokens are
    added at `end`, so a killed one adds none.
- **`memory::MemorySessions`** is the in-memory adapter, for tests and embedders. It keeps
  sessions in an `Arc<Mutex<..>>` and refuses a second open while a handle lives. It also has a
  test switch to fail writes.
- **Message serde.** `Message`, `ToolCall` and `ToolArguments` get `Serialize`/`Deserialize` in
  the shape the sessions spec gives (`#[serde(tag = "role", rename_all = "snake_case")]`).
  `ToolArguments::Json` is stored as `arguments`, and `Invalid(raw)` as `arguments_raw`.

**The loop API.**
- `run(brief, model, settings, on_event)` is unchanged and sessionless.
- `run_in(session: &mut dyn Session, model, settings, on_event)` runs `session.brief()`.
- `resume(session: &mut dyn Session, message: &str, model, settings, on_event)` works in this
  order:
  1. It checks that `settings.project_dir` (made canonical) equals the session's project
     directory, and returns `Outcome::Error` naming both if not.
  2. It prepares the conversation: the new system prompt, the closed calls, then the resume
     message.
  3. It enters the same loop.

All three share one private driver that takes the starting conversation and an optional session.
- **Recording in the session.** The driver calls `start` before the first request, `append` after
  each push, and `end` with the result. A failure becomes `Event::Warning(String)`, reported once.
  The driver keeps calling `append` after a failure, and a failure in `end` gets its own warning.
- **`RunResult.session`.** It is a new `Option<String>`, set by `run_in` and `resume` and left out
  of the JSON when `None`.
- **`Dirs`** in `lakeija-config` gains `state_home` (an empty `XDG_STATE_HOME` counts as unset)
  and `sessions_dir()`. When it returns `None`, the session error names both variables.

**The CLI.**
- **`run`.** It loads the config, then `FileSessions::create(dir, brief)`, reports the id (text:
  `lakeija: session <id>`; jsonl: `{"event":"session","id":...}`), and calls `run_in`.
- **`resume <SESSION> [MESSAGE...] [--message <FILE|->] [--dir <PATH>]`.**
  1. Read the message; a missing one is a usage error.
  2. `open(id)`.
  3. Load the config for `--dir`.
  4. `lakeija_agent::resume`, which checks the project directory.

  Config and project errors after a successful open print the JSON with `session` set.
- **`sessions list [--dir <PATH>]`.** It prints `SessionInfo` as JSON lines, sorted by id
  descending (UUIDv7 sorts by time). Unreadable entries are skipped with a warning on stderr. It
  takes no lock, so a running session shows `running`.
- **`--progress text|jsonl`** goes on `run` and `resume`. The text format is unchanged, with a
  new `lakeija: session <id>` line first and `lakeija: warning: ...` lines. The jsonl event names
  are snake_case and match the spec.
- **Exit codes** are unchanged and shared. Session errors are 3.
- *Alternative:* `lakeija run --session <id> <message>` in place of `resume`. It was rejected
  because `run` would then mean two things, with a brief in one case and an answer in the other.

**Progress is on stderr, not in a file.** A parent already reads stderr. A JSONL events file in
the session directory would duplicate `messages.jsonl`, which a parent can already `tail -f` for
the full conversation. The jsonl mode gives the short stream: commands, exit codes, text,
warnings.

**README.** A "Parent protocol" section has the loop in shell:

```sh
out=$(lakeija run --dir . "$brief"); code=$?
while [ "$code" = 4 ]; do
  session=$(jq -r .session <<<"$out"); question=$(jq -r .reason <<<"$out")
  out=$(lakeija resume --dir . "$session" "$(answer "$question")"); code=$?
done
```

It also has a "Sessions" section: where they live, what is in them, that a transcript may hold
secrets the model read, that nothing deletes them, and what a resume keeps.

## Test Seams

1. **Session adapters.**
   - `FileSessions` over a `tempfile` directory, and `MemorySessions`.
   - Cases: create, append, end, open, round trip, a torn last line, a bad line in the middle,
     id checks, modes, and a second open while held. std's `try_lock` conflicts across file
     descriptions on Linux, so two opens in one test process are enough.
   - A kill is simulated by dropping a handle without `end`.
2. **Loop with the fake model.**
   - `ScriptedModel` plus the real `BashkitShell` over a temp project, in a `MemorySessions`
     session; one test is repeated on `FileSessions`.
   - Cases: `run_in` records the transcript; `resume` after `ask`, after the calls following
     `finish`, after `budget_exhausted`, and after a wall-time cut; the rebuilt system prompt;
     the brief in `/task/brief.md`; another project directory; a store whose writes fail.
   - The fake records requests, so the first request after a resume is asserted whole.
3. **Config.** `Dirs::from_env` with hand-built env maps for `XDG_STATE_HOME` set, empty and
   unset, and `HOME` unset.
4. **CLI end to end.**
   - The built binary against `wiremock`, with `XDG_STATE_HOME` and `XDG_CONFIG_HOME` set to
     temp dirs in every CLI test, so that no test writes to the real home.
   - Cases: run, then ask (exit 4), then resume (exit 0) with the second request asserted; the
     session files on disk; the API key absent from them; an unknown id; a missing message; a
     read-only state dir; another `--dir`; `--progress jsonl`; `sessions list --dir`.
   - "In use" is tested at seam 1, not here.

## Risks / Trade-offs

- [Transcripts hold whatever the model read, secrets included] → 0700/0600 on Unix, the README
  says so, and no config value is written. On non-Unix the modes are the platform default. That
  is accepted, since the git jail is Linux-only anyway.
- [Disk grows without bound] → accepted for now. The README names the directory, and cleanup is a
  later change.
- [A write to the session fails mid-run (disk full)] → the run goes on, with one warning. Ending
  a long run because of a log write would be worse. If `create`, `open` or `start` fails, the
  command does end, since without them there is nothing to resume. A failed `start` gives
  `Outcome::Error` before the first request.
- [Config drift between run and resume, e.g. a registered command removed] → the system prompt
  is rebuilt, so the model sees the current commands. Old tool results may mention a command
  that is gone. That is accepted.
- [A resumed transcript is too long for the model's context] → the endpoint's error ends the
  resume with `error`. Compaction is a non-goal.
- [The model loses `/tmp` work and its cwd] → the resume note says so plainly. A shell-state
  snapshot stays possible later (see Decisions).
- [Lock semantics on network file systems] → the state directory is normally local. Accepted.

## Open Questions

1. **The parent protocol.** Plan as written, recommended by the project orchestrator and not
   yet confirmed by the operator: the run ends with `ask` (exit 4, the question in `reason`,
   the session in the JSON), and the parent calls `lakeija resume <session> <answer>`. The same
   path serves `budget_exhausted`, `error` and follow-ups after `done`. Alternatives:
   - **(b) A long-lived JSON-lines process.** `lakeija serve` reads requests on stdin and writes
     events and results on stdout, and `finish ask` waits for an answer line. It needs no
     re-exec and keeps the shell state. But the parent must hold a pipe for hours, a crash
     loses the shell, and stdout stops being one JSON object.
   - **(c) An answer command.** `--ask-command <argv>`: the run calls the parent's program with
     the question and continues with its stdout. That is simple for script parents, but a
     subagent parent that is itself a model cannot answer synchronously from inside a tool call.
   - **(d) A FIFO or socket in the session directory**, which a waiting run polls. It is
     platform-specific and has the long-lived costs of (b).

   Sessions are needed by (b) to (d) as well, so this plan stays useful whichever is chosen. (b)
   could be added later on top of the same port.
