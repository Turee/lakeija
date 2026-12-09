# apply-patch Specification

## Purpose

`apply-patch`: the shell command the model edits files with. It takes a patch in the
`*** Begin Patch` envelope and applies the whole patch to files under `/work`, or none of it.

## Requirements

### Requirement: apply-patch takes one patch

The shell SHALL provide a command `apply-patch`, also named `apply_patch`, that reads one patch
from stdin, or from its single argument when stdin is empty. Neither name SHALL shadow a bash
builtin or a bashkit command, and bashkit's `patch` SHALL stay available unchanged.

#### Scenario: Patch as an argument

- **WHEN** the shell runs `apply_patch "$P"` where `$P` holds an Add File patch
- **THEN** the file is added as when the patch comes on stdin

#### Scenario: bashkit's patch is untouched

- **WHEN** the shell runs `patch -p1` with a unified diff on stdin
- **THEN** bashkit's `patch` applies it as before this change

### Requirement: The patch envelope

A patch SHALL begin with `*** Begin Patch` and end with `*** End Patch`; a missing
`*** End Patch` at the end of the input SHALL be tolerated. Between them stand file operations:
`*** Add File: <path>` with the new lines prefixed `+`; `*** Delete File: <path>`; and
`*** Update File: <path>`, optionally followed by `*** Move to: <new path>`, then hunks.

#### Scenario: Add a file

- **WHEN** the shell runs `apply-patch` with a heredoc holding `*** Begin Patch`, `*** Add File: src/new.txt`, `+hello`, `+world`, `*** End Patch`
- **THEN** the exit code is 0, `src/new.txt` exists in the project with `hello\nworld\n` (its directory created if needed)
- **AND** stdout lists `A src/new.txt`

#### Scenario: Delete a file

- **WHEN** the patch is `*** Delete File: old.txt` and `old.txt` exists
- **THEN** the exit code is 0, `old.txt` is gone, and stdout lists `D old.txt`

#### Scenario: Move and update a file

- **WHEN** the patch is `*** Update File: a.txt`, `*** Move to: b/a.txt`, and a hunk changing one line of `a.txt`
- **THEN** `a.txt` is gone and `b/a.txt` holds the updated content

#### Scenario: Missing End Patch

- **WHEN** a patch with one Add File operation has no `*** End Patch` line
- **THEN** it applies as if the line were there

### Requirement: Update hunks

A hunk SHALL start with `@@`, or `@@ <anchor>` where the anchor names a line before the hunk
(such as a function signature). Its lines start with ` ` (context), `-` (remove) or `+` (add);
an empty line counts as an empty context line. `*** End of File` after a hunk SHALL anchor it at
the end of the file.

#### Scenario: Update a file with context

- **WHEN** `lib.rs` holds `fn a() {\n    1\n}\n` and the patch is `*** Update File: lib.rs`, `@@ fn a() {`, `-    1`, `+    2`, ` }`
- **THEN** the exit code is 0, `lib.rs` holds `fn a() {\n    2\n}\n`, and stdout lists `M lib.rs`

#### Scenario: Empty context line

- **WHEN** a hunk holds a completely empty line where the file has an empty line
- **THEN** the hunk matches it as context

### Requirement: Hunks match by content, forgiving whitespace

Each hunk SHALL be located by its context and removed lines, searching from the end of the
previous hunk of the same file and, when it has an anchor, from after the first line matching
the anchor. A hunk SHALL match exactly first; failing that, with trailing whitespace ignored;
failing that, with leading and trailing whitespace ignored. The first match found is used.

#### Scenario: Trailing whitespace in the file

- **WHEN** the file's line is `let x = 1;  ` and the hunk removes `let x = 1;`
- **THEN** the hunk applies

### Requirement: Line endings are kept

Lines SHALL be compared without their line ending. A file with CRLF line endings SHALL keep
them, and a file's final newline, or its lack, SHALL be kept unless the patch changes the last
line. A new file SHALL end with a newline.

#### Scenario: CRLF file

- **WHEN** a file with CRLF line endings is updated
- **THEN** every line of the result, the new ones included, ends with CRLF

#### Scenario: No final newline

- **WHEN** a file without a final newline gets a hunk changing its first line
- **THEN** the result still has no final newline

### Requirement: All or nothing

`apply-patch` SHALL check the whole patch before writing anything: it parses, every Update and
Delete target exists, no Add or Move target exists, no file is named twice, and every hunk
matches. When a check fails, no file SHALL change. When a write fails part way, the files
already written SHALL be restored and the failure reported with a non-zero exit code.

#### Scenario: A failing hunk leaves every file untouched

- **WHEN** a patch adds `new.txt`, updates `a.txt` with a hunk that matches, and updates `b.txt` with a hunk that does not match
- **THEN** the exit code is 1, `new.txt` does not exist, and `a.txt` and `b.txt` are byte-for-byte unchanged

#### Scenario: Adding over an existing file

- **WHEN** the patch adds `a.txt` and `a.txt` exists
- **THEN** the exit code is 1, stderr says `a.txt` already exists and suggests `*** Update File`, and nothing changes

#### Scenario: A write refused late is rolled back

- **WHEN** a patch updates `a.txt` and then adds a file through a symlink that leads into `.git`, which the guard refuses at write time
- **THEN** the exit code is 1 and `a.txt` holds its earlier content

### Requirement: Errors a model can act on

Every failure SHALL go to stderr prefixed `apply-patch: ` and say what to fix. A hunk that does
not match SHALL name the file, its number among that file's hunks (`hunk 2 of 3`) and the lines
it expected, and end by saying that nothing was changed. A parse error SHALL name the line of
the patch and what was expected there.

#### Scenario: Hunk does not match

- **WHEN** a hunk of `src/lib.rs` removes `let y = 2;` and the file has no such line
- **THEN** stderr names `src/lib.rs`, `hunk 1 of 1`, quotes `let y = 2;` among the expected lines, and says nothing was changed

#### Scenario: Not a patch

- **WHEN** stdin holds `--- a/x\n+++ b/x` without `*** Begin Patch`
- **THEN** the exit code is 2 and stderr says the patch must start with `*** Begin Patch`, and names `patch` for unified diffs

### Requirement: Exit codes and help

`apply-patch` SHALL exit 0 when the patch applied, 1 when it does not apply or a path is
refused, and 2 when no patch was given or it does not parse. With no patch at all or with
`--help`, it SHALL print a short description of the format.

#### Scenario: Help

- **WHEN** the shell runs `apply-patch --help`
- **THEN** stdout describes Add, Update, Delete and Move with a small example

### Requirement: Paths confined to /work and kept out of .git

A path SHALL be relative to the shell's working directory or absolute. After `.` and `..` are
resolved it SHALL lie under `/work` and have no component named `.git` (ignoring case);
otherwise the whole patch SHALL be refused before anything is written. Writes SHALL go through
the shell's file system, so the `.git` guard and the mount's symlink rules apply.

#### Scenario: Reaching into .git

- **WHEN** the patch adds `.git/hooks/pre-commit`, or updates `vendor/x/.git/config`
- **THEN** the exit code is 1, stderr names the path and says `.git` cannot be written, and nothing changes

#### Scenario: Reaching outside /work

- **WHEN** the patch adds `../outside.txt`, or `/tmp/x.txt`
- **THEN** the exit code is 1, stderr names the path and says only files under /work can be changed, and nothing is written on the host or in the virtual file system

#### Scenario: Relative to the working directory

- **WHEN** the shell runs `cd src` and then an `apply-patch` that adds `x.txt`
- **THEN** the file is created at `src/x.txt` in the project
