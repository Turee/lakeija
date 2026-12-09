## Overview

The order runs from the port up, in two tracks that can ship apart.

- Vertical 1 is the guard at any depth (#18).
- Vertical 2 lets host commands see the working directory and the shell's files.
- Track apply-patch: vertical 3 builds the command, and vertical 4 puts it in the run, the
  prompt and the README.
- Track git: vertical 5 builds the jailed command, and vertical 6 puts it in the run, the
  prompt and the README.

Verticals 1 to 4 can go out without the git track, if the operator's answer on git confinement
takes time. The git track then follows on the same branch, or in a change of its own. Vertical
3 and vertical 5 can be built in parallel. Each vertical leaves fmt, clippy and test green.

| # | Vertical | Issue | Type | Tier | Verified with | Blocked by | Delivers |
|---|----------|-------|------|------|---------------|------------|----------|
| 1 | .git guard at any depth | #27 | AFK | easy | shell integration tests | - | nested `.git` read-only, through symlinks too; no new `.git` anywhere (#18) |
| 2 | Host context in the shell port | #28 | AFK | medium | shell integration tests | 1 | `HostCommand::run_in` with `cwd` and `ShellFiles`, the bridge passes them, writes guarded |
| 3 | apply-patch | #29 | AFK | medium | unit tests of parser and planner, shell integration tests | 2 | `apply-patch` / `apply_patch`: format, matching, all-or-nothing, path rules, errors |
| 4 | apply-patch in the run, prompt and README | #30 | AFK | easy | agent loop tests, review of the README | 3 | the run registers `apply-patch` / `apply_patch`, the prompt teaches it, README documents it |
| 5 | git in a jail | #31 | AFK | hard | shell integration tests on temp repositories, CI run | 2 | `git` in bubblewrap: reads work, writes change nothing, escapes stay jailed, unavailable said plainly; dev shell and CI |
| 6 | git in the run, prompt and README | #32 | AFK | easy | agent loop tests, review of the README | 4, 5 | the run registers `git`, the prompt names it, README documents the jail and its requirements |

## 1. .git guard at any depth <a id="v1-git-guard-at-any-depth"></a>

- **Type:** AFK
- **Tier:** easy - a one-function change in `GitGuardFs`, along the pattern of the existing root check.
- **Verified with:** integration tests in `crates/lakeija-agent/tests/shell.rs`
- **Blocked by:** None
- **Issue:** #27
- **Specs:** shell: .git is read-only
- **Human step:** None

`GitGuardFs` refuses a change to any path with a `.git` component (ignoring case), as given and
after the parent's symlinks are resolved. The guard covers nested repositories and links into
them, and creating a `.git` anywhere. Reads still pass through. Closes #18.

**Acceptance:**

- [x] 1.1 `echo x >> vendor/foo/.git/config` on a nested repository fails with a read-only error, and the file on disk is unchanged
- [x] 1.2 The same write through `ln -s vendor/foo/.git g` and `g/config` fails, and the file is unchanged
- [x] 1.3 `mkdir -p sub/.git` and `echo gitdir: /tmp/x > sub/.git` fail, and nothing named `.git` appears under `sub`
- [x] 1.4 `cat vendor/foo/.git/HEAD` still prints the file; the existing root `.git` tests still pass

## 2. Host context in the shell port <a id="v2-host-context-in-the-shell-port"></a>

- **Type:** AFK
- **Tier:** medium - a small public API addition and an adapter mapping, with the port rule (no bashkit types) to keep.
- **Verified with:** integration tests in `crates/lakeija-agent/tests/shell.rs` with a test host command
- **Blocked by:** 1 (same file, `bashkit_shell.rs`)
- **Issue:** #28
- **Specs:** shell: Host commands reach the shell's files
- **Human step:** None

`HostCommand::run_in` and `HostContext` (with `cwd()`) came in with the config change. This
vertical adds a `files()` accessor to `HostContext`, returning `&dyn ShellFiles` (read, write,
remove, create_dir_all, kind), with `FileError` in lakeija's own types. It keeps config's
callers and the `Copy` and `Debug` derives working, adjusting them only where the trait object
demands it. `HostBridge` implements `ShellFiles` over the builtin's VFS, so writes pass the
mounts and the guard (`is_protected`).

**Acceptance:**

- [x] 2.1 A test host command run after `cd src` sees `/work/src` and reads `src/a.txt` through `ShellFiles`
- [x] 2.2 Its write of `/work/.git/config` fails with `FileError` kind `ReadOnly`, and the file on disk is unchanged
- [x] 2.3 Its write, remove and `create_dir_all` under `/work` change the project on disk
- [x] 2.4 `finish` and a host command implementing only `run` work unchanged; no bashkit type is public outside the adapter

## 3. apply-patch <a id="v3-apply-patch"></a>

- **Type:** AFK
- **Tier:** medium - a well-specified format, but matching, all-or-nothing writes and the error texts take care.
- **Verified with:** unit tests of the parser and planner in `apply_patch.rs`; integration tests through `BashkitShell` with heredocs in `crates/lakeija-agent/tests/apply_patch.rs`
- **Blocked by:** 2
- **Issue:** #29
- **Specs:** apply-patch: all requirements; registered-commands: No shadowing (`apply_patch` reserved)
- **Human step:** None

The `apply-patch` host command and its second name `apply_patch`. Each is a public type that a
host can register, tested by registering it in a test shell. It has a parser, a planner and
writes through `ShellFiles` with rollback. The patch comes from stdin or one argument. Paths are
confined to `/work` with no `.git`, and the errors are written for a model. `apply_patch` is added to
`LAKEIJA_COMMANDS` in `commands.rs`, so a registered command cannot take that name. `--help` and a
missing patch print the format.

**Acceptance:**

- [x] 3.1 Add, update (with an `@@` anchor and context), delete, and move with update each work through the shell with a heredoc, and stdout lists `A`/`M`/`D` per file
- [x] 3.2 A patch whose third file's hunk does not match exits 1 and leaves every file byte-for-byte untouched, with no added file left; stderr names the file, `hunk n of m`, the expected lines and "nothing was changed"
- [x] 3.3 A patch reaching `.git/...`, `vendor/x/.git/...`, `../outside.txt` or `/tmp/x` exits 1, names the path, and writes nothing on the host or in the VFS
- [x] 3.4 A patch whose write is refused late (a symlink into `.git`) rolls back the files it already wrote
- [x] 3.5 Whitespace-tolerant matching, a missing `*** End Patch`, an empty hunk line, CRLF files and the final newline behave as specified (unit tests)
- [x] 3.6 A unified diff exits 2 and points at `patch`; bashkit's `patch -p1` still applies a unified diff
- [x] 3.7 Paths resolve against the working directory (`cd src` and then Add `x.txt` creates `src/x.txt`), and `apply_patch "$P"` works with the patch as an argument

## 4. apply-patch in the run, prompt and README <a id="v4-apply-patch-in-the-run-prompt-and-readme"></a>

- **Type:** AFK
- **Tier:** easy - registration in one place, prompt text and docs, along existing patterns.
- **Verified with:** tests in `crates/lakeija-agent/tests/agent_loop.rs`; review of the README against the shipped command
- **Blocked by:** 3
- **Issue:** #30
- **Specs:** agent-loop: The system prompt and the brief (its `apply-patch` part), The run's own commands (its `apply-patch` part)
- **Human step:** None

`agent::run` registers `apply-patch` and `apply_patch` before the host's commands, and
`finish` stays last. The system prompt gets the `apply-patch` paragraph with its short example.
The README documents the command with an example, next to bashkit's `patch`.

**Acceptance:**

- [x] 4.1 The first request's system prompt names `apply-patch` with an example
- [x] 4.2 A scripted run that adds a file with `apply-patch` and then calls `finish done` ends `done` with the file on disk
- [x] 4.3 A host command named `apply-patch` given by the embedding host replaces the run's own; `finish` still wins over a host command of that name
- [x] 4.4 The README documents `apply-patch` with an example

## 5. git in a jail <a id="v5-git-in-a-jail"></a>

- **Type:** AFK
- **Tier:** hard - process isolation: the jail's binds across distributions, worktree gitdirs, the clean environment, kill on timeout, and a fail-closed probe.
- **Verified with:** integration tests through `BashkitShell` on temp repositories in `crates/lakeija-agent/tests/git.rs`; the CI run on the pushed branch
- **Blocked by:** 2
- **Issue:** #31
- **Specs:** git: all requirements; shell: No network and no host processes
- **Human step:** None

The `git` host command (public, built from the project directory) runs the host's git inside
bubblewrap as the design says, with the model's args, stdin and exit code passed through. It
probes the jail once and says plainly when it is unavailable. It is Linux only: elsewhere it
answers 126 without spawning anything. `flake.nix` adds bubblewrap to the Linux dev shell, and
CI lifts the AppArmor userns restriction before the tests.

**Acceptance:**

- [x] 5.1 On a temp repository, `git log`, `git diff`, `git show`, `git blame` and `git status` each exit 0 with the expected content, also from a subdirectory
- [x] 5.2 `git commit`, `git checkout -b` and `git config user.name x` each exit non-zero, and every file of `.git` and the working tree is byte-for-byte unchanged
- [x] 5.3 A repository whose config defines a `!` alias and a filter driver, and `git -c 'alias.y=!...'`, cannot write a marker in the project or a host temp dir, cannot print a file outside the project, and leave the repository unchanged
- [x] 5.4 `ls-remote` over https fails without network, also with `-c protocol.allow=always`; `GIT_DIR` and `GIT_EXTERNAL_DIFF` exported in the shell do not reach git
- [x] 5.5 A worktree project (`.git` is a file) lists its commits; a `.git` file pointing at a directory outside the project that holds no `HEAD` gets nothing bound: a `secret` file in it stays unreadable through `git diff --no-index`, and `git log` says `not a git repository`; a non-repository gives git's `not a git repository` with exit 128; a working directory outside `/work` exits 128 with the design's message
- [x] 5.6 With a missing `bwrap`, `git log` exits 126 with `git: not available on this host:` and the reason, and no git process runs; the same answer, naming Linux, is what a non-Linux build gives (a `cfg(not(target_os = "linux"))` test)
- [x] 5.7 A git command over the shell's timeout is killed, and the shell answers the next command
- [x] 5.8 `nix develop` provides `bwrap` on Linux, and the flake still evaluates for Darwin (`nix flake check --no-build` or `nix eval` of the Darwin dev shell); the CI workflow is green on the pushed branch with the git tests run, not skipped
- [x] 5.9 The jail's environment holds only the variables the design lists: a test runs `git var -l` or `git -c alias.e='!env' e` and finds no variable of lakeija's own environment (a marker variable set for the test) and none of the virtual shell's

## 6. git in the run, prompt and README <a id="v6-git-in-the-run-prompt-and-readme"></a>

- **Type:** AFK
- **Tier:** easy - registration and text, along the pattern vertical 4 sets.
- **Verified with:** tests in `crates/lakeija-agent/tests/agent_loop.rs`; review of the README against the shipped command
- **Blocked by:** 4 (same prompt and registration code), 5
- **Issue:** #32
- **Specs:** agent-loop: The system prompt and the brief (its `git` part), The run's own commands (its `git` part)
- **Human step:** None

`agent::run` registers `git` with the run's other commands, built from `project_dir`. The
system prompt changes as the design says: "no host processes, except `git`", and `git` for
reading history with git writes not allowed. The README covers:

- the command;
- what the jail allows and what it does not;
- its requirements (Linux, bwrap, unprivileged user namespaces, the Ubuntu sysctl);
- two limits: inside most containers (Docker's default seccomp, no userns) git answers 126;
  and objects reached through `objects/info/alternates` outside the project are not bound, so
  such a repository reads as incomplete;
- the "Virtual files", "Ideas" and "Why" text, which no longer says git is only planned or that
  there are no host processes at all.

**Acceptance:**

- [x] 6.1 The first request's system prompt names `git` for reading history and says git writes are not allowed
- [x] 6.2 A host command named `git` given by the embedding host replaces the run's own
- [x] 6.3 The README documents `git`, the jail's guarantees, its requirements and its limits (containers answer 126, outside alternates are not bound), and no longer says git is only planned
