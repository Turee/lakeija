//! The `cli` spec, scenario by scenario: the built `lakeija` binary against a
//! `wiremock` endpoint. The child gets an empty environment plus what a test
//! sets, so nothing of the test runner's environment reaches it.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};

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

/// The state home of the tests that do not look at their sessions: one
/// directory for the whole test process, emptied when it starts, so that no
/// test writes to the real home and the leftovers do not pile up.
fn shared_state_home() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("state-home");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    })
}

fn bare_lakeija() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lakeija"));
    command
        .env_clear()
        .env("XDG_STATE_HOME", shared_state_home());
    command
}

/// `lakeija resume`, configured for `server`, with its own state home.
fn lakeija_resume(server: &MockServer, state: &Path) -> Command {
    let mut command = bare_lakeija();
    command
        .env("XDG_STATE_HOME", state)
        .env("LAKEIJA_BASE_URL", format!("{}/v1", server.uri()))
        .env("LAKEIJA_MODEL", "test-model")
        .arg("resume");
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

/// The run result: stdout must be exactly one JSON object, with a `session`
/// unless the command failed before it had one.
fn result(output: &Output) -> Value {
    let value: Value = serde_json::from_str(text(&output.stdout))
        .unwrap_or_else(|error| panic!("stdout is not one JSON value ({error}): {output:?}"));
    let object = value.as_object().expect("a JSON object");
    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let with_session = ["outcome", "reason", "session", "turns", "usage"];
    let without = ["outcome", "reason", "turns", "usage"];
    assert!(keys == with_session || keys == without, "{keys:?}");
    value
}

/// The result of a command that got as far as a session.
fn session_result(output: &Output) -> Value {
    let value = result(output);
    assert!(value["session"].is_string(), "{output:?}");
    value
}

/// A session's directory under `state`.
fn session_dir(state: &Path, result: &Value) -> PathBuf {
    let id = result["session"].as_str().unwrap();
    state.join("lakeija/sessions").join(id)
}

/// The request bodies the endpoint got, in order.
async fn requests(server: &MockServer) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect()
}

/// Every file under `dir`, with its text.
fn files(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            found.push((path, text));
        }
    }
    found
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
    let mut expected = result(&output);
    assert!(expected["session"].is_string());
    expected.as_object_mut().unwrap().remove("session");
    assert_eq!(
        expected,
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

#[tokio::test]
async fn the_session_on_disk() {
    let server = endpoint(vec![bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .arg("write the readme"),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let result = session_result(&output);
    let id = result["session"].as_str().unwrap();
    let sessions = state.path().join("lakeija/sessions");
    let dir = sessions.join(id);
    assert!(dir.is_dir(), "{dir:?}");
    assert_eq!(std::fs::read_dir(&sessions).unwrap().count(), 1);
    let meta: Value = serde_json::from_str(&read(&dir.join("meta.json"))).unwrap();
    assert_eq!(meta["outcome"], "done");
    assert_eq!(meta["status"], "ended");
    assert_eq!(meta["id"], id);
    assert_eq!(read(&dir.join("brief.md")), "write the readme");
    assert!(text(&output.stderr).contains(id), "{output:?}");
}

#[tokio::test]
async fn answering_an_ask_end_to_end() {
    let server = endpoint(vec![
        bash("finish ask 'which port?'"),
        bash("finish done using 8080"),
    ])
    .await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();

    let first = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .arg("--dir")
            .arg(project.path())
            .arg("serve it"),
        "",
    );
    assert_eq!(first.status.code(), Some(4), "{first:?}");
    let first_result = session_result(&first);
    assert_eq!(first_result["reason"], "which port?");
    let id = first_result["session"].as_str().unwrap();

    let second = output(
        lakeija_resume(&server, state.path())
            .arg("--dir")
            .arg(project.path())
            .args([id, "use", "8080"]),
        "",
    );

    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let second_result = session_result(&second);
    assert_eq!(second_result["session"], id);
    assert_eq!(second_result["reason"], "using 8080");
    assert_eq!(second_result["turns"], 1);

    // The whole second request: the system prompt, the first run's
    // conversation as it was, and the note with the answer.
    let requests = requests(&server).await;
    assert_eq!(requests.len(), 2);
    let system = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("bash"), "{system}");
    assert_eq!(
        requests[1]["messages"],
        json!([
            { "role": "system", "content": system },
            { "role": "user", "content": "serve it" },
            {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call",
                    "type": "function",
                    "function": {
                        "name": "bash",
                        "arguments": json!({ "command": "finish ask 'which port?'" }).to_string(),
                    },
                }],
            },
            { "role": "tool", "tool_call_id": "call", "content": "[exit 0]" },
            {
                "role": "user",
                "content": "[lakeija] The run was resumed with a new shell: the working \
        directory is /work, variables and functions are gone, and only files under /work were kept.\n\n\
        use 8080",
            },
        ])
    );
}

#[tokio::test]
async fn resume_without_a_message_is_a_usage_error() {
    let server = endpoint(vec![bash("finish ask 'which port?'")]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let first = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .arg("serve it"),
        "",
    );
    let id = session_result(&first)["session"]
        .as_str()
        .unwrap()
        .to_owned();

    for (args, stdin) in [(vec![id.as_str()], ""), (vec![id.as_str(), "  "], "")] {
        let output = output(
            lakeija_resume(&server, state.path())
                .current_dir(project.path())
                .args(&args),
            stdin,
        );
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(text(&output.stderr).contains("Usage:"), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
    let output = output(
        lakeija_resume(&server, state.path())
            .current_dir(project.path())
            .args([id.as_str(), "--message", "-"]),
        "",
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_message_from_stdin_or_a_file() {
    let server = endpoint(vec![
        bash("finish ask 'which port?'"),
        bash("finish ask 'sure?'"),
        bash("finish done ok"),
    ])
    .await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let first = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .arg("serve it"),
        "",
    );
    let id = session_result(&first)["session"]
        .as_str()
        .unwrap()
        .to_owned();

    let second = output(
        lakeija_resume(&server, state.path())
            .current_dir(project.path())
            .args([id.as_str(), "--message", "-"]),
        "port 9090\n",
    );
    assert_eq!(second.status.code(), Some(4), "{second:?}");
    std::fs::write(project.path().join("answer.txt"), "yes, sure").unwrap();
    let third = output(
        lakeija_resume(&server, state.path())
            .current_dir(project.path())
            .args([id.as_str(), "--message", "answer.txt"]),
        "",
    );
    assert_eq!(third.status.code(), Some(0), "{third:?}");

    let requests = requests(&server).await;
    let user_texts = |request: &Value| -> Vec<String> {
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect()
    };
    let texts = user_texts(&requests[2]);
    assert!(texts[1].ends_with("port 9090\n"), "{texts:?}");
    assert!(texts[2].ends_with("yes, sure"), "{texts:?}");
}

#[tokio::test]
async fn an_unknown_or_malformed_session() {
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let unknown = "01990000-0000-7000-8000-000000000000";

    for id in [unknown, "../../etc", "NOT-AN-ID"] {
        let output = output(
            lakeija_resume(&server, state.path())
                .current_dir(project.path())
                .args([id, "go on"]),
            "",
        );
        assert_eq!(output.status.code(), Some(3), "{id}: {output:?}");
        let result = result(&output);
        assert_eq!(result["outcome"], "error");
        assert!(result["reason"].as_str().unwrap().contains(id), "{result}");
        assert!(text(&output.stderr).contains(id), "{output:?}");
        assert!(result.get("session").is_none());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_state_directory_that_is_not_writable() {
    use std::os::unix::fs::PermissionsExt;
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::set_permissions(state.path(), std::fs::Permissions::from_mode(0o500)).unwrap();

    let output = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .arg("task"),
        "",
    );

    std::fs::set_permissions(state.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let result = result(&output);
    assert_eq!(result["outcome"], "error");
    let reason = result["reason"].as_str().unwrap();
    assert!(reason.contains(state.path().to_str().unwrap()), "{reason}");
    assert!(text(&output.stderr).contains(reason), "{output:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn no_state_directory_at_all() {
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .env_remove("XDG_STATE_HOME")
            .current_dir(project.path())
            .arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result(&output)["outcome"], "error");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("XDG_STATE_HOME") && stderr.contains("HOME"),
        "{stderr}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn resume_from_another_project() {
    let server = endpoint(vec![bash("finish ask 'which port?'")]).await;
    let project = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let first = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .arg("serve it"),
        "",
    );
    let id = session_result(&first)["session"]
        .as_str()
        .unwrap()
        .to_owned();

    let output = output(
        lakeija_resume(&server, state.path())
            .arg("--dir")
            .arg(other.path())
            .args([id.as_str(), "go on"]),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let result = result(&output);
    assert_eq!(result["outcome"], "error");
    let reason = result["reason"].as_str().unwrap();
    for dir in [project.path(), other.path()] {
        let dir = dir.canonicalize().unwrap();
        assert!(reason.contains(dir.to_str().unwrap()), "{reason}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_config_error_on_resume_names_the_session() {
    let server = endpoint(vec![bash("finish ask 'which port?'")]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let first = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .arg("serve it"),
        "",
    );
    let id = session_result(&first)["session"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::write(project.path().join("lakeija.json"), r#"{"model": {}}"#).unwrap();

    let output = output(
        lakeija_resume(&server, state.path())
            .current_dir(project.path())
            .args([id.as_str(), "go on"]),
        "",
    );

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let result = session_result(&output);
    assert_eq!(result["session"], id.as_str());
    assert!(result["reason"].as_str().unwrap().contains("lakeija.json"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn the_api_key_stays_out_of_the_session() {
    let server = endpoint(vec![bash("echo hi"), bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();

    let output = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .env("LAKEIJA_API_KEY", "sk-test-secret")
            .current_dir(project.path())
            .arg("task"),
        "",
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests[0].headers["authorization"],
        "Bearer sk-test-secret"
    );
    let dir = session_dir(state.path(), &session_result(&output));
    let found = files(&dir);
    assert!(found.len() >= 3, "{found:?}");
    for (path, contents) in found {
        assert!(!contents.contains("sk-test-secret"), "{path:?}");
    }
}

#[tokio::test]
async fn continuing_after_the_budget_ran_out() {
    let idle = json!({ "role": "assistant", "content": "hm" });
    let server = endpoint(vec![idle.clone(), idle, bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let first = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .env("LAKEIJA_MAX_TURNS", "2")
            .current_dir(project.path())
            .arg("task"),
        "",
    );
    assert_eq!(first.status.code(), Some(5), "{first:?}");
    let first_result = session_result(&first);
    let id = first_result["session"].as_str().unwrap();

    let second = output(
        lakeija_resume(&server, state.path())
            .env("LAKEIJA_MAX_TURNS", "2")
            .current_dir(project.path())
            .args([id, "continue"]),
        "",
    );

    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let second_result = session_result(&second);
    assert_eq!(second_result["turns"], 1);
    let meta: Value = serde_json::from_str(&read(
        &session_dir(state.path(), &second_result).join("meta.json"),
    ))
    .unwrap();
    assert_eq!(meta["invocations"], 2);
    assert_eq!(meta["turns"], 3);
    assert_eq!(meta["outcome"], "done");
    assert_eq!(
        meta["usage"],
        json!({ "input_tokens": 33, "output_tokens": 21 })
    );
}

#[test]
fn the_help_describes_sessions_and_exit_codes() {
    for command in ["run", "resume"] {
        let output = output(bare_lakeija().args([command, "--help"]), "");
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let help = text(&output.stdout);
        assert!(help.contains("session"), "{command}: {help}");
        assert!(help.contains("Exit codes"), "{command}: {help}");
        for code in [
            "0 done",
            "1 failed",
            "2 usage",
            "3 error",
            "4 ask",
            "5 budget_exhausted",
        ] {
            assert!(help.contains(code), "{command}: {code}: {help}");
        }
    }
    let help = output(bare_lakeija().args(["resume", "--help"]), "");
    let help = text(&help.stdout);
    assert!(
        help.contains("/work") && help.contains("--message"),
        "{help}"
    );
}

fn jsonl_lines(bytes: &[u8]) -> Vec<Value> {
    text(bytes)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{line:?}: {e}")))
        .collect()
}

#[tokio::test]
async fn a_parent_following_a_run() {
    let server = endpoint(vec![bash("ls"), bash("finish done ok")]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let output = output(
        lakeija_run(&server)
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .args(["--progress", "jsonl", "go"]),
        "",
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let result = session_result(&output);
    let lines = jsonl_lines(&output.stderr);
    assert_eq!(lines[0]["event"], "session");
    assert_eq!(lines[0]["id"], result["session"]);
    let at = lines
        .iter()
        .position(|l| l["event"] == "command" && l["command"] == "ls");
    let at = at.expect("a command event for ls");
    assert_eq!(lines[at + 1]["event"], "command_done");
    assert_eq!(lines[at + 1]["exit_code"], 0);
}

#[tokio::test]
async fn jsonl_progress_on_errors_stays_json() {
    let server = endpoint(vec![]).await;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // A config error: no model configured.
    let output = output(
        bare_lakeija()
            .env("XDG_STATE_HOME", state.path())
            .current_dir(project.path())
            .args(["run", "--progress", "jsonl", "go"]),
        "",
    );
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let lines = jsonl_lines(&output.stderr);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["event"], "warning");
    assert_eq!(lines[0]["message"], result(&output)["reason"]);

    // A session error.
    let output = output_of_resume(&server, state.path(), project.path());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let lines = jsonl_lines(&output.stderr);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["event"], "warning");
}

fn output_of_resume(server: &MockServer, state: &Path, project: &Path) -> Output {
    output(
        lakeija_resume(server, state).current_dir(project).args([
            "--progress",
            "jsonl",
            "01990000-0000-7000-8000-000000000000",
            "go",
        ]),
        "",
    )
}

fn run_in_project(server: &MockServer, state: &Path, project: &Path) -> String {
    let output = output(
        lakeija_run(server)
            .env("XDG_STATE_HOME", state)
            .current_dir(project)
            .arg("go"),
        "",
    );
    session_result(&output)["session"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn sessions_list_two_projects() {
    let server = endpoint(vec![
        bash("finish done a"),
        bash("finish done b1"),
        bash("finish done b2"),
    ])
    .await;
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = tempfile::tempdir().unwrap();
    run_in_project(&server, state.path(), a.path());
    let b1 = run_in_project(&server, state.path(), b.path());
    let b2 = run_in_project(&server, state.path(), b.path());

    let output = output(
        bare_lakeija()
            .env("XDG_STATE_HOME", state.path())
            .args(["sessions", "list", "--dir"])
            .arg(b.path()),
        "",
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let lines = jsonl_lines(&output.stdout);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["id"], b2);
    assert_eq!(lines[1]["id"], b1);
    let project = std::fs::canonicalize(b.path()).unwrap();
    for line in &lines {
        assert_eq!(line["project_dir"], project.to_str().unwrap());
        assert_eq!(line["outcome"], "done");
    }
}

#[tokio::test]
async fn sessions_list_skips_unreadable_and_handles_none() {
    let state = tempfile::tempdir().unwrap();
    let list = |state: &Path| {
        output(
            bare_lakeija()
                .env("XDG_STATE_HOME", state)
                .args(["sessions", "list"]),
            "",
        )
    };
    let none = list(state.path());
    assert_eq!(none.status.code(), Some(0), "{none:?}");
    assert!(none.stdout.is_empty() && none.stderr.is_empty(), "{none:?}");

    let server = endpoint(vec![bash("finish done a")]).await;
    let project = tempfile::tempdir().unwrap();
    let id = run_in_project(&server, state.path(), project.path());
    let bad = state
        .path()
        .join("lakeija/sessions/01990000-0000-7000-8000-000000000000");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("meta.json"), "nope").unwrap();
    let output = list(state.path());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let lines = jsonl_lines(&output.stdout);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["id"], id.as_str());
    assert!(text(&output.stderr).contains("warning"), "{output:?}");
}
