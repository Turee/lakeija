## Why

The model edits files only through `sed`, `echo` and heredocs, which small models get wrong
often, and it cannot read the project's history at all, so it works blind to why the code is
the way it is. This change gives it one command made for editing and the real `git` for reading.
It also closes issue #18: a nested `.git` is writable from the shell today.

## What Changes

- A host command **`apply-patch`** (also reachable as `apply_patch`) reads a patch in the
  `*** Begin Patch` envelope from stdin or from one argument. It can add, update (with context
  hunks), delete and move files under `/work`. Either the whole patch applies or nothing does.
  When a hunk does not match, the error names the file, the hunk and the lines it expected.
  Writes into any `.git` or outside `/work` are refused. bashkit's own `patch` (unified diffs)
  stays as it is.
- A host command **`git`** runs the host's real git on the project, inside a bubblewrap jail:
  - the project is read-only at `/work`;
  - there is no network, no home directory and no host writes;
  - the environment is clean, with system and global config ignored, hooks off, fsmonitor off,
    the pager off and every transport refused.
  There is no subcommand allowlist: reading commands work, and writing commands fail with git's
  own read-only error. Where the jail cannot be set up (no `bwrap`, no unprivileged user
  namespaces, not Linux), `git` says so and does nothing.
- The shell port gives a host command the shell's working directory and access to its file
  system, through lakeija's own types. Existing host commands keep working unchanged.
- The `.git` guard refuses writes into a `.git` at any depth, not only at the project root
  (#18).
- The system prompt names `apply-patch` and `git`, and says the one exception to "no host
  process" (git, jailed and read-only). The README documents both commands and the git jail's
  requirements.
- The Nix dev shell adds bubblewrap. CI lifts Ubuntu's AppArmor restriction on unprivileged
  user namespaces so the git tests can run.

## Capabilities

### New Capabilities

- `apply-patch`: the file-editing command: its patch format, path rules, atomicity and error
  messages.
- `git`: the read-only real git: where it runs, how it is confined, and how it says it is
  unavailable.

### Modified Capabilities

- `shell`: `.git is read-only` extends to any depth. `No network and no host processes` adds
  the jailed git next to the registered commands. A new requirement gives host commands access
  to the shell's files; config already gave them the working directory.
- `agent-loop`: `The system prompt and the brief` names `apply-patch` and `git`. A new
  requirement registers them in the run.
- `registered-commands`: `No shadowing` reserves `apply_patch` as well.

## Impact

- Code: `crates/lakeija-agent`: `shell/mod.rs` (a host context type and a files trait),
  `shell/bashkit_shell.rs` (the bridge passes the context, and the guard works at any depth),
  new `apply_patch.rs` and `git.rs`, and `agent.rs` (registration and the prompt).
- Public API: `HostCommand` gains a method with a default body, so implementors outside the
  crate are not broken. This is additive, which keeps the parallel `config` change (registered
  commands) easy to rebase.
- Runtime dependency: `git` needs Linux, `bwrap` and `git` on the PATH, and unprivileged user
  namespaces. Without them only `git` is unavailable; everything else works.
- No new crate dependency expected: the jail is driven through `bwrap` as a child process with
  tokio's process support.
- Tooling: `flake.nix` (bubblewrap) and `.github/workflows/ci.yml` (one sysctl step).
- Docs: README.
