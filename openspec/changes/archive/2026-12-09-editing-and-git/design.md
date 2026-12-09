## Approval

- **Plan approval:** Partly approved by the project orchestrator of lakeija in the operator's
  place, 2026-12-10: "verticals 1 to 4 (.git guard at any depth, host context, apply-patch,
  apply-patch in the run, prompt and README) are APPROVED, start them now without waiting for
  the git answer. Verticals 5 and 6 (git) stay held for the operator." Open question 3
  (`apply_patch` as a second name) is approved. Open questions 1 and 2 (git confinement and
  the escape acceptance) wait for the operator.
- **Reviewed commit:** 2d77f68
- **Git decision:** the operator, 2026-12-09, through the project orchestrator: "option 1, host
  git inside a bubblewrap jail with a hardened environment, read-only, Linux only for now."
  Verticals 5 and 6 are brought in line with it below.
- **Verticals 5 and 6:** approved by the project orchestrator of lakeija in the operator's
  place, 2026-12-10: "verticals 5 and 6 APPROVED at f1ca7b4, with two small amendments to fold
  into the plan before the worker starts (no second review needed)". The amendments are a
  validated gitdir and commondir before binding, and two documented limits (containers,
  alternates). Both are folded in below.
- **Reviewed commit (verticals 5 and 6):** f1ca7b4, plus the two amendments
- **Shared with the config change:** `HostCommand::run_in(&self, ctx: HostContext<'_>, args,
  stdin) -> HostCommandOutput`, with a default body that calls `run`. `HostContext { cwd: &str,
  files: &dyn ShellFiles }`. config adopted it in its commit 3637fd9. Whichever change merges
  first brings `HostContext` in, and the other rebases. When rebasing over config, add
  `apply_patch` to its reserved names (`lakeija_agent::shadowed`, list 1).

<!-- Never infer approval from this file existing. After a change to behaviour, scope,
     acceptance, blockers or a tier, append a new approval below the old one. In this project the
     project orchestrator reviews and approves plans in the operator's place (operator, 2026-12-09). -->

## Context

The walking skeleton (archived 2026-12-09) gives the model one tool, `bash`. That bash is
bashkit, running in-process over the project at `/work`. Host commands are registered through
the `HostCommand` port; so far there is one, `finish`. `GitGuardFs` refuses writes to
`/work/.git` (as given, and after the parent's symlinks are resolved), but only at the root
(#18). bashkit `=0.23.0` is built with `realfs` only. Its virtual `git` is off, and the spike
showed that it cannot read a real repository.

Settled before this change:

- From the operator: the real git, `.git` read-only, a prompt that says git writes are not
  allowed, and no subcommand allowlist.
- From the operator: never shadow a bash builtin or a standard command.
- From the orchestrator, standing until evals say otherwise: the `*** Begin Patch` envelope.

The `config` change runs in parallel and adds registered commands. It touches the same port and
prompt, so this change keeps its edits there small and additive.

Facts this design rests on, all checked on the runner theswarm (kernel 6.17-pve, git 2.55,
bubblewrap 0.11.2):

- bashkit's builtin context carries `cwd` and the whole VFS (`fs`), with the mounts and the guard
  in it. A custom builtin of a new name shadows nothing. Neither `apply-patch` nor `apply_patch`
  nor `git` is a bashkit builtin in our feature set. `patch` is one, for unified diffs only
  (`-p`, `-R`, `--dry-run`).
- Landlock is unavailable on theswarm: `landlock_create_ruleset` fails with `EOPNOTSUPP`, so the
  kernel was booted without it. Unprivileged user namespaces work.
- A bubblewrap jail spike ran with the project read-only at `/work`, `/nix/store` read-only, net
  and pid unshared, a clean environment, and git's own controls set. Results:
  - `log`, `status`, `show` and `blame` work.
  - `commit`, `checkout -b` and `config` fail with `Read-only file system`, and the `.git` hashes
    are unchanged.
  - `-c 'alias.x=!touch /work/PWN; id'` ran `sh` inside the jail, and `touch` and `id` were not
    found. Nothing was written.
  - `diff --no-index ~/.bashrc /dev/null` got `Could not access`.
  - https got `transport not allowed`, and with `protocol.allow=always`, `Could not resolve host`.
  - This worktree, whose `.git` is a file, works with its common dir bound read-only.

## Goals / Non-Goals

**Goals:**

- `apply-patch`: an editing command that small models get right, applies all or nothing, and
  gives errors a model can act on.
- `git`: the real git for reading history. Nothing it runs can write the repository or the host,
  read beyond the project and system directories, or reach the network.
- The `.git` guard at any depth (#18).
- The prompt and README say what the two commands are.

**Non-Goals:**

- Config files and registered project commands (the `config` change), sessions, the parent
  protocol, and evals. Evals will confirm or overturn the patch format later.
- A git subcommand allowlist, or any argument filtering.
- git on macOS or on hosts without user namespaces (it says it is unavailable there), and a
  Landlock backend.
- Fuzzy matching beyond whitespace, and a dry-run mode for `apply-patch`.

## Decisions

### 1. Host commands get the working directory and the file system through the port

`HostCommand` gains `async fn run_in(&self, ctx: HostContext<'_>, args, stdin) ->
HostCommandOutput`. Its default body calls the existing `run(args, stdin)`. The config change
merged this first (PR #26), with `HostContext::cwd()`. This change adds `HostContext::files()`,
returning `&dyn ShellFiles`, a small lakeija trait with these methods:

- `read(path) -> Result<Vec<u8>, FileError>`
- `write(path, bytes)`
- `remove(path)`
- `create_dir_all(path)`
- `kind(path) -> Option<File|Dir>`

Paths are absolute virtual paths. `FileError` has a kind (`NotFound`, `ReadOnly`, `Other`) and a
message. The adapter's `HostBridge` calls `run_in`, and implements `ShellFiles` over the
builtin's `ctx.fs`. Writes from host commands therefore pass the same mounts and `GitGuardFs` as
the shell's own `>` and `mv`.

- *Alternatives:* Changing `run`'s signature would break `finish` and every outside implementor,
  including what the `config` change adds. Letting `apply-patch` write host files directly would
  repeat the guard and the symlink rules, and the two copies would drift. Passing bashkit's
  `FileSystem` out would break the port rule.

### 2. apply-patch: the `*** Begin Patch` envelope, beside bashkit's `patch`

The format is OpenAI's apply_patch envelope: Add, Delete and Update File, Move to, `@@ [anchor]`
hunks with ` `/`-`/`+` lines, and End of File. The claim that "models are trained on it" holds
for OpenAI's models: the format comes from the Codex CLI, and OpenAI's GPT-4.1 prompting guide
publishes it and says the model was trained on it. Other families (Claude, Qwen, Llama) are not
documented as trained on it, but the format is small, line-oriented and needs no line numbers.
Line numbers are what small models get wrong in unified diffs. Evals decide later.

Relation to `patch`:

- bashkit's `patch` applies unified diffs and stays untouched, for models that prefer them.
- `apply-patch` is a different name, and it shadows nothing.
- `apply_patch` is registered as a second name because Codex-trained models type it with an
  underscore. It is a name no shell has either.
- When `apply-patch` gets a unified diff, its error names `patch`.

It is written fresh in `crates/lakeija-agent/src/apply_patch.rs` as three parts:

- a pure parser, from `&str` to `Patch`;
- a pure planner, from `Patch` plus file contents to a list of new contents or an error;
- the host command, which reads, plans, then writes through `ShellFiles`.

Leniency helps small models: a missing `*** End Patch`, an empty hunk line taken as empty
context, and three matching passes (exact, then trailing whitespace ignored, then both ends
ignored). Each pass takes the first match after the cursor or the anchor.

Atomicity has two parts:

- Nothing is written until the whole patch parses, every path is allowed and every hunk
  matches.
- During the writes, each file's earlier content is held in memory. If a write fails, the files
  already written are restored, and those added are removed. The guard can still refuse a path
  that passed the name check, through a symlink. The rollback covers that case too.

Path rule: the path is resolved against `ctx.cwd` and normalised, then it must start with
`/work/` and have no `.git` component. This is checked before anything else, so that a write
outside `/work` cannot land in bashkit's in-memory `/tmp`.

Success output, on stdout: `Success. Updated the following files:`, then one `A|M|D <path>` per
file, with a move shown as `M <new path>`. These are the words Codex-trained models expect.

### 3. git: the host's git inside a bubblewrap jail, plus git's own controls

Host git is itself a command runner. From argv alone it gives host code or host file access:

- `-c alias.x='!cmd'` and `-c core.pager=`;
- `grep -O<cmd>`, `fetch --upload-pack=<cmd>`, `bisect run`, `difftool -x`, `rebase -x`;
- `--output=<any path>`, and `diff --no-index <any file>`.

Any write to a `.git` config also turns the next `git status` into host code, through a filter
driver (the spike). So the boundary has to be the operating system's, not argument parsing.

Options weighed, and what each leaks or breaks:

| Option | Leaks | Breaks |
|---|---|---|
| A. Refuse writing subcommands and dangerous options | it is a denylist, so every miss gives host code with the user's full rights | nothing it catches |
| B. Environment and flags only | every argv path above; `commit` still writes | nothing |
| **C. bubblewrap jail + B (chosen)** | a command git runs (alias, `-c`, filter, a model-written bare repo's config) still runs, but inside the jail: it reads the project and system dirs, writes nothing, no network, no home | needs Linux, `bwrap`, unprivileged userns; macOS has no git |
| D. Landlock | nothing that C does not | disabled on theswarm itself, so no git here |
| E. In-process gitoxide | nothing, since there is no host process | not the real git: its own output, and only the subcommands we write (an allowlist by construction) |

What the jail is:

```
bwrap --unshare-all --die-with-parent --new-session
      --ro-bind <project> /work
      --ro-bind <gitdir> <gitdir>  --ro-bind <commondir> <commondir>   (worktree only)
      --ro-bind-try /usr /usr  --ro-bind-try /bin /bin  --ro-bind-try /lib /lib
      --ro-bind-try /lib64 /lib64  --ro-bind-try /nix/store /nix/store  (+ /etc/ld.so.cache if present)
      --dev /dev  --tmpfs /tmp  --chdir <virtual cwd>
      --clearenv --setenv PATH <git's dir>:/usr/bin:/bin
      --setenv GIT_CONFIG_NOSYSTEM 1  --setenv GIT_CONFIG_GLOBAL /dev/null  --setenv HOME /nonexistent
      --setenv GIT_OPTIONAL_LOCKS 0  --setenv GIT_PAGER cat  --setenv PAGER cat
      --setenv GIT_TERMINAL_PROMPT 0
      --setenv GIT_CONFIG_COUNT/KEY_n/VALUE_n  core.hooksPath=/dev/null core.fsmonitor=false
                                               core.pager=cat credential.helper=
                                               protocol.allow=never safe.directory=*
      -- <git> <model's args>
```

Where the programs come from. `bwrap` and `git` are looked up once, when the command is built,
on lakeija's own `PATH`, never on the model's. `git` is resolved through its symlinks to its
real path, so that the jail binds the directory it really lives in. In the jail, `PATH` holds
that directory, then `/usr/bin:/bin`.

The environment is hardened. `--clearenv` drops every variable of lakeija's own environment
before the jail starts: `GIT_*`, `LD_PRELOAD`/`LD_LIBRARY_PATH`, `SSH_*`, proxy variables,
`HOME`, `XDG_*`. Only the variables listed above are set. The virtual shell's variables never
reach the process at all, since the command builds its environment from nothing. The
`GIT_CONFIG_COUNT` entries have the same weight as `-c`. They override repository config
for hooks, fsmonitor, the pager, credential helpers and transports. `/proc` is not mounted.

How each case the review asked about is handled:

- **Hooks.** Hooks are off through `hooksPath`. The writing commands that would fire them fail on
  the read-only mount first.
- **Config-driven commands** (filters, diff and textconv drivers, aliases, fsmonitor, pagers).
  The system and global config are ignored. fsmonitor and the pager are off. Repository config
  cannot be written: the virtual shell guards every `.git`, and the jail's mount is read-only.
  What the repository's config already names still runs, but inside the jail. A driver binary
  outside the bound dirs (for example `git-lfs` under `/home`) is not found, and git reports
  that.
- **`git status` index refresh.** `GIT_OPTIONAL_LOCKS=0` makes `status` skip it. The output is
  still correct; only the cached stat data stays stale.
- **Lock files.** They cannot be created (read-only). Writing commands fail cleanly with git's
  own `Unable to create '...lock': Read-only file system`.
- **A `.git` that is a file** (a worktree or submodule). The adapter reads `gitdir:` (absolute,
  or relative to the file) and the gitdir's `commondir`. Each one that resolves outside the
  project is bound read-only at its host path. A gitdir inside the project is reached through
  `/work`. Both are validated before binding:
  - the gitdir is bound only if it is a directory holding `HEAD`;
  - the commondir is bound only if it is a directory holding `objects/`.

  Otherwise nothing outside the project is bound, and git answers `not a git repository`.
  Without the check, a `.git` file saying `gitdir: /home/x/.ssh` would get that directory
  bound into the jail and readable with `diff --no-index`.
- **Alternates.** Objects reached through `objects/info/alternates` outside the project or the
  commondir are not bound, so such a repository reads as incomplete (missing objects). This is
  documented, not handled.
- **No repository.** `git` stays registered and git's own `fatal: not a git repository`
  answers. That is plain, and registration does not depend on the project. A repository above
  the project directory is not visible, by design.
- **Jail unavailable.** On the first call, `bwrap ... -- <git> --version` is probed once per
  run. If it fails, every call exits 126 with `git: not available on this host: <reason>; git
  needs Linux with bubblewrap (bwrap) and unprivileged user namespaces`. The reasons:
  - `bwrap` is not on the PATH;
  - `git` is not on the PATH;
  - bwrap's setup failed, quoting bwrap's own stderr line (typically userns refused, with the
    Ubuntu sysctl named).

  A later call whose jail setup fails also exits 126 with bwrap's message. There is never an
  unjailed fallback.
- **macOS and other systems.** The jail is compiled for Linux only (`cfg(target_os =
  "linux")`). Elsewhere `git` stays registered and every call exits 126 with `git: not
  available on this host: git runs only on Linux for now (this host is <os>)`. Nothing is
  spawned.
- **Working directory.** It must lie under `/work`, and it is the same path inside the jail.
  Elsewhere the command exits 128 with `fatal: git runs only on the project under /work`.
- **Timeout and cancellation.** The command uses `tokio::process` with `kill_on_drop`. When
  bashkit's timeout drops the future, bwrap is killed, and `--die-with-parent` takes git with
  it.

The model's arguments, stdin and exit code pass through as they are. Nothing of the virtual
shell's environment does. Output goes through the shell's usual budget.

### 4. The guard at any depth

`starts_with_git` becomes `has_git_component`: any `Normal` component equal to `.git`, ignoring
case. The check runs on the given path and on the host path with its parent's symlinks resolved,
exactly as today. This also refuses creating a `.git` anywhere, so a model cannot plant a gitdir
pointer for the jailed git to follow. Reads are unchanged.

The check is shaped as one function over the normalised path, `is_protected(path)`, run on
both forms of the path. The config change adds a second rule there: `lakeija.json` at the
project root, read-only. Whichever change merges second adds its rule next to the other.

### 5. Registration and prompt

`agent::run` registers these in order: `apply-patch`, `apply_patch`, `git`, the host's own
commands, then `finish` last. apply-patch (vertical 4) and git (vertical 6) are wired in
separate verticals, so the git track can ship apart. The host's commands therefore replace the run's commands of the
same name, and `finish` still wins over everything. The `git` command is built from
`project_dir`. Changes to the system prompt:

- One line becomes "No network and no host processes, except `git`".
- An `apply-patch` paragraph with a six-line example.
- The `.git` line becomes "`git` is the real git for reading history (log, diff, show, blame,
  status); `.git` is read-only and git writes are not allowed."

`RunSettings` and `ShellSettings` keep their fields.

### 6. Dev shell and CI

`flake.nix` adds `pkgs.bubblewrap` to the dev shell on Linux only
(`lib.optionals pkgs.stdenv.isLinux`), because the flake also serves Darwin, where bubblewrap
does not build. Ubuntu 24.04 restricts unprivileged user namespaces through
AppArmor, and GitHub runners do too, so CI runs `sudo sysctl -w
kernel.apparmor_restrict_unprivileged_userns=0` before the tests. The git tests need the jail and
fail loudly without it. They are not skipped quietly, so CI cannot pass without having tested
the confinement. They are `cfg(target_os = "linux")`. On other systems one test checks the
"runs only on Linux" answer instead.

## Test Seams

- **The shell port** (existing): `BashkitShell::new(ShellSettings { host_commands, .. })` on a
  `tempfile` project, driven with `shell.run(...)`. Every end-to-end test for both commands and
  the guard goes through it, with heredocs as a model writes them.
- **Pure apply-patch functions**: `parse(&str) -> Result<Patch, ParseError>` and the planner over
  an in-memory map of files. These are unit tests for the grammar, the leniency, the matching
  passes, CRLF and final newlines, and the error texts.
- **A failing-write seam**: the end-to-end rollback test uses a symlink into `.git`, which passes
  the name check and is refused by `GitGuardFs` at write time.
- **The git command's constructor**: `GitCommand::new(project_dir)`, plus a
  `#[doc(hidden)] with_programs(git, bwrap)` that lets the unavailable-host test name a missing
  `bwrap`.
- **Temp repositories**: made with the host's git in `tempfile` dirs, with a fixed author and
  date. The tests compare `.git` and the working tree by hashing every file before and after.
  The escape tests use a marker path in a host temp dir and a "secret" file in a temp dir
  standing in for home: the jail binds neither.
- **The agent loop** (existing): `run()` with `ScriptedModel`, to check that the prompt names
  the commands and that `apply-patch` works in a run.

## Risks / Trade-offs

- **[A jailed command still runs]** An alias, `-c`, or a filter the model chooses does execute.
  It does so inside the jail: it can read the project and system dirs, writes nothing, has no
  network or home, and is killed at the timeout. Hiding `sh` is not possible, because git's own
  closure holds it. Accepted, and said in the README.
- **[System dirs are readable inside the jail]** `/usr`, `/nix/store` and similar are readable.
  `/etc` is not bound beyond `ld.so.cache`. If a distribution's git needs more of `/etc`, the
  vertical adds the single file, never the directory.
- **[Portability]** No git on macOS, on hosts without userns, or on Ubuntu with the AppArmor
  default unless an admin allows userns for `bwrap`. Inside most containers (Docker's default
  seccomp profile, no userns) the jail cannot be set up either. → It says so plainly (exit 126
  and the reason), and the README names the requirement, the sysctl and the container limit.
- **[Alternates]** A repository whose `objects/info/alternates` points outside the project or
  the commondir reads as incomplete inside the jail. Documented in the README; no code.
- **[Stale index stat]** `status` without the index refresh is slower on a large tree. Accepted.
- **[bwrap version drift]** Only long-standing flags are used (`--unshare-all`,
  `--die-with-parent`, `--ro-bind-try`, `--clearenv`, all in bubblewrap 0.4 and later).
- **[First match wins in apply-patch]** A hunk whose context appears twice applies at the first
  place after the cursor. That is the same as Codex. An anchor narrows it. Accepted.
- **[Rollback is best effort]** A failure while restoring, such as a disk filling up, is
  reported with the list of files left changed. Rare, and recoverable with git.
- **[Conflict with the config change]** Both touch `HostCommand` and the prompt. → The changes
  here are additive: a default method, and new lines in the prompt.

## Open Questions

None left.

Settled:

- apply-patch: the `*** Begin Patch` envelope, `apply_patch` as a second name, and bashkit's
  `patch` left as it is (project orchestrator, 2026-12-09).
- Git confinement: option C, the bubblewrap jail with a hardened environment, read-only and Linux
  only for now (the operator, 2026-12-09).
- The escape acceptance reads "whatever git runs stays in the jail", as in the `git` spec
  (project orchestrator, 2026-12-09, for C).
