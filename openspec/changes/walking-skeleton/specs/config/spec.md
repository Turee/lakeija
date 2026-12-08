## Purpose

Where lakeija's model settings come from: a JSON file in the user's config directory, with
environment variables over it, described by a JSON Schema generated from the Rust types.

## ADDED Requirements

### Requirement: Models in the user's config file

lakeija SHALL read `$XDG_CONFIG_HOME/lakeija/config.json` (`~/.config/lakeija/config.json` when
`XDG_CONFIG_HOME` is unset). The file SHALL hold named models, each with a `base_url`, a `model`
id and either an `api_key` or an `api_key_env` naming the environment variable that holds the
key, and a `default_model` naming one of them. A missing file SHALL be the same as an empty one.

#### Scenario: Pick the default model

- **WHEN** the file defines models `qwen` and `gpt` with `default_model` `qwen`
- **THEN** the resolved model is `qwen` with its base URL and model id

#### Scenario: Key from the environment

- **WHEN** model `gpt` has `api_key_env` `OPENAI_API_KEY` and that variable is set
- **THEN** the resolved key is the variable's value

#### Scenario: Invalid file

- **WHEN** the file is not valid JSON or has an unknown field
- **THEN** loading fails with an error naming the file and the problem

### Requirement: Environment over the file

`LAKEIJA_MODEL` SHALL choose the model by name over `default_model`. `LAKEIJA_BASE_URL`,
`LAKEIJA_MODEL_ID` and `LAKEIJA_API_KEY` SHALL override the chosen model's fields. With no file,
`LAKEIJA_BASE_URL` and `LAKEIJA_MODEL_ID` SHALL be enough to resolve a model. A name chosen on
the command line SHALL win over `LAKEIJA_MODEL`.

#### Scenario: Run with env only

- **WHEN** there is no config file and `LAKEIJA_BASE_URL` and `LAKEIJA_MODEL_ID` are set
- **THEN** the resolved model uses them, with no key unless `LAKEIJA_API_KEY` is set

#### Scenario: Unknown model name

- **WHEN** `LAKEIJA_MODEL` names a model the file does not define
- **THEN** resolving fails with an error listing the defined names

#### Scenario: Nothing configured

- **WHEN** there is no file and no `LAKEIJA_*` variables
- **THEN** resolving fails with an error saying where the config file goes and which variables work

### Requirement: Generated JSON Schema

The config types SHALL generate a JSON Schema of `config.json`, and the CLI SHALL print it, so an
editor can validate the file.

#### Scenario: Schema matches the types

- **WHEN** the schema is generated
- **THEN** a valid example config validates against it and a config with an unknown field does not
