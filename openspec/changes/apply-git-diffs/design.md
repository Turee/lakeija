## Approval

- **Plan approval:** project orchestrator (in the operator's place), 2026-12-09: "plan APPROVED
  at 9ea600a by the project orchestrator (2026-12-09), all five verticals, tiers and models as
  you set them". It came with two notes to fold in without a second review: input without a
  diff fails with exit 1 and one message showing the smallest valid git diff; and fuzzy hunks
  report themselves on stdout, and the evals count them. Both are folded in below (decision 9).
- **Reviewed commit:** 9ea600a

## Context

`apply-patch` (`crates/lakeija-agent/src/apply_patch.rs`, 776 lines) is a pure envelope parser,
a pure matcher (`apply_hunks`: sequential, `@@ anchor`, three whitespace passes), and a host
command that resolves paths, plans every write, and writes through `HostContext::files()`
(`ShellFiles`: read, write, remove, create_dir_all, kind) with rollback. It refuses unified diffs
with exit 2 and points at bashkit's `patch`.

The operator decided that it must apply git diffs (memory, 2026-12-09). The project
orchestrator's brief adds the following. Models write diffs badly, so hunks are found by
content. `git apply` and file arguments are entry points. The envelope question is open, with
a lean to keep it. The evals' patch numbers must stay comparable across formats for the first
real run (#51). The parser and matcher are written fresh; the repository is public and no code
is copied from elsewhere.

`git` is the host git in a bubblewrap jail with `/work` read-only, so `git apply` fails today
with a read-only error. In the lakeija arm `patch` is bashkit's builtin. In the baseline arm it
is the host's GNU patch, and `git` and `apply-patch` reach the same host commands over the
bridge.

## Goals / Non-Goals

**Goals:**

- Apply what `git diff`, `git format-patch` and `diff -u` print, byte for byte.
- Apply what a model writes when it imitates them: wrong numbers and counts, a context line
  off, hunks out of order, prose and fences around the diff.
- When a patch fails, an error that lets the model repair it in one more call.
- One engine behind `apply-patch`, `apply_patch` and `git apply`, through `ShellFiles`, so the
  `.git` guard, the mounts and all-or-nothing apply to all three.
- Patch numbers in the evals split by format.

**Non-Goals:**

- Changing bashkit's `patch`, or shadowing it (the "no shadowing" decision).
- Binary patches, symlinks, submodules, copies and file modes (the virtual file system keeps no
  modes and no symlinks of our making).
- `git apply --index/--cached/--3way/--reverse/--reject/--stat`, and git's rule that skips
  paths outside the current directory.
- Fuzz beyond one context line. Choosing between places by the `@@` trailing text.

## Decisions

### 1. The envelope stays, detected from the input; the prompt shows only git diffs

If the first non-blank line is `*** Begin Patch`, the patch is an envelope; anything else is
read as a git diff. The system prompt and README show only the git diff form. `--help` shows
the git diff first and the envelope after it.

- *Alternative: drop the envelope.* This would break nothing the model is told about. But
  OpenAI-style models are trained on the envelope and will still write it. Keeping it costs
  one existing parser, and the evals can then compare the two formats.
- *Alternative: prompt both.* This doubles the prompt's teaching and goes against the
  operator's choice.

### 2. One op list, two parsers, one matcher

`apply_patch.rs` becomes a directory module:

- `mod.rs`: the command, format detection, `plan`, `write_all` and `resolve`. These are the
  existing planner and writer, kept.
- `envelope.rs`: the existing parser, moved.
- `diff.rs`: the new git-diff parser.
- `matcher.rs`: the file's lines (CRLF, final newline), the whitespace passes, placement, the
  one-line-off fallback, and the closest-place report.

Both parsers produce the existing `Op` list (`Add`, `Delete`, `Update { move_to }`), extended
in four ways:

- `Add` carries whether it ends with a newline;
- `Update` and `Delete` may say the file has no final newline;
- a no-op `ModeOnly`;
- each `Hunk` holds an optional `hint: (old_start, old_count)` and the no-newline flags.

Placement depends on the hunk. An envelope hunk, or a git-diff hunk without numbers, is placed
sequentially with its optional anchor, as today. A git-diff hunk with numbers is located
nearest its hint in the original file. All hunks are placed first, overlaps are checked, and
then they are applied bottom-up. So both formats share planning, paths, all-or-nothing,
rollback and the report.

### 3. Numbers are a hint; counts are trusted only when they add up

Models' numbers are wrong more often than not. git and GNU patch also search outward from
the stated line, and the nearest-match rule copies that idea, not their code. The hint carries
the previous hunk's drift (found minus stated), so a file whose numbers are all off by the same
amount still resolves repeated blocks correctly. A strict match far away beats a
whitespace-forgiven one near, because the passes run in order (as today).

The counts decide where a hunk ends only when they add up: the counted lines are all hunk
lines, and the next line is a boundary or the end. This keeps real git output exact, including
a removed line starting with `-- ` and format-patch's `-- ` trailer. When the counts do not
add up, the hunk ends at the next boundary. A stray unprefixed line followed by more hunk lines
is a parse error rather than a silent skip, because a silent skip would drop the model's
intended lines.

### 4. One context line off, unique, in both formats

When no pass finds a place, one more search allows exactly one context line to be missing in
the file, or one extra file line inside the hunk. Leading and trailing whitespace is ignored.
Removed lines must always match. The result must be unique. The file's own lines are kept, so
fuzz never writes the model's hallucinated context. This covers the brief's "missing or extra
context line where unambiguous". The envelope gets it too, so the evals compare formats, not
matchers.

### 5. Errors show the closest place

On a failed hunk, the matcher scores each place by how many expected lines match (whitespace
ignored), with ties going to the place nearest the hint. It shows that window of the file with
line numbers and marks the first differing line, after the quoted expected lines. One code
path serves both formats and `git apply` (with `error: ` in place of `apply-patch: `). The
message stays under about 40 lines: a long hunk shows the expected lines and the window cut
around the first difference.

### 6. Paths in a git diff

- `a/` and `b/` are stripped only when both sides carry their own.
- `diff -ru old/ new/` style prefixes are stripped when the two paths differ only in their
  first component.
- `--no-prefix` paths are kept.
- `/dev/null` marks an add or a delete.
- Without a git header, the new path names the file, so `diff -u x.orig x` updates `x`.

`apply-patch` resolves against the working directory, as for the envelope and `patch -p1`. `git
apply` resolves against `/work`, because git takes patch paths from the top of the work tree and
`git diff` prints them that way.

### 7. git apply in the git host command, before the jail

`GitCommand::run_in` sees `args[0] == "apply"`. It parses the short option list and calls the
engine with base `/work`, the git wording and git's exit codes (1 does not apply, 128 does not
parse, 129 bad option). It does not start bwrap, so it also works where the jail is unavailable.
Files named on the command line are read through `ShellFiles` relative to the working directory.

- *Alternative: let `git apply` fail and point at apply-patch.* A model trained on `git apply`
  would waste a turn.
- *Alternative: a separate registered `git-apply`.* The model types `git apply`.

bashkit's `patch` stays as it is: shadowing it would break the no-shadowing rule, and the
prompt steers the model to `apply-patch`.

### 8. Evals take files and format from the engine

`lakeija_agent::apply_patch` gains a small public function, `inspect(patch, base) ->
PatchInfo { format, files }`, that runs the parser only. `patch_files` in `measure.rs` is
replaced by it, so a git diff's files count for recoveries.

`PatchCall` gains `format` and `via`. A `RecordingGit` wraps `GitCommand`: for `apply` it
records a call and delegates; for everything else it just delegates. The evals register it in
the host commands, replacing the run's `git` as host commands do. `PatchStats` gains
per-format counts, shown in the summary's patch table.

### 9. No patch is exit 1 with a minimal diff; fuzz reports itself (approval notes)

Empty input, prose only, and file headers with no hunk and no file operation fail with exit 1.
They print one message with the smallest valid git diff, so the model sees the shape to write.
Parse errors in a real diff keep exit 2. `git apply` answers such input with 128, as git does.
A hunk placed by the one-line-off tolerance adds `fuzzy <path> hunk <n> of <m>: <what>` to the
report (stderr `warning: fuzzy ...` for `git apply`). The evals count those lines per call, so
fuzz is visible to the model and in the #51 numbers.

## Test Seams

Existing seams first:

- **Unit tests in the module**, on the pure functions:
  - `diff::parse`: headers, prefixes, `/dev/null`, modes, refusals, counts that add up or not,
    junk, no-newline;
  - `matcher`: placement, hint and drift, ties, overlaps, fuzz, uniqueness, closest-place text;
  - `inspect`.
- **`crates/lakeija-agent/tests/apply_patch.rs`** (shell integration through the bashkit shell
  on a temp project): the existing envelope tests stay green. Add: the file argument,
  `--check`, the not-a-patch message, `.git` and `/work` refusals for diffs, rollback.
- **New `crates/lakeija-agent/tests/git_diffs.rs`**, the bulk:
  1. *Real output table*: each case builds a temp git repository with host git, commits an old
     tree, writes the new tree, and takes `git diff` (default, `-U0`, `-U1`, `--no-prefix`,
     `-M` renames), `git format-patch --stdout` and `diff -ruN`. It applies each with
     `apply-patch` to a fresh copy of the old tree (no `.git`) and compares every file byte
     for byte with the new tree. Cases cover CRLF files, no final newline on either side,
     empty files, adds, deletes, renames with and without edits, mode-only changes, several
     files, many hunks, and lines starting with `-- `, `++`, `@@` and `\`.
  2. *Sloppy table*: hand-written diffs with expected results:
     - wrong numbers, wrong counts, bare `@@`;
     - missing `diff --git`, missing `a/` `b/`;
     - trailing spaces stripped, an empty line for an empty context line;
     - an invented context line, a missing context line, hunks out of order;
     - prose, fences and a trailing `-- `.
     Each row also asserts no change when it is meant to fail.
- **`crates/lakeija-agent/tests/git.rs`**: `git apply`. The
  `apply` tests run without bwrap; the existing jail tests are unchanged.
- **`crates/lakeija-agent/tests/agent_loop.rs` and `shell_factory.rs`**: the prompt asserts.
- **`crates/lakeija-evals`**: `measure.rs` unit tests and `tests/measure.rs` with scripted
  models, both arms.

Host `git` and `diff` are in the nix dev shell and on CI runners. The tests use them only to
make diffs, never to apply them.

## Risks / Trade-offs

- [Nearest-to-hint picks the wrong one of two identical blocks when the numbers are badly
  wrong] → The context usually tells blocks apart; the report lists the files changed. This is
  the same trade-off git and patch make. Accepted.
- [Fuzz applies at a wrong place] → Only one line off, removed lines exact, and only when
  unique. Accepted as the cost of forgiving models.
- [A removed line that looks like `--- x` followed by `+++ y` in a hunk whose counts are wrong
  is taken as a new file header] → This is rare. When the counts add up it is read correctly.
  Accepted.
- [Two formats mean two parsers to keep] → The second already exists and is tested. The
  matcher and planner are shared.
- [`git apply` paths relative to `/work` while `apply-patch` is relative to the working
  directory] → Each copies the tool the model knows. The "does not exist" error names the
  resolved path and the base.
- [Ignored modes: an added `run.sh` with `new file mode 100755` is not executable] → The
  model can run it with `bash run.sh`. The report says `(mode ignored)` only for mode-only
  diffs. Accepted.
- [A project that is a subdirectory of a repository: `git diff` there prints paths relative
  to the repository top, not `/work`] → Rare in this setup. The error names the resolved path.
  Accepted.

## Open Questions

None. The four questions of the brief are answered in decisions 1, 1/7 (prompt and README),
7 and 8.
