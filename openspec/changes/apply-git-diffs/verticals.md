## Overview

Five thin verticals in a line. Vertical 1 is the engine: correct git diffs apply byte for byte,
with numbers used as hints. Vertical 2 makes the matcher forgive sloppy diffs and explain the
ones it cannot apply, in both formats. Vertical 3 routes `git apply` to the engine. Vertical 4
teaches the format in the prompt, `--help` and the README. Vertical 5 keeps the evals'
patch numbers comparable across formats. Verticals 2 and 3 both build on 1 and could run in
parallel, but 3 touches the module 2 reshapes, so they run in order. Each vertical leaves
`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace` green in `nix develop`.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | Git diffs through apply-patch | #54 | AFK | hard | unit tests of the diff parser and matcher; `tests/git_diffs.rs` real-output table; `tests/apply_patch.rs` | - | `apply-patch` applies `git diff`, `format-patch` and `diff -u` output byte for byte; hints, counts, modes, refusals, file argument, `--check` |
| 2 | Forgiving matcher and repairable errors | #55 | AFK | hard | matcher unit tests; `tests/git_diffs.rs` sloppy table; envelope tests | 1 | one-context-line-off fallback that reports itself, and closest-place errors, in both formats |
| 3 | git apply | #56 | AFK | medium | `tests/git.rs` without bwrap | 2 | `git apply [--check] [-v] [-p1] [-\ | <patch>...]` through the engine, git's wording and exit codes |
| 4 | Prompt, help and README | #57 | AFK | easy | `tests/agent_loop.rs`, `tests/shell_factory.rs`, `tests/apply_patch.rs` help test, README review | 3 | the model is taught git diffs and `git apply`; `--help` shows both formats |
| 5 | Evals tell formats apart | #58 | AFK | medium | `measure.rs` unit tests, `tests/measure.rs` in both arms, summary tests | 3 | patch calls carry format, name and fuzzy hunks, `git apply` is counted, files from the engine, per-format summary |

## 1. Git diffs through apply-patch <a id="v1-git-diffs-through-apply-patch"></a>

- **Type:** AFK
- **Tier:** hard. A fresh parser with real ambiguity (counts that do and do not add up,
  `-- ` lines, junk between diffs), placement by hint with drift and overlap checks, and a
  module split that must keep every envelope test green. Worker: `--model opus --effort high`.
- **Verified with:** unit tests in `apply_patch/diff.rs` and `apply_patch/matcher.rs`; the new
  `crates/lakeija-agent/tests/git_diffs.rs` real-output table, built with host `git` and `diff`
  on temp repositories; `crates/lakeija-agent/tests/apply_patch.rs`
- **Blocked by:** None
- **Issue:** #54
- **Specs:**
  - apply-patch, modified: apply-patch takes one patch; The patch envelope (detection); Errors a
    model can act on; Exit codes and help (exit codes only);
  - apply-patch, added: Git diffs; Paths in a git diff; Adds, deletes and renames in a git
    diff; Modes, binaries, links and copies; Git-diff hunk lines; Hunk counts are used only
    when they add up; Text around a git diff; Git-diff hunks are found by their content; Hunks
    without numbers or context, and their order; A patch from a file; Checking a patch; Input
    without a patch.
- **Human step:** None

`apply_patch.rs` becomes the module of design decision 2. The envelope parser and the planner
and writer move unchanged. `diff.rs` parses git diffs into the shared op list, and
`matcher.rs` places hunks: sequential with an anchor for the envelope and for bare `@@`, and
nearest to the hint with drift for numbered hunks. Hunks are placed against the original
file, overlaps are checked, then they are applied. The command detects the format, reads a
single argument without a newline as a file, and supports `--check`. The not-a-patch message
describes git diffs. `inspect(patch, base)` is public for the evals.

**Acceptance:**

- [ ] 1.1 The real-output table passes. For each case, `git diff` (default, `-U0`, `-U1`, `--no-prefix`, `-M`), `git format-patch -1 --stdout` and `diff -ruN` are applied to a copy of the old tree, and the copy equals the new tree byte for byte. Cases cover CRLF, no final newline on either side, empty files, add, delete, rename with and without edits, a mode-only change, several files and hunks, and lines starting with `-- `, `++`, `@@` and `\`
- [ ] 1.2 Wrong line numbers, wrong counts and a bare `@@` apply as their spec scenarios say; of several fitting places, the one nearest the drift-adjusted hint wins, ties to the earlier
- [ ] 1.3 Hunks out of order apply; overlapping hunks fail with exit 1, naming the file and both hunks, and nothing changes
- [ ] 1.4 A mode-only change reports `M <path> (mode ignored)`. Binary, `120000`, `160000` and copy diffs refuse the whole patch with exit 1 before any write
- [ ] 1.5 Prose, a Markdown fence and format-patch headers and trailers around the diff are ignored. A hunk before any file header exits 2 with the spec's message
- [ ] 1.6 `apply-patch fix.diff` reads the file; a missing file exits 2 naming it; `--check` reports without writing
- [ ] 1.7 `.git`, outside-`/work` and late-write rollback behave for git diffs as for the envelope; every existing `tests/apply_patch.rs` envelope test still passes (the old not-a-patch test rewritten to the new spec)
- [ ] 1.8 Empty input, prose only, and `---`/`+++` headers with no hunk and no file operation each exit 1 with the one message showing the smallest valid git diff, and change nothing

## 2. Forgiving matcher and repairable errors <a id="v2-forgiving-matcher-and-repairable-errors"></a>

- **Type:** AFK
- **Tier:** hard. The fuzz must stay unique and safe (removed lines exact, the file's lines
  kept), and the closest-place report must stay short and right for both formats. Worker:
  `--model opus --effort high`.
- **Verified with:** matcher unit tests; the sloppy table in `tests/git_diffs.rs`; envelope
  tests in `tests/apply_patch.rs`
- **Blocked by:** 1
- **Issue:** #55
- **Specs:** apply-patch: One context line off; The closest place is shown; Tolerated
  differences are reported
- **Human step:** None

When no whitespace pass places a hunk, the matcher tries the one-context-line-off search and
accepts only a unique fit. A hunk that still fails gets the closest-place report: the expected
lines, the best-scoring window of the file with line numbers, the first differing line marked,
and "Nothing was changed". The `@@` line is named for git diffs. The report is capped at about
40 lines. The sloppy table rows are the ways models get diffs wrong. Each row asserts either
the resulting file or the exact failure and an untouched tree.

**Acceptance:**

- [ ] 2.1 A context line too many and a context line missing apply as in their scenarios, in a git diff and in an envelope
- [ ] 2.2 Two places fitting with one line off fail with exit 1 and change nothing; a removed line that does not match is never fuzzed
- [ ] 2.3 The closest-place scenario prints the window with line numbers and marks line 2; a hunk of 60 lines gives an error of at most about 40 lines that still marks the first difference
- [ ] 2.4 The sloppy table passes. Its rows: wrong numbers; wrong counts; bare `@@`; no `diff --git`; no `a/` `b/`; trailing spaces stripped; an empty line as context; an invented context line; a missing context line; hunks out of order; prose and a fence around; a trailing `-- `; a stray unprefixed line (exit 2, naming the line)
- [ ] 2.5 A hunk applied with one context line off adds `fuzzy <path> hunk <n> of <m>: ...` to stdout, naming what was tolerated and its line; exact and whitespace-forgiven hunks add no such line

## 3. git apply <a id="v3-git-apply"></a>

- **Type:** AFK
- **Tier:** medium. Option parsing and wiring along the existing `run_in`, with care that the
  jail is never started for `apply` and the exit codes match git. Worker: `--model sonnet
  --effort medium`.
- **Verified with:** `crates/lakeija-agent/tests/git.rs`. The `apply` tests do not need bwrap,
  and one runs with the jail forced unavailable.
- **Blocked by:** 2 (same module)
- **Issue:** #56
- **Specs:** git: The real git on the project; git apply edits through apply-patch; git apply
  options; git apply answers like git
- **Human step:** None

`GitCommand::run_in` routes `apply` to the engine with base `/work`, `error: ` wording and git's
exit codes, before any jail or availability check except the `/work` rule. Accepted options
work as specified. Any other option exits 129. Patch files are read through `ShellFiles`
relative to the working directory, and several are applied together.

**Acceptance:**

- [ ] 3.1 From `/work/src`, a diff of `src/a.txt` piped into `git apply` exits 0 with empty stdout and edits `/work/src/a.txt`; `-v` prints the report
- [ ] 3.2 `git apply --check` with a failing hunk exits 1 with `error: ` naming the file and hunk, and changes nothing; a diff that does not parse exits 128
- [ ] 3.3 `git apply --3way x.diff` exits 129 naming `--3way`; `git apply a.diff b.diff` applies both or neither
- [ ] 3.4 With the jail unavailable, `git apply` works while `git log` still exits 126; a diff into `.git` is refused; outside `/work`, `git apply` exits 128
- [ ] 3.5 A fuzzy hunk through `git apply` exits 0 with empty stdout and `warning: fuzzy ...` on stderr; empty input exits 128

## 4. Prompt, help and README <a id="v4-prompt-help-and-readme"></a>

- **Type:** AFK
- **Tier:** easy. Text along the existing prompt and README sections, and test asserts. Worker:
  `--model sonnet --effort low`.
- **Verified with:** `crates/lakeija-agent/tests/agent_loop.rs`, `tests/shell_factory.rs`, the
  help test in `tests/apply_patch.rs`, reading the README
- **Blocked by:** 3 (the prompt names `git apply`)
- **Issue:** #57
- **Specs:** agent-loop: The run's own commands; apply-patch: Exit codes and help (help text)
- **Human step:** None

The system prompt's apply-patch item becomes a short git diff example in a heredoc. It says
that numbers may be approximate and hunks are found by context, that new and deleted files use
`/dev/null`, and that `git apply` works the same. The envelope leaves the prompt. `--help`
shows the git diff (update, add, delete) first, then the envelope. The README's editing section
describes both formats with the git diff example, and its git section says `git apply` writes
through apply-patch while other git writes are refused.

**Acceptance:**

- [ ] 4.1 The first request's system prompt holds `apply-patch <<'EOF'`, `diff --git a/`, `--- a/`, `+++ b/`, `@@ -`, `/dev/null` and `git apply`, and not `*** Begin Patch`
- [ ] 4.2 A scripted model's git diff adding a file, then `finish done added`, leaves the file and outcome `done`
- [ ] 4.3 `apply-patch --help` matches the Help scenario
- [ ] 4.4 The README's editing and git sections describe git diffs, the envelope as the second format, `git apply`, and bashkit's `patch` unchanged

## 5. Evals tell formats apart <a id="v5-evals-tell-formats-apart"></a>

- **Type:** AFK
- **Tier:** medium. New fields through record, results and summary along the existing patch
  stats, and a recording wrapper for `git` in both arms. Worker: `--model sonnet --effort
  medium`.
- **Verified with:** `measure.rs` unit tests, `crates/lakeija-evals/tests/measure.rs` with
  scripted models in both arms, the summary tests
- **Blocked by:** 3 (`git apply` exists)
- **Issue:** #58
- **Specs:** evals: Patch failures and recoveries; The summary
- **Human step:** None

`patch_files` gives way to `lakeija_agent::apply_patch::inspect`. `PatchCall` gains `format`
and `via`, and a count of fuzzy hunks from the call's `fuzzy` lines. A `RecordingGit` logs `git apply` calls and delegates everything. `PatchStats`, the
per-attempt record and the summary's patch table gain per-format counts. The existing totals
keep their meaning.

**Acceptance:**

- [ ] 5.1 The "Formats and names are told apart" scenario passes in the lakeija arm
- [ ] 5.2 The "git apply in the baseline arm" scenario passes through the bridge
- [ ] 5.3 A failed git diff on `a.txt` followed by a good envelope on `a.txt` counts as recovered (files from the engine for both)
- [ ] 5.4 The "Patch numbers per format" summary scenario passes, and the existing summary and results tests still pass
- [ ] 5.5 The "Fuzzy hunks are counted" scenario passes, for `apply-patch` (stdout) and `git apply` (stderr `warning: fuzzy`), and the summary shows fuzzy hunks per format
