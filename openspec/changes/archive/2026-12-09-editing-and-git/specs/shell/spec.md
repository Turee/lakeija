## ADDED Requirements

### Requirement: Host commands reach the shell's files

A host command SHALL be given, besides its working directory, access to the shell's file system
(read, write, remove, make directories, check a path) in lakeija's own types. Writes made that
way SHALL pass the same mounts and guards as the shell's own commands. A host command using only
its arguments and stdin SHALL keep working unchanged.

#### Scenario: A host command reads a file after cd

- **WHEN** a host command that prints the content of `a.txt` relative to its working directory is registered, and the shell runs `cd src && <command>`
- **THEN** it prints the content of `src/a.txt`

#### Scenario: A host command's write into .git is refused

- **WHEN** a host command writes `/work/.git/config` through the file access it was given
- **THEN** the write fails with a read-only error and `.git/config` on disk is unchanged

## MODIFIED Requirements

### Requirement: .git is read-only

The shell SHALL make every `.git` entry in the project read-only, at any depth and in any case,
whether a directory or a file (as in a worktree or submodule): nothing in it may be written and
no new `.git` may be created. A path SHALL be refused when any component is named `.git`, as
given or after its parent's symlinks are resolved. Reads SHALL pass through.

#### Scenario: Writing git config fails

- **WHEN** the project has a `.git` directory and the shell runs `echo x >> .git/config`
- **THEN** the exit code is 1, stderr says the file system is read-only
- **AND** `.git/config` on disk is unchanged

#### Scenario: A .git file is protected too

- **WHEN** the project's `.git` is a file and the shell runs `echo gitdir: /tmp/x > .git`
- **THEN** the exit code is not 0 and the `.git` file on disk is unchanged

#### Scenario: A nested repository is protected

- **WHEN** the project holds a nested repository `vendor/foo/.git` and the shell runs `echo x >> vendor/foo/.git/config`
- **THEN** the exit code is not 0, stderr says the file system is read-only, and the file on disk is unchanged

#### Scenario: Through a symlink to a nested .git

- **WHEN** the shell runs `ln -s vendor/foo/.git g && echo x >> g/config`
- **THEN** the write fails and `vendor/foo/.git/config` on disk is unchanged

#### Scenario: No new .git

- **WHEN** the shell runs `mkdir -p sub/.git` or `echo gitdir: /tmp/x > sub/.git`
- **THEN** the command fails and nothing named `.git` appears under `sub`

#### Scenario: Reading a nested .git

- **WHEN** the shell runs `cat vendor/foo/.git/HEAD`
- **THEN** stdout holds the file's content

### Requirement: No network and no host processes

The shell SHALL NOT give the model network access. The only host processes the model can start
SHALL be the run's registered commands and the `git` command, which runs the host's git inside a
read-only jail with no network (the `git` capability); no other command, builtin or file in the
shell starts one. bashkit's virtual `git` SHALL NOT be enabled.

#### Scenario: Network is refused

- **WHEN** the shell runs `curl https://example.com`
- **THEN** the exit code is not 0

#### Scenario: No other way to the host

- **WHEN** a run has no registered commands and the shell runs `bash -c 'cargo --version'` and `exec /bin/ls`
- **THEN** neither starts a host process (`bash -c` runs the virtual bash, where `cargo` is not found; `exec /bin/ls` runs the shell's own `ls`)
