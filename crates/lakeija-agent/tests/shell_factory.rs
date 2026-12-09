//! The `agent-loop` specs "A host can supply the shell" and "A supplied shell
//! describes itself in the prompt", with a recording fake shell.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{Message, ModelReply, ToolArguments, ToolCall};
use lakeija_agent::shell::{CommandResult, Shell, ShellFactory, ShellSettings, ShellSetupError};
use lakeija_agent::{Outcome, RunSettings, run};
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

#[derive(Default)]
struct Seen {
    commands: Vec<String>,
    host_names: Vec<String>,
}

struct Fake {
    seen: Arc<Mutex<Seen>>,
    description: Option<String>,
    fail: Option<String>,
}

struct FakeShell(Arc<Mutex<Seen>>);

#[async_trait]
impl Shell for FakeShell {
    async fn run(&mut self, command: &str) -> CommandResult {
        self.0.lock().unwrap().commands.push(command.to_owned());
        if command.starts_with("finish") {
            // The fake has no host commands wired; the run ends via `finish`
            // only through the real shell, so run it by hand.
            return CommandResult::ok("ok");
        }
        CommandResult::ok("ok")
    }
}

#[async_trait]
impl ShellFactory for Fake {
    async fn create(&self, settings: ShellSettings) -> Result<Box<dyn Shell>, ShellSetupError> {
        if let Some(message) = &self.fail {
            return Err(ShellSetupError::Other(message.clone()));
        }
        self.seen.lock().unwrap().host_names = settings
            .host_commands
            .iter()
            .map(|c| c.name().to_owned())
            .collect();
        // Run `finish` through the real host command, as an adapter would.
        Ok(Box::new(Bridge {
            inner: FakeShell(self.seen.clone()),
            settings,
        }))
    }
    fn description(&self) -> Option<String> {
        self.description.clone()
    }
}

/// Records every command, and runs `finish ...` through the host command.
struct Bridge {
    inner: FakeShell,
    settings: ShellSettings,
}

#[async_trait]
impl Shell for Bridge {
    async fn run(&mut self, command: &str) -> CommandResult {
        let result = self.inner.run(command).await;
        if let Some(rest) = command.strip_prefix("finish ") {
            let args: Vec<String> = rest.split_whitespace().map(str::to_owned).collect();
            let host = self
                .settings
                .host_commands
                .iter()
                .find(|c| c.name() == "finish")
                .unwrap();
            host.run(&args, None).await;
        }
        result
    }
}

fn fake(description: Option<&str>, fail: Option<&str>) -> (Arc<Fake>, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let factory = Arc::new(Fake {
        seen: seen.clone(),
        description: description.map(str::to_owned),
        fail: fail.map(str::to_owned),
    });
    (factory, seen)
}

fn system(model: &ScriptedModel) -> String {
    match &model.requests()[0].messages[0] {
        Message::System(text) => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_supplied_shell_runs_the_commands() {
    let dir = tempfile::tempdir().unwrap();
    let (factory, seen) = fake(None, None);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.shell = Some(factory);
    let model = ScriptedModel::new([bash("ls"), bash("finish done listed")]);
    let result = run("brief", &model, settings, |_| {}).await;
    assert_eq!(result.outcome, Outcome::Done, "{result:?}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.commands[0], "ls");
    for name in ["finish", "apply-patch", "git"] {
        assert!(seen.host_names.iter().any(|n| n == name), "{name}");
    }
}

#[tokio::test]
async fn a_failing_factory_ends_the_run_before_any_request() {
    let dir = tempfile::tempdir().unwrap();
    let (factory, _) = fake(None, Some("bwrap missing"));
    let mut settings = RunSettings::new(dir.path());
    settings.shell.shell = Some(factory);
    let model = ScriptedModel::new([bash("finish done x")]);
    let result = run("brief", &model, settings, |_| {}).await;
    assert_eq!(result.outcome, Outcome::Error);
    assert!(result.reason.contains("bwrap missing"), "{}", result.reason);
    assert!(model.requests().is_empty());
}

#[tokio::test]
async fn no_factory_uses_bashkit() {
    let dir = tempfile::tempdir().unwrap();
    let model = ScriptedModel::new([bash("echo hi"), bash("finish done x")]);
    let result = run("brief", &model, RunSettings::new(dir.path()), |_| {}).await;
    assert_eq!(result.outcome, Outcome::Done, "{result:?}");
}

#[tokio::test]
async fn the_description_replaces_the_shell_lines() {
    let dir = tempfile::tempdir().unwrap();
    let (factory, _) = fake(Some("a real bash in a sandbox without network"), None);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.shell = Some(factory);
    let model = ScriptedModel::new([bash("finish done x")]);
    run("brief", &model, settings, |_| {}).await;
    let prompt = system(&model);
    assert!(prompt.contains("a real bash in a sandbox without network"));
    assert!(!prompt.contains("a virtual bash"));
    assert!(!prompt.contains("There is no network"));
    for part in ["/task/brief.md", "apply-patch", "finish"] {
        assert!(prompt.contains(part), "{part}");
    }
}

#[tokio::test]
async fn without_a_description_the_prompt_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let plain = ScriptedModel::new([bash("finish done x")]);
    run("brief", &plain, RunSettings::new(dir.path()), |_| {}).await;
    let (factory, _) = fake(None, None);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.shell = Some(factory);
    let with = ScriptedModel::new([bash("finish done x")]);
    run("brief", &with, settings, |_| {}).await;
    assert_eq!(system(&plain), system(&with));
    // Pinned: the prompt as it was before the seam existed.
    let prompt = system(&plain);
    assert!(prompt.starts_with(
        "You are a coding agent. You work through one tool, `bash`: a virtual bash on the project at /work.\n\n- Your brief, the task to do, is in /task/brief.md (read-only).\n- Your budgets, and what is left of them, are in /task/budget (read-only).\n- There is no network and no host process, except `git`.\n- Edit files with `apply-patch`"
    ), "{prompt}");
}
