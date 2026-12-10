//! What an attempt measures beyond the run itself: command counts and
//! failures from the transcript, and patch calls from a recording wrapper.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lakeija_agent::apply_patch::inspect;
use lakeija_agent::model::{Message, ToolArguments};
use lakeija_agent::shell::{HostCommand, HostCommandOutput, HostContext};
use lakeija_agent::{ApplyPatch, GitCommand};
use serde::{Deserialize, Serialize};

/// The longest stderr line a record keeps.
const LINE_MAX: usize = 200;

/// One failed `bash` call: the command's first word and the first line of its
/// stderr.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFailure {
    pub command: String,
    pub stderr: String,
}

/// The counts taken from a transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandStats {
    pub commands: u32,
    pub failed: u32,
    pub not_found: u32,
    pub failures: Vec<CommandFailure>,
}

fn cut_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    match line.char_indices().nth(LINE_MAX) {
        Some((at, _)) => line[..at].to_owned(),
        None => line.to_owned(),
    }
}

/// The exit code and the first stderr line of a `bash` tool result, as the
/// agent loop writes it: stdout, then `[stderr]` and stderr, then `[exit N]`.
/// `None` when the result has no exit marker (the call was refused).
fn parse_result(content: &str) -> Option<(i32, String)> {
    let last = content.lines().last()?;
    let code = last
        .strip_prefix("[exit ")?
        .strip_suffix(']')?
        .parse::<i32>()
        .ok()?;
    let stderr = content
        .split_once("[stderr]\n")
        .map(|(_, rest)| cut_line(rest))
        .unwrap_or_default();
    Some((code, stderr))
}

/// Count the `bash` calls of a transcript, the ones that exited non-zero, and
/// the ones that were not found.
pub fn command_stats(transcript: &[Message]) -> CommandStats {
    let mut stats = CommandStats::default();
    let mut calls: Vec<(String, String)> = Vec::new();
    for message in transcript {
        match message {
            Message::Assistant { tool_calls, .. } => {
                for call in tool_calls.iter().filter(|call| call.name == "bash") {
                    let command = match &call.arguments {
                        ToolArguments::Json(json) => {
                            json["command"].as_str().unwrap_or_default().to_owned()
                        }
                        ToolArguments::Invalid(_) => String::new(),
                    };
                    calls.push((call.id.clone(), command));
                }
            }
            Message::Tool { call_id, content } => {
                let Some(at) = calls.iter().position(|(id, _)| id == call_id) else {
                    continue;
                };
                let (_, command) = calls.remove(at);
                stats.commands += 1;
                let Some((code, stderr)) = parse_result(content) else {
                    continue;
                };
                let missing = code == 127 || stderr.contains("not found");
                if missing {
                    stats.not_found += 1;
                }
                if code != 0 {
                    stats.failed += 1;
                    stats.failures.push(CommandFailure {
                        command: command.split_whitespace().next().unwrap_or("").to_owned(),
                        stderr,
                    });
                }
            }
            _ => {}
        }
    }
    stats
}

/// The patch calls of a transcript and the ones that failed, from the
/// commands alone: a `bash` call whose command starts with `apply-patch`,
/// `apply_patch` or `git apply`, failed when its exit code is not 0. This is
/// all the `parent` arm can see of lakeija's patches.
pub fn patch_call_stats(transcript: &[Message]) -> (u32, u32) {
    // `word` and then the end, a space or an operator: `apply-patch<<EOF`
    // is a call, `apply-patches` is not.
    fn word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
        text.strip_prefix(word)
            .filter(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_'))
    }
    let is_patch = |command: &str| {
        let command = command.trim_start();
        word(command, "apply-patch").is_some()
            || word(command, "apply_patch").is_some()
            || word(command, "git")
                .filter(|rest| rest.starts_with(char::is_whitespace))
                .and_then(|rest| word(rest.trim_start(), "apply"))
                .is_some()
    };
    let (mut calls, mut failed) = (0, 0);
    let mut pending: Vec<String> = Vec::new();
    for message in transcript {
        match message {
            Message::Assistant { tool_calls, .. } => {
                for call in tool_calls.iter().filter(|call| call.name == "bash") {
                    let command = match &call.arguments {
                        ToolArguments::Json(json) => json["command"].as_str().unwrap_or_default(),
                        ToolArguments::Invalid(_) => "",
                    };
                    if is_patch(command) {
                        pending.push(call.id.clone());
                    }
                }
            }
            Message::Tool { call_id, content } => {
                let Some(at) = pending.iter().position(|id| id == call_id) else {
                    continue;
                };
                pending.remove(at);
                calls += 1;
                // A refused call has no exit code: it did not run, and did
                // not fail as a patch.
                if parse_result(content).is_some_and(|(code, _)| code != 0) {
                    failed += 1;
                }
            }
            _ => {}
        }
    }
    (calls, failed)
}

/// One call of `apply-patch`, `apply_patch` or `git apply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchCall {
    pub exit_code: i32,
    /// The first line of stderr, for a failure.
    pub stderr: String,
    /// The files the patch named, as absolute normalised paths.
    pub files: Vec<String>,
    /// The patch's format: `git-diff`, `envelope` or `none`.
    pub format: String,
    /// The command the call went through: `apply-patch`, `apply_patch` or
    /// `git apply`.
    pub via: String,
    /// The `fuzzy` lines of the call's report.
    pub fuzzy: u32,
}

/// The counts of one patch format, or of all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatStats {
    #[serde(default)]
    pub calls: u32,
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub recoveries: u32,
    #[serde(default)]
    pub fuzzy: u32,
}

/// One patch call as an attempt's record keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchRecord {
    pub format: String,
    pub via: String,
    pub exit_code: i32,
    #[serde(default)]
    pub fuzzy: u32,
}

/// The patch calls of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchStats {
    pub calls: u32,
    pub failures: u32,
    pub recoveries: u32,
    pub fuzzy: u32,
    /// The first stderr line of each failure.
    pub failure_lines: Vec<String>,
    /// The same counts per format name.
    pub by_format: BTreeMap<String, FormatStats>,
}

/// Where a run's patch calls are collected.
#[derive(Clone, Default)]
pub struct PatchLog(Arc<Mutex<Vec<PatchCall>>>);

impl PatchLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<PatchCall> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The counts. A failed call is recovered when a later call succeeds on a
    /// file it named.
    pub fn stats(&self) -> PatchStats {
        patch_stats(&self.calls())
    }

    /// Each call, as a record keeps it.
    pub fn records(&self) -> Vec<PatchRecord> {
        self.calls()
            .into_iter()
            .map(|call| PatchRecord {
                format: call.format,
                via: call.via,
                exit_code: call.exit_code,
                fuzzy: call.fuzzy,
            })
            .collect()
    }

    fn push(&self, call: PatchCall) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(call);
    }
}

/// The counts of `calls`, in the order they were made.
pub fn patch_stats(calls: &[PatchCall]) -> PatchStats {
    let mut stats = PatchStats {
        calls: calls.len() as u32,
        ..PatchStats::default()
    };
    for (at, call) in calls.iter().enumerate() {
        stats.fuzzy += call.fuzzy;
        let format = stats.by_format.entry(call.format.clone()).or_default();
        format.calls += 1;
        format.fuzzy += call.fuzzy;
        if call.exit_code == 0 {
            continue;
        }
        format.failures += 1;
        stats.failures += 1;
        stats.failure_lines.push(call.stderr.clone());
        let recovered = calls[at + 1..].iter().any(|later| {
            later.exit_code == 0 && later.files.iter().any(|file| call.files.contains(file))
        });
        if recovered {
            stats.recoveries += 1;
            if let Some(format) = stats.by_format.get_mut(&call.format) {
                format.recoveries += 1;
            }
        }
    }
    stats
}

/// `path` made absolute against `cwd`, with `.` and `..` resolved.
pub fn normalise(cwd: &str, path: &str) -> String {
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
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// What a call's patches are: the files they name (in order, once each) and
/// the format of the first. `None` when the call has no patch to read.
struct Inspected {
    files: Vec<String>,
    format: &'static str,
}

fn inspected(patches: &[String], base: &str) -> Option<Inspected> {
    let infos: Vec<_> = patches.iter().map(|text| inspect(text, base)).collect();
    let format = infos.first()?.format.as_str();
    let mut files: Vec<String> = Vec::new();
    for file in infos.into_iter().flat_map(|info| info.files) {
        if !files.contains(&file) {
            files.push(file);
        }
    }
    Some(Inspected { files, format })
}

async fn read_text(ctx: HostContext<'_>, file: &str) -> Option<String> {
    let path = normalise(ctx.cwd(), file);
    let bytes = ctx.files().read(&path).await.ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The patch of an `apply-patch` call, as the command reads it: stdin, the one
/// argument when it is text, or the one argument as a file. `--check` is not
/// an input. Calls of another shape (`--help`, bad arguments) have none.
async fn apply_patch_input(
    ctx: HostContext<'_>,
    args: &[String],
    stdin: Option<&str>,
) -> Vec<String> {
    let args: Vec<&String> = args.iter().filter(|arg| *arg != "--check").collect();
    let stdin = stdin.filter(|text| !text.trim().is_empty());
    match (stdin, args.as_slice()) {
        (Some(text), []) => vec![text.to_owned()],
        (None, [one]) if one.contains('\n') || one.trim().is_empty() => vec![(*one).clone()],
        (None, [file]) => read_text(ctx, file).await.into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The patches of a `git apply` call: stdin for no input or `-`, else each
/// input file in order. `args` follow `apply`.
async fn git_apply_inputs(
    ctx: HostContext<'_>,
    args: &[String],
    stdin: Option<&str>,
) -> Vec<String> {
    let mut inputs: Vec<&str> = Vec::new();
    let mut options_done = false;
    for arg in args {
        if options_done || arg == "-" || !arg.starts_with('-') {
            inputs.push(arg);
        } else if arg == "--" {
            options_done = true;
        }
    }
    let stdin = stdin.filter(|text| !text.trim().is_empty());
    if inputs.is_empty() || inputs == ["-"] {
        return stdin.map(str::to_owned).into_iter().collect();
    }
    let mut texts = Vec::new();
    for file in inputs {
        if file == "-" {
            texts.extend(stdin.map(str::to_owned));
        } else if let Some(text) = read_text(ctx, file).await {
            texts.push(text);
        }
    }
    texts
}

/// The call of `via` that ended in `output`, for the patches it was given.
fn call_of(
    via: &str,
    patch: Option<Inspected>,
    output: &HostCommandOutput,
    fuzzy_lines: impl Fn(&HostCommandOutput) -> u32,
) -> PatchCall {
    PatchCall {
        exit_code: output.result.exit_code,
        stderr: if output.result.exit_code == 0 {
            String::new()
        } else {
            cut_line(&output.result.stderr)
        },
        format: patch.as_ref().map_or("none", |i| i.format).to_owned(),
        files: patch.map(|i| i.files).unwrap_or_default(),
        via: via.to_owned(),
        fuzzy: fuzzy_lines(output),
    }
}

/// The lines of `text` that start with `prefix`.
fn count_lines(text: &str, prefix: &str) -> u32 {
    text.lines().filter(|line| line.starts_with(prefix)).count() as u32
}

/// `apply-patch` as the run has it, recording each call in a [`PatchLog`].
pub struct RecordingPatch {
    inner: ApplyPatch,
    name: &'static str,
    log: PatchLog,
}

impl RecordingPatch {
    /// The wrapper under `name`: `apply-patch` or `apply_patch`.
    pub fn new(name: &'static str, log: PatchLog) -> Self {
        Self {
            inner: ApplyPatch::new(name),
            name,
            log,
        }
    }
}

#[async_trait]
impl HostCommand for RecordingPatch {
    fn name(&self) -> &str {
        self.name
    }

    async fn run(&self, args: &[String], stdin: Option<&str>) -> HostCommandOutput {
        self.inner.run(args, stdin).await
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        // Read before the command runs: it may rewrite the file it was given.
        let patches = apply_patch_input(ctx, args, stdin).await;
        let output = self.inner.run_in(ctx, args, stdin).await;
        // `--help` and bad calls name no files, and still count as calls.
        let call = call_of(self.name, inspected(&patches, ctx.cwd()), &output, |out| {
            count_lines(&out.result.stdout, "fuzzy ")
        });
        self.log.push(call);
        output
    }
}

/// `git` as the run has it, recording each `git apply` in a [`PatchLog`] and
/// delegating every call.
pub struct RecordingGit {
    inner: GitCommand,
    log: PatchLog,
}

impl RecordingGit {
    pub fn new(project_dir: &std::path::Path, log: PatchLog) -> Self {
        Self {
            inner: GitCommand::new(project_dir),
            log,
        }
    }
}

#[async_trait]
impl HostCommand for RecordingGit {
    fn name(&self) -> &str {
        self.inner.name()
    }

    async fn run(&self, args: &[String], stdin: Option<&str>) -> HostCommandOutput {
        self.inner.run(args, stdin).await
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        let apply = args.first().map(String::as_str) == Some("apply");
        let patches = if apply {
            git_apply_inputs(ctx, &args[1..], stdin).await
        } else {
            Vec::new()
        };
        let output = self.inner.run_in(ctx, args, stdin).await;
        if apply {
            // `git apply` reads its paths from /work.
            let call = call_of("git apply", inspected(&patches, "/work"), &output, |out| {
                count_lines(&out.result.stderr, "warning: fuzzy ")
            });
            self.log.push(call);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use lakeija_agent::model::ToolCall;
    use lakeija_agent::shell::{FileError, FileErrorKind, FileKind, ShellFiles};
    use serde_json::json;

    use super::*;

    fn call(id: &str, command: &str) -> Message {
        Message::Assistant {
            text: None,
            tool_calls: vec![ToolCall {
                id: id.into(),
                name: "bash".into(),
                arguments: ToolArguments::Json(json!({ "command": command })),
            }],
        }
    }

    fn result(id: &str, content: &str) -> Message {
        Message::Tool {
            call_id: id.into(),
            content: content.into(),
        }
    }

    #[test]
    fn not_found_commands_are_counted() {
        let transcript = vec![
            Message::User("brief".into()),
            call("1", "rev x"),
            result("1", "[stderr]\nrev: command not found\n[exit 127]"),
            call("2", "true"),
            result("2", "[exit 0]"),
            call("3", "finish done ok"),
            result("3", "[exit 0]"),
        ];
        let stats = command_stats(&transcript);
        assert_eq!((stats.commands, stats.failed, stats.not_found), (3, 1, 1));
        assert_eq!(
            stats.failures,
            vec![CommandFailure {
                command: "rev".into(),
                stderr: "rev: command not found".into()
            }]
        );
    }

    #[test]
    fn a_failure_keeps_only_the_first_stderr_line() {
        let transcript = vec![
            call("1", "  grep -q x f && echo hi"),
            result("1", "out\n[stderr]\nfirst\nsecond\n[exit 2]"),
        ];
        let stats = command_stats(&transcript);
        assert_eq!(stats.failures[0].command, "grep");
        assert_eq!(stats.failures[0].stderr, "first");
        assert_eq!(stats.not_found, 0);
    }

    #[test]
    fn a_not_found_line_with_another_exit_code_counts_too() {
        let transcript = vec![
            call("1", "foo"),
            result("1", "[stderr]\nbash: foo: not found\n[exit 1]"),
        ];
        assert_eq!(command_stats(&transcript).not_found, 1);
    }

    #[test]
    fn a_refused_call_counts_but_does_not_fail() {
        let transcript = vec![call("1", "x"), result("1", "error: bad arguments")];
        let stats = command_stats(&transcript);
        assert_eq!((stats.commands, stats.failed), (1, 0));
    }

    #[test]
    fn paths_are_made_absolute() {
        assert_eq!(normalise("/work/src", "a.txt"), "/work/src/a.txt");
        assert_eq!(normalise("/work", "src/../src/./a.txt"), "/work/src/a.txt");
        assert_eq!(normalise("/work/src", "/work/b"), "/work/b");
    }

    fn call_stub() -> PatchCall {
        PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: Vec::new(),
            format: "git-diff".into(),
            via: "git apply".into(),
            fuzzy: 0,
        }
    }

    #[test]
    fn a_failed_git_diff_then_a_good_envelope_on_one_file_is_recovered() {
        let diff = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y\n";
        let envelope = "*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+y\n*** End Patch\n";
        let failed = PatchCall {
            exit_code: 1,
            stderr: "no".into(),
            files: inspect(diff, "/work").files,
            ..call_stub()
        };
        let good = PatchCall {
            files: inspect(envelope, "/work").files,
            format: "envelope".into(),
            via: "apply-patch".into(),
            ..call_stub()
        };
        assert_eq!(failed.files, vec!["/work/a.txt".to_owned()]);
        let stats = patch_stats(&[failed, good]);
        assert_eq!((stats.failures, stats.recoveries), (1, 1));
        // The recovery counts for the format of the call that failed.
        assert_eq!(stats.by_format["git-diff"].recoveries, 1);
        assert_eq!(stats.by_format["envelope"].calls, 1);
    }

    #[test]
    fn counts_split_by_format_and_fuzzy_adds_up() {
        let envelope = |exit_code, fuzzy| PatchCall {
            exit_code,
            format: "envelope".into(),
            fuzzy,
            ..call_stub()
        };
        let stats = patch_stats(&[
            call_stub(),
            PatchCall {
                fuzzy: 2,
                ..call_stub()
            },
            envelope(1, 0),
            envelope(1, 0),
        ]);
        assert_eq!((stats.calls, stats.failures, stats.fuzzy), (4, 2, 2));
        let git = &stats.by_format["git-diff"];
        assert_eq!((git.calls, git.failures, git.fuzzy), (2, 0, 2));
        let env = &stats.by_format["envelope"];
        assert_eq!((env.calls, env.failures), (2, 2));
    }

    #[test]
    fn fuzzy_lines_are_counted_on_the_right_stream() {
        assert_eq!(
            count_lines("ok\nfuzzy a hunk 1 of 1: x\nfuzzy b", "fuzzy "),
            2
        );
        assert_eq!(
            count_lines("warning: fuzzy a hunk 1 of 1\nfuzzy z\n", "warning: fuzzy "),
            1
        );
    }

    #[test]
    fn a_relative_path_and_a_later_path_from_the_root_are_one_file() {
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+y\n*** End Patch\n";
        let failed = PatchCall {
            exit_code: 1,
            stderr: "context not found".into(),
            files: inspect(patch, "/work/src").files,
            ..call_stub()
        };
        let good = PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: inspect(&patch.replace("a.txt", "src/a.txt"), "/work").files,
            ..call_stub()
        };
        let stats = patch_stats(&[failed, good]);
        assert_eq!((stats.calls, stats.failures, stats.recoveries), (2, 1, 1));
        assert_eq!(stats.failure_lines, vec!["context not found".to_owned()]);
    }

    #[test]
    fn a_success_on_another_file_does_not_recover() {
        let failed = PatchCall {
            exit_code: 1,
            stderr: "x".into(),
            files: vec!["/work/a".into()],
            ..call_stub()
        };
        let other = PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: vec!["/work/b".into()],
            ..call_stub()
        };
        let earlier_good = PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: vec!["/work/a".into()],
            ..call_stub()
        };
        assert_eq!(
            patch_stats(&[earlier_good, failed.clone(), other]).recoveries,
            0
        );
        assert_eq!(patch_stats(&[failed]).failures, 1);
    }

    /// Files in memory, for the wrapper.
    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, Vec<u8>>>);

    #[async_trait]
    impl ShellFiles for Mem {
        async fn read(&self, path: &str) -> Result<Vec<u8>, FileError> {
            self.0
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or_else(|| FileError::new(FileErrorKind::NotFound, "no such file"))
        }
        async fn write(&self, path: &str, bytes: &[u8]) -> Result<(), FileError> {
            self.0.lock().unwrap().insert(path.into(), bytes.to_vec());
            Ok(())
        }
        async fn remove(&self, path: &str) -> Result<(), FileError> {
            self.0.lock().unwrap().remove(path);
            Ok(())
        }
        async fn create_dir_all(&self, _: &str) -> Result<(), FileError> {
            Ok(())
        }
        async fn kind(&self, path: &str) -> Option<FileKind> {
            self.0
                .lock()
                .unwrap()
                .contains_key(path)
                .then_some(FileKind::File)
        }
    }

    const DIFF_BAD: &str = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-nope\n+x\n";
    const ENV_GOOD: &str = "*** Begin Patch\n*** Update File: a.txt\n@@\n-one\n+1\n*** End Patch\n";

    #[tokio::test]
    async fn apply_patch_given_a_file_is_inspected_for_files_and_format() {
        let files = Mem::default();
        files.write("/work/a.txt", b"one\n").await.unwrap();
        files
            .write("/work/bad.diff", DIFF_BAD.as_bytes())
            .await
            .unwrap();
        files
            .write("/work/good.patch", ENV_GOOD.as_bytes())
            .await
            .unwrap();
        let log = PatchLog::new();
        let patch = RecordingPatch::new("apply-patch", log.clone());
        let ctx = HostContext::new("/work", &files);
        let out = patch.run_in(ctx, &["bad.diff".into()], None).await;
        assert_ne!(out.result.exit_code, 0);
        let out = patch.run_in(ctx, &["good.patch".into()], None).await;
        assert_eq!(out.result.exit_code, 0, "{}", out.result.stderr);
        let calls = log.calls();
        assert_eq!(calls[0].files, vec!["/work/a.txt".to_owned()]);
        assert_eq!(
            (calls[0].format.as_str(), calls[1].format.as_str()),
            ("git-diff", "envelope")
        );
        let stats = log.stats();
        assert_eq!((stats.failures, stats.recoveries), (1, 1));
    }

    #[tokio::test]
    async fn git_apply_given_files_is_inspected_and_the_wrapper_delegates() {
        let files = Mem::default();
        files.write("/work/src/a.txt", b"one\n").await.unwrap();
        files.write("/work/src/b.txt", b"two\n").await.unwrap();
        files
            .write(
                "/work/bad.diff",
                DIFF_BAD.replace("a.txt", "src/a.txt").as_bytes(),
            )
            .await
            .unwrap();
        files
            .write(
                "/work/src/fix.diff",
                "--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1 +1 @@\n-one\n+1\n".as_bytes(),
            )
            .await
            .unwrap();
        files
            .write(
                "/work/src/b.diff",
                "--- a/src/b.txt\n+++ b/src/b.txt\n@@ -1 +1 @@\n-two\n+2\n".as_bytes(),
            )
            .await
            .unwrap();
        let log = PatchLog::new();
        let git = RecordingGit::new(std::path::Path::new("/work"), log.clone());
        let ctx = HostContext::new("/work", &files);
        let out = git
            .run_in(ctx, &["apply".into(), "bad.diff".into()], None)
            .await;
        assert_ne!(out.result.exit_code, 0);
        // Two files from a subdirectory: the paths are /work's, the union of both.
        let ctx = HostContext::new("/work/src", &files);
        let out = git
            .run_in(
                ctx,
                &["apply".into(), "fix.diff".into(), "b.diff".into()],
                None,
            )
            .await;
        assert_eq!(out.result.exit_code, 0, "{}", out.result.stderr);
        let calls = log.calls();
        assert_eq!(calls[0].files, vec!["/work/src/a.txt".to_owned()]);
        assert_eq!(
            calls[1].files,
            vec!["/work/src/a.txt".to_owned(), "/work/src/b.txt".to_owned()]
        );
        assert_eq!(
            (calls[0].format.as_str(), calls[0].via.as_str()),
            ("git-diff", "git apply")
        );
        let stats = log.stats();
        assert_eq!((stats.failures, stats.recoveries), (1, 1));
        assert_eq!(
            files.read("/work/src/b.txt").await.unwrap(),
            b"2\n".to_vec()
        );
    }

    #[tokio::test]
    async fn the_wrapper_records_a_failure_then_a_recovery_and_changes_nothing() {
        let files = Mem::default();
        files.write("/work/src/a.txt", b"one\ntwo\n").await.unwrap();
        let log = PatchLog::new();
        let patch = RecordingPatch::new("apply-patch", log.clone());
        assert_eq!(patch.name(), "apply-patch");

        let bad = "*** Begin Patch\n*** Update File: a.txt\n@@\n-nope\n+x\n*** End Patch\n";
        let ctx = HostContext::new("/work/src", &files);
        let out = patch.run_in(ctx, &[], Some(bad)).await;
        assert_ne!(out.result.exit_code, 0);

        let good = "*** Begin Patch\n*** Update File: src/a.txt\n@@\n-two\n+2\n*** End Patch\n";
        let ctx = HostContext::new("/work", &files);
        let out = patch.run_in(ctx, &[good.to_owned()], None).await;
        assert_eq!(out.result.exit_code, 0, "{}", out.result.stderr);
        assert_eq!(
            files.read("/work/src/a.txt").await.unwrap(),
            b"one\n2\n".to_vec()
        );

        let stats = log.stats();
        assert_eq!((stats.calls, stats.failures, stats.recoveries), (2, 1, 1));
        assert!(!stats.failure_lines[0].is_empty());
        assert_eq!(log.calls()[0].files, vec!["/work/src/a.txt".to_owned()]);
    }
}
