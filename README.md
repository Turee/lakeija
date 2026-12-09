# lakeija

lakeija is a small coding agent for the command line. You give it a project directory and a
brief, a model works on the project until it says it is done, and lakeija reports how it ended
as one JSON object. It is written in Rust, and it is built to be run by another program as much
as by a person.

The walking skeleton is the thinnest version of that: one command, one tool, one model, and a
typed outcome. It exists to show that the pieces fit before anything is added on top.

## Why

Coding agents are often run as a subagent: a parent program hands over a task, waits, and reads
back what happened. For that job the agent needs to be small and predictable. lakeija gives the
model exactly one tool, `bash`, and that bash is virtual. It runs in-process over a project
directory that is mounted at `/work`, with no network. The shell starts no host process, so a
model that goes wrong can edit the project but cannot reach the machine around it. The
exceptions are [`git`](#git), which runs in a jail, and the
[commands you register](#registered-commands), which are real processes with your rights.

Text work such as reading, searching, and editing files runs inside that virtual shell. A
parent gets a single JSON result and an exit code it can branch on, without parsing the
transcript.

## Ideas

- **One tool.** The model gets `bash` and nothing else. Every capability is a shell command.
- **Registered project commands.** A project can declare its own commands, such as a test
  runner, and the model calls them by name in the shell.
- **`finish` ends the run.** The model ends the run with `finish <done|ask|failed> <reason>`.
  `done` means the task is complete, `ask` means it needs an answer from whoever gave the
  task (the reason is the question), and `failed` means it cannot do the task. Nothing else
  ends a run, and a text-only answer gets a reminder to use the tool.
- **Virtual files.** The brief is at `/task/brief.md` and the budgets are at `/task/budget`,
  both read-only. `.git` and `lakeija.json` at the project root are read-only in the shell too,
  so the shell cannot change git configuration, hooks or the registered commands. The
  [`git` command](#git) reads history.
- **Text work in-process.** The shell's own commands run inside the lakeija process over
  bashkit, with no network and no host processes.
- **`git` for history.** `git log`, `diff`, `show`, `blame` and `status` run the host's real git
  in a read-only jail. See [git](#git).
- **Editing with `apply-patch`.** The model edits files with `apply-patch` (also `apply_patch`),
  next to bashkit's own `patch`, which is unchanged. It takes a git diff, as `git diff` prints
  it, on stdin or as one argument. The `*** Begin Patch` envelope is the second format it
  reads. Hunks are found by their context lines, so line numbers may be approximate, and the
  whole patch is applied or nothing. New and deleted files use `/dev/null`. Paths must be under
  `/work`, and `.git` stays read-only. `git apply` in the shell goes through the same code.

  ```sh
  apply-patch <<'EOF'
  diff --git a/src/main.rs b/src/main.rs
  --- a/src/main.rs
  +++ b/src/main.rs
  @@ -1,3 +1,3 @@
   context line
  -old line
  +new line
   context line
  diff --git a/notes.txt b/notes.txt
  --- /dev/null
  +++ b/notes.txt
  @@ -0,0 +1 @@
  +a new file
  EOF
  ```

  The envelope form:

  ```sh
  apply-patch <<'EOF'
  *** Begin Patch
  *** Add File: notes.txt
  +a new file
  *** Update File: src/main.rs
  -old line
  +new line
  *** End Patch
  EOF
  ```

- **Sessions.** Every run is kept, so that a parent can carry it on with an answer, more budget
  or a retry. See [Sessions](#sessions).

## git

The model reads history with `git` in the shell: `git log`, `git diff`, `git show`,
`git blame`, `git status`. It is the host's real git, run on the project inside a
[bubblewrap](https://github.com/containers/bubblewrap) jail, because git can run programs
(aliases, `-c`, filter and diff drivers, `--upload-pack=`) and argument checks cannot stop that.
The jail is the boundary.

**What the jail allows:** the project is mounted read-only at `/work`, and so are a worktree's
gitdir and common dir and the system directories git needs. There is a throwaway `/tmp` and a
minimal `/dev`. There is no network, no home directory and a clean environment, so no
credentials. Whatever git starts runs in the jail too.

**What it does not allow:** writing anything to the project or to `.git` (commits, checkouts,
config and the like fail), the network (fetch, push, clone) and hooks.

**Requirements:** Linux, `git` and `bwrap` on lakeija's `PATH`, and unprivileged user
namespaces. On Ubuntu 24.04 and later the sysctl `kernel.apparmor_restrict_unprivileged_userns`
is `1` by default and blocks them; set it to `0` (or give `bwrap` an AppArmor profile). Where the
jail cannot be set up, `git` stays registered and every call exits 126 and says why. There is no
unjailed fallback. On other systems than Linux it is always 126.

**Two limits:**

- Inside most containers (Docker's default seccomp profile, no user namespaces) bwrap cannot set
  up the jail, so `git` answers 126. Run lakeija on the host, or give the container what bwrap
  needs.
- Objects reached through `objects/info/alternates` that lie outside the project are not
  bound, so such a repository reads as incomplete.

`git apply` is the one write: it runs through `apply-patch`, with its checks and `/work` limits.
Every other git write is refused.

An embedding host can replace `git` by registering a host command of that name.

## Build

You need Rust 1.96 or later, or the Nix dev shell that the repository provides:

```sh
nix develop          # or use your own Rust toolchain
cargo build --release
```

The binary is `target/release/lakeija` (`target/debug/lakeija` without `--release`).

## Configure

lakeija talks to an OpenAI-style chat completions endpoint. It is configured by two JSON files
and by environment variables. Both files are optional.

### The home config

`$XDG_CONFIG_HOME/lakeija/config.json`, or `~/.config/lakeija/config.json` when
`XDG_CONFIG_HOME` is unset. It holds the model and your default budgets:

```json
{
  "$schema": "https://raw.githubusercontent.com/Turee/lakeija/main/schemas/config.schema.json",
  "model": {
    "base_url": "http://localhost:8080/v1",
    "model": "example-model",
    "api_key": "example-key"
  },
  "budgets": { "max_wall_time_secs": 7200 }
}
```

lakeija posts to `<base_url>/chat/completions`. `api_key` is only needed if the endpoint needs
one; it is sent as a bearer token and never printed.

### The project config

`lakeija.json` in the project directory (`--dir`; parent directories are not searched). It holds
the project's [registered commands](#registered-commands) and budgets:

```json
{
  "$schema": "https://raw.githubusercontent.com/Turee/lakeija/main/schemas/lakeija.schema.json",
  "commands": {
    "tests": {
      "argv": ["cargo", "test"],
      "description": "Run the tests; pass a name to filter",
      "timeout_secs": 900
    }
  },
  "budgets": { "max_turns": 300, "max_tokens": 5000000, "command_timeout_secs": 900 }
}
```

It cannot set the model, so a cloned repository cannot send your key to its own server.

### Environment variables and precedence

| Variable                       | In the files                   | Meaning                                  |
|--------------------------------|--------------------------------|------------------------------------------|
| `LAKEIJA_BASE_URL`             | `model.base_url` (home)        | The endpoint's base URL. Required.       |
| `LAKEIJA_MODEL`                | `model.model` (home)           | The model id. Required.                  |
| `LAKEIJA_API_KEY`              | `model.api_key` (home)         | The API key. Optional.                   |
| `LAKEIJA_MAX_TURNS`            | `budgets.max_turns`            | Model requests in a run.                 |
| `LAKEIJA_MAX_TOKENS`           | `budgets.max_tokens`           | Input and output tokens in a run.        |
| `LAKEIJA_MAX_WALL_TIME_SECS`   | `budgets.max_wall_time_secs`   | Length of a run, in seconds.             |
| `LAKEIJA_COMMAND_TIMEOUT_SECS` | `budgets.command_timeout_secs` | Length of one command, in seconds.       |
| `LAKEIJA_OUTPUT_BUDGET_BYTES`  | `budgets.output_budget_bytes`  | Output of one command, in bytes.         |

Each setting is taken on its own: the environment, else `lakeija.json`, else the home config,
else the default. The model settings come from the environment or the home config. An empty
variable counts as unset. "Required" means that one of the two places must set it.

Unknown keys are errors, and budgets are positive integers. A config error ends the run before
any request, with exit code 3 and a message naming the file or variable and, where there is one,
the key.

Requests that fail with a rate limit, a server error or a dropped connection are retried up to
three times, waiting 1, 4 and 16 seconds, or the time the endpoint asks for in `Retry-After`.

### Schemas

The JSON Schemas of the two files are in [`schemas/`](schemas). A `$schema` key, as in the
examples, lets an editor check and complete a file; lakeija ignores it. The binary prints the
schemas too:

```sh
lakeija schema home      # config.json
lakeija schema project   # lakeija.json
```

## Registered commands

Each entry under `commands` in `lakeija.json` is a command the model can call by its name. The
system prompt lists them with their descriptions.

| Key                   | Required | Meaning                                                         |
|-----------------------|----------|-----------------------------------------------------------------|
| `argv`                | yes      | The program and its first arguments. Not empty.                 |
| `description`         | no       | What it does, for the model. Without one the model sees `argv`. |
| `timeout_secs`        | no       | Time limit of one call; at most the command timeout budget.     |
| `output_budget_bytes` | no       | Output limit of one call.                                       |

**Names** use letters, digits, `_`, `.` and `-`, and do not start with `.` or `-`. A name must
not shadow one the model already knows: `finish`, `apply-patch` and `git` are reserved by
lakeija, and bash reserved words, bash builtins and the commands the virtual shell provides
(`ls`, `grep`, `make` and so on) are refused. Such a name is a config error.

**Arguments** of a call are appended to `argv`, one entry each: `tests parse` runs
`cargo test parse`. lakeija starts no shell of its own for them. If you want a shell, name it in
`argv` and pass the arguments on with `"$@"`:

```json
"argv": ["sh", "-c", "cargo test \"$@\" 2>&1", "sh"]
```

**Input and working directory.** What is piped into the command is its stdin. It runs in the
project directory, or in the matching subdirectory when the model has `cd`'d below `/work`.

**Environment.** The process gets lakeija's own environment without the `LAKEIJA_*` variables.
Variables set in the virtual shell are not passed on. Other secrets in your environment are.

**Time and output.** `timeout_secs` defaults to the command timeout budget, and may not be above
it, whichever place that budget comes from. A call that runs out of time has its process group
killed and exits with 124; processes left in the group are also killed when a call ends. A
process that leaves the group (a daemon) is not killed, and outside Unix only the direct child
is. A program that cannot be started gives exit code 127, and one ended by a signal 128 plus the
signal number.

Output over `output_budget_bytes` (by default the output budget) has its middle cut, before any
pipe sees it. The command timeout and output budgets also apply to the whole shell command the
model runs, so several calls in one line share them, and a larger `output_budget_bytes` does not
raise what reaches the model.

## Sandboxing registered commands

**Registered commands run unsandboxed, with your rights**, unless you wrap their `argv` in a
sandbox of your choice. lakeija has no sandbox of its own (`git` is the exception: it has its own jail, see
[git](#git)).

- Read a cloned project's `lakeija.json` before you run lakeija on it.
- `lakeija.json` is read-only to the model's shell, but a build or test command still runs
  project code that the model can edit. Such code can do anything you can: read your home
  config and its API key, or rewrite `lakeija.json` or `.git`.

The two entries below are **examples to adapt**, not a tested policy. Replace
`/path/to/project`, and keep any wrapper script of your own outside the project.

Example for Linux with [bubblewrap](https://github.com/containers/bubblewrap), assuming the
toolchain is under `/usr` and the dependencies are already in the project (no network):

```json
"tests": {
  "argv": [
    "bwrap", "--unshare-all", "--die-with-parent",
    "--ro-bind", "/usr", "/usr",
    "--symlink", "usr/bin", "/bin",
    "--symlink", "usr/lib", "/lib",
    "--symlink", "usr/lib64", "/lib64",
    "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp",
    "--bind", "/path/to/project", "/path/to/project",
    "--ro-bind", "/path/to/project/lakeija.json", "/path/to/project/lakeija.json",
    "--ro-bind-try", "/path/to/project/.git", "/path/to/project/.git",
    "cargo", "test"
  ]
}
```

Example with a container (Docker here), which always runs at the project root:

```json
"tests": {
  "argv": [
    "docker", "run", "--rm", "-i", "--network=none",
    "-v", "/path/to/project:/src",
    "-v", "/path/to/project/lakeija.json:/src/lakeija.json:ro",
    "-w", "/src",
    "rust:1", "cargo", "test"
  ]
}
```

On a timeout lakeija kills the `docker` client, which does not stop the container. Add a time
limit inside the container if that matters.

## Budgets

| Budget          | Key in `budgets`       | Default            |
|-----------------|------------------------|--------------------|
| Turns           | `max_turns`            | 1000               |
| Tokens          | `max_tokens`           | 20000000           |
| Wall time       | `max_wall_time_secs`   | 14400 (4 hours)    |
| Command timeout | `command_timeout_secs` | 600 (10 minutes)   |
| Command output  | `output_budget_bytes`  | 30000              |

Running out of turns, tokens or wall time ends the run as `budget_exhausted`, with a reason that
names the budget. Turns and tokens are checked before each request, so the last reply can go
over the token budget. Tokens are summed over the replies, and each request's input repeats the
conversation so far, so they add up fast. The wall-time budget also stops a model request or a
command in progress.

A command over its timeout is stopped, and output over the budget is cut in the middle; the run
goes on in both cases.

The model can read what is left in `/task/budget`:

```
turns: 3 used, 997 left of 1000
tokens: 4210 used, 19995790 left of 20000000
wall time: 42 s used, 14358 s left of 14400 s
command timeout: 600 s
command output: 30000 bytes
```

## Run

```sh
lakeija run [--dir <PATH>] [--brief <FILE> | <BRIEF>...]
```

- `--dir <PATH>` is the project directory the agent works in. It defaults to the current
  directory. The agent can write only inside it.
- `--brief <FILE>` reads the brief from a file. `--brief -` reads it from stdin.
- `<BRIEF>...` is the brief written as arguments. The words are joined with spaces.

Give the brief one way only: `--brief` cannot be combined with brief arguments. Options may come
before or after the brief arguments. If a brief word starts with `-`, put `--` before it:

```sh
lakeija run --dir ./my-project -- -x is wrong, fix it
```

Examples:

```sh
lakeija run --dir ./my-project add a test for parse_config
echo "rename the module to net" | lakeija run --dir ./my-project --brief -
lakeija run --dir ./my-project --brief ./brief.md
```

### Output

When the run ends, stdout carries exactly one JSON object and nothing else:

```json
{"outcome":"done","reason":"added the test","turns":6,"usage":{"input_tokens":1234,"output_tokens":567},"session":"01a259d7-134e-735e-90cb-575a6fe8ac80"}
```

- `outcome` is one of `done`, `failed`, `ask`, `budget_exhausted` or `error`.
- `reason` is the text the model gave to `finish`, or the harness's own explanation.
- `turns` is the number of model requests made. See [Budgets](#budgets).
- `usage` is the input and output tokens summed over those requests.
- `session` is the id of the run's session, for [`lakeija resume`](#parent-protocol). It is left
  out only when the command failed before a session existed.

Progress goes to stderr while the run goes on: each command the model runs with a `$` prefix,
its exit code as `[exit N]`, and the model's text.

### Exit codes

| Code | Meaning                                                                  |
|------|--------------------------------------------------------------------------|
| 0    | `done`: the task is complete                                             |
| 1    | `failed`: the model gave up                                              |
| 2    | usage error: no brief, a conflicting or unreadable `--brief`, a bad option |
| 3    | `error`: a model failure, missing model settings or a config error       |
| 4    | `ask`: the model has a question for whoever gave the task               |
| 5    | `budget_exhausted`: the run ran out of turns, tokens or wall time        |

A missing model setting or a config error still prints a JSON result, with outcome `error`, and
says what is wrong on stderr. For a missing model setting that is the variable and the key.

## Parent protocol

A parent runs lakeija, branches on the exit code, and carries the run on with `lakeija resume`
when the run needs more. The session's id is the result's `session`, and on stderr it is the line
`lakeija: session <id>` (or the `session` event with `--progress jsonl`).

1. Start the run with `lakeija run --dir <PATH> <BRIEF>...`, or `--brief <FILE>`. Read stdout
   as one JSON object.
2. Branch on the exit code:

   | Code | Outcome            | What the parent does                                                                                  |
   |------|--------------------|-------------------------------------------------------------------------------------------------------|
   | 0    | `done`             | The task is complete. Resume only to follow up.                                                       |
   | 1    | `failed`           | The model gave up; `reason` says why. Resume with a new message to try again, or stop.                |
   | 2    | usage error        | The command was wrong. No session exists, so there is nothing to resume.                              |
   | 3    | `error`            | A model failure or a config error. Fix the cause, then resume with `continue` or retry.              |
   | 4    | `ask`              | The model has a question, and `reason` is it. Resume with the answer.                                 |
   | 5    | `budget_exhausted` | Resume with `continue` for a fresh budget. The config's budgets apply again to that invocation.       |

3. Resume with `lakeija resume --dir <PATH> <SESSION> <MESSAGE>...`. The message is the answer or
   `continue`; `--message <FILE>` or `--message -` reads it from a file or stdin instead. Resume
   works whatever the last outcome was, and gives the same result and exit codes as `run`.

A session belongs to one project directory, so resume with the same `--dir`; another directory
exits 3. One process holds a session at a time: a resume while another has it exits 3 with
"in use".

This shell loop answers each `ask` until the run ends another way. `brief` holds the brief, and
`answer` is the parent's own function that turns a question into a reply:

```sh
out=$(lakeija run --dir . "$brief"); code=$?
while [ "$code" = 4 ]; do
  session=$(jq -r .session <<<"$out"); question=$(jq -r .reason <<<"$out")
  out=$(lakeija resume --dir . "$session" "$(answer "$question")"); code=$?
done
```

### Following a run

`--progress jsonl` on `run` and `resume` writes stderr as one JSON object per line, and nothing
else. Stdout is still the one JSON result.

| `event`        | Fields    | Meaning                                                                        |
|----------------|-----------|--------------------------------------------------------------------------------|
| `session`      | `id`      | First line: the session's id.                                                  |
| `model_text`   | `text`    | Text the model wrote.                                                          |
| `command`      | `command` | A command the model runs.                                                      |
| `command_done` | `exit_code` | The command's exit code, as `[exit N]` in text mode.                         |
| `warning`     | `message` | Something that did not end the run, such as a session write that failed. A run that ends in `error` repeats its reason as a `warning` before the result. |

### Listing sessions

`lakeija sessions list [--dir <PATH>]` prints each session's metadata as one JSON object per
line, newest first. With `--dir` it lists only that project's sessions. A session whose metadata
cannot be read is skipped, with a warning on stderr. With no sessions directory yet it prints
nothing and exits 0.

## Sessions

Every run is kept as a session in `$XDG_STATE_HOME/lakeija/sessions/<id>/`, or in
`~/.local/state/lakeija/sessions/<id>/` when `XDG_STATE_HOME` is unset or empty. The id is a
UUIDv7, so ids sort by creation time. A session directory holds:

- `brief.md`: the brief, as given.
- `messages.jsonl`: the conversation, one message per line, starting with the system prompt.
  Each run or resume replaces it at the start, then appends to it as the run goes.
- `meta.json`: the format, the id, the project directory, the creation and update times, the
  status (`running` or `ended`), the last outcome and reason, the number of invocations, and the
  turns and token usage summed over them.
- `lock`: an empty file that the process holding the session has locked. The lock goes with the
  process, so a killed run does not leave its session locked, and it can be resumed.

On Unix the directories are private (mode 0700) and so are the files (0600). lakeija writes
no API key and no config value into a session.

**A transcript may hold secrets.** It contains what the model read and wrote. If the model reads
`.env`, the secret is in `messages.jsonl`. Keep the state directory private, and delete the
sessions you do not need.

**Nothing deletes sessions.** lakeija never removes a session directory. Delete them yourself,
or use `lakeija sessions list` to see what is there.

**What a resume keeps.** The model gets a note that the shell is new. Only the files under
`/work`, which is the project, carry over. The working directory, variables, functions and
aliases are gone, and so is anything written outside `/work`, such as `/tmp`.

## Checks

Run the checks from the repository root, inside the Nix dev shell:

```sh
nix develop -c cargo fmt --all --check
nix develop -c cargo clippy --workspace --all-targets -- -D warnings
nix develop -c cargo test --workspace
```

CI runs the same three commands.

## Evals

`lakeija-evals` measures how a model does on coding tasks when it works through lakeija. It
is there to answer four questions with numbers:

1. Does a model do the tasks as well through lakeija's virtual shell as through a real bash?
2. How do small and large models compare? Run each model and compare them with `report`.
3. Is the `apply-patch` format right for models? See how often patches fail and how often the
   model recovers.
4. Where does the virtual shell trip models? See the not-found commands and the most frequent
   failures.

It runs every task with the same model, loop, budgets and host commands (`finish`,
`apply-patch`, `git`, your registered commands) in two arms, and reports pass rates, turns,
tokens, wall time, failing commands and patch failures.

### The two arms

Both arms are the default.

- **`lakeija`**: the shell `lakeija run` gives the model, the virtual bash over `/work`.
- **`baseline`**: a real `bash` in a bubblewrap jail. It starts in `/work`, a copy of the
  project that it may read and write, and has a private writable `/tmp`. It sees `/usr`, `/bin`,
  `/sbin`, `/lib`, `/lib64`, `/etc` and, where they exist, `/nix/store` and `/run/current-system`
  read-only, and may run any program found there. lakeija's own commands are bridged in, so
  `apply-patch`, `finish`, `git` and registered commands work as in the other arm.

  The baseline may not reach the network, see your home directory, other host paths or host
  processes, or write `.git`, `lakeija.json` or `/task`. Its environment holds only `PATH`,
  `HOME=/tmp`, `LANG` and `TERM=dumb`, so no key reaches it. Nothing it starts outlives the
  attempt. A shell that times out or exits is killed and restarted in `/work`, with its state
  lost.

`--arm baseline` needs bubblewrap (`bwrap`) and user namespaces. Without a working jail it
refuses and exits 2; it never runs unjailed. `--arm lakeija` needs no jail.

### Tasks

A task is a directory under `crates/lakeija-evals/tasks/`, named for the task:

- `task.json`: `expect` (`done` or `ask`, default `done`) and optional `budgets` (`max_turns`,
  `max_tokens`, `max_wall_time_secs`, `command_timeout_secs`). No other key is allowed.
- `brief.md`: the brief the model gets.
- `project/`: the fixture, which may hold a `lakeija.json`.
- `check.sh`: run after the attempt with the host's bash in the copy, with a 60 second timeout
  and `LAKEIJA_EVAL_OUTCOME`, `LAKEIJA_EVAL_REASON` and `LAKEIJA_EVAL_TASK` set. Exit 0 means
  the work is right.
- `setup.sh`: optional, runs in the copy before the agent, with a fixed git identity and dates
  so commit ids are the same on every attempt.
- `solution.sh`: required when `expect` is `done`. It is never shown to the model.

An attempt passes only when the run's outcome equals `expect` and `check.sh` exits 0. Each
attempt works on a fresh copy of `project/`, so attempts never share files.

To add a task, create the directory with these files and run `cargo test`. Every shipped task
is checked without a model: for `done`, the check must fail after `setup.sh` alone and pass
after `solution.sh`; for `ask`, it must pass on the untouched fixture. A malformed task (a
missing file, an unknown key, `done` without `solution.sh`) stops `run` with exit 2.

### Running

```sh
lakeija-evals run [--tasks DIR] [--task NAME]... [--arm lakeija|baseline]... \
    [--repeat N] [--jobs N] [--model NAME] [--out DIR] [--keep]
```

The model comes from `LAKEIJA_BASE_URL`, `LAKEIJA_MODEL` and `LAKEIJA_API_KEY`, or the home
config, as for `lakeija run`. Run `lakeija-evals run --help` for the full text.

| Option | Meaning |
| --- | --- |
| `--tasks <DIR>` | The tasks directory (default: the crate's `tasks/`) |
| `--task <NAME>` | Run only this task; repeatable. An unknown name exits 2 |
| `--arm <ARM>` | `lakeija` or `baseline`; repeatable. Default: both |
| `--repeat <N>` | Attempts per task and arm (default 3) |
| `--jobs <N>` | Attempts at a time (default 1) |
| `--model <NAME>` | The model's name, over the configured one |
| `--out <DIR>` | The output directory (default `evals-out/<UTC time>`) |
| `--keep` | Keep each attempt's copy of the project |

One line per finished attempt goes to stderr and the summary to stdout. Exit codes: 0 when every
attempt ran, passed or not; 1 when an attempt was a harness error (setup, jail, check timeout);
2 for a usage error, a missing model setting or a malformed task.

```sh
lakeija-evals report [--out DIR] <DIR>...
```

`report` rebuilds the summary from the `results.jsonl` of one or more result directories and
prints it, so runs of different models compare in one table. With `--out` it also writes
`summary.json` and `summary.md` there.

### The output directory

- `results.jsonl`: one JSON object per attempt, appended as it ends: task, arm, attempt, model,
  outcome, reason, pass, the check's output, turns, tokens, wall time, command and failure
  counts, and patch calls, failures and recoveries.
- `transcripts/<task>.<arm>.<n>.jsonl`: each attempt's transcript, in lakeija's message format.
- `summary.json` and `summary.md`: pass rates per task, model and arm, mean turns, tokens and
  wall time, patch failure and recovery rates, not-found commands per attempt, the ten most
  frequent failures, and the arms, models, repeats and host tools the run was made with.

No endpoint, API key or header is written to any of these files.

### Cost and CI

A real run calls a real model for every attempt: tasks x arms x repeats. That costs money and
time, so start with `--task` and `--repeat 1`. Real-model runs never happen in CI or in
`cargo test`; those use scripted models only.

### What the host needs

`bash` and `git` for `setup.sh` and `check.sh`, and whatever a task's scripts call. For the
baseline arm, also `bwrap` with user namespaces enabled. The summary records the host's
`bash --version`, whether `python3` and `perl` are on the jail's `PATH`, and `bwrap --version`.

## Layout

- `crates/lakeija-agent`: the agent loop, the shell, and the model client. A Rust host can embed
  it as a library.
- `crates/lakeija-cli`: the `lakeija` binary.
- `crates/lakeija-config`: loads the config files and the environment, and generates the schemas.
- `crates/lakeija-evals`: the `lakeija-evals` eval harness: see [Evals](#evals).

## Licence

MIT. See [LICENSE](LICENSE).
