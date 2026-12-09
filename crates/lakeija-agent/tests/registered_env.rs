//! registered-commands, "No lakeija variables": in a test binary of its own,
//! because it sets a variable in the process environment.

use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{Message, ModelReply, ToolArguments, ToolCall};
use lakeija_agent::{Outcome, RegisteredCommand, RunSettings, run};
use serde_json::json;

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

#[tokio::test]
async fn no_lakeija_variables() {
    // SAFETY: the only test of this binary, set before any other thread of
    // it reads the environment.
    unsafe {
        std::env::set_var("LAKEIJA_API_KEY", "secret-key");
        std::env::set_var("LAKEIJA_MODEL", "some-model");
        std::env::set_var("NOT_LAKEIJA_MARK", "kept");
    }
    let dir = tempfile::tempdir().unwrap();
    let mut settings = RunSettings::new(dir.path());
    settings.shell.commands = vec![RegisteredCommand::new("show-env", ["env"])];
    let model = ScriptedModel::new([bash("show-env"), bash("finish done ok")]);

    let result = run("the brief", &model, settings, |_| {}).await;

    assert_eq!(result.outcome, Outcome::Done);
    let output = result
        .transcript
        .iter()
        .find_map(|message| match message {
            Message::Tool { content, .. } => Some(content.clone()),
            _ => None,
        })
        .unwrap();
    assert!(output.contains("NOT_LAKEIJA_MARK=kept"), "{output}");
    assert!(
        !output.lines().any(|line| line.starts_with("LAKEIJA_")),
        "{output}"
    );
    assert!(!output.contains("secret-key"), "{output}");
}
