## MODIFIED Requirements

### Requirement: Exit codes

The CLI SHALL exit with one code per outcome, so a shell parent can branch without parsing the
JSON: 0 for `done`, 1 for `failed`, 2 for a usage error, 3 for `error` (a model failure, missing
model settings, or a config error), 4 for `ask` and 5 for `budget_exhausted` (any budget).
Missing model settings and config errors SHALL still print a JSON result with outcome `error` on
stdout.

#### Scenario: Asking

- **WHEN** a run ends with `finish ask which branch?`
- **THEN** the command exits 4 and stdout has `"outcome":"ask"`

#### Scenario: Failed and out of turns

- **WHEN** one run ends with `finish failed cannot build` and another exhausts its turn budget
- **THEN** the first exits 1 and the second exits 5

#### Scenario: Not configured

- **WHEN** `LAKEIJA_BASE_URL` is unset and no home config sets `model.base_url`
- **THEN** the command exits 3, stdout has `"outcome":"error"`, and stderr names the missing variable and key

## ADDED Requirements

### Requirement: Config from files

`lakeija run` SHALL load the home config and the project directory's `lakeija.json` with the
process's environment, and run with the resulting model, budgets and registered commands. A
config error SHALL end the command before any model request, with exit code 3, a JSON result
with outcome `error` whose reason is the error, and the error on stderr.

#### Scenario: A registered command end to end

- **WHEN** the project's `lakeija.json` registers `greet` with argv `["echo", "hello from the host"]`, and a scripted OpenAI-style endpoint asks for `bash` with `greet` and then `finish done greeted`
- **THEN** the second request to the endpoint carries a tool result with `hello from the host`, and the command exits 0

#### Scenario: A shadowing name

- **WHEN** the project's `lakeija.json` registers `ls`
- **THEN** the command exits 3 without calling the endpoint, and stderr names `lakeija.json`, `commands.ls` and what it shadows

#### Scenario: Budget from the project file

- **WHEN** `lakeija.json` sets `budgets.max_turns` to 2 and the endpoint never calls `finish`
- **THEN** the endpoint gets 2 requests and the command exits 5

### Requirement: lakeija schema

`lakeija schema home` and `lakeija schema project` SHALL print the JSON Schema of the home config
and of `lakeija.json` on stdout and exit 0.

#### Scenario: Printing a schema

- **WHEN** `lakeija schema project` runs
- **THEN** stdout is a JSON Schema whose properties include `commands` and `budgets`, and the exit code is 0
