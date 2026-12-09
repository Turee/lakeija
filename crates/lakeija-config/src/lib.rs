//! Configuration for lakeija: the home config, the project's `lakeija.json`
//! and the environment, merged setting by setting.
//!
//! The caller hands in the environment as a map and the directories as paths,
//! so this crate never reads (or sets) the variables of its own process.

mod error;
mod file;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

pub use crate::error::ConfigError;
use crate::file::{BudgetKeys, HomeConfig, ProjectConfig};
pub use crate::file::{home_schema, project_schema};

/// The endpoint's base URL, for example `http://localhost:8080/v1`. Required.
pub const BASE_URL_VAR: &str = "LAKEIJA_BASE_URL";
/// The model id. Required.
pub const MODEL_VAR: &str = "LAKEIJA_MODEL";
/// The endpoint's API key. Optional.
pub const API_KEY_VAR: &str = "LAKEIJA_API_KEY";
/// The turn budget.
pub const MAX_TURNS_VAR: &str = "LAKEIJA_MAX_TURNS";
/// The token budget.
pub const MAX_TOKENS_VAR: &str = "LAKEIJA_MAX_TOKENS";
/// The wall-time budget of a run, in seconds.
pub const MAX_WALL_TIME_VAR: &str = "LAKEIJA_MAX_WALL_TIME_SECS";
/// The timeout of one command, in seconds.
pub const COMMAND_TIMEOUT_VAR: &str = "LAKEIJA_COMMAND_TIMEOUT_SECS";
/// The output budget of one command, in bytes.
pub const OUTPUT_BUDGET_VAR: &str = "LAKEIJA_OUTPUT_BUDGET_BYTES";

/// The project config's file name, in the project directory.
pub const PROJECT_FILE: &str = "lakeija.json";

/// The directories the home config and the sessions are looked for in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dirs {
    /// `$XDG_CONFIG_HOME`, if set.
    pub config_home: Option<PathBuf>,
    /// `$HOME`, if set.
    pub home: Option<PathBuf>,
    /// `$XDG_STATE_HOME`, if set.
    pub state_home: Option<PathBuf>,
}

impl Dirs {
    /// The directories `env` names. An empty variable counts as unset.
    pub fn from_env(env: &HashMap<String, String>) -> Self {
        let path = |name| variable(env, name).map(PathBuf::from);
        Self {
            config_home: path("XDG_CONFIG_HOME"),
            home: path("HOME"),
            state_home: path("XDG_STATE_HOME"),
        }
    }

    /// Where the home config is, if either directory is known.
    pub fn home_config(&self) -> Option<PathBuf> {
        let config_home = self
            .config_home
            .clone()
            .or_else(|| Some(self.home.as_ref()?.join(".config")))?;
        Some(config_home.join("lakeija").join("config.json"))
    }

    /// Where sessions are kept, if either directory is known:
    /// `$XDG_STATE_HOME/lakeija/sessions`, else `~/.local/state/lakeija/sessions`.
    pub fn sessions_dir(&self) -> Option<PathBuf> {
        let state_home = self
            .state_home
            .clone()
            .or_else(|| Some(self.home.as_ref()?.join(".local").join("state")))?;
        Some(state_home.join("lakeija").join("sessions"))
    }
}

/// Everything a run takes from the files and the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub model: ModelSettings,
    pub budgets: Budgets,
    /// The project's registered commands, by name.
    pub commands: BTreeMap<String, CommandConfig>,
}

/// The model to talk to.
#[derive(Clone, PartialEq, Eq)]
pub struct ModelSettings {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

/// Leaves the key out, so that it cannot end up in a log.
impl fmt::Debug for ModelSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelSettings")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

/// The limits of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    pub max_turns: u32,
    pub max_tokens: u64,
    pub max_wall_time: Duration,
    pub command_timeout: Duration,
    pub output_budget_bytes: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            max_turns: 1000,
            max_tokens: 20_000_000,
            max_wall_time: Duration::from_secs(4 * 60 * 60),
            command_timeout: Duration::from_secs(10 * 60),
            output_budget_bytes: 30_000,
        }
    }
}

/// A command the project registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandConfig {
    /// The program and its first arguments. Never empty.
    pub argv: Vec<String>,
    pub description: Option<String>,
    pub timeout: Option<Duration>,
    pub output_budget_bytes: Option<usize>,
}

/// Load the config of a run on `project_dir`. A missing file counts as empty.
/// Each setting comes from `env`, else the project config, else the home
/// config, else its default.
///
/// `reserved` says what a command name would shadow, if anything (for the
/// agent, `lakeija_agent::shadowed`): such a command is an error.
pub fn load(
    env: &HashMap<String, String>,
    dirs: &Dirs,
    project_dir: &Path,
    reserved: &dyn Fn(&str) -> Option<String>,
) -> Result<Config, ConfigError> {
    let home_path = dirs.home_config();
    let home: HomeConfig = match &home_path {
        Some(path) => file::read(path)?,
        None => HomeConfig::default(),
    };
    let project_path = project_dir.join(PROJECT_FILE);
    let project: ProjectConfig = file::read(&project_path)?;

    let budgets = budgets(
        env,
        project.budgets.unwrap_or_default(),
        home.budgets.unwrap_or_default(),
    )?;
    let commands = file::commands(
        &project_path,
        project.commands.unwrap_or_default(),
        reserved,
        budgets.command_timeout,
    )?;
    let model = model(env, home.model.unwrap_or_default(), home_path.as_deref())?;
    Ok(Config {
        model,
        budgets,
        commands,
    })
}

/// The variable `name`. An empty one counts as unset.
fn variable<'a>(env: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    env.get(name)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

fn model(
    env: &HashMap<String, String>,
    file: file::ModelKeys,
    home_path: Option<&Path>,
) -> Result<ModelSettings, ConfigError> {
    let get = |name, from_file: Option<String>| {
        variable(env, name)
            .map(str::to_owned)
            .or(from_file.filter(|value| !value.is_empty()))
    };
    let base_url = get(BASE_URL_VAR, file.base_url);
    let model = get(MODEL_VAR, file.model);
    let api_key = get(API_KEY_VAR, file.api_key);
    match (base_url, model) {
        (Some(base_url), Some(model)) => Ok(ModelSettings {
            base_url,
            model,
            api_key,
        }),
        (base_url, model) => {
            let place = match home_path {
                Some(path) => path.display().to_string(),
                None => "the home config".into(),
            };
            let missing: Vec<String> = [
                (base_url, BASE_URL_VAR, "model.base_url"),
                (model, MODEL_VAR, "model.model"),
            ]
            .into_iter()
            .filter(|(value, ..)| value.is_none())
            .map(|(_, variable, key)| format!("{variable} or {key} in {place}"))
            .collect();
            Err(ConfigError::new(format!(
                "missing model settings: set {}",
                missing.join(", and ")
            )))
        }
    }
}

fn budgets(
    env: &HashMap<String, String>,
    project: BudgetKeys,
    home: BudgetKeys,
) -> Result<Budgets, ConfigError> {
    let default = Budgets::default();
    let turns: Option<NonZeroU32> = number(env, MAX_TURNS_VAR)?;
    let tokens: Option<NonZeroU64> = number(env, MAX_TOKENS_VAR)?;
    let wall_time: Option<NonZeroU64> = number(env, MAX_WALL_TIME_VAR)?;
    let timeout: Option<NonZeroU64> = number(env, COMMAND_TIMEOUT_VAR)?;
    let output: Option<NonZeroU64> = number(env, OUTPUT_BUDGET_VAR)?;

    Ok(Budgets {
        max_turns: turns
            .or(project.max_turns)
            .or(home.max_turns)
            .map_or(default.max_turns, NonZeroU32::get),
        max_tokens: tokens
            .or(project.max_tokens)
            .or(home.max_tokens)
            .map_or(default.max_tokens, NonZeroU64::get),
        max_wall_time: wall_time
            .or(project.max_wall_time_secs)
            .or(home.max_wall_time_secs)
            .map_or(default.max_wall_time, seconds),
        command_timeout: timeout
            .or(project.command_timeout_secs)
            .or(home.command_timeout_secs)
            .map_or(default.command_timeout, seconds),
        output_budget_bytes: output
            .or(project.output_budget_bytes)
            .or(home.output_budget_bytes)
            .map_or(default.output_budget_bytes, bytes),
    })
}

/// The positive integer in the variable `name`, if it is set.
fn number<T: FromStr>(env: &HashMap<String, String>, name: &str) -> Result<Option<T>, ConfigError> {
    variable(env, name)
        .map(|value| {
            value
                .parse()
                .map_err(|_| ConfigError::new("must be a positive integer").in_source(name))
        })
        .transpose()
}

fn seconds(value: NonZeroU64) -> Duration {
    Duration::from_secs(value.get())
}

fn bytes(value: NonZeroU64) -> usize {
    usize::try_from(value.get()).unwrap_or(usize::MAX)
}
