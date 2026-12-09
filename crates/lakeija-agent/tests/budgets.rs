//! The `budgets` spec: the scripted model driving the real shell.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{
    Message, ModelClient, ModelError, ModelReply, ModelRequest, ToolArguments, ToolCall, Usage,
};
use lakeija_agent::shell::{CommandResult, HostCommand, HostCommandOutput};
use lakeija_agent::{Outcome, RunResult, RunSettings, run};
use serde_json::json;
use tempfile::TempDir;

fn bash(command: &str) -> ModelReply {
    ModelReply {
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: ToolArguments::Json(json!({ "command": command })),
        }],
        ..ModelReply::default()
    }
}

fn spending(reply: ModelReply) -> ModelReply {
    ModelReply {
        usage: Usage {
            input_tokens: 400,
            output_tokens: 200,
        },
        ..reply
    }
}

fn project() -> (TempDir, RunSettings) {
    let dir = tempfile::tempdir().unwrap();
    let settings = RunSettings::new(dir.path());
    (dir, settings)
}

async fn go(model: &dyn ModelClient, settings: RunSettings) -> RunResult {
    run("the brief", model, settings, |_| {}).await
}

/// The tool results in the conversation, oldest first.
fn results(result: &RunResult) -> Vec<&str> {
    result
        .transcript
        .iter()
        .filter_map(|message| match message {
            Message::Tool { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn defaults() {
    let settings = RunSettings::new(".");
    assert_eq!(settings.max_turns, 1000);
    assert_eq!(settings.max_tokens, 20_000_000);
    assert_eq!(settings.max_wall_time, Duration::from_secs(14_400));
    assert_eq!(settings.shell.timeout, Duration::from_secs(600));
    assert_eq!(settings.shell.output_budget, 30_000);
}

#[tokio::test]
async fn out_of_turns() {
    let (_dir, mut settings) = project();
    settings.max_turns = 3;
    let model = ScriptedModel::new(std::iter::repeat_n(bash("true"), 4));

    let result = go(&model, settings).await;

    assert_eq!(result.outcome, Outcome::BudgetExhausted);
    assert_eq!(result.reason, "the turn budget of 3 turns ran out");
    assert_eq!(model.requests().len(), 3);
}

#[tokio::test]
async fn out_of_tokens() {
    let (_dir, mut settings) = project();
    settings.max_tokens = 1000;
    let model = ScriptedModel::new(std::iter::repeat_n(spending(bash("true")), 4));

    let result = go(&model, settings).await;

    assert_eq!(result.outcome, Outcome::BudgetExhausted);
    assert_eq!(
        result.reason,
        "the token budget of 1000 tokens ran out (1200 used)"
    );
    assert_eq!(model.requests().len(), 2);
}

/// A model that takes 30 seconds to answer.
struct SlowModel;

#[async_trait]
impl ModelClient for SlowModel {
    async fn complete(&self, _: &ModelRequest) -> Result<ModelReply, ModelError> {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Ok(bash("finish done late"))
    }
}

async fn assert_out_of_wall_time(model: &dyn ModelClient, mut settings: RunSettings) {
    settings.max_wall_time = Duration::from_secs(1);
    let start = Instant::now();

    let result = go(model, settings).await;

    assert_eq!(result.outcome, Outcome::BudgetExhausted);
    assert_eq!(result.reason, "the wall-time budget of 1 s ran out");
    assert_eq!(result.turns, 1);
    let took = start.elapsed();
    assert!(took >= Duration::from_secs(1), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[tokio::test]
async fn out_of_wall_time_during_a_model_request() {
    let (_dir, settings) = project();
    assert_out_of_wall_time(&SlowModel, settings).await;
}

#[tokio::test]
async fn out_of_wall_time_during_a_sleep_in_the_shell() {
    let (dir, settings) = project();
    let model = ScriptedModel::new([bash("sleep 30; touch late")]);
    assert_out_of_wall_time(&model, settings).await;
    assert!(!dir.path().join("late").exists());
}

const BUSY: &str = "while true; do while true; do :; done; done";

#[tokio::test]
async fn out_of_wall_time_during_a_busy_loop_in_the_shell() {
    let (dir, settings) = project();
    // The second call of the same reply must not run either.
    let mut reply = bash(&format!("{BUSY}; touch late"));
    reply.tool_calls.extend(bash("touch later").tool_calls);
    let model = ScriptedModel::new([reply]);
    assert_out_of_wall_time(&model, settings).await;
    assert!(!dir.path().join("late").exists());
    assert!(!dir.path().join("later").exists());
}

/// Holds its thread, so the deadline cannot interrupt it.
struct Block;

#[async_trait]
impl HostCommand for Block {
    fn name(&self) -> &str {
        "block"
    }

    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        std::thread::sleep(Duration::from_millis(1100));
        CommandResult::default().into()
    }
}

#[tokio::test]
async fn no_request_follows_a_command_that_never_yielded_past_the_wall_time() {
    let (_dir, mut settings) = project();
    settings.shell.host_commands = vec![Arc::new(Block)];
    let model = ScriptedModel::new([bash("block"), bash("finish done late")]);
    assert_out_of_wall_time(&model, settings).await;
    assert_eq!(model.requests().len(), 1);
}

#[tokio::test]
async fn finish_wins() {
    let (_dir, mut settings) = project();
    settings.max_turns = 1;
    settings.max_tokens = 1;
    let model = ScriptedModel::new([spending(bash("finish done ok"))]);

    let result = go(&model, settings).await;

    assert_eq!(result.outcome, Outcome::Done);
}

#[tokio::test]
async fn finish_wins_over_the_wall_time_of_the_rest_of_its_script() {
    let (_dir, mut settings) = project();
    settings.max_wall_time = Duration::from_secs(1);
    let model = ScriptedModel::new([bash("x=$(finish done ok); sleep 30")]);

    let result = go(&model, settings).await;

    assert_eq!(result.outcome, Outcome::Done);
    assert_eq!(result.reason, "ok");
}

#[tokio::test]
async fn shell_timeout_from_the_settings() {
    let (_dir, mut settings) = project();
    settings.shell.timeout = Duration::from_secs(1);
    let model = ScriptedModel::new([bash("sleep 5"), bash("finish done ok")]);

    let result = go(&model, settings).await;

    assert_eq!(result.outcome, Outcome::Done);
    assert!(results(&result)[0].ends_with("[exit 124]"));
}

#[tokio::test]
async fn shell_output_from_the_settings() {
    let (_dir, mut settings) = project();
    settings.shell.output_budget = 1000;
    let model = ScriptedModel::new([bash("seq 1 100000"), bash("finish done ok")]);

    let result = go(&model, settings).await;

    let output = results(&result)[0];
    assert!(output.len() < 1100, "{}", output.len());
    assert!(output.contains("bytes cut"), "{output}");
}

#[tokio::test]
async fn reading_the_budget() {
    let (_dir, mut settings) = project();
    settings.max_turns = 10;
    let model = ScriptedModel::new([
        spending(bash("true")),
        spending(bash("true")),
        spending(bash("cat /task/budget")),
        bash("finish done ok"),
    ]);

    let result = go(&model, settings).await;

    let budget = results(&result)[2];
    for line in [
        "turns: 3 used, 7 left of 10\n",
        "tokens: 1800 used, 19998200 left of 20000000\n",
        "wall time: 0 s used, 14400 s left of 14400 s\n",
        "command timeout: 600 s\n",
        "command output: 30000 bytes\n",
    ] {
        assert!(budget.contains(line), "{line:?} not in {budget}");
    }
}

#[tokio::test]
async fn the_budget_changes_between_reads() {
    let (_dir, settings) = project();
    let model = ScriptedModel::new([
        bash("cat /task/budget; sleep 1; cat /task/budget"),
        bash("finish done ok"),
    ]);

    let result = go(&model, settings).await;

    let used: Vec<u64> = results(&result)[0]
        .lines()
        .filter_map(|line| line.strip_prefix("wall time: "))
        .map(|rest| rest.split_once(' ').unwrap().0.parse().unwrap())
        .collect();
    assert_eq!(used.len(), 2);
    assert!(used[1] > used[0], "{used:?}");
}

#[tokio::test]
async fn the_budget_is_read_only() {
    let (_dir, settings) = project();
    let model = ScriptedModel::new([
        bash("echo x > /task/budget"),
        bash("echo x | tee -a /task/budget"),
        bash("rm /task/budget"),
        bash("ls /task; head -n 1 /task/budget"),
        bash("finish done ok"),
    ]);

    let result = go(&model, settings).await;

    let results = results(&result);
    for refused in &results[..3] {
        assert!(!refused.ends_with("[exit 0]"), "{refused}");
    }
    assert!(results[0].contains("read-only"), "{}", results[0]);
    assert!(
        results[3].starts_with("brief.md\nbudget\nturns: 4 used"),
        "{:?}",
        results[3]
    );
}

#[tokio::test]
async fn the_prompt_names_the_budget_file() {
    let (_dir, settings) = project();
    let model = ScriptedModel::new([bash("finish done ok")]);

    go(&model, settings).await;

    match &model.requests()[0].messages[0] {
        Message::System(prompt) => assert!(prompt.contains("/task/budget"), "{prompt}"),
        other => panic!("not a system prompt: {other:?}"),
    }
}
