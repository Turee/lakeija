# git Specification

## Purpose

`git` in the virtual shell: the host's real git, run on the project inside a jail. The model can
read history with it, and nothing git runs can write the repository, write the host, read the
home directory or reach the network.

## Requirements

### Requirement: The real git on the project

The shell SHALL provide a command `git` that runs the host's git with the model's arguments,
unchanged and with no subcommand allowlist, and passes back its stdout, stderr and exit code.
stdin piped into `git` SHALL reach it. It SHALL run in the shell's working directory, which has
the same path (`/work/...`) inside the jail. bashkit's virtual git SHALL stay disabled.

#### Scenario: Reading history

- **WHEN** the project is a git repository with two commits touching `a.txt` and the shell runs `git log --oneline`, `git diff HEAD~1`, `git show HEAD --stat`, `git blame a.txt` and `git status --short`
- **THEN** each exits 0 and prints what host git prints for the same repository

#### Scenario: From a subdirectory

- **WHEN** the shell runs `cd src && git log --oneline -- .`
- **THEN** git runs in `/work/src` and lists the commits that touched `src`

#### Scenario: No repository

- **WHEN** the project directory is not a git repository and the shell runs `git log`
- **THEN** the exit code is 128 and stderr holds git's own `not a git repository` message

#### Scenario: A worktree

- **WHEN** the project is a git worktree, so `.git` is a file pointing at a gitdir outside the project, and the shell runs `git log --oneline`
- **THEN** the exit code is 0 and the worktree's commits are listed

### Requirement: git runs only on the project

When the shell's working directory is not under `/work`, `git` SHALL NOT run and SHALL exit
128 saying that git runs only on the project under /work.

#### Scenario: Outside the project

- **WHEN** the shell's working directory is `/tmp` and it runs `git status`
- **THEN** the exit code is 128 and stderr says git runs only on the project under /work

### Requirement: git runs in a read-only jail

`git` SHALL run inside a bubblewrap jail with new user, mount, network and process namespaces,
holding only: the project read-only at `/work`; a worktree's gitdir and common dir read-only at
their host paths; the system directories git needs, read-only; a throwaway `/tmp`; a minimal
`/dev`. No home directory, `/run`, `/var` or other host path SHALL be visible.

#### Scenario: Writing commands change nothing

- **WHEN** the shell runs `git commit --allow-empty -m x`, `git checkout -b other` and `git config user.name x` on a temp repository
- **THEN** each exits non-zero with git's read-only error, and every file under the repository's `.git` and its working tree is byte-for-byte unchanged

#### Scenario: A .git file pointing at a non-repository

- **WHEN** the project's `.git` is a file saying `gitdir: <a directory outside the project without HEAD>`, and that directory holds a file `secret`, and the shell runs `git diff --no-index <that directory>/secret /dev/null` and `git log`
- **THEN** the directory is not bound into the jail: the first command does not print the secret's content, and `git log` exits 128 with `not a git repository`

#### Scenario: Host files stay unreadable

- **WHEN** the shell runs `git diff --no-index <a file in the home directory> /dev/null`
- **THEN** the exit code is not 0 and the file's content is not in the output

### Requirement: git ends with its command

The jailed git SHALL be killed when the shell's per-command timeout ends the command, and SHALL
end when lakeija ends.

#### Scenario: Timeout

- **WHEN** the per-command timeout is 1 second and a git command runs longer
- **THEN** the command ends with exit code 124, no git process is left, and the next command runs

### Requirement: A clean git environment

`git` SHALL run with a clean environment: neither lakeija's own variables nor the virtual shell's
pass through.
System and global git config SHALL be ignored; hooks, fsmonitor and the pager SHALL be off;
every transport SHALL be refused; optional locks SHALL be off, so `git status` does not write
the index.

#### Scenario: Shell variables do not reach git

- **WHEN** the shell runs `export GIT_DIR=/tmp/x GIT_EXTERNAL_DIFF=evil; git log --oneline`
- **THEN** git lists the project's commits as if the variables were unset

#### Scenario: No network

- **WHEN** the shell runs `git ls-remote https://example.com/repo.git`, and `git -c protocol.allow=always ls-remote https://example.com/repo.git`
- **THEN** both exit non-zero without reaching the network

### Requirement: Commands git runs stay in the jail

A command git runs anyway SHALL run inside the jail with the same limits. That covers an alias
with `!`, a `-c` option, a filter or diff driver in the repository's config, or a config file the
model wrote for a repository of its own under `/work`. It SHALL NOT write the repository or the
host, read beyond the jail, or reach the network.

#### Scenario: An alias or filter from the repository's config

- **WHEN** the repository's `.git/config` defines `alias.x = !<command>` and a filter driver for `*.txt`, where `<command>` tries to write a marker file in the project and in a host temp directory and to read a file outside the project, and the shell runs `git x` and `git status`
- **THEN** no marker file exists afterwards, the outside file's content is not in the output, and the repository is byte-for-byte unchanged

#### Scenario: A command given with -c

- **WHEN** the shell runs `git -c 'alias.y=!<command>' y` with the same `<command>`
- **THEN** the same holds

### Requirement: Saying plainly when git is unavailable

When the jail cannot be set up (no `bwrap` or `git` on lakeija's PATH, user namespaces refused,
or not Linux), `git` SHALL stay registered. Every call SHALL exit 126 with stderr starting
`git: not available on this host:`, then the reason and what the host needs. It SHALL NOT
fall back to an unjailed git.

#### Scenario: No bubblewrap

- **WHEN** the git command is set up with a `bwrap` path that does not exist and the shell runs `git log`
- **THEN** the exit code is 126, stderr starts with `git: not available on this host:` and names bubblewrap, and no git process ran

#### Scenario: Not Linux

- **WHEN** lakeija is built for a system other than Linux and the shell runs `git log`
- **THEN** the exit code is 126, stderr says git runs only on Linux for now, and nothing is spawned
