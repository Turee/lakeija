# config Specification

## Purpose

Where lakeija's model settings come from. For now only environment variables; the JSON config
files of a later change will sit under the same resolution.

## Requirements

### Requirement: Model settings from the environment

lakeija SHALL resolve the model from `LAKEIJA_BASE_URL` (the endpoint's base URL, required),
`LAKEIJA_MODEL` (the model id, required) and `LAKEIJA_API_KEY` (optional). Resolution SHALL take
the environment as a map, so callers and tests choose what it sees.

#### Scenario: All set

- **WHEN** the three variables are set
- **THEN** the resolved model has that base URL, model id and key

#### Scenario: No key

- **WHEN** only `LAKEIJA_BASE_URL` and `LAKEIJA_MODEL` are set
- **THEN** the resolved model has no key

#### Scenario: Missing settings

- **WHEN** `LAKEIJA_BASE_URL` or `LAKEIJA_MODEL` is unset or empty
- **THEN** resolution fails with an error naming every missing variable
