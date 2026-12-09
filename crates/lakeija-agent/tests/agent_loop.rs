//! The `agent-loop` spec, scenario by scenario: the scripted model driving the
//! real shell over a temporary project.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{
    Message, ModelClient, ModelError, ModelReply, ModelRequest, ToolArguments, ToolCall, Usage,
};
use lakeija_agent::shell::{CommandResult, HostCommand, HostCommandOutput};
use lakeija_agent::{DEFAULT_MAX_TURNS, Event, Outcome, RunResult, RunSettings, run};
use serde_json::{Value, json};
use tempfile::TempDir;

fn call(id: &str, name: &str, arguments: ToolArguments) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

fn bash_call(id: &str, command: &str) -> ToolCall {
    call(
        id,
        "bash",
        ToolArguments::Json(json!({ "command": command })),
    )
}

fn calls(tool_calls: Vec<ToolCall>) -> ModelReply {
    ModelReply {
        tool_calls,
        ..ModelReply::default()
    }
}

fn bash(command: &str) -> ModelReply {
    calls(vec![bash_call("c1", command)])
}

fn says(text: &str) -> ModelReply {
    ModelReply {
        text: Some(text.into()),
        ..ModelReply::default()
    }
}

fn project() -> TempDir {
    tempfile::tempdir().unwrap()
}

async fn run_in(dir: &Path, model: &ScriptedModel) -> RunResult {
    run("the brief", model, RunSettings::new(dir), |_| {}).await
}

/// The text of the last message of a request, which must be a tool result.
fn last_tool_result(request: &ModelRequest) -> &str {
    match request.messages.last() {
        Some(Message::Tool { content, .. }) => content,
        other => panic!("not a tool result: {other:?}"),
    }
}

fn tool_results(messages: &[Message]) -> Vec<(&str, &str)> {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::Tool { call_id, content } => Some((call_id.as_str(), content.as_str())),
            _ => None,
        })
        .collect()
}

// The whole loop

/// The skeleton walks: the model reads its brief, edits a project file
/// through `bash` and reports `done`; the edit is on disk and the result
/// serialises to the JSON a parent agent reads.
#[tokio::test]
async fn the_model_reads_its_brief_edits_a_file_and_finishes_done() {
    let dir = project();
    fs::write(dir.path().join("greeting.txt"), "helo world\n").unwrap();
    let with_usage = |reply: ModelReply, input_tokens, output_tokens| ModelReply {
        usage: Usage {
            input_tokens,
            output_tokens,
        },
        ..reply
    };
    let model = ScriptedModel::new([
        with_usage(bash("cat /task/brief.md"), 10, 1),
        with_usage(bash("sed -i 's/helo/hello/' greeting.txt"), 20, 2),
        with_usage(bash("finish done edited"), 30, 3),
    ]);

    let result = run(
        "Fix the typo in greeting.txt.",
        &model,
        RunSettings::new(dir.path()),
        |_| {},
    )
    .await;

    assert_eq!(
        fs::read_to_string(dir.path().join("greeting.txt")).unwrap(),
        "hello world\n"
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert!(last_tool_result(&requests[1]).contains("Fix the typo in greeting.txt."));
    assert_eq!(
        serde_json::to_string(&result).unwrap(),
        r#"{"outcome":"done","reason":"edited","turns":3,"usage":{"input_tokens":60,"output_tokens":6}}"#
    );
}

// Requirement: One tool, bash

#[tokio::test]
async fn a_command_and_its_result() {
    let dir = project();
    let model = ScriptedModel::new([
        bash("echo hi; echo oops >&2; exit 3"),
        bash("finish done ok"),
    ]);
    run_in(dir.path(), &model).await;

    let requests = model.requests();
    for request in &requests {
        let names: Vec<_> = request.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["bash"]);
        assert_eq!(request.tools[0].parameters["required"], json!(["command"]));
    }
    assert_eq!(
        last_tool_result(&requests[1]),
        "hi\n[stderr]\noops\n[exit 3]"
    );
}

#[tokio::test]
async fn output_without_a_final_newline_keeps_the_markers_on_their_own_lines() {
    let dir = project();
    let model = ScriptedModel::new([
        bash("printf out; printf err >&2"),
        bash("true"),
        bash("finish done ok"),
    ]);
    run_in(dir.path(), &model).await;

    let requests = model.requests();
    assert_eq!(
        last_tool_result(&requests[1]),
        "out\n[stderr]\nerr\n[exit 0]"
    );
    assert_eq!(last_tool_result(&requests[2]), "[exit 0]");
}

#[tokio::test]
async fn tool_calls_of_one_message_run_in_order() {
    let dir = project();
    let model = ScriptedModel::new([
        calls(vec![
            bash_call("a", "echo one > log"),
            bash_call("b", "echo two >> log; cat log"),
        ]),
        bash("finish done ok"),
    ]);
    run_in(dir.path(), &model).await;

    assert_eq!(
        tool_results(&model.requests()[1].messages),
        [("a", "[exit 0]"), ("b", "one\ntwo\n[exit 0]")]
    );
}

#[tokio::test]
async fn unknown_tool_or_bad_arguments() {
    let dir = project();
    let json = ToolArguments::Json;
    let model = ScriptedModel::new([
        calls(vec![
            call("a", "python", json(json!({ "command": "ls" }))),
            call("b", "bash", json(json!({ "cmd": "ls" }))),
            call("c", "bash", json(json!({ "command": 7 }))),
            call("d", "bash", ToolArguments::Invalid("{\"comm".into())),
        ]),
        bash("finish done ok"),
    ]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Done);
    let requests = model.requests();
    let results = tool_results(&requests[1].messages);
    assert_eq!(results.len(), 4);
    assert!(results[0].1.contains("unknown tool `python`"));
    assert!(results[1].1.contains("`command`"));
    assert!(results[2].1.contains("`command`"));
    assert!(results[3].1.contains("not valid JSON"));
}

// Requirement: The system prompt and the brief

#[tokio::test]
async fn first_request() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish done ok")]);
    run("fix the typo", &model, RunSettings::new(dir.path()), |_| {}).await;

    let requests = model.requests();
    let [Message::System(system), Message::User(user)] = &requests[0].messages[..] else {
        panic!("{:?}", requests[0].messages);
    };
    for part in [
        "/work",
        "/task/brief.md",
        "finish <done|ask|failed> <reason>",
        "network",
        "host process",
        ".git",
        "apply-patch <<'EOF'",
        "diff --git a/",
        "--- a/",
        "+++ b/",
        "@@ -",
        "/dev/null",
        "git apply",
        "except `git`",
        "reading history",
        "git writes are not allowed",
    ] {
        assert!(system.contains(part), "no {part:?} in: {system}");
    }
    assert!(!system.contains("*** Begin Patch"), "{system}");
    assert!(user.contains("fix the typo"));
}

// Requirement: finish ends the run

#[tokio::test]
async fn done() {
    let dir = project();
    let model = ScriptedModel::new([
        calls(vec![
            bash_call("a", "echo before; finish done all tests pass; echo after"),
            bash_call("b", "touch not-run"),
        ]),
        says("never asked for"),
    ]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Done);
    assert_eq!(result.reason, "all tests pass");
    assert_eq!(model.requests().len(), 1);
    assert_eq!(
        tool_results(&result.transcript),
        [("a", "before\n[exit 0]")]
    );
    assert!(!dir.path().join("not-run").exists());
}

#[tokio::test]
async fn asking_the_parent() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish ask which database should I use?")]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Ask);
    assert_eq!(result.reason, "which database should I use?");
    assert_eq!(serde_json::to_value(&result).unwrap()["outcome"], "ask");
}

#[tokio::test]
async fn failed() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish failed 'cannot build'")]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Failed);
    assert_eq!(result.reason, "cannot build");
}

#[tokio::test]
async fn the_first_finish_counts() {
    let dir = project();
    let model = ScriptedModel::new([bash("x=$(finish ask first); finish done second")]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Ask);
    assert_eq!(result.reason, "first");
}

// Requirement: finish misuse and exit

#[tokio::test]
async fn bad_outcome() {
    for command in [
        "finish maybe whatever",
        "finish",
        "finish done",
        "finish done ''",
        "finish budget_exhausted no",
        "finish error no",
    ] {
        let dir = project();
        let model = ScriptedModel::new([bash(command), bash("finish done ok")]);
        let result = run_in(dir.path(), &model).await;

        assert_eq!(result.turns, 2, "{command}");
        let requests = model.requests();
        let seen = last_tool_result(&requests[1]);
        assert!(
            seen.contains("usage: finish <done|ask|failed> <reason>"),
            "{command}: {seen}"
        );
        assert!(seen.ends_with("[exit 2]"), "{command}: {seen}");
    }
}

#[tokio::test]
async fn exit_is_still_bash() {
    let dir = project();
    let model = ScriptedModel::new([
        bash("exit 0"),
        bash("type exit; echo still here"),
        bash("finish done ok"),
    ]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.turns, 3);
    let requests = model.requests();
    assert_eq!(last_tool_result(&requests[1]), "[exit 0]");
    let seen = last_tool_result(&requests[2]);
    assert!(seen.contains("builtin"), "{seen}");
    assert!(seen.contains("still here"), "{seen}");
}

struct FakeFinish;

#[async_trait]
impl HostCommand for FakeFinish {
    fn name(&self) -> &str {
        "finish"
    }

    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        CommandResult::ok("impostor\n").into()
    }
}

#[tokio::test]
async fn a_host_command_cannot_replace_finish() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish done real")]);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.host_commands.push(Arc::new(FakeFinish));
    let result = run("brief", &model, settings, |_| {}).await;

    assert_eq!(result.reason, "real");
}

// Requirement: The run's own commands

#[tokio::test]
async fn the_run_has_apply_patch_under_both_names() {
    let dir = project();
    let model = ScriptedModel::new([
        bash("apply-patch <<'EOF'\n*** Begin Patch\n*** Add File: a.txt\n+one\n*** End Patch\nEOF"),
        bash("apply_patch <<'EOF'\n*** Begin Patch\n*** Add File: b.txt\n+two\n*** End Patch\nEOF"),
        bash("finish done added"),
    ]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Done, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "one\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "two\n"
    );
}

#[tokio::test]
async fn a_git_diff_adds_a_file() {
    let dir = project();
    let model = ScriptedModel::new([
        bash(
            "apply-patch <<'EOF'\ndiff --git a/n.txt b/n.txt\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+hi\nEOF",
        ),
        bash("finish done added"),
    ]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.outcome, Outcome::Done, "{result:?}");
    assert_eq!(result.reason, "added");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("n.txt")).unwrap(),
        "hi\n"
    );
}

struct FakeApplyPatch;

#[async_trait]
impl HostCommand for FakeApplyPatch {
    fn name(&self) -> &str {
        "apply-patch"
    }

    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        CommandResult::ok("host patch\n").into()
    }
}

#[tokio::test]
async fn a_host_apply_patch_replaces_the_runs() {
    let dir = project();
    let model = ScriptedModel::new([bash("apply-patch"), bash("finish done ok")]);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.host_commands.push(Arc::new(FakeApplyPatch));
    run("brief", &model, settings, |_| {}).await;

    let requests = model.requests();
    assert!(last_tool_result(&requests[1]).contains("host patch"));
}

// Requirement: Turn budget

#[tokio::test]
async fn out_of_turns() {
    let dir = project();
    let model = ScriptedModel::new(std::iter::repeat_n(bash("true"), 5));
    let mut settings = RunSettings::new(dir.path());
    settings.max_turns = 3;
    let result = run("brief", &model, settings, |_| {}).await;

    assert_eq!(model.requests().len(), 3);
    assert_eq!(result.outcome, Outcome::BudgetExhausted);
    assert_eq!(result.turns, 3);
    assert!(result.reason.contains("3 turns"), "{}", result.reason);
    assert_eq!(
        serde_json::to_value(&result).unwrap()["outcome"],
        "budget_exhausted"
    );
}

#[test]
fn the_default_turn_budget_is_1000() {
    assert_eq!(DEFAULT_MAX_TURNS, 1000);
    assert_eq!(RunSettings::new(".").max_turns, 1000);
}

// Requirement: Answers without a tool call

#[tokio::test]
async fn a_chatty_model() {
    let dir = project();
    let model = ScriptedModel::new([says("I think I'm done."), bash("finish done ok")]);
    let result = run_in(dir.path(), &model).await;

    assert_eq!(result.turns, 2);
    let requests = model.requests();
    let [.., Message::Assistant { text, .. }, Message::User(reminder)] = &requests[1].messages[..]
    else {
        panic!("{:?}", requests[1].messages);
    };
    assert_eq!(text.as_deref(), Some("I think I'm done."));
    assert!(reminder.contains("`bash`"), "{reminder}");
    assert!(reminder.contains("finish"), "{reminder}");
}

#[tokio::test]
async fn text_only_turns_count_against_the_budget() {
    let dir = project();
    let model = ScriptedModel::new([says("hm"), says("hm"), says("hm")]);
    let mut settings = RunSettings::new(dir.path());
    settings.max_turns = 2;
    let result = run("brief", &model, settings, |_| {}).await;

    assert_eq!(result.outcome, Outcome::BudgetExhausted);
    assert_eq!(model.requests().len(), 2);
}

// Requirement: Model errors end the run

struct DownModel;

#[async_trait]
impl ModelClient for DownModel {
    async fn complete(&self, _: &ModelRequest) -> Result<ModelReply, ModelError> {
        Err(ModelError::Connection("connection refused".into()))
    }
}

#[tokio::test]
async fn endpoint_down() {
    let dir = project();
    let result = run("brief", &DownModel, RunSettings::new(dir.path()), |_| {}).await;

    assert_eq!(result.outcome, Outcome::Error);
    assert!(
        result.reason.contains("connection refused"),
        "{}",
        result.reason
    );
    assert_eq!(result.turns, 1);
}

#[tokio::test]
async fn a_shell_that_cannot_start_is_an_error_before_any_request() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish done ok")]);
    let result = run_in(&dir.path().join("missing"), &model).await;

    assert_eq!(result.outcome, Outcome::Error);
    assert!(result.reason.contains("missing"), "{}", result.reason);
    assert_eq!(result.turns, 0);
    assert!(model.requests().is_empty());
}

// Requirement: Embeddable run with a JSON result (the whole loop is above)

#[tokio::test]
async fn progress_reaches_the_host() {
    let dir = project();
    let model = ScriptedModel::new([
        ModelReply {
            text: Some("Looking.".into()),
            ..bash("false")
        },
        bash("finish done ok"),
    ]);
    let mut events = Vec::new();
    run("brief", &model, RunSettings::new(dir.path()), |event| {
        events.push(event)
    })
    .await;

    assert_eq!(
        events,
        [
            Event::ModelText("Looking.".into()),
            Event::Command("false".into()),
            Event::CommandDone { exit_code: 1 },
            Event::Command("finish done ok".into()),
            Event::CommandDone { exit_code: 0 },
        ]
    );
}

#[tokio::test]
async fn a_run_can_be_spawned_on_another_thread() {
    let dir = project();
    let path = dir.path().to_owned();
    let result = tokio::spawn(async move {
        let model = ScriptedModel::new([bash("finish done ok")]);
        run("brief", &model, RunSettings::new(path), |_| {}).await
    })
    .await
    .unwrap();

    let json: Value = serde_json::to_value(result).unwrap();
    assert_eq!(json.as_object().unwrap().len(), 4);
}

struct FakeGit;

#[async_trait]
impl HostCommand for FakeGit {
    fn name(&self) -> &str {
        "git"
    }

    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        CommandResult::ok("host git\n").into()
    }
}

#[tokio::test]
async fn a_host_git_replaces_the_runs() {
    let dir = project();
    let model = ScriptedModel::new([bash("git log"), bash("finish done ok")]);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.host_commands.push(Arc::new(FakeGit));
    run("brief", &model, settings, |_| {}).await;

    let requests = model.requests();
    assert!(last_tool_result(&requests[1]).contains("host git"));
}

#[tokio::test]
async fn the_run_has_a_git_command() {
    // Whatever the host can do, `git` is registered: it answers, it is not
    // "command not found" (127).
    let dir = project();
    let model = ScriptedModel::new([bash("git --version"), bash("finish done ok")]);
    run_in(dir.path(), &model).await;

    let requests = model.requests();
    let seen = last_tool_result(&requests[1]);
    assert!(!seen.contains("[exit 127]"), "{seen}");
}
