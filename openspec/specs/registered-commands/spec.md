# registered-commands Specification

## Purpose

Commands a project declares in `lakeija.json`, which the model calls by their own names in the
virtual shell and which run as real processes on the host, with the rule that none may shadow a
command the model already knows.

## Requirements

### Requirement: Declaring commands

`lakeija.json` SHALL accept `commands`, an object from command name to a command: `argv` (a
non-empty array of strings, required), `description` (string, optional), `timeout_secs` and
`output_budget_bytes` (positive integers, optional). A name SHALL start with a letter, digit or
`_` and hold only letters, digits, `_`, `-` and `.`.

#### Scenario: A command is declared

- **WHEN** `lakeija.json` holds `{"commands": {"tests": {"argv": ["cargo", "test"], "description": "Run the tests"}}}`
- **THEN** loading yields one registered command `tests` with that argv and description

#### Scenario: An empty argv

- **WHEN** a command's `argv` is `[]`
- **THEN** loading fails with an error naming `lakeija.json` and `commands.<name>.argv`

#### Scenario: A bad name

- **WHEN** a command is named `run tests` or `a/b`
- **THEN** loading fails with an error naming the command and the allowed characters

### Requirement: No shadowing

Loading SHALL reject a command whose name is a bash reserved word, a bash builtin, a command the
virtual shell provides, or one of lakeija's own commands (`finish`, `apply-patch`, `apply_patch`
and `git`). The error SHALL name `lakeija.json`, the command, and what it would shadow. The
agent library SHALL apply the same check when a run starts and end the run with outcome `error`
and that message before the first model request.
#### Scenario: A builtin

- **WHEN** `lakeija.json` registers `cd`
- **THEN** loading fails with an error naming `lakeija.json`, `commands.cd` and that `cd` is a bash builtin

#### Scenario: A command of the shell

- **WHEN** `lakeija.json` registers `grep`
- **THEN** loading fails, naming `grep` as a command the shell provides

#### Scenario: A standard utility the shell lacks shadows nothing

- **WHEN** `lakeija.json` registers `cc`, which the virtual shell does not provide
- **THEN** loading succeeds and `cc` is a registered command

#### Scenario: lakeija's own

- **WHEN** `lakeija.json` registers `finish`, `apply-patch`, `apply_patch` or `git`
- **THEN** loading fails, naming it as a lakeija command

#### Scenario: A library host skips the loader

- **WHEN** a host passes a registered command named `test` straight to the run settings
- **THEN** the run ends with outcome `error`, a reason naming `test`, and no model request

### Requirement: Calling a command by its name

Each registered command SHALL be a command of the virtual shell under its own name, usable in
pipes, `&&` and `$()` like any other. Calling it SHALL start the command's `argv` as a host
process with the call's arguments appended as further argv entries, each passed as given, with
no shell between lakeija and the process. Its stdin SHALL be what was piped into the call, or
empty. The call's stdout, stderr and exit code SHALL be the process's.

#### Scenario: The model calls a command

- **WHEN** `lakeija.json` registers `greet` with argv `["sh", "-c", "echo hello from the host; echo warn >&2; exit 3"]` and the model runs `greet`
- **THEN** the tool result holds `hello from the host`, `warn` on stderr and exit code 3

#### Scenario: Extra arguments are appended, never interpreted

- **WHEN** `show-args` is registered with argv `["printf", "%s\\n"]` and the model runs `show-args 'a b' '$(id)' ';' x`
- **THEN** stdout is the four lines `a b`, `$(id)`, `;` and `x`

#### Scenario: Piped input

- **WHEN** `count` is registered with argv `["wc", "-l"]` and the model runs `printf 'a\nb\n' | count`
- **THEN** stdout holds `2`

#### Scenario: A program that does not exist

- **WHEN** a registered command's argv names a program that cannot be started
- **THEN** the call returns exit code 127 and stderr naming the command and the program, and the run goes on

### Requirement: Where the process runs

The process SHALL run in the project directory on the host, or, when the shell's working
directory is a directory under `/work` that exists on the host, in that directory. Its
environment SHALL be lakeija's own environment without the variables whose names start with
`LAKEIJA_`. Variables set inside the virtual shell SHALL NOT reach it.

#### Scenario: Working directory follows cd

- **WHEN** `where` is registered with argv `["pwd"]` and the model runs `cd src && where`
- **THEN** stdout is the host path of the project's `src` directory

#### Scenario: No lakeija variables

- **WHEN** lakeija runs with `LAKEIJA_API_KEY` set and a registered command prints its environment
- **THEN** no `LAKEIJA_` variable is in the output

### Requirement: Timeout and output of a command

A registered command SHALL stop at its `timeout_secs`, or the command timeout budget when it
has none: lakeija SHALL kill the process and the processes it started in its process group and
return exit code 124 with stderr naming the command and the timeout. Its stdout and stderr SHALL
be cut to its `output_budget_bytes`, or the command output budget when it has none, the same way
the shell cuts output. A `timeout_secs` above the command timeout budget SHALL be a loading error
naming both keys.

#### Scenario: Timeout

- **WHEN** `slow` is registered with argv `["sh", "-c", "sleep 30 & sleep 30"]` and `timeout_secs` 1, and the model runs `slow`
- **THEN** the call returns after about one second with exit code 124 and stderr naming `slow` and the timeout
- **AND** neither `sleep` process is still running

#### Scenario: Output budget

- **WHEN** `many` is registered with argv `["seq", "1", "100000"]` and `output_budget_bytes` 1000
- **THEN** the call's stdout is at most about 1,000 bytes, starts with `1`, ends with `100000` and names the bytes cut

### Requirement: Commands listed for the model

When a run has registered commands, the system prompt SHALL list each by name with its
description (or its argv when it has none), sorted by name, and say that these run as real
processes on the host in the project directory and take extra arguments. With no registered
commands the prompt SHALL NOT mention them.

#### Scenario: The prompt lists the commands

- **WHEN** a run registers `tests` with description `Run the test suite` and `lint` without a description
- **THEN** the system prompt names `lint` with its argv and `tests` with `Run the test suite`

#### Scenario: End to end with the fake model

- **WHEN** a test project's `lakeija.json` registers a command, the scripted model calls it by name and then `finish done ran it`
- **THEN** the tool result the model received holds the real process's output, and the run ends `done`
