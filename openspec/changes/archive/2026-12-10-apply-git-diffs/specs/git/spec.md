## MODIFIED Requirements

### Requirement: The real git on the project

The shell SHALL provide a command `git` that runs the host's git with the model's arguments,
unchanged and with no subcommand allowlist, and passes back its stdout, stderr and exit code.
The one exception SHALL be `git apply`, which runs lakeija's patch engine instead (see "git
apply edits through apply-patch"). stdin piped into `git` SHALL reach it. It SHALL run in the
shell's working directory, which has the same path (`/work/...`) inside the jail. bashkit's
virtual git SHALL stay disabled.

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

## ADDED Requirements

### Requirement: git apply edits through apply-patch

When the first argument of `git` is `apply`, the command SHALL NOT start host git or the jail,
and SHALL work where the jail is unavailable. It SHALL apply the patch with apply-patch's engine,
through the shell's file system, with its formats, matching, path rules and all-or-nothing.
Patch paths SHALL be relative to `/work`, as git takes them from the top of the work tree. The
patch SHALL come from stdin, `-`, or files relative to the working directory, applied together.

#### Scenario: git apply from stdin

- **WHEN** the shell, in `/work/src`, pipes a git diff of `src/a.txt` (paths `a/src/a.txt` and `b/src/a.txt`) into `git apply`
- **THEN** the exit code is 0, stdout is empty, and `/work/src/a.txt` holds the change

#### Scenario: Several patch files

- **WHEN** the shell runs `git apply a.diff b.diff` and a hunk of `b.diff` does not match
- **THEN** the exit code is 1 and no file of either patch changes

#### Scenario: Without a jail

- **WHEN** bubblewrap is unavailable and the shell runs `git apply fix.diff` with a diff that applies
- **THEN** the exit code is 0 and the file holds the change, while `git log` still exits 126

#### Scenario: .git stays read-only

- **WHEN** the shell runs `git apply` with a diff adding `.git/hooks/pre-commit`
- **THEN** the exit code is 1, stderr says `.git` cannot be written, and nothing changes

### Requirement: git apply options

`git apply` SHALL accept `--check` (write nothing), `-v`/`--verbose` (print the report), and
`-p1`, `--recount`, `--unidiff-zero`, `--whitespace=<any>`, `--ignore-whitespace` and
`--ignore-space-change` (no effect). Any other option SHALL exit 129, naming it and the options
taken.

#### Scenario: Unsupported option

- **WHEN** the shell runs `git apply --3way fix.diff`
- **THEN** the exit code is 129, stderr names `--3way`, and no file changes

### Requirement: git apply answers like git

`git apply` SHALL print nothing on stdout on success without `-v`; `fuzzy` lines SHALL go to
stderr as `warning: fuzzy ...`. It SHALL exit 1 when the patch does not apply and 128 when the
input holds no patch or does not parse, with error lines starting `error: `. Outside `/work` it
SHALL exit 128 as every `git` call does.

#### Scenario: git apply --check

- **WHEN** the shell runs `git apply --check fix.diff` with a diff whose hunk does not match
- **THEN** the exit code is 1, stderr starts with `error: ` and names the file and hunk, and no file changes

#### Scenario: Verbose

- **WHEN** the shell runs `git apply -v fix.diff` with a diff updating `a.txt`
- **THEN** the exit code is 0 and stdout lists `M a.txt`
