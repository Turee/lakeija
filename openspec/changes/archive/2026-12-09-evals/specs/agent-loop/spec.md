## ADDED Requirements

### Requirement: A host can supply the shell

`ShellOptions` SHALL accept an optional shell factory. When one is given, the run SHALL build
its shell through it from the `ShellSettings` the run computes, with the run's own host commands
(`finish`, `apply-patch`, `git`), the registered and the host's commands, and the `/task` files.
A factory that fails SHALL end the run with outcome `error` and its message, before the first
model request. Without a factory, the run SHALL use the bashkit shell as before.

#### Scenario: A supplied shell runs the commands

- **WHEN** a host gives a factory whose shell records each command and answers `ok`, and a scripted model runs `ls` and then `finish done listed`
- **THEN** the factory's shell received `ls`
- **AND** its settings held host commands named `finish`, `apply-patch` and `git`, and the outcome is `done`

#### Scenario: A failing factory

- **WHEN** the factory returns an error `bwrap missing`
- **THEN** the run ends with outcome `error`, its reason holds `bwrap missing`, and no model request was made

#### Scenario: No factory

- **WHEN** a run is given no factory
- **THEN** its shell is the bashkit shell

### Requirement: A supplied shell describes itself in the prompt

A shell factory MAY give a description of its shell. The system prompt SHALL then use it in
place of two parts: the sentence that calls the tool a virtual bash, and the line about the
network and host processes. The rest of the prompt SHALL stay the same. Without a description,
the prompt SHALL be the one of "The system prompt and the brief".

#### Scenario: The description replaces the shell lines

- **WHEN** a factory describes its shell as `a real bash in a sandbox without network`
- **THEN** the first request's system prompt holds that text and not `a virtual bash`
- **AND** it still names `/task/brief.md`, `apply-patch` and `finish`

#### Scenario: No description

- **WHEN** a run has no factory, or a factory without a description
- **THEN** the system prompt is byte-for-byte the one a run without a factory gets
