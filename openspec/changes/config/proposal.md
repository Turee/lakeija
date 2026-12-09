## Why

The walking skeleton reads its model from three environment variables and nothing else: a
project cannot tell the agent how to run its tests, and every limit but the turn count is fixed
in code. A subagent that works on real projects for up to an hour needs both: the project's own
commands, and budgets a user can set.

## What Changes

- **Config files.** JSON, with a JSON Schema generated from the Rust types (serde + schemars).
  The home config `$XDG_CONFIG_HOME/lakeija/config.json` (`~/.config/lakeija/config.json` when
  `XDG_CONFIG_HOME` is unset) holds the model (base URL, model id, key) and the user's default
  budgets. The project config `lakeija.json` in the project directory holds registered commands
  and budgets. A `"$schema"` key is accepted in both. Unknown keys are errors.
- **Precedence.** Per setting: environment, then `lakeija.json`, then the home config, then the
  defaults. `LAKEIJA_BASE_URL`, `LAKEIJA_MODEL` and `LAKEIJA_API_KEY` keep working; new
  `LAKEIJA_MAX_TURNS`, `LAKEIJA_MAX_TOKENS`, `LAKEIJA_MAX_WALL_TIME_SECS`,
  `LAKEIJA_COMMAND_TIMEOUT_SECS` and `LAKEIJA_OUTPUT_BUDGET_BYTES` set the budgets. The project
  file cannot set the model or its key, so a cloned repository cannot send the user's key to a
  server of its choosing.
- **Clear errors.** A config error names the file (or variable) and the key path, e.g.
  `lakeija.json: commands.tests.timeout_secs: expected a positive integer`.
- **Registered project commands.** `lakeija.json` declares commands by name, each with `argv`,
  an optional `description`, `timeout_secs` and `output_budget_bytes`. Each becomes a shell
  command the model calls by its own name. The host runs the argv as a real process: no shell
  in between, the model's extra arguments appended as separate argv entries, in the project
  directory (or the matching subdirectory when the shell has `cd`'d inside `/work`), stdin from
  the pipe when there is one, output captured and cut to the command's budget, the process
  group killed on timeout (exit 124).
- **No shadowing.** The loader rejects a registered name that is a bash keyword or builtin, a
  command the bashkit shell provides, a POSIX standard utility, or one of lakeija's own commands
  (`finish`; `apply-patch` and `git` reserved for the next change), naming the collision. The
  agent library checks again at the start of a run, for hosts that build settings themselves.
- **Discovery.** When a project registers commands, the system prompt lists each with its
  description and says they run on the host.
- **Budgets.** Max turns (1000), tokens (input + output summed over the run, 20,000,000), wall
  time of the run (4 hours), per-command timeout (10 minutes) and per-command output (30,000
  bytes), all configurable. Running out ends the run with `budget_exhausted` and a reason naming
  the budget. The wall-time budget also stops a command or model request in flight.
- **`/task/budget`.** A read-only virtual file showing each budget's limit, use and remainder,
  computed when read.
- **`lakeija schema home|project`** prints the schema; checked-in copies live in `schemas/` and a
  test keeps them in step with the types.
- **README.** The config files with examples, registered commands, and a section on sandboxing:
  registered commands run unsandboxed with the user's rights unless the user wraps the argv in a
  sandbox of their choice, with generic bubblewrap and container examples, marked as examples.
- **BREAKING (library only):** none for the CLI. `RunSettings` gains fields; the system prompt's
  "no host process" line changes when commands are registered.

## Capabilities

### New Capabilities

- `registered-commands`: project commands declared in `lakeija.json`, run as host processes
  under their own names, with the shadowing rule and their listing in the prompt.
- `budgets`: the run's budgets (turns, tokens, wall time, command timeout, command output), how
  running out ends a run, and `/task/budget`.

### Modified Capabilities

- `config`: model settings now come from the home config file as well as the environment;
  budgets and commands come from the files; precedence, the schema, and error messages.
- `agent-loop`: the system prompt lists registered commands and `/task/budget` and no longer
  says there are no host processes when some are registered; the turn budget requirement moves
  to `budgets`.
- `shell`: host processes exist now, only as registered commands; the per-command timeout and
  output budget become settings fed from config; `/task` holds a second file.
- `cli`: config errors and their exit code; the `schema` subcommand.

## Impact

- `crates/lakeija-config`: file loading, merge, schema generation, error paths; new deps
  `schemars`, `serde`, `serde_json`, `serde_path_to_error`; `jsonschema` as a dev-dependency.
- `crates/lakeija-agent`: a host command that spawns processes (`tokio::process`, `libc` for the
  process group), the reserved-name check (bashkit's `builtin_names()` inside the adapter), a
  dynamic `/task/budget` file in the adapter, budgets in the loop, a small prompt addition.
  `HostCommand` gains a defaulted method that receives the shell's working directory, so
  existing host commands (and those of the parallel editing-and-git change) compile unchanged.
- `crates/lakeija-cli`: loads the config, maps it to run settings, `schema` subcommand.
- `schemas/config.schema.json`, `schemas/lakeija.schema.json`, `README.md`.
- The first place lakeija starts a host process: README and prompt say so plainly.
