## REMOVED Requirements

### Requirement: Model settings from the environment

**Reason:** Model settings now also come from the home config file; replaced by "Model settings".

**Migration:** None needed: `LAKEIJA_BASE_URL`, `LAKEIJA_MODEL` and `LAKEIJA_API_KEY` keep their
meaning and win over the file.

## ADDED Requirements

### Requirement: Config files

lakeija SHALL read two optional JSON files: the home config at
`$XDG_CONFIG_HOME/lakeija/config.json`, or `$HOME/.config/lakeija/config.json` when
`XDG_CONFIG_HOME` is unset or empty; and the project config `lakeija.json` in the project
directory. A missing file SHALL count as empty. Loading SHALL take the environment as a map and
the directories as paths, so callers and tests choose what it sees.

#### Scenario: No files

- **WHEN** neither file exists and the model variables are set
- **THEN** loading succeeds with the default budgets and no registered commands

#### Scenario: XDG_CONFIG_HOME is respected

- **WHEN** `XDG_CONFIG_HOME` is `/x` and `/x/lakeija/config.json` sets the model
- **THEN** that model is used and `$HOME/.config/lakeija/config.json` is not read

### Requirement: Keys of each file

The home config MAY hold `model` and `budgets`; the project config MAY hold `commands` and
`budgets`. Both MAY hold a `"$schema"` key, which is ignored. Any other key, at any depth, SHALL
be an error.

#### Scenario: $schema is accepted

- **WHEN** both files start with a `"$schema"` key
- **THEN** loading succeeds

#### Scenario: The project file cannot set the model

- **WHEN** `lakeija.json` holds a `model` key
- **THEN** loading fails with an error naming `lakeija.json` and `model` as an unknown key

### Requirement: Model settings

lakeija SHALL resolve the model's base URL, model id and API key each from its environment
variable (`LAKEIJA_BASE_URL`, `LAKEIJA_MODEL`, `LAKEIJA_API_KEY`) when set and not empty, else
from the home config's `model.base_url`, `model.model` and `model.api_key`. The base URL and the
model id are required; the key is optional. The key SHALL never appear in a debug print or an
error message.

#### Scenario: All from the environment

- **WHEN** the three variables are set and there is no home config
- **THEN** the resolved model has that base URL, model id and key

#### Scenario: From the home config

- **WHEN** the variables are unset and the home config sets `model.base_url`, `model.model` and `model.api_key`
- **THEN** the resolved model has those values

#### Scenario: The environment wins per setting

- **WHEN** the home config sets all three and only `LAKEIJA_MODEL` is set in the environment
- **THEN** the model id comes from the environment and the base URL and key from the file

#### Scenario: Missing settings

- **WHEN** the base URL or the model id is set nowhere
- **THEN** resolution fails with an error naming every missing setting by its variable and its home config key

### Requirement: Budget settings and precedence

Each budget (`max_turns`, `max_tokens`, `max_wall_time_secs`, `command_timeout_secs`,
`output_budget_bytes`) SHALL be resolved from its environment variable (`LAKEIJA_MAX_TURNS`,
`LAKEIJA_MAX_TOKENS`, `LAKEIJA_MAX_WALL_TIME_SECS`, `LAKEIJA_COMMAND_TIMEOUT_SECS`,
`LAKEIJA_OUTPUT_BUDGET_BYTES`) when set and not empty, else from `budgets` in `lakeija.json`,
else from `budgets` in the home config, else from its default. Every budget SHALL be a positive
integer.

#### Scenario: Project over home

- **WHEN** the home config sets `budgets.max_turns` 50 and `lakeija.json` sets it to 20
- **THEN** the turn budget is 20

#### Scenario: Environment over project

- **WHEN** `lakeija.json` sets `budgets.max_turns` 20 and `LAKEIJA_MAX_TURNS` is 7
- **THEN** the turn budget is 7

#### Scenario: Home over default

- **WHEN** only the home config sets `budgets.max_wall_time_secs` 600
- **THEN** the wall-time budget is 600 seconds and every other budget has its default

#### Scenario: A bad environment value

- **WHEN** `LAKEIJA_MAX_TOKENS` is `lots`
- **THEN** loading fails with an error naming `LAKEIJA_MAX_TOKENS` and saying it must be a positive integer

### Requirement: Errors name the file and the key

A file that cannot be read, is not valid JSON, or does not match the schema SHALL fail loading
with an error that names the file's path and, for a value or key error, the key's path in dotted
form (for example `commands.tests.timeout_secs`), and says what was expected. The JSON error's
line and column SHALL be included when known.

#### Scenario: Wrong type

- **WHEN** `lakeija.json` sets `commands.tests.timeout_secs` to `"ten"`
- **THEN** the error names `lakeija.json` and `commands.tests.timeout_secs`

#### Scenario: Unknown key in the home config

- **WHEN** the home config holds `budgets.max_turn` (a typo)
- **THEN** the error names the home config's path, `budgets.max_turn`, and that the key is unknown

#### Scenario: Broken JSON

- **WHEN** `lakeija.json` holds `{"commands": `
- **THEN** the error names `lakeija.json` and the line and column

### Requirement: A JSON Schema per file

lakeija SHALL generate a JSON Schema for each file from the same Rust types the loader uses.
`lakeija schema home` and `lakeija schema project` SHALL print them, and the repository SHALL
hold copies at `schemas/config.schema.json` and `schemas/lakeija.schema.json` that a test keeps
identical to the generated ones. Each schema SHALL allow `"$schema"` and forbid other unknown
keys.

#### Scenario: Checked-in schemas are current

- **WHEN** the tests run
- **THEN** each checked-in schema equals the generated one, and a mismatch fails with a message saying how to regenerate it

#### Scenario: The README's examples validate

- **WHEN** the example `config.json` and `lakeija.json` in the README are validated against the schemas
- **THEN** both are valid, and the loader accepts them
