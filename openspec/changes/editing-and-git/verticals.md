## Overview

The order runs from the port up. Vertical 1 is the guard at any depth (#18). Vertical 2 lets host
commands see the working directory and the shell's files. Once those land, `apply-patch` and
`git` are independent and can be built in parallel: each is a module, a host command and its
tests, registered only in its tests' shells. The last vertical wires both into the run and
updates the prompt and the README. Each vertical leaves fmt, clippy and test green.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | .git guard at any depth | TBD | AFK | easy | shell integration tests | - | nested `.git` read-only, through symlinks too; no new `.git` anywhere (#18) |
| 2 | Host context in the shell port | TBD | AFK | medium | shell integration tests | 1 | `HostCommand::run_in` with `cwd` and `ShellFiles`, the bridge passes them, writes guarded |
| 3 | apply-patch | TBD | AFK | medium | unit tests of parser and planner, shell integration tests | 2 | `apply-patch` / `apply_patch`: format, matching, all-or-nothing, path rules, errors |
| 4 | git in a jail | TBD | AFK | hard | shell integration tests on temp repositories, CI run | 2 | `git` in bubblewrap: reads work, writes change nothing, escapes stay jailed, unavailable said plainly; dev shell and CI |
| 5 | Wire into the run, prompt and README | TBD | AFK | easy | agent loop tests, review of the README | 3, 4 | the run registers both, the system prompt names them, README documents them |

## 1. .git guard at any depth <a id="v1-git-guard-at-any-depth"></a>

- **Type:** AFK
- **Tier:** easy - a one-function change in `GitGuardFs`, along the pattern of the existing root check.
- **Verified with:** integration tests in `crates/lakeija-agent/tests/shell.rs`
- **Blocked by:** None
- **Issue:** TBD
- **Specs:** shell: .git is read-only
- **Human step:** None

`GitGuardFs` refuses a change to any path with a `.git` component (ignoring case), as given and
after the parent's symlinks are resolved. The guard covers nested repositories and links into
them, and creating a `.git` anywhere. Reads still pass through. Closes #18.

**Acceptance:**

- [ ] 1.1 `echo x >> vendor/foo/.git/config` on a nested repository fails with a read-only error, and the file on disk is unchanged
- [ ] 1.2 The same write through `ln -s vendor/foo/.git g` and `g/config` fails, and the file is unchanged
- [ ] 1.3 `mkdir -p sub/.git` and `echo gitdir: /tmp/x > sub/.git` fail, and nothing named `.git` appears under `sub`
- [ ] 1.4 `cat vendor/foo/.git/HEAD` still prints the file; the existing root `.git` tests still pass

## 2. Host context in the shell port <a id="v2-host-context-in-the-shell-port"></a>

- **Type:** AFK
- **Tier:** medium - a small public API addition and an adapter mapping, with the port rule (no bashkit types) to keep.
- **Verified with:** integration tests in `crates/lakeija-agent/tests/shell.rs` with a test host command
- **Blocked by:** 1 (same file, `bashkit_shell.rs`)
- **Issue:** TBD
- **Specs:** shell: Host commands see the working directory and files
- **Human step:** None

`HostCommand::run_in(ctx, args, stdin)`, with a default that calls `run`. `HostContext` carries
`cwd` and `&dyn ShellFiles` (read, write, remove, create_dir_all, kind), with `FileError` in
lakeija's own types. `HostBridge` calls `run_in` and implements `ShellFiles` over the builtin's
VFS, so writes pass the mounts and the guard.

**Acceptance:**

- [ ] 2.1 A test host command run after `cd src` sees `/work/src` and reads `src/a.txt` through `ShellFiles`
- [ ] 2.2 Its write of `/work/.git/config` fails with `FileError` kind `ReadOnly`, and the file on disk is unchanged
- [ ] 2.3 Its write, remove and `create_dir_all` under `/work` change the project on disk
- [ ] 2.4 `finish` and a host command implementing only `run` work unchanged; no bashkit type is public outside the adapter

## 3. apply-patch <a id="v3-apply-patch"></a>

- **Type:** AFK
- **Tier:** medium - a well-specified format, but matching, all-or-nothing writes and the error texts take care.
- **Verified with:** unit tests of the parser and planner in `apply_patch.rs`; integration tests through `BashkitShell` with heredocs in `crates/lakeija-agent/tests/apply_patch.rs`
- **Blocked by:** 2
- **Issue:** TBD
- **Specs:** apply-patch: all requirements
- **Human step:** None

The `apply-patch` host command and its second name `apply_patch`. Each is a public type that a
host can register, tested by registering it in a test shell. It has a parser, a planner and
writes through `ShellFiles` with rollback. The patch comes from stdin or one argument. Paths are
confined to `/work` with no `.git`, and the errors are written for a model. `--help` and a
missing patch print the format.

**Acceptance:**

- [ ] 3.1 Add, update (with an `@@` anchor and context), delete, and move with update each work through the shell with a heredoc, and stdout lists `A`/`M`/`D` per file
- [ ] 3.2 A patch whose third file's hunk does not match exits 1 and leaves every file byte-for-byte untouched, with no added file left; stderr names the file, `hunk n of m`, the expected lines and "nothing was changed"
- [ ] 3.3 A patch reaching `.git/...`, `vendor/x/.git/...`, `../outside.txt` or `/tmp/x` exits 1, names the path, and writes nothing on the host or in the VFS
- [ ] 3.4 A patch whose write is refused late (a symlink into `.git`) rolls back the files it already wrote
- [ ] 3.5 Whitespace-tolerant matching, a missing `*** End Patch`, an empty hunk line, CRLF files and the final newline behave as specified (unit tests)
- [ ] 3.6 A unified diff exits 2 and points at `patch`; bashkit's `patch -p1` still applies a unified diff
- [ ] 3.7 Paths resolve against the working directory (`cd src` and then Add `x.txt` creates `src/x.txt`), and `apply_patch "$P"` works with the patch as an argument

## 4. git in a jail <a id="v4-git-in-a-jail"></a>

- **Type:** AFK
- **Tier:** hard - process isolation: the jail's binds across distributions, worktree gitdirs, the clean environment, kill on timeout, and a fail-closed probe.
- **Verified with:** integration tests through `BashkitShell` on temp repositories in `crates/lakeija-agent/tests/git.rs`; the CI run on the pushed branch
- **Blocked by:** 2
- **Issue:** TBD
- **Specs:** git: all requirements; shell: No network and no host processes
- **Human step:** None

The `git` host command (public, built from the project directory) runs the host's git inside
bubblewrap as the design says, with the model's args, stdin and exit code passed through. It
probes the jail once and says plainly when it is unavailable. `flake.nix` adds bubblewrap, and CI
lifts the AppArmor userns restriction before the tests.

**Acceptance:**

- [ ] 4.1 On a temp repository, `git log`, `git diff`, `git show`, `git blame` and `git status` each exit 0 with the expected content, also from a subdirectory
- [ ] 4.2 `git commit`, `git checkout -b` and `git config user.name x` each exit non-zero, and every file of `.git` and the working tree is byte-for-byte unchanged
- [ ] 4.3 A repository whose config defines a `!` alias and a filter driver, and `git -c 'alias.y=!...'`, cannot write a marker in the project or a host temp dir, cannot print a file outside the project, and leave the repository unchanged
- [ ] 4.4 `ls-remote` over https fails without network, also with `-c protocol.allow=always`; `GIT_DIR` and `GIT_EXTERNAL_DIFF` exported in the shell do not reach git
- [ ] 4.5 A worktree project (`.git` is a file) lists its commits; a non-repository gives git's `not a git repository` with exit 128; a working directory outside `/work` exits 128 with the design's message
- [ ] 4.6 With a missing `bwrap`, `git log` exits 126 with `git: not available on this host:` and the reason, and no git process runs
- [ ] 4.7 A git command over the shell's timeout is killed, and the shell answers the next command
- [ ] 4.8 `nix develop` provides `bwrap`, and the CI workflow is green on the pushed branch with the git tests run, not skipped

## 5. Wire into the run, prompt and README <a id="v5-wire-into-the-run-prompt-and-readme"></a>

- **Type:** AFK
- **Tier:** easy - registration in one place, prompt text and docs, along existing patterns.
- **Verified with:** tests in `crates/lakeija-agent/tests/agent_loop.rs`; review of the README against the shipped commands
- **Blocked by:** 3, 4
- **Issue:** TBD
- **Specs:** agent-loop: The system prompt and the brief, The run's own commands
- **Human step:** None

`agent::run` registers `apply-patch`, `apply_patch` and `git` before the host's commands, with
`finish` last. The system prompt changes as the design says. The README covers:

- both commands and a patch example;
- what the git jail allows and what it does not;
- its requirements (Linux, bwrap, unprivileged user namespaces, the Ubuntu sysctl);
- the updated "Virtual files" and "Ideas" text.

**Acceptance:**

- [ ] 5.1 The first request's system prompt names `apply-patch` (with an example), `git` for reading history, and that git writes are not allowed
- [ ] 5.2 A scripted run that adds a file with `apply-patch` and then calls `finish done` ends `done` with the file on disk
- [ ] 5.3 A host command named `git` given by the embedding host replaces the run's own; `finish` still wins over a host command of that name
- [ ] 5.4 The README documents both commands, the jail's guarantees and limits, and its requirements, and no longer says git is only planned
