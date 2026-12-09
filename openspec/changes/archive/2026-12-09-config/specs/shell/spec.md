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
- **THEN** neither starts a host process (`bash -c` runs the virtual bash, where `cargo` is not found; `exec /bin/ls` runs the shell's own `ls`)

## ADDED Requirements

### Requirement: Host commands know the working directory

A host command SHALL be able to receive the shell's working directory at the time of the call,
without existing host commands having to change.

#### Scenario: A host command after cd

- **WHEN** a host command that reports its working directory is called after `cd src`
- **THEN** it receives `/work/src`

### Requirement: lakeija.json is read-only

The shell SHALL make the project config `lakeija.json` at the project root read-only, as it does
`.git`: writing, appending, removing, renaming it or renaming onto it, changing its mode, and
doing any of these through a symlink SHALL fail with a shell error and an exit code, and the file
on disk SHALL stay unchanged. Reading it SHALL work. A run therefore cannot register a host
command for a later run.

#### Scenario: Writing lakeija.json fails

- **WHEN** the project has a `lakeija.json` and the shell runs `echo '{}' > lakeija.json`, then `rm lakeija.json`, then `mv lakeija.json x`
- **THEN** each has a non-zero exit code and stderr saying the file system is read-only
- **AND** `lakeija.json` on disk is unchanged

#### Scenario: Creating it and going through a link fail too

- **WHEN** the project has no `lakeija.json` and the shell runs `echo '{}' > lakeija.json`, and in a project that has one, `ln -s lakeija.json l && echo x >> l` and `echo '{}' > n && mv n lakeija.json`
- **THEN** each fails with a non-zero exit code and no `lakeija.json` is created or changed on disk

#### Scenario: Reading it works

- **WHEN** the shell runs `cat lakeija.json`
- **THEN** stdout holds the file's content
