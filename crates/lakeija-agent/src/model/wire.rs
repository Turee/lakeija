//! lakeija's own JSON for a message, as a session's transcript keeps it.
//!
//! The message types hold their data in tuple variants, which serde cannot
//! tag with a `role`, so they go through these mirror types.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Message, ToolArguments, ToolCall};

#[derive(Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub(super) enum WireMessage {
    System {
        content: String,
    },
    User {
        content: String,
    },
    Assistant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default)]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        content: String,
    },
}

impl From<Message> for WireMessage {
    fn from(message: Message) -> Self {
        match message {
            Message::System(content) => Self::System { content },
            Message::User(content) => Self::User { content },
            Message::Assistant { text, tool_calls } => Self::Assistant { text, tool_calls },
            Message::Tool { call_id, content } => Self::Tool { call_id, content },
        }
    }
}

impl From<WireMessage> for Message {
    fn from(message: WireMessage) -> Self {
        match message {
            WireMessage::System { content } => Self::System(content),
            WireMessage::User { content } => Self::User(content),
            WireMessage::Assistant { text, tool_calls } => Self::Assistant { text, tool_calls },
            WireMessage::Tool { call_id, content } => Self::Tool { call_id, content },
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireToolCall {
    id: String,
    name: String,
    /// Present when the arguments were valid JSON (`null` included).
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    arguments: Option<Value>,
    /// Present, in place of `arguments`, when they were not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arguments_raw: Option<String>,
}

/// Reads a present value, `null` too, as `Some`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

impl From<ToolCall> for WireToolCall {
    fn from(call: ToolCall) -> Self {
        let (arguments, arguments_raw) = match call.arguments {
            ToolArguments::Json(value) => (Some(value), None),
            ToolArguments::Invalid(raw) => (None, Some(raw)),
        };
        Self {
            id: call.id,
            name: call.name,
            arguments,
            arguments_raw,
        }
    }
}

impl TryFrom<WireToolCall> for ToolCall {
    type Error = String;

    fn try_from(call: WireToolCall) -> Result<Self, String> {
        let arguments = match (call.arguments, call.arguments_raw) {
            (Some(value), None) => ToolArguments::Json(value),
            (None, Some(raw)) => ToolArguments::Invalid(raw),
            (None, None) => return Err("a tool call needs `arguments` or `arguments_raw`".into()),
            (Some(_), Some(_)) => {
                return Err("a tool call has both `arguments` and `arguments_raw`".into());
            }
        };
        Ok(Self {
            id: call.id,
            name: call.name,
            arguments,
        })
    }
}
