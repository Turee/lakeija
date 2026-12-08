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
directory that is mounted at `/work`, with no network and no host processes, so a model that
goes wrong can edit the project but cannot reach the machine around it.

Text work such as reading, searching, and editing files runs inside that virtual shell. A
parent gets a single JSON result and an exit code it can branch on, without parsing the
transcript.

## Ideas

- **One tool.** The model gets `bash` and nothing else. Every capability is a shell command.
- **Registered project commands** (coming): a project will be able to declare its own commands,
  such as a test runner, and the model will see them as shell commands too.
- **`finish` ends the run.** The model ends the run with `finish <done|ask|failed> <reason>`.
  `done` means the task is complete, `ask` means it needs an answer from whoever gave the
  task (the reason is the question), and `failed` means it cannot do the task. Nothing else
  ends a run, and a text-only answer gets a reminder to use the tool.
- **Virtual files.** The brief is at `/task/brief.md`, read-only. `.git` inside the project is
  read-only too, so the model cannot change git configuration or hooks. A read-only `git`
  command for history is planned.
- **Text work in-process.** Shell commands run inside the lakeija process over bashkit, with
  no network and no host processes.
- **Opt-in sandbox** (coming). A later change will let a user wrap registered commands in a
  sandbox. See the note below.

## Build

You need Rust 1.96 or later, or the Nix dev shell that the repository provides:

```sh
nix develop          # or use your own Rust toolchain
cargo build --release
```

The binary is `target/release/lakeija` (`target/debug/lakeija` without `--release`).

## Configure the model

lakeija talks to an OpenAI-style chat completions endpoint. It reads three environment
variables:

| Variable           | Required | Meaning                                                                 |
|--------------------|----------|-------------------------------------------------------------------------|
| `LAKEIJA_BASE_URL` | yes      | The endpoint's base URL, for example `http://localhost:8080/v1`. lakeija posts to `<base URL>/chat/completions`. |
| `LAKEIJA_MODEL`    | yes      | The model id the endpoint expects, for example `example-model`.         |
| `LAKEIJA_API_KEY`  | no       | The API key, sent as a bearer token, if the endpoint needs one.         |

An empty variable counts as unset. The key is never printed.

```sh
export LAKEIJA_BASE_URL=http://localhost:8080/v1
export LAKEIJA_MODEL=example-model
export LAKEIJA_API_KEY=example-key   # only if the endpoint needs one
```

Requests that fail with a rate limit, a server error or a dropped connection are retried up to
three times, waiting 1, 4 and 16 seconds, or the time the endpoint asks for in `Retry-After`.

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
{"outcome":"done","reason":"added the test","turns":6,"usage":{"input_tokens":1234,"output_tokens":567}}
```

- `outcome` is one of `done`, `failed`, `ask`, `budget_exhausted` or `error`.
- `reason` is the text the model gave to `finish`, or the harness's own explanation.
- `turns` is the number of model requests made. A run has a budget of 1000 turns.
- `usage` is the input and output tokens summed over those requests.

Progress goes to stderr while the run goes on: each command the model runs with a `$` prefix,
its exit code as `[exit N]`, and the model's text.

### Exit codes

| Code | Meaning                                                                  |
|------|--------------------------------------------------------------------------|
| 0    | `done`: the task is complete                                             |
| 1    | `failed`: the model gave up                                              |
| 2    | usage error: no brief, a conflicting or unreadable `--brief`, a bad option |
| 3    | `error`: a model failure, or the model settings are missing              |
| 4    | `ask`: the model has a question for whoever gave the task               |
| 5    | `budget_exhausted`: the run used up its turn budget                     |

A missing model setting still prints a JSON result, with outcome `error`, and names the variable
on stderr.

## Unsandboxed commands

Registered project commands are not built yet. When they arrive, they will run unsandboxed
unless you wrap them yourself, for example in a container or another sandbox of your choice. An
opt-in sandbox for them is also planned, but it does not exist yet.

## Checks

Run the checks from the repository root, inside the Nix dev shell:

```sh
nix develop -c cargo fmt --all --check
nix develop -c cargo clippy --workspace --all-targets -- -D warnings
nix develop -c cargo test --workspace
```

CI runs the same three commands.

## Layout

- `crates/lakeija-agent`: the agent loop, the shell, and the model client. A Rust host can embed
  it as a library.
- `crates/lakeija-cli`: the `lakeija` binary.
- `crates/lakeija-config`: reads the model settings from the environment.
- `crates/lakeija-evals`: a placeholder for evaluations.

## Licence

MIT. See [LICENSE](LICENSE).
