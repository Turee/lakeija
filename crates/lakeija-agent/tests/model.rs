//! The `model-client` spec, scenario by scenario: the scripted fake, and the
//! OpenAI-style adapter against a `wiremock` endpoint.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::openai::OpenAiChat;
use lakeija_agent::model::{
    Message, ModelClient, ModelError, ModelReply, ModelRequest, ToolArguments, ToolCall,
    ToolDefinition, Usage,
};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn bash_call(id: &str, command: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "bash".into(),
        arguments: ToolArguments::Json(json!({ "command": command })),
    }
}

fn request(messages: Vec<Message>) -> ModelRequest {
    ModelRequest {
        messages,
        tools: vec![ToolDefinition {
            name: "bash".into(),
            description: "Run a command".into(),
            parameters: json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"],
            }),
        }],
    }
}

fn hello() -> ModelRequest {
    request(vec![Message::User("hello".into())])
}

fn reply_body(message: Value) -> Value {
    json!({
        "choices": [{ "index": 0, "message": message }],
        "usage": { "prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18 },
    })
}

fn text_response(text: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(reply_body(json!({ "role": "assistant", "content": text })))
}

fn error_response(status: u16, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({ "error": { "message": message } }))
}

/// Answer `response` to the next `times` chat requests (always, if `None`).
async fn answer(server: &MockServer, response: ResponseTemplate, times: Option<u64>) {
    let mock = Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(response);
    match times {
        Some(times) => mock.up_to_n_times(times).mount(server).await,
        None => mock.mount(server).await,
    }
}

type Delays = Arc<Mutex<Vec<Duration>>>;

/// A client whose retry delays are recorded instead of slept.
fn client_at(base_url: &str, key: Option<&str>) -> (OpenAiChat, Delays) {
    let delays = Delays::default();
    let seen = delays.clone();
    let client = OpenAiChat::new(base_url, "test-model", key.map(String::from))
        .unwrap()
        .with_sleep(move |delay| {
            seen.lock().unwrap().push(delay);
            Box::pin(async {})
        });
    (client, delays)
}

fn client(server: &MockServer) -> (OpenAiChat, Delays) {
    client_at(&format!("{}/v1", server.uri()), Some("sk-test"))
}

async fn received(server: &MockServer) -> Vec<wiremock::Request> {
    server.received_requests().await.unwrap()
}

fn secs(values: &[u64]) -> Vec<Duration> {
    values.iter().map(|s| Duration::from_secs(*s)).collect()
}

#[tokio::test]
async fn scripted_replies_come_in_order_and_requests_are_recorded() {
    let call = ModelReply {
        tool_calls: vec![bash_call("c1", "ls")],
        ..ModelReply::default()
    };
    let text = ModelReply {
        text: Some("all done".into()),
        ..ModelReply::default()
    };
    let fake = ScriptedModel::new([call.clone(), text.clone()]);
    let model: &dyn ModelClient = &fake;

    let first = hello();
    let second = request(vec![Message::User("again".into())]);
    assert_eq!(model.complete(&first).await.unwrap(), call);
    assert_eq!(model.complete(&second).await.unwrap(), text);
    assert_eq!(fake.requests(), vec![first, second]);
}

#[tokio::test]
async fn a_script_that_runs_out_is_a_model_error() {
    let fake = ScriptedModel::new([]);
    let error = fake.complete(&hello()).await.unwrap_err();
    assert_eq!(error, ModelError::ScriptExhausted);
    assert!(error.to_string().contains("exhausted"), "{error}");
}

#[tokio::test]
async fn sends_model_messages_tools_and_key_and_parses_text_and_usage() {
    let server = MockServer::start().await;
    answer(&server, text_response("hi there"), None).await;
    let (client, _) = client(&server);

    let reply = client
        .complete(&request(vec![
            Message::System("be brief".into()),
            Message::User("hello".into()),
        ]))
        .await
        .unwrap();

    assert_eq!(reply.text.as_deref(), Some("hi there"));
    assert!(reply.tool_calls.is_empty());
    assert_eq!(
        reply.usage,
        Usage {
            input_tokens: 11,
            output_tokens: 7
        }
    );

    let sent = &received(&server).await[0];
    assert_eq!(sent.headers["authorization"], "Bearer sk-test");
    let body: Value = sent.body_json().unwrap();
    assert_eq!(body["model"], "test-model");
    assert_eq!(
        body["messages"],
        json!([
            { "role": "system", "content": "be brief" },
            { "role": "user", "content": "hello" },
        ])
    );
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "bash");
    assert_eq!(
        body["tools"][0]["function"]["parameters"]["required"],
        json!(["command"])
    );
}

#[tokio::test]
async fn a_tool_call_comes_back() {
    let server = MockServer::start().await;
    let message = json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "c1",
            "type": "function",
            "function": { "name": "bash", "arguments": "{\"command\":\"ls\"}" },
        }],
    });
    answer(
        &server,
        ResponseTemplate::new(200).set_body_json(reply_body(message)),
        None,
    )
    .await;

    let reply = client(&server).0.complete(&hello()).await.unwrap();

    assert_eq!(reply.text, None);
    assert_eq!(reply.tool_calls, vec![bash_call("c1", "ls")]);
}

#[tokio::test]
async fn tool_results_go_back_with_the_call_they_answer() {
    let server = MockServer::start().await;
    answer(&server, text_response("ok"), None).await;

    client(&server)
        .0
        .complete(&request(vec![
            Message::Assistant {
                text: None,
                tool_calls: vec![
                    bash_call("c1", "ls"),
                    ToolCall {
                        id: "c2".into(),
                        name: "bash".into(),
                        arguments: ToolArguments::Invalid("{oops".into()),
                    },
                ],
            },
            Message::Tool {
                call_id: "c1".into(),
                content: "README.md\n[exit 0]".into(),
            },
        ]))
        .await
        .unwrap();

    let body: Value = received(&server).await[0].body_json().unwrap();
    let calls = &body["messages"][0]["tool_calls"];
    assert_eq!(body["messages"][0]["role"], "assistant");
    assert_eq!(calls[0]["type"], "function");
    assert_eq!(calls[0]["function"]["arguments"], r#"{"command":"ls"}"#);
    assert_eq!(calls[1]["function"]["arguments"], "{oops");
    assert_eq!(
        body["messages"][1],
        json!({ "role": "tool", "tool_call_id": "c1", "content": "README.md\n[exit 0]" })
    );
}

#[tokio::test]
async fn no_key_means_no_authorization_header() {
    let server = MockServer::start().await;
    answer(&server, text_response("ok"), None).await;
    let (client, _) = client_at(&format!("{}/v1/", server.uri()), None);

    client.complete(&hello()).await.unwrap();

    assert!(
        !received(&server).await[0]
            .headers
            .contains_key("authorization")
    );
}

#[tokio::test]
async fn malformed_tool_arguments_are_marked_invalid() {
    let server = MockServer::start().await;
    let message = json!({
        "role": "assistant",
        "tool_calls": [{
            "id": "c1",
            "type": "function",
            "function": { "name": "bash", "arguments": "{\"command\": " },
        }],
    });
    answer(
        &server,
        ResponseTemplate::new(200).set_body_json(reply_body(message)),
        None,
    )
    .await;

    let reply = client(&server).0.complete(&hello()).await.unwrap();

    assert_eq!(
        reply.tool_calls[0].arguments,
        ToolArguments::Invalid("{\"command\": ".into())
    );
}

#[tokio::test]
async fn rate_limited_once_then_succeeds_after_retry_after() {
    let server = MockServer::start().await;
    let limited = error_response(429, "slow down").insert_header("Retry-After", "2");
    answer(&server, limited, Some(1)).await;
    answer(&server, text_response("ok"), None).await;
    let (client, delays) = client(&server);

    let reply = client.complete(&hello()).await.unwrap();

    assert_eq!(reply.text.as_deref(), Some("ok"));
    assert_eq!(*delays.lock().unwrap(), secs(&[2]));
    assert_eq!(received(&server).await.len(), 2);
}

#[tokio::test]
async fn server_errors_are_retried_three_times_with_growing_delays() {
    let server = MockServer::start().await;
    answer(&server, error_response(503, "overloaded"), None).await;
    let (client, delays) = client(&server);

    let error = client.complete(&hello()).await.unwrap_err();

    assert_eq!(
        error,
        ModelError::Status {
            status: 503,
            message: "overloaded".into()
        }
    );
    assert_eq!(*delays.lock().unwrap(), secs(&[1, 4, 16]));
    assert_eq!(received(&server).await.len(), 4);
}

#[tokio::test]
async fn connection_errors_are_retried_and_reported() {
    // Bind a port and free it again, so nothing listens there.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (client, delays) = client_at(&format!("http://127.0.0.1:{port}/v1"), None);

    let error = client.complete(&hello()).await.unwrap_err();

    assert!(matches!(error, ModelError::Connection(_)), "{error:?}");
    assert_eq!(*delays.lock().unwrap(), secs(&[1, 4, 16]));
}

#[tokio::test]
async fn a_bad_key_fails_at_once_with_status_and_message() {
    let server = MockServer::start().await;
    answer(&server, error_response(401, "Incorrect API key"), None).await;
    let (client, delays) = client(&server);

    let error = client.complete(&hello()).await.unwrap_err().to_string();

    assert!(error.contains("401"), "{error}");
    assert!(error.contains("Incorrect API key"), "{error}");
    assert!(delays.lock().unwrap().is_empty());
    assert_eq!(received(&server).await.len(), 1);
}

#[tokio::test]
async fn a_plain_text_error_body_is_the_message() {
    let server = MockServer::start().await;
    answer(
        &server,
        ResponseTemplate::new(404).set_body_string("no such route\n"),
        None,
    )
    .await;

    let error = client(&server).0.complete(&hello()).await.unwrap_err();

    assert_eq!(
        error,
        ModelError::Status {
            status: 404,
            message: "no such route".into()
        }
    );
}

#[tokio::test]
async fn an_unreadable_reply_is_an_error() {
    let server = MockServer::start().await;
    answer(
        &server,
        ResponseTemplate::new(200).set_body_json(json!({ "choices": [] })),
        None,
    )
    .await;

    let error = client(&server).0.complete(&hello()).await.unwrap_err();

    assert!(matches!(error, ModelError::InvalidReply(_)), "{error:?}");
}
