## MODIFIED Requirements

### Requirement: No network and no host processes

The shell SHALL NOT give the model network access. The only host processes the model can start
SHALL be the run's registered commands; no other command, builtin or file in the shell starts
one. bashkit's virtual `git` SHALL NOT be enabled.

#### Scenario: Network is refused

- **WHEN** the shell runs `curl https://example.com`
- **THEN** the exit code is not 0

#### Scenario: No other way to the host

- **WHEN** a run has no registered commands and the shell runs `bash -c 'cargo --version'` and `exec /bin/ls`
- **THEN** neither starts a host process and both exit non-zero

## ADDED Requirements

### Requirement: Host commands know the working directory

A host command SHALL be able to receive the shell's working directory at the time of the call,
without existing host commands having to change.

#### Scenario: A host command after cd

- **WHEN** a host command that reports its working directory is called after `cd src`
- **THEN** it receives `/work/src`
