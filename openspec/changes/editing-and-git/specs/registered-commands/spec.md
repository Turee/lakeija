## MODIFIED Requirements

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
