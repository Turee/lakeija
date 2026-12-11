# agent-arms Specification

## Purpose

The agent arms of `lakeija-evals`: an outside coding agent runs headless on the same tasks and
on the same model as lakeija, always in a bubblewrap jail. This covers the adapter contract,
the jail, the model relay, budgets and outcome, the measurements, and the shipped pi adapter.

## Requirements

### Requirement: An adapter is a directory

An agent adapter SHALL be a directory holding `agent.json` and the executables `locate`, `run`
and `usage`. `agent.json` SHALL hold `contract` (the number 1) and `name`, and no other key.
The name SHALL be 1 to 32 characters from lowercase ASCII letters, digits and `-`, starting
with a letter, and SHALL NOT be `lakeija`, `baseline`, `parent` or `parent-alone`.

#### Scenario: A minimal adapter

- **WHEN** a directory holds `agent.json` `{"contract": 1, "name": "fake"}` and executable `locate`, `run` and `usage`
- **THEN** it loads as the adapter `fake`

### Requirement: A malformed adapter

A malformed adapter SHALL make `lakeija-evals run` exit 2 before any attempt, naming the
adapter's directory and the problem. Malformed means:
- a missing file, or a script that is not executable;
- an unparsable `agent.json`, an unknown key or an unsupported contract;
- a bad name.

#### Scenario: A bad adapter stops the run

- **WHEN** `--agent <dir>` names a directory whose `agent.json` has the name `baseline`
- **THEN** `lakeija-evals run` exits 2 naming the directory and the name, and no task is set up

### Requirement: Choosing an agent arm

`lakeija-evals run --agent <dir>` SHALL load an adapter. The option is repeatable. `--arm <name>`
SHALL select the arm of the loaded adapter with that name, or of a shipped adapter. Two
adapters with the same name SHALL exit 2. An agent arm SHALL run only when it is selected with
`--arm`.

#### Scenario: An adapter from outside the repository

- **WHEN** `lakeija-evals run --agent /tmp/x/fake --arm fake --task a-task --repeat 1` runs with the fake adapter and a fake model server
- **THEN** one attempt runs, and its record has the arm `fake`

#### Scenario: Loaded but not selected

- **WHEN** `--agent <dir>` loads the adapter `fake` and only `--arm lakeija` is given
- **THEN** no attempt of `fake` runs and its `locate` never runs

### Requirement: locate

Before a run's first attempt, the harness SHALL run each selected adapter's `locate` once, on
the host, in the adapter's directory, with the harness's environment less every `LAKEIJA_`
variable. It SHALL print one JSON object with these optional keys:
- `binds`: absolute paths of the agent's runtime, which the jail mounts read-only at the same
  paths;
- `path`: absolute directories for the jail's `PATH`;
- `env`: variables for `run`, with no name starting with `LAKEIJA_` or `AGENT_`.

#### Scenario: What locate gives reaches run

- **WHEN** the fake `locate` prints a bind of a directory holding `tool.sh`, that directory as `path`, and `FAKE_X=1` as `env`
- **THEN** the fake `run` finds `tool.sh` on its `PATH`, cannot write to it, and sees `FAKE_X=1`

### Requirement: A failing locate

A `locate` that exits non-zero, prints no parsable object, names a relative or missing path, or
a reserved variable name, SHALL make the run exit 2 before any attempt. The message SHALL name
the arm and `locate`'s stderr or the problem.

#### Scenario: The agent is not installed

- **WHEN** the fake adapter's `locate` prints `fake-agent is not on the PATH` to stderr and exits 1
- **THEN** `lakeija-evals run --arm fake` exits 2 with a message naming `fake` and `fake-agent is not on the PATH`, and no task is set up

### Requirement: The agent jail

Each attempt of an agent arm SHALL run the adapter's `run` in a bubblewrap jail like the
baseline's (every namespace unshared, killed with the harness, system directories read-only),
with also:
- the attempt's copy, read-write at `/work`, the working directory;
- a new, empty home directory of the attempt, read-write at `/home/agent`, as `HOME`;
- a private `/tmp`, as `TMPDIR`;
- `locate`'s `binds`, read-only;
- the adapter's directory and the prompt, read-only, under `/eval`.

#### Scenario: Nothing written outside the copy survives

- **WHEN** the fake `run` writes `/work/a.txt`, `$HOME/b.txt` and `/tmp/c.txt`
- **THEN** the copy holds `a.txt` after the attempt, and nothing else was written on the host except under the attempt's own directories

### Requirement: Nothing else of the host

The agent jail SHALL hold nothing else of the host's file system: not the operator's home, not
the task directory, not the results directory. Its environment SHALL hold only `PATH`, `HOME`,
`TMPDIR`, `LANG`, `PYTHONDONTWRITEBYTECODE=1`, the `AGENT_` variables of the contract and
`locate`'s `env`.

#### Scenario: The operator's home is not there

- **WHEN** the fake `run` lists the harness's home directory and saves its environment
- **THEN** the listing fails, and the environment holds only the variables named above

### Requirement: The jail's PATH

The jail's `PATH` SHALL hold, in this order:
- the harness's `bin` with `test-python`;
- `locate`'s `path`;
- the absolute entries of the harness's `PATH` that lie under the jail's system directories;
- the system path.

#### Scenario: The jail holds what a task needs

- **WHEN** the fake `run` runs `python3 -c 'import pytest'`, `git --version`, `sed --version` and `grep --version`
- **THEN** each exits 0

### Requirement: Agent arms never run unjailed

When an agent arm is selected, `lakeija-evals run` SHALL first set up its jail once over an
empty copy. There it SHALL run `python3 -c 'import pytest'`, then `run` with `AGENT_MODE=probe`,
whose first stdout line is the agent's version. If bwrap fails, pytest cannot be imported or
the probe exits non-zero, the run SHALL exit 2 before any attempt, naming the arm and the
problem. `run` SHALL never be started outside the jail.

#### Scenario: No jail on this host

- **WHEN** `bwrap` cannot set up a jail and `lakeija-evals run --agent <dir> --arm fake` runs
- **THEN** it exits 2 naming `fake` and bwrap's error, and no task is set up

#### Scenario: No pytest

- **WHEN** the jail's `python3` cannot import pytest
- **THEN** the run exits 2 naming `fake` and pytest

### Requirement: A jail that fails in an attempt

A jail that cannot be set up in one attempt, after the probe passed, SHALL make that attempt a
harness error naming the arm and bwrap's error.

#### Scenario: bwrap fails later

- **WHEN** the probe passes and the bwrap of the attempt then fails
- **THEN** that attempt is a harness error naming bwrap's error, and `run` never ran outside a jail

### Requirement: What run is given

In an attempt, `run` SHALL start with:
- the prompt on stdin, and also in the read-only file named by `AGENT_PROMPT_FILE`;
- `AGENT_MODE=attempt`;
- `AGENT_MODEL`, the run's lakeija model name;
- `AGENT_BASE_URL`, the relay's URL inside the jail;
- `AGENT_API_KEY`, a fixed placeholder that is not the key.

#### Scenario: The model and the URL

- **WHEN** the fake `run` saves its environment, and the run's model is `small`
- **THEN** `AGENT_MODEL` is `small`, `AGENT_BASE_URL` is on `127.0.0.1`, and the environment holds neither the real key nor the real base URL

### Requirement: The agent arms' prompt

The prompt SHALL be the agent arms' instructions, then the task's brief. The instructions SHALL
tell the agent:
- to do the task itself in the current directory;
- to check its work with `test-python`, which runs the project's tests and takes pytest's
  arguments;
- to stop when the tests pass.

#### Scenario: The prompt

- **WHEN** the fake `run` saves its stdin
- **THEN** it names `test-python` and ends with the brief, and the file of `AGENT_PROMPT_FILE` is the same text

### Requirement: test-python in the jail

The jail's `test-python` SHALL run `python3 -m pytest -q -p no:cacheprovider` with the caller's
arguments in the caller's working directory, as `sandbox-test python` does. It SHALL use the
same time limit, and exit 124 naming the limit when the time runs out.

#### Scenario: The agent can solve a task

- **WHEN** the fake `run`, on an imported polyglot fixture task, runs `test-python` and sees it fail, then edits the solution file with `sed`, then runs `test-python` again
- **THEN** the second `test-python` exits 0, and the attempt's check passes

### Requirement: The model relay

Inside the jail, `AGENT_BASE_URL` SHALL be a plain-HTTP URL on `127.0.0.1` with the path of the
real base URL. A relay in the jail SHALL carry each connection over a Unix socket to the harness.
The harness SHALL forward a request to the real endpoint only when its path is under the base
URL's path, and answer 403 otherwise. The jail SHALL have no other route out.

#### Scenario: Only the model endpoint

- **WHEN** the fake `run` requests a path outside the base URL's path, and connects to `1.1.1.1:80`
- **THEN** the first gets 403 without reaching the server, and the second fails

### Requirement: What the relay forwards

On a forwarded request the harness SHALL drop any `Authorization` and `x-api-key` header, add
`Authorization: Bearer <key>` when a key is set, and stream the request and response bodies
through unchanged.

#### Scenario: The key is added outside the jail

- **WHEN** the fake `run` posts to `$AGENT_BASE_URL/chat/completions` with `Authorization: Bearer $AGENT_API_KEY`, and the run's key is `sk-test`
- **THEN** the fake model server gets the request on its own path with `Authorization: Bearer sk-test`, and the fake `run` gets the server's answer

#### Scenario: A streamed answer

- **WHEN** the fake model server answers with server-sent events, in three chunks a second apart
- **THEN** the fake `run` reads the first chunk before the last one is sent

### Requirement: Budgets of an agent arm

An agent attempt SHALL get the turn and wall-time budgets that a `lakeija` attempt of the same
task would get, after the task's budgets and the run's overrides. The relay SHALL count each
forwarded `POST` as a model request. A `POST` past the turn budget SHALL get a 429 answer and
SHALL NOT be forwarded. At the wall-time budget the harness SHALL kill the jail and everything
in it. The token and command-timeout budgets SHALL NOT apply.

#### Scenario: A turn budget

- **WHEN** `--max-turns 2` is given and the fake `run` posts three times
- **THEN** the server gets two requests, the third gets 429, and the attempt's outcome is `budget_exhausted` with a reason naming the turn limit 2

#### Scenario: An agent that hangs

- **WHEN** the fake `run` sleeps past a `--max-wall-time-secs` of 1
- **THEN** the attempt ends within a few seconds with outcome `budget_exhausted` and a reason naming the time limit, the check still runs, and no process of the jail is left

### Requirement: usage

After `run` ends, the harness SHALL run `usage` on the host, with `run`'s stdout on stdin,
`AGENT_EXIT_CODE` set, and the harness's environment less every `LAKEIJA_` variable. It SHALL
print one JSON line with:
- `outcome` (`done` or `failed`) and `reason`;
- `turns`, `input_tokens` (every prompt token, cached ones included) and `output_tokens`;
- optionally `commands` and `failed_commands`: the agent's shell calls, and the failed ones.

#### Scenario: Canned usage

- **WHEN** the fake `usage` prints `{"outcome":"done","reason":"ok","turns":3,"input_tokens":900,"output_tokens":120,"commands":4,"failed_commands":1}`
- **THEN** the record has turns 3, input tokens 900, output tokens 120, 4 commands and 1 failed command

### Requirement: A broken usage

A `usage` that exits non-zero, or prints no such line, SHALL make the attempt a harness error
naming the arm and the problem.

#### Scenario: Not JSON

- **WHEN** the fake `usage` prints `not json`
- **THEN** the attempt is a harness error naming the arm and `usage`

### Requirement: The outcome of an agent attempt

The outcome SHALL be `budget_exhausted` when the harness killed the jail at the wall-time budget
or the relay refused a request at the turn budget. Otherwise it SHALL be `usage`'s outcome and
reason. The check SHALL run as for every arm.

#### Scenario: A failed agent

- **WHEN** the fake `usage` prints the outcome `failed` with the reason `model error`
- **THEN** the record's outcome is `failed` with the reason `model error`, and the check ran

### Requirement: An agent record

An agent arm's record SHALL take its turns, tokens and command counts from `usage`, and its wall
time from the harness's own measure of the jail. It SHALL also hold the number of requests the
relay forwarded and the agent's version from the probe. Its patch numbers SHALL be zero, and the
summary SHALL show them as `-`.

#### Scenario: The relay's count

- **WHEN** the fake `run` posts twice and the fake `usage` reports 2 turns
- **THEN** the record has 2 turns and 2 relay requests, and the summary shows `-` for its patch numbers

### Requirement: What is kept of an agent attempt

The attempt SHALL keep `run`'s stdout as `transcripts/<task>.<arm>.<n>.agent.out` and its stderr
as `transcripts/<task>.<arm>.<n>.agent.err`, each capped at 8 MiB. The attempt's home directory
SHALL be removed with the copy, unless `--keep` is given.

#### Scenario: The transcript

- **WHEN** the fake `run` prints two lines on stdout and one on stderr
- **THEN** the `.agent.out` file holds the two lines and the `.agent.err` file holds the one line

### Requirement: The key stays out

The real key and base URL SHALL NOT be in the jail, on any command line, in the environment of
`locate`, `run` or `usage`, or in any file the harness writes. The relay SHALL hold them in the
harness's memory only.

#### Scenario: Nothing to find

- **WHEN** a fake-adapter run with key `sk-test-123` and the fake model server's base URL ends, and the fake `run` has saved its environment, the `/proc/*/cmdline` of the jail's processes and a listing of `/eval`
- **THEN** none of the saved files and no file of the output directory contains `sk-test-123` or the fake server's address with its port

### Requirement: The pi adapter

`lakeija-evals` SHALL ship an adapter named `pi`, built into the program and selectable with
`--arm pi` without `--agent`. Its `locate` SHALL find `pi` on the `PATH`, resolve it through
its symlinks, and bind its package's install directory and the directories of `node` and
`bash`. When `pi` is missing, `locate` SHALL fail naming `pi`.

#### Scenario: No pi

- **WHEN** `--arm pi` runs and no `pi` is on the `PATH`
- **THEN** it exits 2 naming `pi` and the `PATH`, and no task is set up

### Requirement: pi's configuration

The pi adapter's `run` SHALL write, in a pi agent directory under `HOME`:
- a `models.json` with one OpenAI-compatible provider, with `AGENT_BASE_URL`, the model
  `AGENT_MODEL`, and an API key that refers to `AGENT_API_KEY` by name;
- a `settings.json` that names the jail's `bash` as pi's shell.

In probe mode it SHALL print `pi --version`.

#### Scenario: pi's files

- **WHEN** a `pi` attempt runs with a fake `pi` that saves its agent directory
- **THEN** the saved `models.json` holds the relay URL and the literal `$AGENT_API_KEY`, `settings.json` names the jail's `bash`, and no file holds the real key

### Requirement: How pi is started

In attempt mode the pi adapter's `run` SHALL start `pi` in JSON mode, with:
- the prompt on stdin;
- no session, and that agent directory;
- no extensions, skills, prompt templates, themes, context files or MCP;
- no project trust;
- offline;
- the tools `read`, `bash`, `edit` and `write`;
- the model `AGENT_MODEL` of that provider.

#### Scenario: pi's arguments

- **WHEN** a `pi` attempt runs with a fake `pi` on the `PATH` that saves its arguments and stdin, and prints canned JSON events
- **THEN** the arguments hold JSON mode, no session, the agent directory under `/home/agent`, every `--no-` flag above, the offline flag, the four tools and the model, and stdin ends with the brief

### Requirement: pi's numbers

The pi adapter's `usage` SHALL read pi's JSON events:
- turns: the `message_end` events with an assistant message;
- input tokens: the sum over those messages of `input`, `cacheRead` and `cacheWrite`;
- output tokens: the sum of their `output`;
- commands: the `tool_execution_end` events of the tool `bash`, failed when `isError` is true.

#### Scenario: Two turns

- **WHEN** the canned events hold two assistant `message_end` events with input 100 and 200, cacheRead 0 and 50, output 10 and 20, and three `bash` tool ends, one an error
- **THEN** the record has 2 turns, 350 input tokens, 30 output tokens, 3 commands and 1 failed command

### Requirement: pi's outcome

The pi adapter's outcome SHALL be `done` when the last assistant message stopped with `stop` and
`run` exited 0. Otherwise it SHALL be `failed`, with pi's error message, the stop reason or the
exit code as the reason.

#### Scenario: A model error

- **WHEN** the last assistant message stopped with `error` and the message `connection refused`, and `pi` exited 0
- **THEN** the outcome is `failed` with a reason naming `connection refused`
