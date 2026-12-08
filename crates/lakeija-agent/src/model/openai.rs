//! The adapter for OpenAI-style chat completions, without streaming.
//!
//! The wire format lives in this module only.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Message, ModelClient, ModelError, ModelReply, ModelRequest, ToolArguments, ToolCall,
    ToolDefinition, Usage,
};

/// The default limit of one request: 10 minutes.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// The waits before the retries; their number is the number of retries.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(4),
    Duration::from_secs(16),
];

/// The longest wait a `Retry-After` header can ask for.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

/// The most bytes of an error body that is not JSON kept in an error.
const MAX_ERROR_BODY: usize = 1000;

type Sleep = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A client of `<base_url>/chat/completions`.
///
/// A request that fails with HTTP 429, a 5xx status or a connection error is
/// retried up to 3 times, after 1, 4 and 16 seconds, or after the time the
/// endpoint's `Retry-After` header names.
pub struct OpenAiChat {
    http: Client,
    url: String,
    model: String,
    api_key: Option<String>,
    sleep: Sleep,
}

impl OpenAiChat {
    /// A client for `model` at `base_url` (for example
    /// `http://localhost:8080/v1`). Without an `api_key` no `Authorization`
    /// header is sent.
    pub fn new(
        base_url: &str,
        model: impl Into<String>,
        api_key: Option<String>,
    ) -> Result<Self, ModelError> {
        let http = Client::builder()
            .timeout(DEFAULT_REQUEST_TIMEOUT)
            .build()
            .map_err(|error| ModelError::Setup(describe(&error)))?;
        Ok(Self {
            http,
            url: format!("{}/chat/completions", base_url.trim_end_matches('/')),
            model: model.into(),
            api_key,
            sleep: Arc::new(|delay| Box::pin(tokio::time::sleep(delay))),
        })
    }

    /// Wait between retries with `sleep` instead of the timer, so tests do
    /// not wait for real.
    pub fn with_sleep(
        mut self,
        sleep: impl Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync + 'static,
    ) -> Self {
        self.sleep = Arc::new(sleep);
        self
    }

    /// One request, no retries.
    async fn send(&self, body: &WireRequest<'_>) -> Result<ModelReply, Failure> {
        let mut request = self.http.post(&self.url).json(body);
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(Failure::from_transport)?;
        let status = response.status();
        let retry_after = retry_after(response.headers());
        let body = response.bytes().await;

        if !status.is_success() {
            let retry = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            return Err(Failure {
                error: ModelError::Status {
                    status: status.as_u16(),
                    // The status says enough if the body cannot be read.
                    message: provider_message(&body.unwrap_or_default()),
                },
                retry,
                retry_after,
            });
        }
        let body = body.map_err(Failure::from_transport)?;
        parse_reply(&body).map_err(|error| Failure {
            error,
            retry: false,
            retry_after: None,
        })
    }
}

#[async_trait]
impl ModelClient for OpenAiChat {
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply, ModelError> {
        let body = WireRequest::new(&self.model, request);
        let mut delays = RETRY_DELAYS.iter();
        loop {
            let failure = match self.send(&body).await {
                Ok(reply) => return Ok(reply),
                Err(failure) => failure,
            };
            match delays.next() {
                Some(delay) if failure.retry => {
                    (self.sleep)(failure.retry_after.unwrap_or(*delay)).await;
                }
                _ => return Err(failure.error),
            }
        }
    }
}

/// A failed attempt, and whether another one is worth making.
struct Failure {
    error: ModelError,
    retry: bool,
    retry_after: Option<Duration>,
}

impl Failure {
    /// A failure with no reply: connection errors are retried, a request
    /// that ran out of time or could not be built is not.
    fn from_transport(error: reqwest::Error) -> Self {
        let message = describe(&error);
        let (error, retry) = if error.is_builder() {
            (ModelError::Setup(message), false)
        } else if error.is_timeout() && !error.is_connect() {
            (ModelError::Timeout(message), false)
        } else {
            (ModelError::Connection(message), true)
        };
        Self {
            error,
            retry,
            retry_after: None,
        }
    }
}

/// The error with its causes, which hold what actually went wrong.
fn describe(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

/// `Retry-After` as a wait: a number of seconds or an HTTP date.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let wait = match value.parse() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => httpdate::parse_http_date(value)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    };
    Some(wait.min(MAX_RETRY_AFTER))
}

/// What the provider said in an error body.
fn provider_message(body: &[u8]) -> String {
    if let Ok(json) = serde_json::from_slice::<Value>(body) {
        let message = [&json["error"]["message"], &json["error"], &json["message"]]
            .into_iter()
            .find_map(Value::as_str);
        if let Some(message) = message {
            return message.to_owned();
        }
    }
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    if text.is_empty() {
        return "no message".to_owned();
    }
    text[..text.floor_char_boundary(MAX_ERROR_BODY)].to_owned()
}

fn parse_reply(body: &[u8]) -> Result<ModelReply, ModelError> {
    let reply: WireReply = serde_json::from_slice(body)
        .map_err(|error| ModelError::InvalidReply(error.to_string()))?;
    let message = reply
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| ModelError::InvalidReply("no choices".to_owned()))?
        .message;
    let tool_calls = message
        .tool_calls
        .unwrap_or_default()
        .into_iter()
        .map(|call| ToolCall {
            id: call.id,
            name: call.function.name,
            arguments: match serde_json::from_str(&call.function.arguments) {
                Ok(json) => ToolArguments::Json(json),
                Err(_) => ToolArguments::Invalid(call.function.arguments),
            },
        })
        .collect();
    let usage = reply.usage.unwrap_or_default();
    Ok(ModelReply {
        text: message.content.filter(|text| !text.is_empty()),
        tool_calls,
        usage: Usage {
            input_tokens: usage.prompt_tokens.unwrap_or(0),
            output_tokens: usage.completion_tokens.unwrap_or(0),
        },
    })
}

#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
}

impl<'a> WireRequest<'a> {
    fn new(model: &'a str, request: &'a ModelRequest) -> Self {
        Self {
            model,
            messages: request.messages.iter().map(WireMessage::from).collect(),
            tools: request.tools.iter().map(WireTool::from).collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
enum WireMessage<'a> {
    System {
        content: &'a str,
    },
    User {
        content: &'a str,
    },
    Assistant {
        content: Option<&'a str>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<WireCall<'a>>,
    },
    Tool {
        tool_call_id: &'a str,
        content: &'a str,
    },
}

impl<'a> From<&'a Message> for WireMessage<'a> {
    fn from(message: &'a Message) -> Self {
        match message {
            Message::System(content) => Self::System { content },
            Message::User(content) => Self::User { content },
            Message::Assistant { text, tool_calls } => Self::Assistant {
                // Content may be null only next to tool calls.
                content: text
                    .as_deref()
                    .or_else(|| tool_calls.is_empty().then_some("")),
                tool_calls: tool_calls.iter().map(WireCall::from).collect(),
            },
            Message::Tool { call_id, content } => Self::Tool {
                tool_call_id: call_id,
                content,
            },
        }
    }
}

#[derive(Serialize)]
struct WireCall<'a> {
    id: &'a str,
    r#type: &'static str,
    function: WireCallFunction<'a>,
}

#[derive(Serialize)]
struct WireCallFunction<'a> {
    name: &'a str,
    arguments: String,
}

impl<'a> From<&'a ToolCall> for WireCall<'a> {
    fn from(call: &'a ToolCall) -> Self {
        Self {
            id: &call.id,
            r#type: "function",
            function: WireCallFunction {
                name: &call.name,
                arguments: match &call.arguments {
                    ToolArguments::Json(json) => json.to_string(),
                    ToolArguments::Invalid(raw) => raw.clone(),
                },
            },
        }
    }
}

#[derive(Serialize)]
struct WireTool<'a> {
    r#type: &'static str,
    function: WireToolFunction<'a>,
}

#[derive(Serialize)]
struct WireToolFunction<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

impl<'a> From<&'a ToolDefinition> for WireTool<'a> {
    fn from(tool: &'a ToolDefinition) -> Self {
        Self {
            r#type: "function",
            function: WireToolFunction {
                name: &tool.name,
                description: &tool.description,
                parameters: &tool.parameters,
            },
        }
    }
}

#[derive(Deserialize)]
struct WireReply {
    choices: Vec<WireChoice>,
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct WireChoice {
    message: WireReplyMessage,
}

#[derive(Deserialize)]
struct WireReplyMessage {
    content: Option<String>,
    tool_calls: Option<Vec<WireReplyCall>>,
}

#[derive(Deserialize)]
struct WireReplyCall {
    id: String,
    function: WireReplyFunction,
}

#[derive(Deserialize)]
struct WireReplyFunction {
    name: String,
    arguments: String,
}

#[derive(Default, Deserialize)]
struct WireUsage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(value: &str) -> Option<Duration> {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, value.parse().unwrap());
        retry_after(&headers)
    }

    #[test]
    fn retry_after_takes_seconds_or_a_date_and_is_capped() {
        assert_eq!(wait_for("7"), Some(Duration::from_secs(7)));
        assert_eq!(wait_for("86400"), Some(MAX_RETRY_AFTER));
        assert_eq!(
            wait_for("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(wait_for("soon"), None);
    }
}
