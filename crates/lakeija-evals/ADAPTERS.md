# Agent adapters

An *agent arm* of `lakeija-evals run` runs an outside coding agent on the same tasks, the same
model, the same budgets and the same check as the `lakeija` arm, so that the numbers compare.
The agent runs headless, in a bubblewrap jail, and reaches the model only through a relay that
keeps the API key outside.

The harness does everything that matters for safety and for fairness: the copy of the task, its
setup, the jail, the relay, the key, the budgets, the check and the record. An **adapter** is the
small part that is specific to one agent: finding it, starting it, and reading its numbers. It
is a directory of three scripts, and it can live anywhere, for example outside the repository
when the agent is not public.

This document is the whole contract (version 1). You do not need the harness source to write an
adapter. The fake adapter used by the tests, in `tests/fixtures/agents/fake/`, follows it, and
so do the two examples at the end, which the tests run. The adapter that ships with the
program, `agents/pi/`, is a third, real one: bash for `locate` and `run`, and Python for `usage`.

Contents: [Files](#files) · [locate](#locate) · [The jail](#the-jail) · [run](#run) ·
[The model relay](#the-model-relay) · [Budgets and outcome](#budgets-and-outcome) ·
[usage](#usage) · [What is kept](#what-is-kept) · [Exit codes and errors](#exit-codes-and-errors)
· [What the harness guarantees](#what-the-harness-guarantees) · [A minimal adapter](#a-minimal-adapter)
· [An adapter for a Python-based agent](#an-adapter-for-a-python-based-agent) ·
[Trying an adapter](#trying-an-adapter)

## Files

An adapter is a directory with these files and no other requirement:

| File | Kind | Runs |
| --- | --- | --- |
| `agent.json` | JSON | read by the harness |
| `locate` | executable | on the host, once per run |
| `run` | executable | in the jail, once for the probe and once per attempt |
| `usage` | executable | on the host, once after each attempt |

Other files (a Python module, a template) are fine: the directory is mounted read-only in the
jail at `/eval/adapter`.

`agent.json` holds exactly two keys, and no other:

```json
{"contract": 1, "name": "myagent"}
```

- `contract` is the number `1`. Any other value, or a string, is refused.
- `name` is the arm's name, as `--arm` and the results use it: 1 to 32 characters from `a-z`,
  `0-9` and `-`, starting with a letter, and not `lakeija`, `baseline`, `parent` or
  `parent-alone`.

Each script must be a regular file with an executable bit. Its interpreter must exist where the
script runs: for `locate` and `usage` on the host, for `run` in the jail (see
[The jail](#the-jail): `#!/bin/sh` and `#!/usr/bin/env bash` work, because `/bin` and `/usr` are
there; an interpreter elsewhere must be bound by `locate`).

`lakeija-evals run --agent <dir>` loads an adapter, and `--arm <name>` selects it. `--agent` is
repeatable. A loaded adapter runs only when `--arm` names it, and none of its scripts runs
otherwise. Every `--agent` directory is checked when it is loaded, selected or not.

## locate

`locate` finds the agent on this host and says what the jail must hold for it. It runs **once
per run**, before any task is set up, and only for a selected arm.

| | |
| --- | --- |
| Where | on the host, not in a jail, with your rights |
| Working directory | the adapter's directory |
| Stdin | empty |
| Environment | the harness's own, without any variable starting with `LAKEIJA_` |
| Time limit | 60 seconds |
| Output | one JSON object on stdout, and nothing else on stdout |

It must only look for paths. It must not run the agent.

The object has three optional keys, and no other key is accepted (a typo such as `bind` is an
error):

- `binds`: a list of absolute paths of files or directories that exist. Each is mounted
  **read-only at the same path** in the jail. Put the agent's runtime here: its install
  directory, its Python virtualenv, its interpreter. Rules:
  - A path that is not absolute, or does not exist, is an error.
  - The jail's own places cannot be covered. A bind may not be `/`, may not lie above or inside
    `/work`, `/home/agent`, `/eval`, `/proc` or `/dev`, and may not be `/tmp` or lie above it. So
    `/home` is refused (it would cover `/home/agent`). A path inside `/tmp` is fine.
  - The system directories (`/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/etc`, `/nix/store`,
    `/run/current-system`, where they exist) are in the jail already: do not bind them.
  - A symbolic link inside a bound directory that points outside it is dangling in the jail
    unless its target is visible too, so bind the target's directory as well (see
    [the Python example](#an-adapter-for-a-python-based-agent)).
  - Whatever you bind, the agent can read. Bind the runtime, never a home directory, a key
    file or a configuration with credentials.
- `path`: a list of absolute directories, which go into the jail's `PATH` after `/eval/bin` (see
  [The jail](#the-jail)). They must be visible in the jail: under a bind or a system directory.
  The harness checks only that they are absolute and exist on the host.
- `env`: an object of variables for `run`, names to string values. A name must be a plain
  identifier (letters, digits and `_`, not starting with a digit). It may not start with
  `LAKEIJA_` or `AGENT_`, and may not be one of the jail's own variables: `PATH`, `HOME`,
  `TMPDIR`, `LANG` and `PYTHONDONTWRITEBYTECODE`.

When the agent is not installed, print why on stderr and exit non-zero. The run stops with exit
code 2 and your message, so say what the operator must do:

```sh
echo "myagent is not installed: set MYAGENT_VENV to its virtualenv" >&2
exit 1
```

An example: `{"binds": ["/opt/myagent"], "path": ["/opt/myagent/bin"], "env": {"MYAGENT_NO_UPDATE": "1"}}`.
With no need at all, print `{}`.

## The jail

Each `run` runs in a bubblewrap jail, always. There is no way to run an agent without one: if
the host cannot set up a jail, the run exits 2 before any task is set up.

| Inside the jail | What | Access |
| --- | --- | --- |
| `/work` | the attempt's copy of the task's project; the working directory | read-write |
| `/home/agent` | a new, empty directory of the attempt; `HOME` | read-write |
| `/tmp` | a private tmpfs (it uses memory); `TMPDIR` | read-write |
| `/eval/adapter` | your adapter's directory | read-only |
| `/eval/prompt.md` | the prompt | read-only |
| `/eval/bin` | `test-python` | read-only |
| `/eval/lakeija-evals` | this program, for the relay inside the jail | read-only |
| `/eval/model.sock` | the relay's socket | socket |
| each of `locate`'s `binds` | the agent's runtime, at the same path | read-only |
| `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/etc`, `/nix/store`, `/run/current-system` | the host's system files, where they exist | read-only |
| `/proc`, `/dev` | a new `/proc`, a minimal `/dev` | |

Nothing else of the host is there: not your home directory, not the task directory, not the
results directory, not other attempts. The jail has no network except its own loopback
(see [The model relay](#the-model-relay)), has its own process IDs, and is killed with the
harness. Nothing the agent starts outlives the attempt. There is no limit on CPU, memory or
processes.

**The environment** is cleared and then set to exactly these variables:

| Variable | Value |
| --- | --- |
| `PATH` | see below |
| `HOME` | `/home/agent` |
| `TMPDIR` | `/tmp` |
| `LANG` | `C.UTF-8` |
| `PYTHONDONTWRITEBYTECODE` | `1` |
| the `env` of `locate` | as printed |
| `AGENT_MODE` | `probe` or `attempt` |
| `AGENT_MODEL` | the run's model name (`--model`, else the configured one) |
| `AGENT_BASE_URL` | the relay's URL: `http://127.0.0.1:8080` plus the model endpoint's path |
| `AGENT_API_KEY` | a fixed placeholder, never the real key |
| `AGENT_PROMPT_FILE` | `/eval/prompt.md` |

No other variable of yours (your `HOME`, tokens, proxies, `LAKEIJA_*`) reaches the agent.

**The `PATH`** is these directories, in this order, without repeats:

1. `/eval/bin`, which holds `test-python`;
2. the `path` of `locate`, in its order;
3. the entries of the harness's own `PATH` that are absolute and lie under the system
   directories (in the Nix dev shell, that brings its `python3` with pytest, `git`, coreutils,
   `grep` and `sed`; entries under your home, such as `~/.local/bin`, are dropped);
4. the system path: `/usr/bin`, `/bin` and `/run/current-system/sw/bin`, where they exist.

So a task can be solved in the jail: it has `python3` with `pytest`, `git`, `sed`, `grep` and
the shell tools of the host's system directories. Before any task, the harness checks that
`python3 -c 'import pytest'` works in the jail, and exits 2 when it does not.

**`test-python`** runs the project's tests in `/work`, in place, exactly as the other arms'
`test-python` does: `python3 -m pytest -q -p no:cacheprovider` with the caller's arguments, under
a 180-second limit (exit 124 and a message naming the limit when it runs out). The prompt tells
the agent to check its work with it. The agent may also run `python3` and `pytest` itself.
Grading copies only the solution files into a pristine exercise, so changes to the tests gain
nothing.

## run

`run` starts the agent, headless, once as a probe and once per attempt. It runs **in the jail**.

| | Probe | Attempt |
| --- | --- | --- |
| `AGENT_MODE` | `probe` | `attempt` |
| Command | `/eval/adapter/run` | `/eval/lakeija-evals agent-relay ... -- /eval/adapter/run` |
| Working directory | `/work`, an empty copy | `/work`, the attempt's copy after the task's `setup.sh` |
| Stdin | empty | the prompt |
| Model reachable | no (nothing listens at `AGENT_BASE_URL`) | yes, through the relay |
| Time limit | 60 seconds | the attempt's wall-time budget |

**Probe.** Before any task, for each selected arm, the harness runs `run` once over an empty
copy. It must print the agent's **version** as the first line of stdout and exit 0. That line
goes into the record of every attempt and into the summary ("made with"). It must not call the
model. For an agent that has a version flag, `exec myagent --version` will do.

**Attempt.** `run` gets the prompt on stdin, and also in the file `$AGENT_PROMPT_FILE`. The
prompt is the harness's instructions and then the task's brief. It tells the agent to do the
task itself in the current directory, to check its work with `test-python`, and to stop when the
tests pass. `run` should start the agent headless, give it the prompt, point it at
`AGENT_BASE_URL` with the model `AGENT_MODEL` and the key `AGENT_API_KEY`, and wait.

- The agent works in `/work`. Whatever it changes there is what the check grades. Writes to
  `HOME` and `/tmp` stay in the attempt and go away with it.
- The agent should do whatever its own configuration needs inside `HOME`: write its own
  config files there (the operator's real ones are not in the jail).
- Turn off everything that would reach another host: update checks, telemetry, web search,
  package installs. They fail anyway, but quietly is better.
- Print, on stdout, whatever `usage` will need to count turns and tokens (for example the
  agent's JSON event stream). `usage` receives the stdout, up to 8 MiB.
- stderr is for people: it is kept next to stdout.
- The exit code of `run` is not a verdict. The harness passes it to `usage` as
  `AGENT_EXIT_CODE`, and `usage` decides. A `run` that is killed has the code 128 plus the
  signal number (137 for SIGKILL).

## The model relay

The jail has no network apart from its own loopback. The agent reaches the model through a
relay: inside the jail, `lakeija-evals agent-relay` listens on `127.0.0.1:8080` and copies each
connection to a Unix socket, `/eval/model.sock`. On the host, the harness serves that socket
with a small HTTP proxy to the real endpoint. There is one relay per attempt, so attempts that
run at the same time (`--jobs`) never see each other's traffic.

For the agent, this is a plain OpenAI-compatible endpoint:

- **The URL** is `AGENT_BASE_URL`: `http://127.0.0.1:8080` plus the path of the real base URL.
  If the real base URL is `https://example.invalid/v1`, the agent sees
  `http://127.0.0.1:8080/v1`, and `POST $AGENT_BASE_URL/chat/completions` reaches
  `https://example.invalid/v1/chat/completions`. The real host name, port, scheme and key never
  enter the jail. Use the URL as given: it is plain HTTP/1.1 (no TLS, no HTTP/2), and the agent
  needs no DNS and no proxy setting.
- **The key.** Send `Authorization: Bearer $AGENT_API_KEY`. The relay drops any `Authorization`
  and `x-api-key` header, and adds `Authorization: Bearer <the real key>` itself when the run
  has a key. Only this one scheme is supported: an endpoint that needs another header or an
  Anthropic-style API cannot be reached through this contract.
- **What is forwarded.** Only requests whose path lies under the base URL's path. Any other path
  (including a path with a `.` or `..` segment) and any `CONNECT` get **403** and never leave
  the harness. The relay also drops `Host`, `Expect` and the hop-by-hop headers. Bodies are
  streamed both ways without change, so server-sent events arrive as they are sent. There is no
  timeout of its own: only the attempt's wall time ends a slow answer.
- **Turns.** Each forwarded `POST` is one model request. The `POST` past the turn budget gets
  **429** and is not forwarded; later ones get 429 too. Other methods (a `GET` of the model
  list) are forwarded and not counted.
- **Failures.** When the endpoint cannot be reached, the agent gets **502** with a short text.
  No error text, log line or record ever holds the real URL or key.
- The relay logs nothing and stores no body. The harness counts the forwarded `POST`s and keeps
  the number as `agent_requests` in the record.

Everything outside `127.0.0.1:8080`, for example another address or port, fails.

## Budgets and outcome

An agent attempt gets the **turn** and **wall-time** budgets that a `lakeija` attempt of the same
task would get: the defaults (1000 turns, 4 hours), the project's `lakeija.json` in the copy and
the home configuration, the task's own `budgets`, and last the run's `--max-turns` and
`--max-wall-time-secs`. The token and command-timeout budgets do not apply to agent arms.

- **Turns** are enforced by the relay: the `POST` past the limit gets 429. The agent is not
  stopped; it sees an error and ends as it ends.
- **Wall time** is enforced by killing the jail, and everything in it, when the time is up.

The outcome of an attempt, in this order:

1. The jail was killed at the wall-time budget: `budget_exhausted`, with the reason "the agent
   ran past its time limit of N s and was killed".
2. The relay refused a request at the turn budget: `budget_exhausted`, with the reason "the
   agent reached its turn limit of N: the relay refused a model request".
3. Otherwise `usage`'s `outcome` (`done` or `failed`) and `reason`.

After a budget stop, `usage` still runs and its numbers are used, but if it fails the failure is
ignored: the outcome stays `budget_exhausted` and is never a harness error. In every case the
task's `check.sh` runs afterwards, as for every arm. An attempt passes when its outcome is what
the task expects (`done`) and the check exits 0. An agent has no way to ask, so a task that
expects `ask` cannot pass in an agent arm.

## usage

`usage` reads what `run` printed and says how the attempt went.

| | |
| --- | --- |
| Where | on the host, not in a jail |
| Working directory | the adapter's directory |
| Stdin | `run`'s stdout, up to 8 MiB (more is cut, with a marker line at the end) |
| Environment | the harness's own without `LAKEIJA_` variables, and `AGENT_EXIT_CODE`: `run`'s exit code |
| Time limit | 60 seconds |
| Output | a JSON object on the last non-empty line of stdout |

`usage` runs once per attempt, and attempts can run at the same time, so keep no shared state
(do not write to the adapter's directory).

The line is a JSON object with these keys:

| Key | Type | Meaning |
| --- | --- | --- |
| `outcome` | `"done"` or `"failed"` | `done` when the agent finished its work and stopped by itself; `failed` otherwise (a model error, a crash, a refusal) |
| `reason` | string | a short sentence for a person: why it ended; may be empty |
| `turns` | integer ≥ 0 | the model requests the agent made |
| `input_tokens` | integer ≥ 0 | **every prompt token** the endpoint reported, cached ones included, so the number compares with the `lakeija` arm's |
| `output_tokens` | integer ≥ 0 | the completion tokens |
| `commands` | integer ≥ 0, optional (default 0) | the agent's shell calls |
| `failed_commands` | integer ≥ 0, optional (default 0) | those that failed |

Unknown keys are ignored. An example line:

```json
{"outcome": "done", "reason": "the agent finished", "turns": 3, "input_tokens": 900, "output_tokens": 120, "commands": 4, "failed_commands": 1}
```

A `done` must mean what the other arms mean: the agent stopped on its own, not on an error.
Agents often exit 0 even when the model call failed, so look at the agent's own events and not
only at `AGENT_EXIT_CODE`.

The numbers go into the record as they are. The record's wall time is the harness's own
measure of the jail. Patch numbers (calls, failures, recoveries) are zero and the summary shows
`-`: an outside agent has no `apply-patch`. The relay's count of forwarded requests is kept next
to `turns` as `agent_requests`, so a mismatch (retries, side calls) is visible.

A `usage` that exits non-zero, prints nothing, prints a last line that is not a JSON object of
this shape, or prints another `outcome`, makes the attempt a harness error (see below), unless a
budget stopped the agent.

## What is kept

For each attempt the harness keeps, in the output directory:

- `transcripts/<task>.<arm>.<n>.agent.out`: `run`'s stdout;
- `transcripts/<task>.<arm>.<n>.agent.err`: `run`'s stderr;

each cut at 8 MiB. The attempt's copy and its `HOME` are removed after the attempt, unless
`--keep` is given: then both are kept in the attempt's own directory (`work/` and `home/` in
it), which the attempt's progress line on stderr names (`kept <dir>`). `results.jsonl` holds the
record, with `agent_requests` and `agent_version`. The real
key and base URL are in none of these, and the harness never writes them.

## Exit codes and errors

`lakeija-evals run` exits:

- **0** when every attempt ran, whether it passed or not;
- **1** when an attempt was a harness error;
- **2** for a usage error, before any task is set up.

Exit 2 happens when:

| Cause | The message names |
| --- | --- |
| a `--agent` directory is malformed: a missing or non-executable script, an unparsable `agent.json`, an unknown key, a contract other than 1, a bad or reserved name | the directory and the problem |
| two adapters have one name | the name and both directories |
| `--arm` names no built-in arm and no loaded adapter | the name, and the known arms |
| no model is configured (`LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`, the home config) | the missing setting |
| the configured base URL is not an http or https URL with a host, and no query or fragment | the arm |
| `locate` exits non-zero, times out, prints no JSON object, or prints a bad bind, path or variable | the arm and `locate`'s stderr or the problem |
| bwrap cannot set up a jail | the arm and bwrap's error |
| the jail's `python3` cannot import `pytest` | the arm and pytest |
| the probe fails: `run` exits non-zero, times out, or prints no version | the arm and `run`'s stderr |

These checks happen once, before the first task. Exit 1, a harness error recorded for one
attempt, happens when:

- the jail cannot be set up in that attempt, after the probe passed (the message names the arm
  and bwrap's error; `run` never ran outside a jail);
- `usage` fails, as above, with no budget stop to excuse it (the message names the arm and
  `usage`);
- the task's `setup.sh` fails or `check.sh` times out, as for every arm.

A `run` that crashes or exits non-zero is **not** a harness error: it is the agent's failure, and
`usage` says `failed`. An agent that cannot start inside the jail (a missing interpreter, a
library that was not bound) shows up as exit 126 or 127 in `.agent.err`: fix `locate`.

## What the harness guarantees

- Every agent runs in a jail, with no unjailed fallback.
- The agent sees only the files in [the table above](#the-jail): its copy of the task, its own
  home and `/tmp`, the system files, and what `locate` bound. Not your home directory, not the
  task's other files, not the results of other attempts. What it writes outside `/work`, `HOME`
  and `/tmp` is not saved anywhere.
- The only route out is the model relay. The real endpoint and key are in the harness's memory
  alone: not in the jail, on a command line, in an environment (including the environment of
  `locate` and `usage`), in a file or in a log.
- The agent gets the same task, brief, model, check and turn and wall-time budgets as the
  `lakeija` arm.
- A stopped budget is `budget_exhausted`, never a harness error, and the check still runs.

What it does **not** guarantee:

- The agent may send anything it can read (the copy, the system files, its own runtime) to the
  model endpoint, and may call any path under the base URL. The endpoint is trusted.
- There is no limit on CPU, memory, disk or processes. `/tmp` is memory. A runaway agent slows
  the host until the wall-time kill.
- `locate` and `usage` run unjailed with your rights, and are as trusted as the adapter you
  wrote. Only the agent itself is untrusted.
- A flaw in bubblewrap or the kernel is out of scope.
- An agent that needs other hosts (web search, downloads, telemetry) fails at those. That is
  intended.
- The numbers are the adapter's, not the harness's, apart from the wall time and
  `agent_requests`. Compare `turns` with `agent_requests`.

## A minimal adapter

This adapter is complete: it loads, passes the probe and runs an attempt. Its "agent" is a
Python script that makes one model request through the relay, using only the standard library,
and prints one event. Its `usage` turns the events into the numbers. A real agent replaces
`agent.py`; the three scripts keep their shape.

`agent.json`:

<!-- file: minimal/agent.json -->
```json
{"contract": 1, "name": "minimal"}
```

`locate`: nothing to find, because `python3` and the shell tools are in the jail already.

<!-- file: minimal/locate -->
```sh
#!/bin/sh
echo '{}'
```

`run`:

<!-- file: minimal/run -->
```sh
#!/bin/sh
set -eu
if [ "$AGENT_MODE" = probe ]; then
  echo "minimal-agent 1.0"
  exit 0
fi
exec python3 /eval/adapter/agent.py
```

`agent.py`, which reads the prompt on stdin, asks the model once through the relay, and reports
the tokens the endpoint counted:

<!-- file: minimal/agent.py -->
```python
import json
import os
import sys
import urllib.request

prompt = sys.stdin.read()
request = urllib.request.Request(
    os.environ["AGENT_BASE_URL"] + "/chat/completions",
    data=json.dumps({
        "model": os.environ["AGENT_MODEL"],
        "messages": [{"role": "user", "content": prompt}],
    }).encode(),
    headers={
        "Authorization": "Bearer " + os.environ["AGENT_API_KEY"],
        "Content-Type": "application/json",
    },
)
with urllib.request.urlopen(request) as response:
    answer = json.load(response)
usage = answer.get("usage", {})
print(json.dumps({
    "event": "model",
    "prompt_tokens": usage.get("prompt_tokens", 0),
    "completion_tokens": usage.get("completion_tokens", 0),
}))
```

`usage`:

<!-- file: minimal/usage -->
```python
#!/usr/bin/env python3
import json
import os
import sys

turns = prompt_tokens = completion_tokens = 0
for line in sys.stdin:
    try:
        event = json.loads(line)
    except ValueError:
        continue
    if isinstance(event, dict) and event.get("event") == "model":
        turns += 1
        prompt_tokens += event.get("prompt_tokens", 0)
        completion_tokens += event.get("completion_tokens", 0)

code = int(os.environ["AGENT_EXIT_CODE"])
print(json.dumps({
    "outcome": "done" if code == 0 else "failed",
    "reason": "the agent finished" if code == 0 else "the agent exited with code %d" % code,
    "turns": turns,
    "input_tokens": prompt_tokens,
    "output_tokens": completion_tokens,
}))
```

## An adapter for a Python-based agent

An agent written in Python is usually installed in a virtualenv, for example
`~/.local/share/myagent/venv` with `bin/myagent` in it. The jail does not see your home, so
`locate` must bind the virtualenv, and the interpreter the virtualenv was made from, because
`venv/bin/python` is a symbolic link to it. Where the interpreter is under `/usr` or
`/nix/store`, the jail has it already.

`locate`: find the virtualenv (the operator sets `MYAGENT_VENV`, or it is in the default place),
bind it, bind the interpreter's installation when it is outside the system directories, and put
its `bin` on the `PATH`:

<!-- file: venv/locate -->
```sh
#!/bin/sh
set -eu
venv=${MYAGENT_VENV:-$HOME/.local/share/myagent/venv}
if [ ! -x "$venv/bin/myagent" ]; then
  echo "myagent is not installed in $venv: set MYAGENT_VENV to its virtualenv" >&2
  exit 1
fi
python=$(readlink -f "$venv/bin/python")
exec python3 -c '
import json, sys
venv, python = sys.argv[1:]
binds = [venv]
system = ("/usr/", "/bin/", "/sbin/", "/lib/", "/lib64/", "/nix/store/", "/run/current-system/")
if not python.startswith(system):
    # <prefix>/bin/python3.12: bind <prefix>, which holds the standard library.
    binds.append(python.rsplit("/", 2)[0])
print(json.dumps({"binds": binds, "path": [venv + "/bin"],
                  "env": {"MYAGENT_CONFIG_DIR": "/home/agent/.myagent"}}))
' "$venv" "$python"
```

`run`: probe mode prints the version; attempt mode starts the agent with the model and URL it
was given, and its own settings under `HOME`. The agent's flags here are made up; use your
agent's own.

<!-- file: venv/run -->
```sh
#!/bin/sh
set -eu
if [ "$AGENT_MODE" = probe ]; then
  exec myagent --version
fi
mkdir -p "$MYAGENT_CONFIG_DIR"
export MYAGENT_API_BASE="$AGENT_BASE_URL"
export MYAGENT_API_KEY="$AGENT_API_KEY"
export MYAGENT_NO_TELEMETRY=1
exec myagent --headless --json --model "$AGENT_MODEL" --prompt-file "$AGENT_PROMPT_FILE"
```

`agent.json`:

<!-- file: venv/agent.json -->
```json
{"contract": 1, "name": "myagent"}
```

`usage` parses the agent's own events. Suppose `myagent --json` prints one JSON object per line,
like these (this format is made up; yours has its own):

<!-- file: venv/sample.jsonl -->
```json
{"type": "reply", "prompt_tokens": 100, "cached_tokens": 40, "completion_tokens": 10}
{"type": "shell", "failed": false}
{"type": "reply", "prompt_tokens": 200, "cached_tokens": 0, "completion_tokens": 20}
{"type": "shell", "failed": true}
{"type": "end", "stop": "finished"}
```

Then `usage` counts each reply as a turn. It adds the prompt tokens **and the cached ones**,
because the harness wants every prompt token. It counts the shell calls. It says `done` only
when the agent's own last event says it finished, and the exit code is 0: agents often exit 0
after a model error, so the exit code alone proves nothing.

<!-- file: venv/usage -->
```python
#!/usr/bin/env python3
import json
import os
import sys

turns = input_tokens = output_tokens = commands = failed = 0
stop = None
for line in sys.stdin:
    try:
        event = json.loads(line)
    except ValueError:
        continue
    if not isinstance(event, dict):
        continue
    if event.get("type") == "reply":
        turns += 1
        input_tokens += event.get("prompt_tokens", 0) + event.get("cached_tokens", 0)
        output_tokens += event.get("completion_tokens", 0)
    elif event.get("type") == "shell":
        commands += 1
        failed += 1 if event.get("failed") else 0
    elif event.get("type") == "end":
        stop = event.get("stop")

code = int(os.environ["AGENT_EXIT_CODE"])
done = code == 0 and stop == "finished"
print(json.dumps({
    "outcome": "done" if done else "failed",
    "reason": "the agent finished" if done else "the agent ended with %r, exit code %d" % (stop, code),
    "turns": turns,
    "input_tokens": input_tokens,
    "output_tokens": output_tokens,
    "commands": commands,
    "failed_commands": failed,
}))
```

Things that go wrong with Python agents in the jail:

- `ModuleNotFoundError` or a missing interpreter in `.agent.err`: the virtualenv or the
  interpreter's installation is not bound. Look at `readlink -f venv/bin/python`.
- Bytecode caches: `PYTHONDONTWRITEBYTECODE=1` is set, and the virtualenv is read-only, so the
  agent must not try to write inside its own install directory. Point its cache and config at
  `HOME` or `TMPDIR`.
- An HTTP client that honours `HTTPS_PROXY` or `SSL_CERT_FILE`: there is no proxy and no TLS
  in the jail, because the relay URL is plain HTTP. Use `AGENT_BASE_URL` as it is.
- A client that verifies the model name against `/models`: a `GET` under the base path is
  forwarded, so it works if the endpoint serves it.

## Trying an adapter

```sh
export LAKEIJA_BASE_URL=... LAKEIJA_MODEL=... LAKEIJA_API_KEY=...
lakeija-evals polyglot import        # tasks of the Aider polyglot benchmark; prints the directory
lakeija-evals run --tasks <dir> --task <one exercise> \
    --agent ./myadapter --arm myagent --arm lakeija --repeat 1 --keep --out /tmp/try
```

Read `/tmp/try/transcripts/*.agent.out` and `*.agent.err`, and the kept copy and home named by
`kept` in `results.jsonl`. To debug `locate` alone, run it in the adapter's directory:
`cd ./myadapter && ./locate`.
