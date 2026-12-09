# apply-patch Specification

## Purpose

`apply-patch`: the shell command the model edits files with (and the engine behind `git apply`).
It takes a git diff, or a patch in the `*** Begin Patch` envelope, finds hunks by their content,
and applies the whole patch to files under `/work`, or none of it.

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

A patch whose first non-blank line is `*** Begin Patch` SHALL be read in the envelope format;
any other patch SHALL be read as a git diff. An envelope patch SHALL end with `*** End Patch`;
a missing `*** End Patch` at the end of the input SHALL be tolerated. Between them stand file
operations: `*** Add File: <path>` with the new lines prefixed `+`; `*** Delete File: <path>`;
and `*** Update File: <path>`, optionally followed by `*** Move to: <new path>`, then hunks.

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
not match SHALL name the file, its number among that file's hunks (`hunk 2 of 3`) and, for a
git diff, its `@@` line; quote the lines it expected; and end by saying that nothing was
changed. A parse error SHALL name the line of the patch and what was expected there.

#### Scenario: Hunk does not match

- **WHEN** a hunk of `src/lib.rs` removes `let y = 2;` and the file has no such line
- **THEN** stderr names `src/lib.rs`, `hunk 1 of 1`, quotes `let y = 2;` among the expected lines, and says nothing was changed

#### Scenario: Not a patch

- **WHEN** stdin holds `hello world` and no line of it is a diff header or `*** Begin Patch`
- **THEN** the exit code is 1 and stderr shows a minimal git diff and points at `apply-patch --help` (see "Input without a patch")

### Requirement: Exit codes and help

`apply-patch` SHALL exit 0 when the patch applied (or, with `--check`, would apply), 1 when it
does not apply, a path is refused, or the input holds no patch, and 2 when a patch does not
parse. With `--help` it SHALL print a short description of both formats, the git diff first.

#### Scenario: Help

- **WHEN** the shell runs `apply-patch --help`
- **THEN** stdout shows a git diff example that updates a file, adds one (`--- /dev/null`) and deletes one (`+++ /dev/null`), says that line numbers may be approximate, and then describes the `*** Begin Patch` envelope with Add, Update, Delete and Move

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

### Requirement: Git diffs

Any patch that is not an envelope SHALL be read as a git diff: one or more file diffs. A file
diff SHALL start with `diff --git a/<old> b/<new>`, or with a `--- <old>` line directly
followed by a `+++ <new>` line. `index`, `similarity index` and `dissimilarity index` lines
SHALL be ignored. The same file named twice SHALL be refused as in the envelope. The report
SHALL list `A`, `M` or `D` and the path, as for the envelope.

#### Scenario: Real git diff output applies

- **WHEN** a temp repository's commit changes, adds, deletes and renames files, and `git diff` of that commit (with default options, with `-U1`, with `-U0`, and with `--no-prefix`) is applied with `apply-patch` to a copy of the tree before it
- **THEN** each copy is byte-for-byte the tree after the commit

#### Scenario: Plain diff -u applies

- **WHEN** `diff -ruN old new` of two trees is applied with `apply-patch` to a copy of `old`
- **THEN** the copy is byte-for-byte `new`

### Requirement: Paths in a git diff

An `a/` and `b/` prefix SHALL be stripped when both paths carry their own. When the two paths
differ only in their first component, as in `diff -ru old/ new/`, that component SHALL be
stripped. A tab and what follows it on a `---` or `+++` line SHALL be dropped. Without a git
header, the file SHALL be named by the new path, or by the old one when the new is `/dev/null`.

#### Scenario: diff -u of a backup file

- **WHEN** the patch is `--- x.orig`, `+++ x`, and a hunk that matches `x`
- **THEN** `x` is updated

#### Scenario: No prefixes

- **WHEN** the patch is a `git diff --no-prefix` of `src/a.txt`
- **THEN** `src/a.txt` is updated

### Requirement: Adds, deletes and renames in a git diff

`/dev/null` as the old path SHALL make the file diff add a file, and as the new path delete one.
`new file mode`, `deleted file mode` and `rename from`/`rename to` SHALL do the same when the
`---`/`+++` lines are absent; with a `diff --git` header and no `---`/`+++` lines, the header
SHALL name the file. Without a git header a rename SHALL need `rename from`/`rename to`.

#### Scenario: Add and delete

- **WHEN** a diff has `--- /dev/null`, `+++ b/n.txt`, `@@ -0,0 +1,2 @@`, `+a`, `+b`, and another file diff with `--- a/o.txt`, `+++ /dev/null` and a hunk removing every line of `o.txt`
- **THEN** `n.txt` holds `a\nb\n`, `o.txt` is gone, and stdout lists `A n.txt` and `D o.txt`

#### Scenario: Pure rename

- **WHEN** a diff is `diff --git a/x.txt b/y.txt`, `similarity index 100%`, `rename from x.txt`, `rename to y.txt`
- **THEN** `x.txt` is gone and `y.txt` holds its bytes

#### Scenario: Empty new file

- **WHEN** a diff is `diff --git a/e b/e`, `new file mode 100644`, `index 0000000..e69de29`
- **THEN** `e` exists and is empty

### Requirement: Modes, binaries, links and copies

The virtual file system keeps no file modes, so mode lines and `index` modes SHALL be accepted
and ignored. A file diff that changes only a mode SHALL change nothing and be reported as
`M <path> (mode ignored)`. A binary patch (`GIT binary patch` or `Binary files ... differ`), a
mode of `120000` (symlink) or `160000` (submodule), and `copy from`/`copy to` SHALL refuse the
whole patch with exit 1, naming the file and what is not supported, before anything is
written.

#### Scenario: Mode change only

- **WHEN** a diff is `diff --git a/run.sh b/run.sh`, `old mode 100644`, `new mode 100755`
- **THEN** the exit code is 0, `run.sh` is unchanged, and stdout lists `M run.sh (mode ignored)`

#### Scenario: Binary patch refused

- **WHEN** a diff updates `a.txt` with a hunk that matches, and holds `Binary files a/logo.png and b/logo.png differ`
- **THEN** the exit code is 1, stderr names `logo.png` and says binary patches are not supported, and `a.txt` is unchanged

#### Scenario: Symlink refused

- **WHEN** a diff adds `link` with `new file mode 120000`
- **THEN** the exit code is 1, stderr names `link` and says symlinks cannot be made with a patch, and nothing changes

### Requirement: Git-diff hunk lines

A git-diff hunk SHALL start with `@@ -<l>[,<s>] +<l>[,<s>] @@`, optionally followed by text,
which is ignored. A bare `@@` or `@@ @@` SHALL be accepted as a hunk without a hint. Hunk lines
start with ` ` (context), `-` (remove) or `+` (add); an empty line SHALL count as an empty
context line. `\ No newline at end of file` SHALL apply to the line before it.

#### Scenario: Bare @@

- **WHEN** a diff's hunk header is `@@` with no numbers and its lines match the file once
- **THEN** the hunk applies there

#### Scenario: No newline at end of file

- **WHEN** a file holds `a\nb` (no final newline) and a diff changes `b` to `c`, with `\ No newline at end of file` after both `-b` and `+c`
- **THEN** the file holds `a\nc` with no final newline

#### Scenario: Adding the final newline

- **WHEN** a file holds `a` with no final newline and a diff removes `a` followed by `\ No newline at end of file` and adds `a` without the marker
- **THEN** the file holds `a\n`

### Requirement: Hunk counts are used only when they add up

When a hunk's counts add up, the hunk SHALL end after the counted lines. Otherwise it SHALL end
at the next `@@`, the next file diff, or the first line that is no hunk line; a hunk line of
the same file after such a line SHALL be a parse error naming that line.

#### Scenario: Wrong counts

- **WHEN** a hunk header says `@@ -1,3 +1,9 @@` and the hunk holds two context lines, one removed and one added line, followed by the next file's `diff --git` line
- **THEN** the hunk is read as those four lines, and the patch applies

#### Scenario: A line without a prefix inside a hunk

- **WHEN** a hunk whose counts do not add up holds ` one`, `two` (no prefix), `-three`
- **THEN** the exit code is 2 and stderr names the patch line of `-three` and says each hunk line starts with ` `, `-` or `+`

### Requirement: Text around a git diff

Text before the first file diff, between file diffs, and after the last hunk SHALL be ignored.
This covers a commit message and `git format-patch`'s mail header and trailer, and a Markdown
fence. A hunk before any file header SHALL be refused with exit 2, saying the patch needs
`--- a/<path>` and `+++ b/<path>` lines.

#### Scenario: format-patch output

- **WHEN** the output of `git format-patch -1 --stdout` for a commit is applied to the tree before it
- **THEN** the tree is byte-for-byte the tree after the commit

#### Scenario: A fenced diff

- **WHEN** the patch is a git diff between a line ```` ```diff ```` and a line ```` ``` ````
- **THEN** it applies as without the fence

#### Scenario: Hunk without a file

- **WHEN** the patch is `@@ -1 +1 @@`, `-a`, `+b` with no `---`/`+++` lines
- **THEN** the exit code is 2 and stderr says the patch needs `--- a/<path>` and `+++ b/<path>` lines

### Requirement: Git-diff hunks are found by their content

A git-diff hunk SHALL be located in the file as it was before the patch, by its context and
removed lines: exactly first, then with trailing whitespace ignored, then with leading and
trailing whitespace ignored. In the first pass that finds a place, the place nearest the hinted
line SHALL win, the earlier of two equally near. The hint is the hunk's old start, shifted by
how far the file's previous hunk was found from its own.

#### Scenario: Wrong line numbers

- **WHEN** a hunk says `@@ -40,3 +40,3 @@` and its lines match the file only at lines 12 to 14
- **THEN** the hunk applies at lines 12 to 14

#### Scenario: Several places fit

- **WHEN** a file holds the same three lines at lines 5 to 7 and at lines 50 to 52, and a hunk with those lines says `@@ -48,3 +48,3 @@`
- **THEN** the hunk applies at lines 50 to 52

### Requirement: Hunks without numbers or context, and their order

A hunk without a hint SHALL take the first place after the file's previous hunk, or else the
first in the file. A hunk with no context and no removed lines SHALL insert after its old start
line (`-0,0`: at the top); an old start past the end SHALL fail. Hunks of a file MAY come in
any order; two whose places overlap SHALL fail the patch, naming both.

#### Scenario: Hunks out of order

- **WHEN** a diff's first hunk changes line 30 and its second hunk changes line 3, and the numbers are right
- **THEN** both hunks apply

#### Scenario: Overlapping hunks

- **WHEN** two hunks of `a.txt` both remove its line 5
- **THEN** the exit code is 1, stderr names `a.txt` and both hunks, and nothing changes

#### Scenario: Insertion without context

- **WHEN** a file holds `a\nb\n` and a hunk is `@@ -1,0 +2 @@`, `+x`
- **THEN** the file holds `a\nx\nb\n`

### Requirement: One context line off

In both formats, a hunk that matches nowhere SHALL still apply when exactly one place fits it,
whitespace ignored, with one hunk context line absent from the file, or one file line inside
the hunk's span that the hunk lacks. Removed lines SHALL always match, and the file's own lines
SHALL be kept. When several places fit this way, the hunk SHALL fail.

#### Scenario: A context line too many

- **WHEN** a hunk expects ` a`, ` invented`, `-b`, `+B`, ` c`, and the file holds `a\nb\nc\n`
- **THEN** the file holds `a\nB\nc\n`

#### Scenario: A context line missing

- **WHEN** a file holds `a\n\nb\nc\n` and a hunk expects ` a`, `-b`, `+B`, ` c` (the empty line left out)
- **THEN** the file holds `a\n\nB\nc\n`

#### Scenario: Ambiguous fuzz fails

- **WHEN** a hunk matches nowhere exactly, and two places in the file fit it with one context line off
- **THEN** the exit code is 1 and nothing changes

#### Scenario: Envelope gets the same tolerance

- **WHEN** an envelope `*** Update File:` hunk has one context line that the file lacks, and fits only one place otherwise
- **THEN** it applies

### Requirement: A patch from a file

A single argument without a newline SHALL name a file holding the patch, relative to the working
directory, read through the shell's file system. A single argument with a newline SHALL be the
patch itself.

#### Scenario: Patch from a file

- **WHEN** the shell writes a git diff to `fix.diff` and runs `apply-patch fix.diff`
- **THEN** the diff is applied as when it comes on stdin

#### Scenario: Patch file missing

- **WHEN** the shell runs `apply-patch nope.diff` and there is no such file
- **THEN** the exit code is 2 and stderr names `nope.diff` and says a patch is given on stdin, as a file, or as the one argument

### Requirement: Checking a patch

With `--check`, apply-patch SHALL check the patch as if applying it, print its report, exit as
it would, and write nothing.

#### Scenario: Check only

- **WHEN** the shell runs `apply-patch --check` with a diff that applies
- **THEN** the exit code is 0, stdout lists the files it would change, and no file changes

### Requirement: The closest place is shown

In both formats, after the expected lines, a hunk that does not match SHALL show the closest
place in the file: the file's lines there, with their line numbers, and the first line that
differs marked.

#### Scenario: The closest place is shown

- **WHEN** a git diff hunk of `a.txt` expects ` one`, `-two`, ` three` and the file holds `one\nTWO\nthree\n`
- **THEN** stderr shows the file's lines 1 to 3 with their numbers and marks line 2 (`TWO`) as the first that differs from `two`

### Requirement: Input without a patch

Input that is neither an envelope nor holds a diff SHALL fail with exit 1 and change nothing:
empty input, prose only, or file headers with no hunk and no file operation (no add, delete,
rename or mode change). stderr SHALL hold one message showing the smallest valid git diff and
pointing at `apply-patch --help`.

#### Scenario: Empty input

- **WHEN** the shell runs `apply-patch` with empty stdin and no argument
- **THEN** the exit code is 1, stderr shows a minimal git diff (`--- a/<path>`, `+++ b/<path>`, an `@@` line, a `-` and a `+` line), and nothing changes

#### Scenario: Prose only

- **WHEN** stdin holds `here is my fix` and no line of it is a diff header or `*** Begin Patch`
- **THEN** the exit code is 1, stderr shows the same minimal git diff, and nothing changes

#### Scenario: Headers without hunks

- **WHEN** stdin holds `--- a/x.txt` and `+++ b/x.txt` and nothing else, and `x.txt` exists
- **THEN** the exit code is 1, stderr shows the same minimal git diff, and `x.txt` is unchanged

### Requirement: Tolerated differences are reported

When a hunk applies only through the one-context-line-off tolerance, the success report SHALL
add a line `fuzzy <path> hunk <n> of <m>: <what was tolerated>`, naming the context line the file
lacks or the file line the hunk lacks, with its line number. Exact and whitespace-forgiven
matches SHALL add no such line.

#### Scenario: A fuzzy hunk is named

- **WHEN** the "A context line too many" hunk applies to `a.txt` as its only hunk
- **THEN** stdout holds `M a.txt` and a line starting `fuzzy a.txt hunk 1 of 1:` that quotes `invented`

#### Scenario: Exact hunks are quiet

- **WHEN** a diff whose hunks all match exactly applies
- **THEN** stdout holds no line starting `fuzzy `
