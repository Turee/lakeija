//! The `cli` spec, scenario by scenario: the built `lakeija` binary against a
//! `wiremock` endpoint. The child gets an empty environment plus what a test
//! sets, so nothing of the test runner's environment reaches it.

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Answers the chat requests with its replies in order.
struct Script(Mutex<VecDeque<Value>>);

impl Respond for Script {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        match self.0.lock().unwrap().pop_front() {
            Some(message) => reply(message),
            None => ResponseTemplate::new(400),
        }
    }
}

fn reply(message: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{ "index": 0, "message": message }],
        "usage": { "prompt_tokens": 11, "completion_tokens": 7 },
    }))
}

fn bash(command: &str) -> Value {
    let arguments = json!({ "command": command }).to_string();
    json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "call",
            "type": "function",
            "function": { "name": "bash", "arguments": arguments },
        }],
    })
}

async fn mount(server: &MockServer, responder: impl Respond + 'static) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(responder)
        .mount(server)
        .await;
}

async fn endpoint(replies: Vec<Value>) -> MockServer {
    let server = MockServer::start().await;
    mount(&server, Script(Mutex::new(replies.into()))).await;
    server
}

fn bare_lakeija() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lakeija"));
    command.env_clear();
    command
}

/// `lakeija run`, configured for `server`.
fn lakeija_run(server: &MockServer) -> Command {
    let mut command = bare_lakeija();
    command
        .env("LAKEIJA_BASE_URL", format!("{}/v1", server.uri()))
        .env("LAKEIJA_MODEL", "test-model")
        .arg("run");
    command
}

fn output(command: &mut Command, stdin: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that does not read stdin may be gone already.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// The run result: stdout must be exactly one JSON object.
fn result(output: &Output) -> Value {
    let value: Value = serde_json::from_str(text(&output.stdout))
        .unwrap_or_else(|error| panic!("stdout is not one JSON value ({error}): {output:?}"));
    let object = value.as_object().expect("a JSON object");
    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["outcome", "reason", "turns", "usage"]);
    value
}

async fn first_user_message(server: &MockServer) -> String {
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let message = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap();
    message["content"].as_str().unwrap().to_owned()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[tokio::test]
async fn a_task_end_to_end() {
    let server = endpoint(vec![
        bash("echo hi > x.txt"),
        bash("finish done wrote x.txt"),
    ])
    .await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .arg("--dir")
            .arg(project.path())
            .args(["write", "x.txt"]),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(read(&project.path().join("x.txt")), "hi\n");
    assert_eq!(
        result(&output),
        json!({
            "outcome": "done",
            "reason": "wrote x.txt",
            "turns": 2,
            "usage": { "input_tokens": 22, "output_tokens": 14 },
        })
    );
    assert_eq!(first_user_message(&server).await, "write x.txt");
}

#[tokio::test]
async fn the_current_directory_is_the_default_project() {
    let server = endpoint(vec![bash("echo hi > x.txt; finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .arg("write"),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(read(&project.path().join("x.txt")), "hi\n");
}

#[tokio::test]
async fn brief_from_stdin() {
    let server = endpoint(vec![bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .args(["--brief", "-"]),
        "write x.txt\n",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(first_user_message(&server).await.contains("write x.txt"));
}

#[tokio::test]
async fn brief_from_a_file() {
    let server = endpoint(vec![bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("brief.md"), "fix the build\n").unwrap();

    // The brief's path is the caller's, not one inside the project.
    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .args(["--brief", "brief.md"]),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(first_user_message(&server).await, "fix the build\n");
}

#[tokio::test]
async fn no_brief_or_a_bad_one_is_a_usage_error() {
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("brief.md"), "task").unwrap();

    let cases: [(&[&str], &str); 5] = [
        (&[], ""),
        (&["  "], ""),
        (&["--brief", "-"], ""),
        (&["--brief", "no-such-file"], ""),
        (&["--brief", "brief.md", "and", "more"], ""),
    ];
    for (args, stdin) in cases {
        let output = output(
            lakeija_run(&server).current_dir(project.path()).args(args),
            stdin,
        );
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(text(&output.stderr).contains("Usage:"), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
    // Also without model settings: the usage error comes first.
    let output = output(bare_lakeija().arg("run"), "");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn result_shape_of_a_failed_run() {
    let server = endpoint(vec![bash("finish failed tests do not compile")]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server).current_dir(project.path()).arg("test"),
        "",
    );

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let result = result(&output);
    assert_eq!(result["outcome"], "failed");
    assert_eq!(result["reason"], "tests do not compile");
}

#[tokio::test]
async fn following_a_run() {
    let mut first = bash("ls; echo on-stdout-of-the-command");
    first["content"] = json!("Looking around.");
    let server = endpoint(vec![first, bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server).current_dir(project.path()).arg("look"),
        "",
    );

    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("Looking around.\n$ ls; echo on-stdout-of-the-command\n[exit 0]\n"),
        "{stderr}"
    );
    // stdout stays the result alone.
    result(&output);
}

#[tokio::test]
async fn asking() {
    let server = endpoint(vec![bash("finish ask 'which branch?'")]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .arg("merge"),
        "",
    );

    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert_eq!(result(&output)["outcome"], "ask");
}

/// The other half of "Failed and out of turns": a model that never calls a
/// tool uses up the whole default budget.
#[tokio::test]
async fn out_of_turns() {
    // Recording a thousand ever longer requests would only cost memory.
    let server = MockServer::builder()
        .disable_request_recording()
        .start()
        .await;
    mount(
        &server,
        reply(json!({ "role": "assistant", "content": "" })),
    )
    .await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .arg("think"),
        "",
    );

    assert_eq!(output.status.code(), Some(5), "{:?}", output.status);
    let result = result(&output);
    assert_eq!(result["outcome"], "budget_exhausted");
    assert_eq!(result["turns"], 1000);
}

#[test]
fn not_configured() {
    let project = tempfile::tempdir().unwrap();

    let output = output(
        bare_lakeija()
            .current_dir(project.path())
            .env("LAKEIJA_MODEL", "test-model")
            .args(["run", "task"]),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result(&output)["outcome"], "error");
    assert!(text(&output.stderr).contains("LAKEIJA_BASE_URL"));
    assert!(text(&output.stderr).contains("model.base_url"));
    assert!(!text(&output.stderr).contains("LAKEIJA_MODEL"));
}

#[tokio::test]
async fn a_model_failure_is_an_error() {
    // An empty script answers HTTP 400, which is not retried.
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .env("LAKEIJA_API_KEY", "test-key")
            .arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result(&output)["outcome"], "error");
    assert!(text(&output.stderr).contains("HTTP 400"), "{output:?}");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].headers["authorization"], "Bearer test-key");
}

#[tokio::test]
async fn budget_from_the_project_file() {
    let idle = json!({ "role": "assistant", "content": "hm" });
    let server = endpoint(vec![idle.clone(), idle.clone(), idle]).await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("lakeija.json"),
        r#"{"budgets": {"max_turns": 2}}"#,
    )
    .unwrap();

    let output = output(
        lakeija_run(&server).current_dir(project.path()).arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(5), "{output:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn model_and_shell_budgets_from_the_home_config() {
    let server = endpoint(vec![
        bash("seq 1 1000"),
        bash("sleep 30"),
        bash("finish done ok"),
    ])
    .await;
    let config_home = tempfile::tempdir().unwrap();
    std::fs::create_dir(config_home.path().join("lakeija")).unwrap();
    let config = json!({
        "model": { "base_url": format!("{}/v1", server.uri()), "model": "home-model" },
        "budgets": { "output_budget_bytes": 100, "command_timeout_secs": 1 },
    });
    std::fs::write(
        config_home.path().join("lakeija/config.json"),
        config.to_string(),
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();

    let output = output(
        bare_lakeija()
            .env("XDG_CONFIG_HOME", config_home.path())
            .current_dir(project.path())
            .args(["run", "task"]),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let requests = server.received_requests().await.unwrap();
    let last: Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert_eq!(last["model"], "home-model");
    let results: Vec<&str> = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert!(results[0].contains("bytes cut"), "{results:?}");
    assert!(!results[1].ends_with("[exit 0]"), "{results:?}");
}

#[tokio::test]
async fn a_config_error_ends_before_any_request() {
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("lakeija.json"), r#"{"model": {}}"#).unwrap();

    let output = output(
        lakeija_run(&server).current_dir(project.path()).arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let result = result(&output);
    assert_eq!(result["outcome"], "error");
    let reason = result["reason"].as_str().unwrap();
    assert!(
        reason.contains("lakeija.json") && reason.contains("model"),
        "{reason}"
    );
    assert!(text(&output.stderr).contains(reason), "{output:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn printing_a_schema() {
    for (which, properties) in [
        ("home", ["model", "budgets"]),
        ("project", ["commands", "budgets"]),
    ] {
        let output = output(bare_lakeija().args(["schema", which]), "");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let schema: Value = serde_json::from_str(text(&output.stdout)).unwrap();
        assert!(schema["$schema"].is_string());
        for property in properties {
            assert!(schema["properties"][property].is_object(), "{schema}");
        }
    }
}

#[tokio::test]
async fn out_of_tokens_from_the_environment() {
    // The endpoint reports no usage unless told to, so the script says so.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "message": { "role": "assistant", "content": "hm" } }],
            "usage": { "prompt_tokens": 400, "completion_tokens": 200 },
        })))
        .mount(&server)
        .await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .env("LAKEIJA_MAX_TOKENS", "1000")
            .arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let result = result(&output);
    assert_eq!(
        result["reason"],
        "the token budget of 1000 tokens ran out (1200 used)"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn wall_time_from_the_project_file() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(30)))
        .mount(&server)
        .await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("lakeija.json"),
        r#"{"budgets": {"max_wall_time_secs": 1}}"#,
    )
    .unwrap();

    let output = output(
        lakeija_run(&server).current_dir(project.path()).arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(5), "{output:?}");
    assert_eq!(
        result(&output)["reason"],
        "the wall-time budget of 1 s ran out"
    );
}

#[tokio::test]
async fn a_registered_command_end_to_end() {
    let server = endpoint(vec![bash("greet"), bash("finish done greeted")]).await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("lakeija.json"),
        r#"{"commands": {"greet": {"argv": ["echo", "hello from the host"],
                                   "description": "Say hello"}}}"#,
    )
    .unwrap();

    let output = output(
        lakeija_run(&server)
            .current_dir(project.path())
            .arg("greet"),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let requests = server.received_requests().await.unwrap();
    let second: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let messages = second["messages"].as_array().unwrap();
    let content = |role: &str| {
        let message = messages.iter().find(|message| message["role"] == role);
        message.unwrap()["content"].as_str().unwrap()
    };
    assert!(content("system").contains("- greet [args...]: Say hello"));
    assert!(content("tool").contains("hello from the host"), "{second}");
}

#[tokio::test]
async fn a_shadowing_command_name_ends_before_any_request() {
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("lakeija.json"),
        r#"{"commands": {"ls": {"argv": ["ls"]}}}"#,
    )
    .unwrap();

    let output = output(
        lakeija_run(&server).current_dir(project.path()).arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result(&output)["outcome"], "error");
    let stderr = text(&output.stderr);
    for part in [
        "lakeija.json",
        "commands.ls",
        "a command the shell provides",
    ] {
        assert!(stderr.contains(part), "{stderr}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
