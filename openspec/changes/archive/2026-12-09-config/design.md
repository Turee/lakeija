## Approval

- **Plan approval:** Approved by the project orchestrator of lakeija in the operator's place
  (operator's standing instruction, 2026-12-09), 2026-12-10: "approved with one amendment" -
  drop the POSIX utility list from the shadowing rule (made in 825674b); defaults of 20 M tokens
  and 4 h and a single home `model` confirmed; `git` stays reserved in a plain constant, since
  how git is provided is still with the operator.
- **Reviewed commit:** 825674b (review of 212819c plus the amendment)
- **Amendment approved:** by the project orchestrator of lakeija, 2026-12-10: "(a) approved, as
  an amendment to vertical 3" - `/work/lakeija.json` read-only from the shell (decision
  "lakeija.json is read-only" below).

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. In this project the
     project orchestrator reviews and approves plans in the operator's place (operator, 2026-12-09). -->

## Context

The walking skeleton is merged: `lakeija run` with one `bash` tool over bashkit 0.23.0 (pinned,
named only in `shell/bashkit_shell.rs`), a `HostCommand` trait the adapter turns into bashkit
builtins, `finish`, a turn budget of 1000, model settings from three environment variables
(`lakeija-config::resolve_model`). Fixed in code today: the 10-minute command timeout and the
30,000-byte output budget (`ShellOptions`), the turn budget (`RunSettings::max_turns`).

Settled by the operator (memory, 2026-12-08/09): JSON config with a generated schema; models and
keys in the home config, registered commands and budgets in `lakeija.json`, env over both;
registered commands are called by their own names and the loader rejects one that shadows a
builtin or a shell command; generous budgets because a small local model may work for an hour.
The parallel change `editing-and-git` adds `apply-patch` and `git` as host commands in
`lakeija-agent`: this change keeps its edits to the system prompt and the shell settings small
and does not change the `HostCommand` trait's existing method.

## Goals / Non-Goals

**Goals:**

- A project declares commands in `lakeija.json` and the model runs them by name; their output
  comes back cut to a budget, stopped at a timeout.
- Every budget configurable from env, `lakeija.json` and the home config, with one precedence
  rule and errors that name the file and key.
- A schema an editor can use, kept in step with the types by a test.
- Turn, token and wall-time budgets end the run with a reason naming the budget.

**Non-Goals:**

- `apply-patch`, `git` (parallel change), sessions and resume, the parent protocol, an event
  stream, evals, another provider.
- Named model profiles (`models: {fast: ..., smart: ...}`) and choosing one per run: the home
  config holds one `model`; a later change can add profiles without breaking it.
- A built-in sandbox for registered commands: the user wraps the argv (README).
- Passing variables set in the virtual shell (`FOO=1 tests`) to the host process.
- Searching parent directories for `lakeija.json`: it is read from `--dir` only.
- `lakeija config show` (the effective config): nice for debugging, later.
- Windows: the process-group kill is Unix-only; elsewhere only the direct child is killed.

## Decisions

**Who owns what.** `lakeija-config` owns the file formats, loading, merging, env parsing, the
schema, and the name syntax. It does not know bashkit: the shadowing check takes a predicate
`reserved: &dyn Fn(&str) -> Option<String>` (the description of what the name would shadow).
`lakeija-agent` provides that predicate (`lakeija_agent::shadowed(name)`), owns the process
spawning, the budgets in the loop and `/task/budget`. `lakeija-cli` wires them: load the config
with the process env, `dirs` = `$XDG_CONFIG_HOME` / `$HOME` from that env map and `--dir`, map
the loaded config into `RunSettings`. The agent does not depend on the config crate: hosts that
embed the library build `RunSettings` themselves, which is why the agent checks names again at
run start. *Alternative:* the agent depends on `lakeija-config` and takes its types - fewer
mapping lines, but the library would carry file loading it does not use.

**File shapes.** Serde types with `#[serde(deny_unknown_fields)]` and an optional `$schema`
field (`#[serde(rename = "$schema")]`), deserialised through `serde_path_to_error` so an error
carries the key path. Durations are whole seconds (`*_secs`), sizes whole bytes (`*_bytes`),
positive integers (`NonZeroU64` / `NonZeroU32`, which serde and schemars both understand), so the
schema says `minimum: 1`.

```json
// ~/.config/lakeija/config.json
{
  "$schema": "https://raw.githubusercontent.com/Turee/lakeija/main/schemas/config.schema.json",
  "model": { "base_url": "http://localhost:8080/v1", "model": "example-model", "api_key": "example-key" },
  "budgets": { "max_wall_time_secs": 7200 }
}
// <project>/lakeija.json
{
  "$schema": "https://raw.githubusercontent.com/Turee/lakeija/main/schemas/lakeija.schema.json",
  "commands": {
    "tests": { "argv": ["cargo", "test"], "description": "Run the tests; pass a name to filter", "timeout_secs": 900 }
  },
  "budgets": { "max_turns": 300, "max_tokens": 5000000, "command_timeout_secs": 900 }
}
```

`commands` is a JSON object keyed by name (like `package.json` scripts), so names are unique by
construction; a key repeated inside one JSON object follows serde_json (last wins) - accepted.

**The project file cannot set the model.** `model` exists only in the home config's type, so it
is an unknown key in `lakeija.json`. A cloned repository could otherwise point `base_url` at its
own server and receive the user's key. Budgets are allowed in both files.

**Precedence.** Per setting, not per file: env > `lakeija.json` > home > default. Model: env >
home. Commands: `lakeija.json` only. Empty env values count as unset (as today). Bad env values
are errors naming the variable. `LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`, `LAKEIJA_API_KEY` keep their
meaning. Budget variables: `LAKEIJA_MAX_TURNS`, `LAKEIJA_MAX_TOKENS`,
`LAKEIJA_MAX_WALL_TIME_SECS`, `LAKEIJA_COMMAND_TIMEOUT_SECS`, `LAKEIJA_OUTPUT_BUDGET_BYTES`.

**Errors.** One `ConfigError` with the source (file path or variable), the dotted key path,
the message, and line/column for JSON syntax errors; `Display` gives
`<path>: <key.path>: <message>` (or `<path>:<line>:<col>: <message>`). Missing model settings
name both the variable and the key (`set LAKEIJA_BASE_URL or model.base_url in <home config>`).
The API key never appears in errors or `Debug`.

**Schema.** `schemars` 1.x `schema_for!` on `HomeConfig` and `ProjectConfig`. Delivered both
ways: `lakeija schema home|project` prints it, and `schemas/config.schema.json` and
`schemas/lakeija.schema.json` are checked in (so `$schema` can point at a stable URL and editors
work offline). A test compares each file with the generated schema and on mismatch fails with
"run `cargo run -p lakeija-cli -- schema project > schemas/lakeija.schema.json`". The README
examples live as files under `examples/` and are included in the README verbatim; a test
validates them with the `jsonschema` crate (dev-dependency) and loads them with the loader, so
the README cannot drift from the schema.

**Name rules.** Syntax (config crate): `^[A-Za-z0-9_][A-Za-z0-9_.-]*$`. Shadowing (agent crate),
in this order, the first match named in the error:
1. lakeija's own: `finish`, `apply-patch`, `git` ("a lakeija command");
2. bash reserved words (`if`, `then`, `function`, `[[`, `time`, ...) ("a bash reserved word");
3. bash builtins - the full GNU bash builtin list, written into the code ("a bash builtin");
4. every name the bashkit instance dispatches: `Bash::builtin_names()` on an instance built with
   the run's own builder settings, computed in the adapter ("a command the shell provides";
   bashkit 0.23.0 includes `make` here).
Lists 1-3 are plain constants in `lakeija-agent` (not in the adapter); list 4 comes from the
adapter, so a bashkit upgrade that adds commands extends the check by itself. List 1 stays a
single constant that is easy to change: `git` is reserved for now, but how git is provided is
with the operator (a built-in jailed git, or a git the user registers in `lakeija.json`), and the
second outcome would lift that reservation. A standard utility the shell lacks (`cc`; bashkit 0.23.0 does provide `man`)
shadows nothing and may be registered: a project's real `cc` gives the model what its training
expects. *Alternative (dropped in review):* also reject the POSIX.1-2017 utility list - it
replaces nothing the shell has, so it is not shadowing.

**lakeija.json is read-only** (amendment, 2026-12-10). The model could otherwise write
`/work/lakeija.json` and register a host command that a later run executes. `GitGuardFs` gets
one more protected path next to the `.git` rule: `lakeija.json` at the project root, checked the
same two ways (as given and with the parent resolved on the host, and the link target for
`symlink`/`rename`), refusing write, append, remove, rename from or onto it, copy onto it,
chmod, mtime and mkfifo. The edit is additive - a second name in the existing check, not a
rewrite - because editing-and-git's vertical 1 changes the same guard to apply `.git` at any
depth; whoever merges second rebases. Not a full barrier: a registered build or test command
still runs project code the model can edit, and the README says so.

**Extra arguments: yes.** `tests some_file` is the common use. The call's arguments are appended
to `argv` as separate entries (`Command::new(argv[0]).args(&argv[1..]).args(call_args)`), never
joined into a string, so there is no interpolation. A user who wraps the argv in `sh -c` must
pass them on explicitly (`["sh", "-c", "cargo test \"$@\"", "sh"]`); the README says so. No
per-command switch to refuse arguments: a command that should take none can ignore them.

**The process.** `tokio::process::Command`, `kill_on_drop(true)`, own process group
(`std::os::unix::process::CommandExt::process_group(0)`), stdin piped from the call's stdin or
null, stdout/stderr piped and read to the end concurrently. Working directory: the host
directory matching the shell's cwd when it is `/work/<rel>` and exists, else the project root
(canonical). Environment: lakeija's own minus `LAKEIJA_*`. Timeout: on expiry send `SIGKILL` to
the process group (`libc::kill(-pgid, SIGKILL)`), reap the child, return exit 124 and
`<name>: timed out after <n> s`. A drop guard does the same group kill when the call's future is
dropped (shell timeout, wall-time budget), so no process outlives its call. Spawn failure: exit
127, `<name>: cannot start <argv[0]>: <io error>`. Signal death: exit 128 + signal. Output decoded
lossily as UTF-8 and cut with `shell::cut_to_budget` at the command's output budget. The
registered command's timeout must not exceed the command timeout budget (the shell's per-call
timeout would cut it first): a loading error naming both keys.

**HostCommand and the working directory.** One signature shared with the parallel change
editing-and-git (agreed with the project orchestrator, 2026-12-10): the trait gains a defaulted
method `async fn run_in(&self, ctx: HostContext<'_>, args: &[String], stdin: Option<&str>) ->
HostCommandOutput { self.run(args, stdin).await }`, and the adapter calls `run_in` with a
`HostContext` built from bashkit's `ctx.cwd`. `HostContext` is a struct with a constructor and
a `cwd()` accessor (the virtual path, e.g. `/work/src`), not a bare `&str`; editing-and-git adds
a `files: &dyn ShellFiles` field without changing this change's call sites. Whichever change
merges first brings `HostContext` in and the other rebases onto it. Existing commands
(`finish`, `apply-patch`) compile and behave unchanged; the registered command overrides
`run_in`.

**Budgets in the loop.** `RunSettings` keeps `max_turns` and gains `max_tokens: u64` and
`max_wall_time: Duration`; `ShellOptions` keeps `timeout` and `output_budget`, which the CLI now
fills from config, and gains `commands: Vec<RegisteredCommand>` (`name`, `argv`,
`description`, `timeout: Option<Duration>`, `output_budget: Option<usize>`). Order in the loop:
before each request, check turns then tokens (`input + output` summed, saturating); run the
reply's tool calls; `finish` ends the run first. The whole run body runs under
`tokio::time::timeout_at(start + max_wall_time)`; on expiry the in-flight model future or shell
call is dropped (the drop guard kills a registered command's processes; bashkit's exec future is
simply dropped, the shell is not used again). Reasons: "the turn budget of 1000 turns ran out",
"the token budget of 20000000 tokens ran out (20001234 used)", "the wall-time budget of 14400 s
ran out".

**Defaults.** turns 1000 (unchanged), tokens 20,000,000, wall time 4 h, command timeout 10 min
(unchanged), output 30,000 bytes (unchanged). Tokens are summed per reply, and input tokens repeat
the conversation each turn, so 20 M is roughly 200 turns at a 100 k context: generous for paid
endpoints, irrelevant for local ones (raise it). *Alternative:* no token limit by default - the
operator asked for a token budget with a generous default.

**`/task/budget`.** The adapter's `/task` file system becomes a small read-only `FileSystem`
of its own (instead of `ReadOnlyFs` over `InMemoryFs`) that serves `brief.md` (fixed) and
`budget` (a closure called on every read), refusing every write with bashkit's read-only error.
The port gains `ShellSettings::task_files: Vec<(String, Arc<dyn Fn() -> String + Send + Sync>)>`
- generic, so later changes can add files without touching the adapter. The loop owns a shared
`BudgetMeter` (turns, tokens, start instant, limits) that it updates and the closure reads.
Format, one budget per line, stable for models and tests:

```
turns: 3 used, 997 left of 1000
tokens: 4210 used, 19995790 left of 20000000
wall time: 42 s used, 14358 s left of 14400 s
command timeout: 600 s
command output: 30000 bytes
```

**Prompt.** The skeleton's line "There is no network and no host process: only the shell's own
commands run." becomes "There is no network. No host process runs, except the project commands
below." when commands are registered, and one line about `/task/budget` is added. The commands
follow at the end as a list: `- tests [args...]: Run the tests; pass a name to filter`, under one
sentence saying they run as real processes in the project directory with the user's rights.
Built by a function, so the editing-and-git change only conflicts on a line or two.

**CLI.** `run` loads the config before building the model; a config error prints on stderr and
returns the JSON `error` result, exit 3 (as missing settings do today). `schema home|project`
prints `serde_json::to_string_pretty` of the schema. Help text of `run` names the files.

## Test Seams

1. **Config loader with a hand-built env map and temp dirs** (`lakeija-config`) - precedence,
   XDG, `$schema`, unknown keys, error paths, env parsing, the project-file-cannot-set-the-model
   rule, with a stub `reserved` predicate. Precedence tests: one per level pair.
2. **Schema** - generated vs checked-in files; `examples/*.json` validated with `jsonschema` and
   loaded with the loader.
3. **Reserved names** (`lakeija-agent`) - `shadowed()` on a name from each list (`finish`,
   `apply-patch`, `git`, `if`, `cd`, `grep`, `make`) and on allowed names (`tests`, `cc`).
4. **Registered command over the real shell** (`lakeija-agent`, `BashkitShell` on a temp
   project) - real processes (`sh`, `printf`, `wc`, `pwd`, `seq`, `sleep`, `env`): output,
   stderr, exit code, argument passing, stdin, cwd after `cd`, env without `LAKEIJA_*`, spawn
   failure, timeout with the process group gone (checked by a pid file and `kill -0`), output cut.
5. **Loop with `ScriptedModel`** (`lakeija-agent`) - one test per budget (turns, tokens, wall
   time during a command, wall time during a slow model via a test model that sleeps), finish
   wins, `/task/budget` contents and change between reads, the prompt listing, a shadowing name
   given straight to `RunSettings`, and the whole-loop test: a registered command called by name.
6. **CLI end to end** (`CARGO_BIN_EXE_lakeija` + `wiremock`) - `lakeija.json` registering a
   command the endpoint calls; a shadowing name (exit 3, no request); `budgets.max_turns` from
   the file (exit 5); model from a home config via `XDG_CONFIG_HOME` pointing at a temp dir;
   `schema project`.

Tests that start host processes use only POSIX tools present in the Nix dev shell and in CI.

## Risks / Trade-offs

- [Registered commands run with the user's rights, unsandboxed] -> documented in the README and
  the prompt; the user wraps the argv in bubblewrap, a container or similar. This is the first
  host process lakeija starts: no other path to one exists (shell spec).
- [The model can pass any arguments to a registered command, e.g. `tests --config ../x`] ->
  accepted: the command and its argv are the user's choice; arguments are never interpreted by a
  shell lakeija starts.
- [`lakeija.json` comes with the repository: a cloned repo can register a command that runs
  anything when the model calls it] -> same trust as running the repo's own build; the README
  says to read `lakeija.json` before running lakeija on an untrusted project. The repo cannot
  set the model or key.
- [The wall-time budget drops a bashkit exec mid-way] -> the run ends there; the shell is not
  used again. Files written so far stay written.
- [Orphans that leave the process group (`setsid`, daemons)] -> not killed; accepted.
- [bashkit's builtin list changes with an upgrade] -> list 4 is computed from the instance, so
  the check follows; a name that becomes reserved makes an existing `lakeija.json` fail to load
  with a clear error.
- [Token budget counts repeated input] -> stated in the README; the reason names what was used.
- [A project registers a standard utility the shell lacks (`cc`) as something else] -> accepted:
  it shadows nothing in the shell; the description in the prompt says what it does.
- [Merge conflicts with editing-and-git] -> touch points kept small: one defaulted trait method,
  two `ShellSettings`/`ShellOptions` fields, the prompt built by one function.

## Open Questions

None. Settled in review: 20 M tokens and 4 h are the defaults; one `model` in the home config,
no profiles; no POSIX utility list in the shadowing rule.
