//! `apply-patch`, the command the model edits files with: a git diff, or a
//! patch in the `*** Begin Patch` envelope, applied to files under `/work`
//! as a whole or not at all.
//!
//! Four parts: two pure parsers (`diff` for git diffs, `envelope` for the
//! envelope) that produce one list of file operations, a pure matcher
//! (`matcher`) that places hunks and applies them, and the host command,
//! which reads, plans, then writes through the shell's files so the mounts
//! and the `.git` guard apply.

mod diff;
mod envelope;
mod matcher;

use std::collections::HashSet;

use async_trait::async_trait;

use crate::shell::{
    CommandResult, FileKind, HostCommand, HostCommandOutput, HostContext, ShellFiles,
};

const HELP: &str = "\
apply-patch: edit files with a patch. Give the patch on stdin (a heredoc), as a file, or as the one argument.

A git diff, as `git diff` prints it. Line numbers may be approximate. Example:

diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,3 @@
 a line of context
-the line to remove
+the line to add
 more context
diff --git a/new.txt b/new.txt
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+a new file
diff --git a/old.txt b/old.txt
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-the deleted file's lines

The second format is this envelope:

*** Begin Patch
*** Add File: path/new.txt
+every new line starts with +
*** Delete File: path/old.txt
*** Update File: path/file.rs
*** Move to: path/renamed.rs          (optional)
@@ fn name() {                         (optional anchor: a line before the change)
 a line of context starts with a space
-a line to remove starts with -
+a line to add starts with +
*** End Patch

Paths are relative to the working directory, or absolute, and must be under /work.
Hunks are found by their context lines; line numbers are only a hint. Give 2-3 lines of context.
The whole patch is applied, or nothing is changed. --check checks a patch without writing.
";

const NO_PATCH: &str = "\
no patch found in the input. A git diff looks like this:

--- a/<path>
+++ b/<path>
@@ -1,3 +1,3 @@
 a line of context
-the line to remove
+the line to add
 more context

Give it on stdin with a heredoc (apply-patch <<'EOF' ... EOF), as a file, or as the one argument. \
`apply-patch --help` shows more, with adding and deleting files.
";

/// One file operation of a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Add {
        path: String,
        lines: Vec<String>,
        /// Whether the new file ends in a newline (when it has lines).
        final_newline: bool,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
    },
    /// A git diff that only changes a file's mode, which the virtual file
    /// system does not keep.
    ModeOnly {
        path: String,
    },
}

/// A line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HunkLine {
    Context(String),
    Remove(String),
    Add(String),
}

/// Where a git diff says a hunk starts in the file before the patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hint {
    /// The `l` of `@@ -l,s`: 1-based, or the line after which a hunk without
    /// context and removed lines inserts.
    pub old_start: usize,
}

/// A git diff's `\ No newline at end of file` markers of one hunk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct NoNewline {
    /// The file before the patch ends without a newline after the hunk.
    pub old: bool,
    /// The file after the patch does.
    pub new: bool,
}

/// A hunk of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hunk {
    /// The envelope's `@@ <anchor>`: a line before the hunk.
    pub anchor: Option<String>,
    pub lines: Vec<HunkLine>,
    /// The envelope's `*** End of File`.
    pub at_end: bool,
    /// The git diff's line numbers; `None` for the envelope and a bare `@@`.
    pub hint: Option<Hint>,
    /// The git diff's `@@` line, for messages.
    pub header: Option<String>,
    /// `Some` for every hunk of a git diff.
    pub no_newline: Option<NoNewline>,
    /// Whether added lines carry their own line ending: a trailing `\r`
    /// means CRLF, none means LF.
    pub endings: bool,
}

impl Hunk {
    /// An empty hunk placed after the previous one, as the envelope's are.
    pub(crate) fn sequential(anchor: Option<String>) -> Self {
        Self {
            anchor,
            lines: Vec::new(),
            at_end: false,
            hint: None,
            header: None,
            no_newline: None,
            endings: false,
        }
    }

    /// The lines the hunk expects to find: context and removed ones.
    pub(crate) fn expected(&self) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                HunkLine::Context(text) | HunkLine::Remove(text) => Some(text.as_str()),
                HunkLine::Add(_) => None,
            })
            .collect()
    }
}

/// Why a patch cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PatchError {
    /// It does not parse (exit 2).
    Parse(String),
    /// It asks for something apply-patch does not do (exit 1).
    Refused(String),
    /// The input holds no patch (exit 1).
    NoPatch,
}

/// The format of a patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchFormat {
    /// A git diff, or a plain `diff -u`.
    GitDiff,
    /// The `*** Begin Patch` envelope.
    Envelope,
    /// The input holds no patch.
    None,
}

impl PatchFormat {
    /// The format's name: `git-diff`, `envelope` or `none`.
    pub fn as_str(self) -> &'static str {
        match self {
            PatchFormat::GitDiff => "git-diff",
            PatchFormat::Envelope => "envelope",
            PatchFormat::None => "none",
        }
    }
}

/// What a patch is, as apply-patch reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchInfo {
    /// The format the patch is read in.
    pub format: PatchFormat,
    /// The files the patch names, as absolute normalised paths, in order and
    /// once each. Empty when a git diff does not parse.
    pub files: Vec<String>,
}

fn detect(text: &str) -> PatchFormat {
    let first = text.lines().find(|line| !line.trim().is_empty());
    match first {
        Some(line) if line.trim_end() == envelope::BEGIN => PatchFormat::Envelope,
        _ => PatchFormat::GitDiff,
    }
}

/// Read a patch in either format.
fn parse(text: &str) -> (PatchFormat, Result<Vec<Op>, PatchError>) {
    match detect(text) {
        PatchFormat::Envelope => {
            let ops = envelope::parse(text).and_then(|ops| {
                if ops.is_empty() {
                    Err(PatchError::Parse("the patch has no file operations".into()))
                } else {
                    Ok(ops)
                }
            });
            (PatchFormat::Envelope, ops)
        }
        _ => match diff::parse(text) {
            Err(PatchError::NoPatch) => (PatchFormat::None, Err(PatchError::NoPatch)),
            ops => (PatchFormat::GitDiff, ops),
        },
    }
}

/// The format of `patch` and the files it names, made absolute against
/// `base` (such as the shell's working directory). Only parses; reads no
/// file.
pub fn inspect(patch: &str, base: &str) -> PatchInfo {
    let (format, ops) = parse(patch);
    let named: Vec<String> = match (&ops, format) {
        (Ok(ops), _) => ops
            .iter()
            .flat_map(|op| match op {
                Op::Add { path, .. } | Op::Delete { path } | Op::ModeOnly { path } => {
                    vec![path.clone()]
                }
                Op::Update { path, move_to, .. } => std::iter::once(path.clone())
                    .chain(move_to.clone())
                    .collect(),
            })
            .collect(),
        (Err(_), PatchFormat::Envelope) => envelope::named_paths(patch),
        (Err(_), _) => Vec::new(),
    };
    let mut files = Vec::new();
    for path in named {
        let file = normalise(base, &path);
        if !files.contains(&file) {
            files.push(file);
        }
    }
    PatchInfo { format, files }
}

/// `path` made absolute against `base`, with `.` and `..` resolved.
fn normalise(base: &str, path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{base}/{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Why a path is refused.
fn resolve(base: &str, path: &str) -> Result<String, String> {
    let resolved = normalise(base, path);
    let parts: Vec<&str> = resolved.split('/').skip(1).collect();
    if parts.len() < 2 || parts[0] != "work" {
        return Err(format!(
            "{path}: only files under /work can be changed (the path is relative to the \
             working directory, {base})"
        ));
    }
    if parts.iter().any(|part| part.eq_ignore_ascii_case(".git")) {
        return Err(format!(
            "{path}: .git cannot be written; git history is read-only here"
        ));
    }
    Ok(resolved)
}

/// What is to be written for one file of the patch.
enum Change {
    Write {
        path: String,
        bytes: Vec<u8>,
        new: bool,
    },
    Remove {
        path: String,
    },
}

/// What to do to take a step back.
enum Undo {
    Restore(String, Vec<u8>),
    Remove(String),
}

fn fail(message: impl std::fmt::Display, exit_code: i32) -> HostCommandOutput {
    CommandResult::error(format!("apply-patch: {message}\n"), exit_code).into()
}

/// The `apply-patch` host command, under the name `name`.
pub struct ApplyPatch {
    name: &'static str,
}

impl ApplyPatch {
    /// The command under `name`: `apply-patch`, or its second name
    /// `apply_patch`.
    pub fn new(name: &'static str) -> Self {
        Self { name }
    }
}

#[async_trait]
impl HostCommand for ApplyPatch {
    fn name(&self) -> &str {
        self.name
    }

    async fn run(&self, _args: &[String], _stdin: Option<&str>) -> HostCommandOutput {
        fail("this command needs the shell's files", 1)
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        if args.iter().any(|arg| arg == "--help" || arg == "-h") {
            return CommandResult::ok(HELP).into();
        }
        let check = args.iter().any(|arg| arg == "--check");
        let args: Vec<&String> = args.iter().filter(|arg| *arg != "--check").collect();
        let stdin = stdin.filter(|text| !text.trim().is_empty());
        let patch = match (stdin, args.as_slice()) {
            (Some(text), []) => text.to_owned(),
            (None, []) => String::new(),
            (None, [one]) if one.contains('\n') || one.trim().is_empty() => (*one).clone(),
            (None, [file]) => {
                let path = normalise(ctx.cwd(), file);
                match ctx.files().read(&path).await {
                    Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Err(error) => {
                        return fail(
                            format!(
                                "cannot read the patch file {file} ({error}); a patch is given \
                                 on stdin (a heredoc), as a file, or as the one argument"
                            ),
                            2,
                        );
                    }
                }
            }
            _ => {
                return fail(
                    "give one patch: on stdin, as a file, or as the one argument, not more",
                    2,
                );
            }
        };
        let (format, ops) = parse(&patch);
        let ops = match ops {
            Ok(ops) => ops,
            Err(PatchError::Parse(message)) => return fail(message, 2),
            Err(PatchError::Refused(message)) => return fail(message, 1),
            Err(PatchError::NoPatch) => return fail(NO_PATCH.trim_end(), 1),
        };
        let Planned {
            changes,
            report,
            fuzzy,
        } = match plan(ctx.files(), ctx.cwd(), format, &ops).await {
            Ok(planned) => planned,
            Err(message) => return fail(message, 1),
        };
        let fuzzy: String = fuzzy.iter().map(|line| format!("{line}\n")).collect();
        if check {
            return CommandResult::ok(format!(
                "Check only: the patch applies; nothing was written. It would update the \
                 following files:\n{report}{fuzzy}"
            ))
            .into();
        }
        match write_all(ctx.files(), changes).await {
            Ok(()) => CommandResult::ok(format!(
                "Success. Updated the following files:\n{report}{fuzzy}"
            ))
            .into(),
            Err(message) => fail(message, 1),
        }
    }
}

/// The options `git apply` takes, for the message that refuses another.
const GIT_APPLY_OPTIONS: &str = "--check, -v/--verbose, -p1, --recount, --unidiff-zero, \
--whitespace=<any>, --ignore-whitespace, --ignore-space-change";

/// `git apply`: the same engine as `apply-patch`, with git's options, wording
/// and exit codes. Patch paths are relative to `/work`; patch files are
/// relative to the working directory. Several patches are applied together.
pub(crate) async fn git_apply(
    ctx: HostContext<'_>,
    args: &[String],
    stdin: Option<&str>,
) -> CommandResult {
    fn err(message: impl std::fmt::Display, exit_code: i32) -> CommandResult {
        CommandResult::error(format!("error: {message}\n"), exit_code)
    }
    if !(ctx.cwd() == "/work" || ctx.cwd().starts_with("/work/")) {
        return CommandResult::error("fatal: git runs only on the project under /work\n", 128);
    }
    let mut check = false;
    let mut verbose = false;
    let mut inputs: Vec<&str> = Vec::new();
    let mut options_done = false;
    for arg in args {
        let arg = arg.as_str();
        if options_done || arg == "-" || !arg.starts_with('-') {
            inputs.push(arg);
            continue;
        }
        match arg {
            "--" => options_done = true,
            "--check" => check = true,
            "-v" | "--verbose" => verbose = true,
            "-p1"
            | "--recount"
            | "--unidiff-zero"
            | "--ignore-whitespace"
            | "--ignore-space-change" => {}
            _ if arg.starts_with("--whitespace=") => {}
            _ => {
                return CommandResult::error(
                    format!(
                        "error: unsupported option `{arg}`; git apply here takes: \
                         {GIT_APPLY_OPTIONS}\n"
                    ),
                    129,
                );
            }
        }
    }
    let mut texts: Vec<(String, String)> = Vec::new();
    if inputs.is_empty() || inputs == ["-"] {
        texts.push(("<stdin>".into(), stdin.unwrap_or("").to_owned()));
    } else {
        for file in inputs {
            if file == "-" {
                texts.push(("<stdin>".into(), stdin.unwrap_or("").to_owned()));
                continue;
            }
            let path = normalise(ctx.cwd(), file);
            match ctx.files().read(&path).await {
                Ok(bytes) => texts.push((
                    file.to_owned(),
                    String::from_utf8_lossy(&bytes).into_owned(),
                )),
                Err(error) => return err(format!("can't open patch '{file}': {error}"), 128),
            }
        }
    }
    let mut all_ops = Vec::new();
    let mut format = PatchFormat::GitDiff;
    for (name, text) in &texts {
        let (found, ops) = parse(text);
        match ops {
            Ok(ops) => {
                format = found;
                all_ops.extend(ops);
            }
            Err(PatchError::Parse(message)) => return err(format!("{name}: {message}"), 128),
            Err(PatchError::Refused(message)) => return err(format!("{name}: {message}"), 1),
            Err(PatchError::NoPatch) => {
                return err(format!("{name}: {}", NO_PATCH.trim_end()), 128);
            }
        }
    }
    let planned = match plan(ctx.files(), "/work", format, &all_ops).await {
        Ok(planned) => planned,
        Err(message) => return err(message, 1),
    };
    let Planned {
        changes,
        report,
        fuzzy,
    } = planned;
    if !check && let Err(message) = write_all(ctx.files(), changes).await {
        return err(message, 1);
    }
    CommandResult {
        stdout: if verbose { report } else { String::new() },
        stderr: fuzzy
            .iter()
            .map(|line| format!("warning: {line}\n"))
            .collect(),
        exit_code: 0,
    }
}

/// How the planner's messages name an operation, in the patch's own format.
struct Wording {
    envelope: bool,
}

impl Wording {
    fn add(&self, path: &str) -> String {
        if self.envelope {
            format!("`*** Add File: {path}`")
        } else {
            format!("a file diff with `--- /dev/null` and `+++ b/{path}`")
        }
    }

    fn update(&self, path: &str) -> String {
        if self.envelope {
            format!("`*** Update File: {path}`")
        } else {
            format!("`--- a/{path}` and `+++ b/{path}`")
        }
    }
}

/// A patch checked against the files, ready to write.
struct Planned {
    changes: Vec<Change>,
    /// The files, one `A|M|D path` line each.
    report: String,
    /// For each hunk placed only with one context line off:
    /// `fuzzy <path> hunk <n> of <m>: <what was tolerated>`.
    fuzzy: Vec<String>,
}

/// Check the whole patch against the files and work out every write. Paths
/// are relative to `base`.
async fn plan(
    files: &dyn ShellFiles,
    base: &str,
    format: PatchFormat,
    ops: &[Op],
) -> Result<Planned, String> {
    let wording = Wording {
        envelope: format == PatchFormat::Envelope,
    };
    let mut named: HashSet<String> = HashSet::new();
    let mut name = |shown: &str, path: &str| -> Result<(), String> {
        if named.insert(path.to_owned()) {
            Ok(())
        } else {
            Err(format!(
                "{shown} is named twice in the patch; combine the operations on one file"
            ))
        }
    };
    let mut resolved = Vec::new();
    for op in ops {
        let (path, extra) = match op {
            Op::Add { path, .. } | Op::Delete { path } | Op::ModeOnly { path } => (path, None),
            Op::Update { path, move_to, .. } => (path, move_to.as_ref()),
        };
        let from = resolve(base, path)?;
        name(path, &from)?;
        let to = match extra {
            Some(target) => {
                let to = resolve(base, target)?;
                name(target, &to)?;
                Some(to)
            }
            None => None,
        };
        resolved.push((from, to));
    }

    let mut changes = Vec::new();
    let mut report = String::new();
    let mut fuzzy = Vec::new();
    for (op, (from, to)) in ops.iter().zip(resolved) {
        match op {
            Op::Add {
                path,
                lines,
                final_newline,
            } => {
                if files.kind(&from).await.is_some() {
                    return Err(format!(
                        "{path} already exists; to change it use {} (or delete it first). \
                         Nothing was changed.",
                        wording.update(path)
                    ));
                }
                let mut text = lines.join("\n");
                if !lines.is_empty() && *final_newline {
                    text.push('\n');
                }
                changes.push(Change::Write {
                    path: from,
                    bytes: text.into_bytes(),
                    new: true,
                });
                report.push_str(&format!("A {path}\n"));
            }
            Op::Delete { path } => {
                match files.kind(&from).await {
                    Some(FileKind::File) => {}
                    Some(FileKind::Dir) => {
                        return Err(format!(
                            "{path} is a directory; only files can be deleted. Nothing was changed."
                        ));
                    }
                    None => {
                        return Err(format!(
                            "{path} does not exist, so it cannot be deleted. Nothing was changed."
                        ));
                    }
                }
                changes.push(Change::Remove { path: from });
                report.push_str(&format!("D {path}\n"));
            }
            Op::ModeOnly { path } => {
                if files.kind(&from).await != Some(FileKind::File) {
                    return Err(format!(
                        "{path} does not exist (or is not a file), so its mode cannot change. \
                         Nothing was changed."
                    ));
                }
                report.push_str(&format!("M {path} (mode ignored)\n"));
            }
            Op::Update {
                path,
                move_to,
                hunks,
            } => {
                if files.kind(&from).await != Some(FileKind::File) {
                    return Err(format!(
                        "{path} does not exist (or is not a file), so it cannot be updated; \
                         to create it use {}. Nothing was changed.",
                        wording.add(path)
                    ));
                }
                let bytes = files
                    .read(&from)
                    .await
                    .map_err(|error| format!("cannot read {path}: {error}"))?;
                // A pure rename moves the bytes as they are.
                let updated = if hunks.is_empty() {
                    bytes
                } else {
                    let text = String::from_utf8(bytes).map_err(|_| {
                        format!("{path} is not valid UTF-8 text and cannot be patched")
                    })?;
                    let applied =
                        matcher::apply_hunks(&text, hunks).map_err(|error| error.describe(path))?;
                    fuzzy.extend(
                        applied
                            .fuzzy
                            .iter()
                            .map(|note| format!("fuzzy {path} {note}")),
                    );
                    applied.text.into_bytes()
                };
                let shown = match (move_to, &to) {
                    (Some(shown), Some(target)) => {
                        if files.kind(target).await.is_some() {
                            return Err(format!(
                                "{shown} already exists, so {path} cannot be moved there. \
                                 Nothing was changed."
                            ));
                        }
                        changes.push(Change::Write {
                            path: target.clone(),
                            bytes: updated,
                            new: true,
                        });
                        changes.push(Change::Remove { path: from.clone() });
                        shown.clone()
                    }
                    _ => {
                        changes.push(Change::Write {
                            path: from.clone(),
                            bytes: updated,
                            new: false,
                        });
                        path.clone()
                    }
                };
                report.push_str(&format!("M {shown}\n"));
            }
        }
    }
    Ok(Planned {
        changes,
        report,
        fuzzy,
    })
}

/// Write the changes in order. When one fails, take back the ones already
/// done and say what failed.
async fn write_all(files: &dyn ShellFiles, changes: Vec<Change>) -> Result<(), String> {
    let mut undo: Vec<Undo> = Vec::new();
    let mut made_dirs: Vec<String> = Vec::new();
    for change in changes {
        let step: Result<(), String> = async {
            match &change {
                Change::Write { path, bytes, new } => {
                    if *new {
                        for dir in missing_dirs(files, path).await {
                            files
                                .create_dir_all(&dir)
                                .await
                                .map_err(|e| format!("cannot create {dir}: {e}"))?;
                            made_dirs.push(dir);
                        }
                        undo.push(Undo::Remove(path.clone()));
                    } else {
                        let old = files
                            .read(path)
                            .await
                            .map_err(|e| format!("cannot read {path}: {e}"))?;
                        undo.push(Undo::Restore(path.clone(), old));
                    }
                    files
                        .write(path, bytes)
                        .await
                        .map_err(|e| format!("cannot write {path}: {e}"))
                }
                Change::Remove { path } => {
                    let old = files
                        .read(path)
                        .await
                        .map_err(|e| format!("cannot read {path}: {e}"))?;
                    undo.push(Undo::Restore(path.clone(), old));
                    files
                        .remove(path)
                        .await
                        .map_err(|e| format!("cannot remove {path}: {e}"))
                }
            }
        }
        .await;
        if let Err(message) = step {
            let stuck = roll_back(files, undo, made_dirs).await;
            return Err(if stuck.is_empty() {
                format!("{message}. Nothing was changed; every earlier write was undone.")
            } else {
                format!(
                    "{message}. Undoing the earlier writes also failed; these files are \
                     left changed: {}",
                    stuck.join(", ")
                )
            });
        }
    }
    Ok(())
}

/// The directories above `path` that do not exist yet, outermost first.
async fn missing_dirs(files: &dyn ShellFiles, path: &str) -> Vec<String> {
    let mut missing = Vec::new();
    let mut dir = path.rsplit_once('/').map(|(dir, _)| dir.to_owned());
    while let Some(current) = dir {
        if current.is_empty() || files.kind(&current).await.is_some() {
            break;
        }
        dir = current.rsplit_once('/').map(|(dir, _)| dir.to_owned());
        missing.push(current);
    }
    missing.reverse();
    missing
}

/// Undo the writes, newest first, then the directories made. Returns the
/// paths that could not be put back.
async fn roll_back(files: &dyn ShellFiles, undo: Vec<Undo>, made_dirs: Vec<String>) -> Vec<String> {
    let mut stuck = Vec::new();
    for step in undo.into_iter().rev() {
        match step {
            Undo::Restore(path, bytes) => {
                if files.write(&path, &bytes).await.is_err() {
                    stuck.push(path);
                }
            }
            Undo::Remove(path) => {
                if files.kind(&path).await.is_some() && files.remove(&path).await.is_err() {
                    stuck.push(path);
                }
            }
        }
    }
    for dir in made_dirs.into_iter().rev() {
        // Best effort: a directory that is not empty stays.
        let _ = files.remove(&dir).await;
    }
    stuck
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_resolve_against_the_base() {
        assert_eq!(resolve("/work/src", "x.txt").unwrap(), "/work/src/x.txt");
        assert_eq!(resolve("/work/src", "../y").unwrap(), "/work/y");
        assert!(resolve("/work", "../y").is_err());
        assert!(resolve("/work", "/work").is_err());
        assert!(resolve("/work", "a/.GIT/b").unwrap_err().contains(".git"));
    }

    #[test]
    fn the_format_comes_from_the_first_line() {
        assert_eq!(detect("\n*** Begin Patch\n"), PatchFormat::Envelope);
        assert_eq!(detect("--- a/x\n+++ b/x\n"), PatchFormat::GitDiff);
        assert_eq!(detect("hello"), PatchFormat::GitDiff);
    }

    #[test]
    fn inspect_names_formats_and_files() {
        let diff = "diff --git a/a.txt b/b.txt\nsimilarity index 90%\nrename from a.txt\n\
                    rename to b.txt\n--- a/a.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-x\n+y\n\
                    --- /dev/null\n+++ b/../n.txt\n@@ -0,0 +1 @@\n+n\n";
        assert_eq!(
            inspect(diff, "/work/src"),
            PatchInfo {
                format: PatchFormat::GitDiff,
                files: vec![
                    "/work/src/a.txt".into(),
                    "/work/src/b.txt".into(),
                    "/work/n.txt".into()
                ],
            }
        );
        let envelope = "*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+y\n*** End Patch\n";
        assert_eq!(
            inspect(envelope, "/work"),
            PatchInfo {
                format: PatchFormat::Envelope,
                files: vec!["/work/a.txt".into()],
            }
        );
        // An envelope that does not parse still names its files.
        let broken = "*** Begin Patch\n*** Update File: a.txt\nbad\n";
        assert_eq!(inspect(broken, "/work").files, ["/work/a.txt"]);
        assert_eq!(
            inspect("just words", "/work"),
            PatchInfo {
                format: PatchFormat::None,
                files: vec![],
            }
        );
    }
}
