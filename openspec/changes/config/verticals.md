## Overview

Five slices, one after the other because each touches the code the next builds on: first the
config files with their schema and precedence, wired into `lakeija run` for the settings that
exist today (model, turns, command timeout and output); then the new budgets in the loop with
`/task/budget`; then registered commands inside the agent library (the risky part: host
processes); then registered commands from `lakeija.json` end to end through the CLI; last the
README with its checked examples.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Config files, precedence and schema | #21 | AFK | medium | config unit tests with temp dirs, schema tests, CLI e2e | - | `config.json` and `lakeija.json` loaded with env > project > home > default, errors naming file and key, `schemas/`, `lakeija schema`, examples |
| 2 | Token and wall-time budgets, /task/budget | #22 | AFK | medium | loop tests with the fake model and the real shell, CLI e2e | 1 | five budgets in the run, `budget_exhausted` naming the budget, wall time stopping work in flight, `/task/budget` |
| 3 | Registered commands in the agent | #23 | AFK | hard | shell and loop tests starting real processes | 2 | host-process commands by name, args, stdin, cwd, env, timeout with group kill, output cut, reserved-name check, prompt listing |
| 4 | Registered commands from lakeija.json | #24 | AFK | easy | config tests, CLI e2e against wiremock | 3 | `commands` in `lakeija.json` run through `lakeija run`; loader rejects shadowing names and over-long timeouts |
| 5 | README | #25 | AFK | easy | review against the shipped CLI; a test that the README holds the example files | 4 | config files, registered commands, budgets, sandboxing section with examples |

## 1. Config files, precedence and schema <a id="v1-config-files-precedence-and-schema"></a>

- **Type:** AFK
- **Tier:** medium - serde types, a merge and error paths; the choices are the error type and how the key path is kept.
- **Verified with:** unit tests in `lakeija-config` with hand-built env maps and `tempfile` dirs; schema tests; CLI end-to-end tests against `wiremock`
- **Blocked by:** None
- **Issue:** #21
- **Specs:** config: Config files; Keys of each file; Model settings; Budget settings and precedence; Errors name the file and the key; A JSON Schema per file. cli: Exit codes; lakeija schema; Config from files (except the registered-command and shadowing scenarios)
- **Human step:** None

`lakeija-config` loads the home config (XDG-aware) and `lakeija.json` with `$schema` allowed and
unknown keys refused, resolves the model and all five budgets per setting (env > project > home
> default), and parses `commands` with the name syntax check (no shadowing check yet, no
running). Errors carry the file or variable and the dotted key path. `schemars` generates both
schemas; `schemas/*.schema.json` are checked in with a test keeping them current; `examples/`
holds the two example files, validated against the schemas and accepted by the loader.
`lakeija run` loads the config and uses the model, the turn budget, the command timeout and the
output budget from it; `lakeija schema home|project` prints a schema. Config errors exit 3 with
the JSON `error` result.

**Acceptance:**

- [x] 1.1 Every scenario of the `config` spec has a passing test, including one precedence test per level (env over project, project over home, home over default) and the model-per-setting case
- [x] 1.2 `lakeija.json` with a `model` key fails naming the file and the key; the API key appears in no error or `Debug` output
- [x] 1.3 The checked-in schemas equal the generated ones, and `examples/config.json` and `examples/lakeija.json` validate against them and load
- [x] 1.4 The `cli` scenarios "Not configured", "Budget from the project file" and "Printing a schema" pass, plus a run whose model comes from a home config under a temp `XDG_CONFIG_HOME`
- [x] 1.5 `LAKEIJA_BASE_URL`, `LAKEIJA_MODEL` and `LAKEIJA_API_KEY` still work alone; the skeleton's CLI tests still pass
- [x] 1.6 The checks pass

## 2. Token and wall-time budgets, /task/budget <a id="v2-token-and-wall-time-budgets-task-budget"></a>

- **Type:** AFK
- **Tier:** medium - cancelling a model request or a bashkit exec at a deadline and a computed read-only file in the adapter; both have clear seams.
- **Verified with:** loop tests in `lakeija-agent` with `ScriptedModel` (and a slow test model) over the real shell; a CLI e2e test
- **Blocked by:** 1
- **Issue:** #22
- **Specs:** budgets: The budgets and their defaults; Running out ends the run; Command timeout and output budgets apply to every call; /task/budget (the wall-time-during-a-registered-command scenario lands in vertical 3). agent-loop: The system prompt and the brief (the `/task/budget` line)
- **Human step:** None

`RunSettings` gains the token and wall-time budgets; the loop checks turns and tokens before each
request and runs under a wall-time deadline that drops a model request or shell call in flight;
reasons name the budget, its limit and use. The shell port gains generic computed task files and
the adapter serves `/task` from a small read-only file system of its own, holding `brief.md`
and `budget`. The prompt mentions `/task/budget`. The CLI passes the two new budgets from config.

**Acceptance:**

- [ ] 2.1 Every `budgets` scenario except "Out of wall time during a command" has a passing test; "Out of wall time" is also tested during a long `sleep` in the shell
- [ ] 2.2 One test per budget ending the run (turns, tokens, wall time), each asserting the reason names the budget
- [ ] 2.3 `/task/brief.md` keeps passing every skeleton test; `/task/budget` is read-only and changes between reads
- [ ] 2.4 A CLI test with `LAKEIJA_MAX_TOKENS` set low exits 5 with the token budget in the reason
- [ ] 2.5 The checks pass

## 3. Registered commands in the agent <a id="v3-registered-commands-in-the-agent"></a>

- **Type:** AFK
- **Tier:** hard - the first host process: process groups, killing on timeout and on a dropped future, concurrent pipe reads, cwd mapping from the virtual shell.
- **Verified with:** integration tests in `lakeija-agent` that start real processes from the real shell over temp projects, and loop tests with `ScriptedModel`
- **Blocked by:** 2
- **Issue:** #23
- **Specs:** registered-commands: No shadowing (the library-host scenario and `shadowed()`); Calling a command by its name; Where the process runs; Timeout and output of a command; Commands listed for the model. shell: No network and no host processes; Host commands know the working directory; lakeija.json is read-only. budgets: Running out ends the run (during a command). agent-loop: The system prompt and the brief
- **Human step:** None

`HostCommand` gains the defaulted `run_in(ctx: HostContext, args, stdin)`, `HostContext` carrying the shell's cwd (see design: shared with editing-and-git). A registered-command host command
runs its argv plus the call's arguments as a process in its own group, in the mapped cwd, with
the `LAKEIJA_*`-free env, stdin from the pipe, a timeout that kills the group (and a drop guard
that does the same), exit codes 124/127/128+n, output cut to its budget. `ShellOptions` takes
`commands`; `lakeija_agent::shadowed(name)` answers from lakeija's own names, bash reserved words, bash builtins and bashkit's own names;
`run` refuses a shadowing command before the first request. The prompt lists the commands.
`GitGuardFs` also protects `/work/lakeija.json` (one more path next to the `.git` rule, an
additive edit; amendment approved 2026-12-10).

**Acceptance:**

- [ ] 3.1 Every scenario of the `registered-commands` spec except those needing `lakeija.json` has a passing test against the real shell
- [ ] 3.2 After a timeout, and after the wall-time budget ends a run during a command, no process the command started is alive (checked by pid)
- [ ] 3.3 `shadowed()` names the right list for `finish`, `apply-patch`, `git`, `if`, `cd`, `grep`, `make`, and returns none for `tests` and `cc`
- [ ] 3.4 The whole-loop test: the scripted model calls a registered command by name and gets the real process's output, then finishes `done`
- [ ] 3.5 `finish` and every skeleton test work unchanged; no bashkit type outside the adapter
- [ ] 3.6 Every scenario of the shell requirement "lakeija.json is read-only" has a passing test, and the `.git` tests still pass
- [ ] 3.7 The checks pass

## 4. Registered commands from lakeija.json <a id="v4-registered-commands-from-lakeija-json"></a>

- **Type:** AFK
- **Tier:** easy - wiring the loader's predicate to `shadowed()` and the parsed commands into `ShellOptions`, plus one cross-key check.
- **Verified with:** config unit tests; CLI end-to-end tests against `wiremock` on temp projects
- **Blocked by:** 3
- **Issue:** #24
- **Specs:** registered-commands: Declaring commands; No shadowing (loader scenarios); Timeout and output of a command (the over-long timeout error); Commands listed for the model (end to end). cli: Config from files ("A registered command end to end", "A shadowing name")
- **Human step:** None

The loader applies the reserved-name predicate and rejects a `timeout_secs` above the command
timeout budget, naming both keys; `lakeija run` passes the commands into the run.

**Acceptance:**

- [ ] 4.1 The CLI test where `lakeija.json` registers a command the endpoint calls by name, and the endpoint's next request holds the process's output
- [ ] 4.2 The CLI test where `lakeija.json` registers `ls` exits 3 with no request sent and stderr naming `lakeija.json`, `commands.ls` and the collision; config tests cover `cd`, `make` and `finish`, and accept `cc`
- [ ] 4.3 An over-long `timeout_secs` fails loading, naming `commands.<name>.timeout_secs` and the command timeout budget
- [ ] 4.4 The checks pass

## 5. README <a id="v5-readme"></a>

- **Type:** AFK
- **Tier:** easy - documentation of shipped behaviour; the sandboxing examples need care to stay generic.
- **Verified with:** review of the text against the CLI; a test that the README holds `examples/config.json` and `examples/lakeija.json` verbatim
- **Blocked by:** 4
- **Issue:** #25
- **Specs:** None (documentation; the examples are covered by config: A JSON Schema per file)
- **Human step:** None

The README gains: the two config files with the examples, the precedence and every variable; the
schema and `$schema`; registered commands (naming, arguments appended, `sh -c` with `"$@"`,
working directory, env, timeout and output, the reserved names); the budgets with defaults and
`/task/budget`; and the sandboxing section: registered commands run unsandboxed with the user's
rights unless the argv is wrapped in a sandbox of the user's choice, with a short bubblewrap
example for Linux and a container example, both marked as examples to adapt, and the advice to
read a cloned project's `lakeija.json` first; that `lakeija.json` is read-only to the model, but
registered build and test commands still run project code the model can edit. The "coming" notes in Ideas are updated.

**Acceptance:**

- [ ] 5.1 The README covers every item above and states nothing the CLI does not do
- [ ] 5.2 A test fails if the README stops holding either example file verbatim
- [ ] 5.3 The sandboxing examples are generic, labelled as examples, and copy nothing from elsewhere
- [ ] 5.4 The checks pass
