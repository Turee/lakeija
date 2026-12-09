//! The model port: the only way the agent reaches a model.
//!
//! The port speaks lakeija's own types: a [`ModelRequest`] holds the
//! conversation and the tools on offer, and a [`ModelReply`] holds the text,
//! the tool calls and the token usage that came back. Which provider answers,
//! and in what wire format, stays inside the adapter: [`openai::OpenAiChat`]
//! for OpenAI-style endpoints, [`fake::ScriptedModel`] for tests.

pub mod fake;
pub mod openai;
mod wire;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// A model the agent talks to, one request at a time.
#[async_trait]
pub trait ModelClient: Send + Sync {
    /// Send the conversation and return the assistant's reply.
    async fn complete(&self, request: &ModelRequest) -> Result<ModelReply, ModelError>;
}

/// One request: the whole conversation so far, and the tools on offer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
}

/// One message of the conversation. Serialises to lakeija's own JSON, keyed
/// by `role` (see the sessions' transcript format).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(into = "wire::WireMessage", from = "wire::WireMessage")]
pub enum Message {
    System(String),
    User(String),
    /// What the model answered earlier.
    Assistant {
        text: Option<String>,
        tool_calls: Vec<ToolCall>,
    },
    /// The result of the tool call `call_id`.
    Tool {
        call_id: String,
        content: String,
    },
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    /// The JSON Schema of the tool's arguments.
    pub parameters: serde_json::Value,
}

/// The model's request to run a tool. Serialises with `arguments`, or with
/// `arguments_raw` when they were not valid JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(into = "wire::WireToolCall", try_from = "wire::WireToolCall")]
pub struct ToolCall {
    /// Ties the tool's result to this call.
    pub id: String,
    pub name: String,
    pub arguments: ToolArguments,
}

/// The arguments of a tool call, as the model wrote them.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolArguments {
    /// Valid JSON. Whether it fits the tool's schema is not checked.
    Json(serde_json::Value),
    /// Text that is not valid JSON, kept so the model can be told.
    Invalid(String),
}

/// What the model answered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelReply {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
}

/// Tokens spent. All zero if the provider does not say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// Why no reply came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// The endpoint answered with a failure status.
    Status { status: u16, message: String },
    /// The endpoint could not be reached, or the connection broke.
    Connection(String),
    /// The request took too long.
    Timeout(String),
    /// The client or the request could not be built, e.g. from a bad URL.
    Setup(String),
    /// The endpoint answered with something that is not a reply.
    InvalidReply(String),
    /// A [`fake::ScriptedModel`] was asked for more replies than it holds.
    ScriptExhausted,
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status { status, message } => {
                write!(f, "the model endpoint answered HTTP {status}: {message}")
            }
            Self::Connection(message) => {
                write!(f, "cannot reach the model endpoint: {message}")
            }
            Self::Timeout(message) => write!(f, "the model request timed out: {message}"),
            Self::Setup(message) => write!(f, "cannot build the model request: {message}"),
            Self::InvalidReply(message) => {
                write!(f, "the model endpoint sent an invalid reply: {message}")
            }
            Self::ScriptExhausted => f.write_str("the scripted model's script is exhausted"),
        }
    }
}

impl std::error::Error for ModelError {}
