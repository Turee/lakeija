//! `messages.jsonl`: one JSON message per line.

use std::path::Path;

use crate::model::Message;

use super::SessionError;

/// One line, with its newline.
pub(crate) fn line(message: &Message) -> String {
    let mut line = serde_json::to_string(message).expect("a message is always serialisable");
    line.push('\n');
    line
}

/// The whole file for `messages`.
pub(crate) fn encode(messages: &[Message]) -> String {
    messages.iter().map(line).collect()
}

/// The messages in `text`, read from `file`. A last line that does not parse
/// (a write cut by a kill) is dropped; one anywhere else is an error naming
/// the file and the line. Blank lines are skipped.
pub(crate) fn decode(text: &str, file: &Path) -> Result<Vec<Message>, SessionError> {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
        .filter(|(_, line)| !line.trim().is_empty())
        .collect();
    let mut messages = Vec::with_capacity(lines.len());
    for (at, (number, line)) in lines.iter().enumerate() {
        match serde_json::from_str(line) {
            Ok(message) => messages.push(message),
            Err(_) if at + 1 == lines.len() => {}
            Err(error) => {
                return Err(SessionError::Corrupt {
                    file: file.to_path_buf(),
                    line: Some(*number),
                    message: error.to_string(),
                });
            }
        }
    }
    Ok(messages)
}
