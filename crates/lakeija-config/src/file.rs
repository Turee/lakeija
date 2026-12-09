//! The two files: their shapes, which also give the JSON Schemas, and how
//! they are read.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;
use std::time::Duration;

use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::error::Category;

use crate::{CommandConfig, ConfigError, bytes, seconds};

/// lakeija's home config: config.json.
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HomeConfig {
    /// The JSON Schema of this file, for editors. lakeija ignores it.
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    /// The model to talk to.
    pub model: Option<ModelKeys>,
    /// Default budgets for every project.
    pub budgets: Option<BudgetKeys>,
}

/// lakeija's project config: lakeija.json.
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectConfig {
    /// The JSON Schema of this file, for editors. lakeija ignores it.
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    /// The project's commands, by name.
    #[schemars(extend("propertyNames" = { "pattern": "^[A-Za-z0-9_][A-Za-z0-9_.-]*$" }))]
    pub commands: Option<BTreeMap<String, CommandKeys>>,
    /// The project's budgets.
    pub budgets: Option<BudgetKeys>,
}

/// An OpenAI-style chat completions endpoint.
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelKeys {
    /// The endpoint's base URL.
    pub base_url: Option<String>,
    /// The model id.
    pub model: Option<String>,
    /// The API key, if the endpoint needs one.
    pub api_key: Option<String>,
}

/// The limits of a run.
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetKeys {
    /// The most model requests of a run.
    pub max_turns: Option<NonZeroU32>,
    /// The most input and output tokens of a run, together.
    pub max_tokens: Option<NonZeroU64>,
    /// The longest a run takes, in seconds.
    pub max_wall_time_secs: Option<NonZeroU64>,
    /// The longest one command takes, in seconds.
    pub command_timeout_secs: Option<NonZeroU64>,
    /// The most output one command passes on, in bytes.
    pub output_budget_bytes: Option<NonZeroU64>,
}

/// A command the model can call by its name.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommandKeys {
    /// The program and its first arguments.
    #[schemars(length(min = 1))]
    argv: Vec<String>,
    /// What the command does, for the model.
    description: Option<String>,
    /// The longest the command takes, in seconds.
    timeout_secs: Option<NonZeroU64>,
    /// The most output the command passes on, in bytes.
    output_budget_bytes: Option<NonZeroU64>,
}

/// The JSON Schema of the home config.
pub fn home_schema() -> Value {
    schema_for!(HomeConfig).to_value()
}

/// The JSON Schema of `lakeija.json`.
pub fn project_schema() -> Value {
    schema_for!(ProjectConfig).to_value()
}

/// The file at `path`, or the empty config when there is none.
pub(crate) fn read<T: DeserializeOwned + Default>(path: &Path) -> Result<T, ConfigError> {
    let source = path.display().to_string();
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|error| error.in_source(source)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(T::default())
        }
        Err(error) => Err(ConfigError::new(format!("cannot read: {error}")).in_source(source)),
    }
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T, ConfigError> {
    let mut json = serde_json::Deserializer::from_str(text);
    let config = serde_path_to_error::deserialize(&mut json).map_err(|error| {
        let key = error.path().to_string();
        let error = error.into_inner();
        // A syntax error is not about a key; "." is the whole file.
        let about_a_key = error.classify() == Category::Data && key != ".";
        let found = json_error(&error);
        if about_a_key {
            found.at_key(key)
        } else {
            found
        }
    })?;
    json.end().map_err(|error| json_error(&error))?;
    // serde also reads a struct from an array, which the schemas do not allow.
    let value: Value = serde_json::from_str(text).map_err(|error| json_error(&error))?;
    objects_only(&value)?;
    Ok(config)
}

fn json_error(error: &serde_json::Error) -> ConfigError {
    let (line, column) = (error.line(), error.column());
    let text = error.to_string();
    let suffix = format!(" at line {line} column {column}");
    let mut found = ConfigError::new(without_value(text.strip_suffix(&suffix).unwrap_or(&text)));
    found.position = (line > 0).then_some((line, column));
    found
}

/// serde quotes the value it did not expect, and that value may be the API
/// key: keep only what was expected.
fn without_value(message: &str) -> String {
    let Some((kind, rest)) = message.split_once(": ") else {
        return message.to_owned();
    };
    if !matches!(kind, "invalid type" | "invalid value" | "invalid length") {
        return message.to_owned();
    }
    let expected = match rest.rsplit_once(", expected ") {
        Some((_, "u32" | "u64" | "a nonzero u32" | "a nonzero u64")) => "a positive integer",
        Some((_, expected)) if expected.starts_with("struct ") => "an object",
        Some((_, expected)) => expected,
        None => return kind.to_owned(),
    };
    format!("{kind}: expected {expected}")
}

/// Fail if a place that holds an object holds an array.
fn objects_only(file: &Value) -> Result<(), ConfigError> {
    let expected = || ConfigError::new("invalid type: expected an object");
    if file.is_array() {
        return Err(expected());
    }
    for key in ["model", "budgets", "commands"] {
        if file[key].is_array() {
            return Err(expected().at_key(key));
        }
    }
    let commands = file["commands"].as_object().into_iter().flatten();
    for (name, command) in commands {
        if command.is_array() {
            return Err(expected().at_key(format!("commands.{name}")));
        }
    }
    Ok(())
}

/// The registered commands of the project config at `path`, checked.
pub(crate) fn commands(
    path: &Path,
    commands: BTreeMap<String, CommandKeys>,
    reserved: &dyn Fn(&str) -> Option<String>,
    command_timeout: Duration,
) -> Result<BTreeMap<String, CommandConfig>, ConfigError> {
    let error = |key: String, message: &str| {
        Err(ConfigError::new(message)
            .at_key(key)
            .in_source(path.display().to_string()))
    };
    commands
        .into_iter()
        .map(|(name, keys)| {
            if !is_command_name(&name) {
                return error(
                    format!("commands.{name}"),
                    "not a command name: use letters, digits, `_`, `.` and `-`, \
                     not starting with `.` or `-`",
                );
            }
            if let Some(what) = reserved(&name) {
                return error(
                    format!("commands.{name}"),
                    &format!("`{name}` is {what}: a command must not shadow it"),
                );
            }
            if keys.argv.is_empty() {
                return error(format!("commands.{name}.argv"), "must not be empty");
            }
            if keys.timeout_secs.map(seconds) > Some(command_timeout) {
                let budget = command_timeout.as_secs();
                return error(
                    format!("commands.{name}.timeout_secs"),
                    &format!(
                        "above the command timeout budget of {budget} s \
                         (budgets.command_timeout_secs)"
                    ),
                );
            }
            let command = CommandConfig {
                argv: keys.argv,
                description: keys.description,
                timeout: keys.timeout_secs.map(seconds),
                output_budget_bytes: keys.output_budget_bytes.map(bytes),
            };
            Ok((name, command))
        })
        .collect()
}

/// `^[A-Za-z0-9_][A-Za-z0-9_.-]*$`
fn is_command_name(name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    name.starts_with(word) && name.chars().all(|c| word(c) || c == '.' || c == '-')
}
