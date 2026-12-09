//! What an attempt measures beyond the run itself: command counts and
//! failures from the transcript, and patch calls from a recording wrapper.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lakeija_agent::ApplyPatch;
use lakeija_agent::model::{Message, ToolArguments};
use lakeija_agent::shell::{HostCommand, HostCommandOutput, HostContext};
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

/// One call of `apply-patch` or `apply_patch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchCall {
    pub exit_code: i32,
    /// The first line of stderr, for a failure.
    pub stderr: String,
    /// The files the patch named, as absolute normalised paths.
    pub files: Vec<String>,
}

/// The patch calls of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchStats {
    pub calls: u32,
    pub failures: u32,
    pub recoveries: u32,
    /// The first stderr line of each failure.
    pub failure_lines: Vec<String>,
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
}

/// The counts of `calls`, in the order they were made.
pub fn patch_stats(calls: &[PatchCall]) -> PatchStats {
    let mut stats = PatchStats {
        calls: calls.len() as u32,
        ..PatchStats::default()
    };
    for (at, call) in calls.iter().enumerate() {
        if call.exit_code == 0 {
            continue;
        }
        stats.failures += 1;
        stats.failure_lines.push(call.stderr.clone());
        let recovered = calls[at + 1..].iter().any(|later| {
            later.exit_code == 0 && later.files.iter().any(|file| call.files.contains(file))
        });
        if recovered {
            stats.recoveries += 1;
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

/// The files a patch names, in its `*** Add/Update/Delete File:` and
/// `*** Move to:` lines, made absolute against `cwd`.
pub fn patch_files(patch: &str, cwd: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in patch.lines() {
        for prefix in [
            "*** Add File: ",
            "*** Update File: ",
            "*** Delete File: ",
            "*** Move to: ",
        ] {
            if let Some(path) = line.strip_prefix(prefix) {
                let file = normalise(cwd, path.trim());
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
    }
    files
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
        let output = self.inner.run_in(ctx, args, stdin).await;
        let patch = match (stdin.filter(|text| !text.trim().is_empty()), args) {
            (Some(text), []) => Some(text),
            (None, [one]) => Some(one.as_str()),
            _ => None,
        };
        // `--help` and bad calls name no files, and still count as calls.
        let call = PatchCall {
            exit_code: output.result.exit_code,
            stderr: if output.result.exit_code == 0 {
                String::new()
            } else {
                cut_line(&output.result.stderr)
            },
            files: patch
                .map(|text| patch_files(text, ctx.cwd()))
                .unwrap_or_default(),
        };
        self.log
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(call);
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

    #[test]
    fn a_relative_path_and_a_later_path_from_the_root_are_one_file() {
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+y\n*** End Patch\n";
        let failed = PatchCall {
            exit_code: 1,
            stderr: "context not found".into(),
            files: patch_files(patch, "/work/src"),
        };
        let good = PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: patch_files(&patch.replace("a.txt", "src/a.txt"), "/work"),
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
        };
        let other = PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: vec!["/work/b".into()],
        };
        let earlier_good = PatchCall {
            exit_code: 0,
            stderr: String::new(),
            files: vec!["/work/a".into()],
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
