## Why

The operator decided (2026-12-09): "the apply patch should apply git .diff:s that's something
the model was trained on". Today `apply-patch` takes only the `*** Begin Patch` envelope and
refuses a unified diff with exit 2. A model that writes what `git diff` prints, or types
`git apply`, fails. Models also write diffs badly: line numbers and hunk counts are usually
wrong. So the change is mostly about finding hunks by their content and helping the model
repair a patch that does not apply.

## What Changes

- `apply-patch` / `apply_patch` accept git-flavoured unified diffs, detected from the input:
  - `diff --git a/x b/x` headers;
  - `---`/`+++` lines with `a/` `b/` prefixes and `/dev/null`;
  - several files in one patch;
  - `new file`, `deleted file`, `rename from`/`rename to`, `old mode`/`new mode` and `index`
    lines;
  - `\ No newline at end of file`;
  - plain `diff -u` output without the git header;
  - text before, between and after the diffs, such as a commit message or a Markdown fence.
- Modes are accepted and ignored, since the virtual file system keeps none. Binary patches,
  symlinks (`120000`), submodules (`160000`) and copies are refused, and nothing is changed.
- Git-diff hunks are found by their content. Their line numbers are a hint: of several places
  that fit, the one nearest the hinted line wins. Hunk counts are used only when they add up;
  otherwise the hunk ends where its lines end. Hunks may come in any order but must not
  overlap.
- In both formats, a hunk that does not match exactly still applies when exactly one place in
  the file fits it with one context line missing or one extra. Whitespace is forgiven as
  today.
- In both formats, a hunk that does not match names the file and `hunk n of m`, quotes the
  lines it expected, and shows the closest place in the file with line numbers and the first
  line that differs.
- A patch can come from a file: `apply-patch fix.diff`. A single argument without a newline is
  read as a file. `--check` checks a patch without writing anything.
- **BREAKING** (for the "Not a patch" scenario): a unified diff on stdin now applies instead of
  failing with exit 2.
- `git apply [--check] [-v] [-p1] [-|<patch>...]` runs the same engine in the `git` host
  command, before the jail. Paths are relative to `/work`, as git takes them from the top of
  the work tree. It also works where the jail is unavailable. Other `git apply` options are
  refused with exit 129. bashkit's `patch` stays unchanged.
- The `*** Begin Patch` envelope stays as a second accepted format. The system prompt,
  `--help` and the README show the git diff form first, and the envelope only in `--help`.
- The evals record each patch call's format (`git-diff`, `envelope`) and how it was reached
  (`apply-patch`, `apply_patch`, `git apply`). They take its files from the engine's own
  parser and split patch calls, failures and recoveries by format in the summary, so the
  first real run (#51) can compare the two formats.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `apply-patch`: a second input format (git diffs) with its own parsing, file operations and
  location by content. Patches can be given as a file argument, and `--check` is added. Both
  formats get the one-context-line tolerance and the closest-place error. The not-a-patch
  error and the help change.
- `git`: `git apply` runs lakeija's patch engine instead of host git in the jail.
- `agent-loop`: the system prompt teaches `apply-patch` with a git diff and names `git apply`.
- `evals`: patch calls record their format and the name they were reached by, `git apply`
  counts as a patch call, and the summary splits patch numbers by format.

## Impact

- `crates/lakeija-agent/src/apply_patch.rs` becomes a module: the envelope parser, a new diff
  parser, a shared matcher, and the planner and writer (unchanged apart from the shared op
  type).
- `crates/lakeija-agent/src/git.rs`: `apply` is routed before the jail.
- `crates/lakeija-agent/src/agent.rs`: the prompt text. `README.md`: the editing and git
  sections.
- `crates/lakeija-evals/src/measure.rs` and `attempt.rs`: `PatchCall` fields, a recording
  `git`, and the summary's patch table.
- Tests: new `crates/lakeija-agent/tests/git_diffs.rs`, with real `git diff` and `diff -u`
  output from host tools on temp repositories, and a table of sloppy hand-written diffs.
  The existing apply-patch, agent-loop, shell-factory and evals tests are updated.
- No new dependencies. Host git and `diff` are only needed by tests, and both are already in
  the nix dev shell and on CI runners.
