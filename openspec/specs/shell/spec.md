# shell Specification

## Purpose

The virtual bash the model drives: a shell port of lakeija's own and its in-process bashkit
adapter over the project directory, whose failures always reach the model as shell errors.

## Requirements

### Requirement: A shell port

The agent library SHALL reach the shell only through a port of its own that runs a command and
returns stdout, stderr and an exit code, and that lets the host register commands. No bashkit
type SHALL appear in the port or outside the bashkit adapter.

#### Scenario: The loop does not see bashkit

- **WHEN** the agent loop runs a command
- **THEN** it calls the shell port and gets back stdout, stderr and an exit code, never a bashkit type or error

### Requirement: Project mounted at /work

The shell SHALL mount the project directory read-write at `/work` and start every run with
`/work` as its working directory. Paths outside the mount, `..` escapes and symlinks pointing
outside the project SHALL NOT reach files on the host.

#### Scenario: Reads and writes reach the project

- **WHEN** the shell runs `echo hi > note.txt && cat README.md`
- **THEN** `note.txt` exists in the project directory on disk with the content `hi`
- **AND** stdout holds the content of the project's `README.md`

#### Scenario: Escapes stay inside

- **WHEN** the shell runs `cat ../outside.txt` and a file `outside.txt` exists next to the project directory
- **THEN** the exit code is not 0 and the content of `outside.txt` is not in the output

### Requirement: .git is read-only

When the project directory holds a `.git` entry (a directory, or a file as in a git worktree),
the shell SHALL make it read-only, so a model cannot change git configuration, hooks or the
gitdir pointer.

#### Scenario: Writing git config fails

- **WHEN** the project has a `.git` directory and the shell runs `echo x >> .git/config`
- **THEN** the exit code is 1, stderr says the file system is read-only
- **AND** `.git/config` on disk is unchanged

#### Scenario: A .git file is protected too

- **WHEN** the project's `.git` is a file and the shell runs `echo gitdir: /tmp/x > .git`
- **THEN** the exit code is not 0 and the `.git` file on disk is unchanged

### Requirement: The brief at /task/brief.md

The shell SHALL show the run's task brief as the read-only file `/task/brief.md`. Writing to it
SHALL fail with a shell error and an exit code, never a lost call.

#### Scenario: Reading the brief

- **WHEN** the run's brief is `fix the typo` and the shell runs `cat /task/brief.md`
- **THEN** stdout is `fix the typo`

#### Scenario: Writing the brief

- **WHEN** the shell runs `echo x > /task/brief.md`, and in another call `echo x | tee /task/brief.md`
- **THEN** each result has a non-zero exit code and stderr saying the file system is read-only

### Requirement: State persists between commands

The working directory, variables, functions and aliases set by one command SHALL be visible to
the next command of the same run.

#### Scenario: cd and variables carry over

- **WHEN** the shell runs `cd src && export FOO=1`, then in a separate call `pwd; echo $FOO`
- **THEN** the second call prints `/work/src` and `1`

### Requirement: Failures become shell errors

A command SHALL always produce a result with stdout, stderr and an exit code. When bashkit
rejects an exec (a parse error, a limit, a timeout, an I/O error), the shell SHALL report it as
`bash: <message>` on stderr with exit code 124 for a timeout and 1 otherwise, and the shell SHALL
stay usable for the next command.

#### Scenario: Parse error

- **WHEN** the shell runs `if then fi`
- **THEN** the result has exit code 1 and stderr starting with `bash: `
- **AND** the next command `echo ok` prints `ok`

#### Scenario: Timeout

- **WHEN** the per-command timeout is 1 second and the shell runs `sleep 5`
- **THEN** the result has exit code 124 and stderr names the timeout

### Requirement: Limits sized for an agent

The shell SHALL lift bashkit's per-session exec-call limit and raise the per-command limits on
commands and loop iterations to at least 1,000,000. The per-command timeout SHALL be a setting of
the adapter, 10 minutes by default.

#### Scenario: Many commands in one run

- **WHEN** the shell is called 1,500 times in one run
- **THEN** every call returns its own result and none fails on a session limit

#### Scenario: A long loop

- **WHEN** the shell runs `for i in $(seq 1 20000); do :; done; echo end`
- **THEN** stdout is `end` and the exit code is 0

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

### Requirement: Output cut to a budget

When the combined stdout and stderr of one command exceed the output budget (default 30,000
bytes), the result passed to the model SHALL keep the head and the tail and replace the middle
with a marker that says how many bytes were left out. The exit code SHALL be kept.

#### Scenario: Long output

- **WHEN** the shell runs `seq 1 100000` with the default budget
- **THEN** the result is at most about 30,000 bytes, starts with `1`, ends with `100000`
- **AND** it holds a marker naming the number of bytes left out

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
