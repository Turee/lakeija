//! `apply-patch`, the command the model edits files with: a patch in the
//! `*** Begin Patch` envelope, applied to files under `/work` as a whole or
//! not at all.
//!
//! Three parts: a pure parser ([`parse`]), a pure matcher ([`apply_hunks`])
//! and the host command, which reads, plans, then writes through the shell's
//! files so the mounts and the `.git` guard apply.

use std::collections::HashSet;

use async_trait::async_trait;

use crate::shell::{
    CommandResult, FileKind, HostCommand, HostCommandOutput, HostContext, ShellFiles,
};

const HELP: &str = "\
apply-patch: edit files with a patch. Give the patch on stdin (a heredoc) or as the one argument.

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
Hunks are found by their context lines, not by line numbers; give 2-3 lines of context.
The whole patch is applied, or nothing is changed. For unified diffs use `patch`.
";

/// One file operation of a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

/// A line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HunkLine {
    Context(String),
    Remove(String),
    Add(String),
}

/// A hunk of an Update File operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hunk {
    anchor: Option<String>,
    lines: Vec<HunkLine>,
    at_end: bool,
}

impl Hunk {
    /// The lines the hunk expects to find: context and removed ones.
    fn expected(&self) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|line| match line {
                HunkLine::Context(text) | HunkLine::Remove(text) => Some(text.as_str()),
                HunkLine::Add(_) => None,
            })
            .collect()
    }
}

/// Why a patch does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParseError(String);

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const END_OF_FILE: &str = "*** End of File";

fn is_header(line: &str) -> bool {
    line == END
        || line.starts_with("*** Add File: ")
        || line.starts_with("*** Delete File: ")
        || line.starts_with("*** Update File: ")
}

/// Parse a patch. A missing `*** End Patch` at the end of the input is
/// tolerated.
pub(crate) fn parse(text: &str) -> Result<Vec<Op>, ParseError> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let first = lines.iter().position(|line| !line.trim().is_empty());
    if first.map(|i| lines[i].trim_end()) != Some(BEGIN) {
        return Err(ParseError(
            "the patch must start with `*** Begin Patch` (for unified diffs use `patch`; \
             `apply-patch --help` shows the format)"
                .into(),
        ));
    }
    let mut ops = Vec::new();
    let mut i = first.unwrap_or(0) + 1;
    while i < lines.len() {
        let line = lines[i].trim_end();
        if line == END {
            if lines[i + 1..].iter().any(|rest| !rest.trim().is_empty()) {
                return Err(at(i + 1, "text after `*** End Patch`"));
            }
            return Ok(ops);
        }
        if line.is_empty() && lines[i..].iter().all(|rest| rest.trim().is_empty()) {
            break;
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let (added, next) = parse_add(&lines, i + 1)?;
            ops.push(Op::Add {
                path: path.trim().to_owned(),
                lines: added,
            });
            i = next;
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            ops.push(Op::Delete {
                path: path.trim().to_owned(),
            });
            i += 1;
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            let (op, next) = parse_update(&lines, i + 1, path.trim())?;
            ops.push(op);
            i = next;
        } else {
            return Err(at(
                i + 1,
                &format!(
                    "expected `*** Add File: <path>`, `*** Delete File: <path>`, \
                     `*** Update File: <path>` or `*** End Patch`, found `{line}`"
                ),
            ));
        }
    }
    Ok(ops)
}

fn at(line_number: usize, what: &str) -> ParseError {
    ParseError(format!("patch line {line_number}: {what}"))
}

fn parse_add(lines: &[&str], mut i: usize) -> Result<(Vec<String>, usize), ParseError> {
    let mut added = Vec::new();
    while i < lines.len() {
        let line = lines[i];
        if let Some(text) = line.strip_prefix('+') {
            added.push(text.to_owned());
        } else if is_header(line.trim_end()) || (line.is_empty() && is_tail(lines, i)) {
            break;
        } else {
            return Err(at(
                i + 1,
                &format!("expected a line starting with `+` in Add File, found `{line}`"),
            ));
        }
        i += 1;
    }
    Ok((added, i))
}

/// Whether only blank lines remain from `i` on.
fn is_tail(lines: &[&str], i: usize) -> bool {
    lines[i..].iter().all(|line| line.trim().is_empty())
}

fn parse_update(lines: &[&str], mut i: usize, path: &str) -> Result<(Op, usize), ParseError> {
    let mut move_to = None;
    if let Some(target) = lines.get(i).and_then(|l| l.strip_prefix("*** Move to: ")) {
        move_to = Some(target.trim().to_owned());
        i += 1;
    }
    let mut hunks = Vec::new();
    let mut current: Option<Hunk> = None;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_end();
        if is_header(trimmed) || (line.is_empty() && is_tail(lines, i)) {
            break;
        }
        if trimmed == "@@" || trimmed.starts_with("@@ ") {
            hunks.extend(
                current
                    .take()
                    .map(|hunk| (hunk, i))
                    .map(check_hunk)
                    .transpose()?,
            );
            let anchor = trimmed[2..].trim();
            current = Some(Hunk {
                anchor: (!anchor.is_empty()).then(|| anchor.to_owned()),
                lines: Vec::new(),
                at_end: false,
            });
        } else if trimmed == END_OF_FILE {
            match current.as_mut() {
                Some(hunk) => hunk.at_end = true,
                None => return Err(at(i + 1, "`*** End of File` must follow a hunk")),
            }
        } else {
            // The first hunk may omit its `@@` line.
            let hunk = current.get_or_insert_with(|| Hunk {
                anchor: None,
                lines: Vec::new(),
                at_end: false,
            });
            hunk.lines.push(match line.chars().next() {
                None => HunkLine::Context(String::new()),
                Some(' ') => HunkLine::Context(line[1..].to_owned()),
                Some('-') => HunkLine::Remove(line[1..].to_owned()),
                Some('+') => HunkLine::Add(line[1..].to_owned()),
                Some(_) => {
                    return Err(at(
                        i + 1,
                        &format!(
                            "expected a hunk line starting with ` `, `-` or `+` (or `@@`), \
                             found `{line}`"
                        ),
                    ));
                }
            });
        }
        i += 1;
    }
    hunks.extend(
        current
            .take()
            .map(|hunk| (hunk, i))
            .map(check_hunk)
            .transpose()?,
    );
    if hunks.is_empty() && move_to.is_none() {
        return Err(at(
            i,
            &format!(
                "Update File `{path}` has no hunk (`@@`, then lines starting with ` `, `-` or `+`)"
            ),
        ));
    }
    Ok((
        Op::Update {
            path: path.to_owned(),
            move_to,
            hunks,
        },
        i,
    ))
}

fn check_hunk((hunk, next): (Hunk, usize)) -> Result<Hunk, ParseError> {
    if hunk.lines.is_empty() {
        return Err(at(next, "a hunk has no lines"));
    }
    Ok(hunk)
}

/// A hunk that could not be placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HunkError {
    /// 1-based number of the hunk among the file's hunks.
    pub number: usize,
    pub total: usize,
    pub message: String,
}

/// The three ways two lines match, loosest last.
fn same(pass: usize, a: &str, b: &str) -> bool {
    match pass {
        0 => a == b,
        1 => a.trim_end() == b.trim_end(),
        _ => a.trim() == b.trim(),
    }
}

fn find(lines: &[String], expected: &[&str], from: usize, at_end: bool) -> Option<usize> {
    let n = expected.len();
    if n > lines.len() {
        return None;
    }
    for pass in 0..3 {
        let fits = |i: usize| (0..n).all(|k| same(pass, &lines[i + k], expected[k]));
        if at_end && fits(lines.len() - n) && lines.len() - n >= from {
            return Some(lines.len() - n);
        }
        if let Some(i) = (from..=lines.len() - n).find(|&i| fits(i)) {
            return Some(i);
        }
    }
    None
}

/// Apply `hunks` to the text of a file. Lines are compared without their line
/// ending; a CRLF file stays CRLF and a missing final newline stays missing
/// unless the last line changes.
pub(crate) fn apply_hunks(text: &str, hunks: &[Hunk]) -> Result<String, HunkError> {
    let crlf = text.contains("\r\n");
    let had_final_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
        .collect();
    if had_final_newline || text.is_empty() {
        lines.pop();
    }
    let original_last = lines.last().cloned();

    let mut cursor = 0;
    for (index, hunk) in hunks.iter().enumerate() {
        let fail = |message: String| HunkError {
            number: index + 1,
            total: hunks.len(),
            message,
        };
        let mut start = cursor;
        if let Some(anchor) = &hunk.anchor {
            let found = (0..3)
                .find_map(|pass| (start..lines.len()).find(|&i| same(pass, &lines[i], anchor)));
            match found {
                Some(i) => start = i + 1,
                None => {
                    return Err(fail(format!(
                        "the anchor line `@@ {anchor}` was not found at or after line {}",
                        start + 1
                    )));
                }
            }
        }
        let expected = hunk.expected();
        let place = if expected.is_empty() {
            Some(if hunk.anchor.is_some() && !hunk.at_end {
                start
            } else {
                lines.len()
            })
        } else {
            find(&lines, &expected, start, hunk.at_end)
        };
        let Some(place) = place else {
            let quoted: String = expected.iter().map(|line| format!("  {line}\n")).collect();
            return Err(fail(format!(
                "did not match. These lines were expected, in this order:\n{quoted}"
            )));
        };
        let mut replacement = Vec::new();
        let mut at = place;
        for line in &hunk.lines {
            match line {
                HunkLine::Context(_) => {
                    replacement.push(lines[at].clone());
                    at += 1;
                }
                HunkLine::Remove(_) => at += 1,
                HunkLine::Add(text) => replacement.push(text.clone()),
            }
        }
        let new_len = replacement.len();
        lines.splice(place..at, replacement);
        cursor = place + new_len;
    }

    let final_newline =
        had_final_newline || text.is_empty() || lines.last() != original_last.as_ref();
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut result = lines.join(eol);
    if final_newline && !lines.is_empty() {
        result.push_str(eol);
    }
    Ok(result)
}

/// Why a path is refused.
fn resolve(cwd: &str, path: &str) -> Result<String, String> {
    let joined = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{cwd}/{path}")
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
    if parts.len() < 2 || parts[0] != "work" {
        return Err(format!(
            "{path}: only files under /work can be changed (the path is relative to the \
             working directory, {cwd})"
        ));
    }
    if parts.iter().any(|part| part.eq_ignore_ascii_case(".git")) {
        return Err(format!(
            "{path}: .git cannot be written; git history is read-only here"
        ));
    }
    Ok(format!("/{}", parts.join("/")))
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
        let patch = match (stdin.filter(|text| !text.trim().is_empty()), args) {
            (Some(text), []) => text,
            (None, [one]) => one.as_str(),
            (None, []) => {
                return CommandResult::error(format!("apply-patch: no patch given\n\n{HELP}"), 2)
                    .into();
            }
            _ => return fail("give the patch on stdin or as one argument, not both", 2),
        };
        let ops = match parse(patch) {
            Ok(ops) => ops,
            Err(ParseError(message)) => return fail(message, 2),
        };
        if ops.is_empty() {
            return fail("the patch has no file operations", 2);
        }
        match plan(&ctx, &ops).await {
            Ok((changes, report)) => match write_all(ctx.files(), changes).await {
                Ok(()) => CommandResult::ok(report).into(),
                Err(message) => fail(message, 1),
            },
            Err(message) => fail(message, 1),
        }
    }
}

/// Check the whole patch against the files and work out every write. The
/// report lists the files as `A|M|D path`.
async fn plan(ctx: &HostContext<'_>, ops: &[Op]) -> Result<(Vec<Change>, String), String> {
    let files = ctx.files();
    let cwd = ctx.cwd();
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
            Op::Add { path, .. } | Op::Delete { path } => (path, None),
            Op::Update { path, move_to, .. } => (path, move_to.as_ref()),
        };
        let from = resolve(cwd, path)?;
        name(path, &from)?;
        let to = match extra {
            Some(target) => {
                let to = resolve(cwd, target)?;
                name(target, &to)?;
                Some(to)
            }
            None => None,
        };
        resolved.push((from, to));
    }

    let mut changes = Vec::new();
    let mut report = String::from("Success. Updated the following files:\n");
    for (op, (from, to)) in ops.iter().zip(resolved) {
        match op {
            Op::Add { path, lines } => {
                if files.kind(&from).await.is_some() {
                    return Err(format!(
                        "{path} already exists; to change it use `*** Update File: {path}` \
                         (or delete it first). Nothing was changed."
                    ));
                }
                let mut text = lines.join("\n");
                if !lines.is_empty() {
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
            Op::Update {
                path,
                move_to,
                hunks,
            } => {
                if files.kind(&from).await != Some(FileKind::File) {
                    return Err(format!(
                        "{path} does not exist (or is not a file), so it cannot be updated; \
                         to create it use `*** Add File: {path}`. Nothing was changed."
                    ));
                }
                let bytes = files
                    .read(&from)
                    .await
                    .map_err(|error| format!("cannot read {path}: {error}"))?;
                let text = String::from_utf8(bytes)
                    .map_err(|_| format!("{path} is not valid UTF-8 text and cannot be patched"))?;
                let updated = apply_hunks(&text, hunks).map_err(|error| {
                    format!(
                        "{path}: hunk {} of {} {}Read the file with cat, copy the lines \
                         exactly, and try again. Nothing was changed.",
                        error.number, error.total, error.message
                    )
                })?;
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
                            bytes: updated.into_bytes(),
                            new: true,
                        });
                        changes.push(Change::Remove { path: from.clone() });
                        shown.clone()
                    }
                    _ => {
                        changes.push(Change::Write {
                            path: from.clone(),
                            bytes: updated.into_bytes(),
                            new: false,
                        });
                        path.clone()
                    }
                };
                report.push_str(&format!("M {shown}\n"));
            }
        }
    }
    Ok((changes, report))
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

    fn hunks(patch: &str) -> Vec<Hunk> {
        match parse(&format!(
            "*** Begin Patch\n*** Update File: f\n{patch}*** End Patch\n"
        ))
        .unwrap()
        .remove(0)
        {
            Op::Update { hunks, .. } => hunks,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_first_hunk_may_omit_its_marker() {
        let result = apply_hunks("a\nb\n", &hunks("-a\n+A\n"));
        assert_eq!(result.unwrap(), "A\nb\n");
    }

    #[test]
    fn adding_after_the_last_line_adds_the_final_newline() {
        let result = apply_hunks("a\nb", &hunks("@@\n b\n+c\n"));
        assert_eq!(result.unwrap(), "a\nb\nc\n");
    }

    #[test]
    fn hunk_errors_carry_their_number() {
        let error = apply_hunks("a\n", &hunks("@@\n-a\n+b\n@@\n-zzz\n+y\n")).unwrap_err();
        assert_eq!((error.number, error.total), (2, 2));
        assert!(error.message.contains("zzz"));
    }

    #[test]
    fn parse_rejects_text_that_is_not_a_patch() {
        assert!(parse("--- a/x\n+++ b/x\n").is_err());
        assert!(parse("*** Begin Patch\n*** Update File: f\n*** End Patch\n").is_err());
    }

    #[test]
    fn paths_resolve_against_the_working_directory() {
        assert_eq!(resolve("/work/src", "x.txt").unwrap(), "/work/src/x.txt");
        assert_eq!(resolve("/work/src", "../y").unwrap(), "/work/y");
        assert!(resolve("/work", "../y").is_err());
        assert!(resolve("/work", "/work").is_err());
        assert!(resolve("/work", "a/.GIT/b").unwrap_err().contains(".git"));
    }
}
