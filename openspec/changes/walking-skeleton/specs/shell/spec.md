## Purpose

The virtual bash the model drives: an in-process bashkit shell over the project directory, whose
failures always reach the model as ordinary shell errors with an exit code.

## ADDED Requirements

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
the shell SHALL mount it read-only, so a model cannot change git configuration, hooks or the
gitdir pointer.

#### Scenario: Writing git config fails

- **WHEN** the project has a `.git` directory and the shell runs `echo x >> .git/config`
- **THEN** the exit code is 1, stderr says the file system is read-only
- **AND** `.git/config` on disk is unchanged

#### Scenario: A .git file is protected too

- **WHEN** the project's `.git` is a file and the shell runs `echo gitdir: /tmp/x > .git`
- **THEN** the exit code is not 0 and the `.git` file on disk is unchanged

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
commands and loop iterations to at least 1,000,000. The per-command timeout SHALL be
configurable, with a default of 10 minutes.

#### Scenario: Many commands in one run

- **WHEN** the shell is called 1,500 times in one run
- **THEN** every call returns its own result and none fails on a session limit

#### Scenario: A long loop

- **WHEN** the shell runs `for i in $(seq 1 20000); do :; done; echo end`
- **THEN** stdout is `end` and the exit code is 0

### Requirement: No network and no host processes

The shell SHALL NOT give the model network access or a way to start host processes. bashkit's
virtual `git` SHALL NOT be enabled.

#### Scenario: Network is refused

- **WHEN** the shell runs `curl https://example.com`
- **THEN** the exit code is not 0 and no request leaves the host

### Requirement: Output cut to a budget

When the combined stdout and stderr of one command exceed the output budget (default 30,000
bytes), the result passed to the model SHALL keep the head and the tail and replace the middle
with a marker that says how many bytes were left out. The exit code SHALL be kept.

#### Scenario: Long output

- **WHEN** the shell runs `seq 1 100000` with the default budget
- **THEN** the result is at most about 30,000 bytes, starts with `1`, ends with `100000`
- **AND** it holds a marker naming the number of bytes left out
