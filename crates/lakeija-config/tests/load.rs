//! The `config` spec, scenario by scenario, over temp directories and
//! hand-built environments.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use lakeija_config::{Budgets, Config, ConfigError, Dirs, load};
use tempfile::TempDir;

const MODEL_ENV: [(&str, &str); 2] = [
    ("LAKEIJA_BASE_URL", "http://env/v1"),
    ("LAKEIJA_MODEL", "env-model"),
];
const HOME_MODEL: &str =
    r#"{"model": {"base_url": "http://file/v1", "model": "file-model", "api_key": "file-secret"}}"#;

struct Setup {
    root: TempDir,
    env: HashMap<String, String>,
}

impl Setup {
    fn bare() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("project")).unwrap();
        Self {
            root,
            env: HashMap::new(),
        }
    }

    fn new() -> Self {
        Self::bare().env(&MODEL_ENV)
    }

    fn env(mut self, variables: &[(&str, &str)]) -> Self {
        self.env.extend(
            variables
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string())),
        );
        self
    }

    fn file(self, path: &str, content: &str) -> Self {
        let path = self.root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        self
    }

    fn home(self, content: &str) -> Self {
        self.file("home/.config/lakeija/config.json", content)
    }

    fn project(self, content: &str) -> Self {
        self.file("project/lakeija.json", content)
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn load(&self) -> Result<Config, ConfigError> {
        let mut env = self.env.clone();
        env.entry("HOME".into())
            .or_insert_with(|| self.path("home").display().to_string());
        load(
            &env,
            &Dirs::from_env(&env),
            &self.path("project"),
            &lakeija_agent::shadowed,
        )
    }

    fn ok(&self) -> Config {
        self.load().unwrap()
    }

    fn error(&self) -> String {
        let error = self.load().unwrap_err();
        let text = format!("{error} {error:?}");
        assert!(!text.contains("secret"), "{text}");
        error.to_string()
    }
}

fn assert_names(error: &str, parts: &[&str]) {
    for part in parts {
        assert!(error.contains(part), "{part:?} not in {error:?}");
    }
}

#[test]
fn no_files() {
    let config = Setup::new().ok();
    assert_eq!(config.budgets, Budgets::default());
    assert!(config.commands.is_empty());
}

#[test]
fn the_defaults() {
    let budgets = Budgets::default();
    assert_eq!(budgets.max_turns, 1000);
    assert_eq!(budgets.max_tokens, 20_000_000);
    assert_eq!(budgets.max_wall_time, Duration::from_secs(4 * 3600));
    assert_eq!(budgets.command_timeout, Duration::from_secs(600));
    assert_eq!(budgets.output_budget_bytes, 30_000);
}

#[test]
fn xdg_config_home_is_respected() {
    let setup = Setup::bare()
        .home("not even JSON")
        .file("x/lakeija/config.json", HOME_MODEL);
    let xdg = setup.path("x").display().to_string();
    let config = setup.env(&[("XDG_CONFIG_HOME", &xdg)]).ok();
    assert_eq!(config.model.model, "file-model");
}

#[test]
fn an_empty_xdg_config_home_counts_as_unset() {
    let config = Setup::bare()
        .env(&[("XDG_CONFIG_HOME", "")])
        .home(HOME_MODEL)
        .ok();
    assert_eq!(config.model.model, "file-model");
}

#[test]
fn schema_keys_are_accepted() {
    Setup::new()
        .home(r#"{"$schema": "x"}"#)
        .project(r#"{"$schema": "y"}"#)
        .ok();
}

#[test]
fn the_project_file_cannot_set_the_model() {
    let error = Setup::new()
        .project(r#"{"model": {"api_key": "secret"}}"#)
        .error();
    assert_names(&error, &["lakeija.json", ": model: ", "unknown"]);
}

#[test]
fn model_all_from_the_environment() {
    let config = Setup::new().env(&[("LAKEIJA_API_KEY", "env-secret")]).ok();
    assert_eq!(config.model.base_url, "http://env/v1");
    assert_eq!(config.model.model, "env-model");
    assert_eq!(config.model.api_key.as_deref(), Some("env-secret"));
    assert!(!format!("{config:?}").contains("secret"));
}

#[test]
fn model_from_the_home_config() {
    let config = Setup::bare().home(HOME_MODEL).ok();
    assert_eq!(config.model.base_url, "http://file/v1");
    assert_eq!(config.model.model, "file-model");
    assert_eq!(config.model.api_key.as_deref(), Some("file-secret"));
    assert!(!format!("{config:?}").contains("secret"));
}

#[test]
fn the_environment_wins_per_model_setting() {
    let config = Setup::bare()
        .env(&[("LAKEIJA_MODEL", "env-model"), ("LAKEIJA_BASE_URL", "")])
        .home(HOME_MODEL)
        .ok();
    assert_eq!(config.model.model, "env-model");
    assert_eq!(config.model.base_url, "http://file/v1");
    assert_eq!(config.model.api_key.as_deref(), Some("file-secret"));
}

#[test]
fn missing_model_settings_name_variable_and_key() {
    let error = Setup::bare().error();
    assert_names(
        &error,
        &[
            "LAKEIJA_BASE_URL",
            "model.base_url",
            "LAKEIJA_MODEL",
            "model.model",
            "config.json",
        ],
    );
    let error = Setup::bare().env(&[("LAKEIJA_MODEL", "m")]).error();
    assert_names(&error, &["LAKEIJA_BASE_URL", "model.base_url"]);
    assert!(!error.contains("LAKEIJA_MODEL"), "{error}");
}

#[test]
fn project_over_home() {
    let config = Setup::new()
        .home(r#"{"budgets": {"max_turns": 50, "max_tokens": 9}}"#)
        .project(r#"{"budgets": {"max_turns": 20}}"#)
        .ok();
    assert_eq!(config.budgets.max_turns, 20);
    // Per setting, not per file.
    assert_eq!(config.budgets.max_tokens, 9);
}

#[test]
fn environment_over_project() {
    let config = Setup::new()
        .project(r#"{"budgets": {"max_turns": 20}}"#)
        .env(&[("LAKEIJA_MAX_TURNS", "7")])
        .ok();
    assert_eq!(config.budgets.max_turns, 7);
}

#[test]
fn every_budget_variable() {
    let config = Setup::new()
        .env(&[
            ("LAKEIJA_MAX_TURNS", "1"),
            ("LAKEIJA_MAX_TOKENS", "2"),
            ("LAKEIJA_MAX_WALL_TIME_SECS", "3"),
            ("LAKEIJA_COMMAND_TIMEOUT_SECS", "4"),
            ("LAKEIJA_OUTPUT_BUDGET_BYTES", "5"),
        ])
        .ok();
    let expected = Budgets {
        max_turns: 1,
        max_tokens: 2,
        max_wall_time: Duration::from_secs(3),
        command_timeout: Duration::from_secs(4),
        output_budget_bytes: 5,
    };
    assert_eq!(config.budgets, expected);
}

#[test]
fn home_over_default() {
    let config = Setup::new()
        .home(r#"{"budgets": {"max_wall_time_secs": 600}}"#)
        .ok();
    let expected = Budgets {
        max_wall_time: Duration::from_secs(600),
        ..Budgets::default()
    };
    assert_eq!(config.budgets, expected);
}

#[test]
fn a_bad_environment_value() {
    for value in ["lots", "0", "-1", "1.5"] {
        let error = Setup::new().env(&[("LAKEIJA_MAX_TOKENS", value)]).error();
        assert_names(&error, &["LAKEIJA_MAX_TOKENS", "positive integer"]);
    }
}

#[test]
fn wrong_type() {
    let error = Setup::new()
        .project(r#"{"commands": {"tests": {"argv": ["t"], "timeout_secs": "ten"}}}"#)
        .error();
    assert_names(
        &error,
        &[
            "lakeija.json",
            "commands.tests.timeout_secs",
            "positive integer",
        ],
    );
}

#[test]
fn zero_is_not_a_budget() {
    let error = Setup::new()
        .project(r#"{"budgets": {"max_turns": 0}}"#)
        .error();
    assert_names(&error, &["budgets.max_turns", "positive integer"]);
}

#[test]
fn unknown_key_in_the_home_config() {
    let setup = Setup::new().home(r#"{"budgets": {"max_turn": 1}}"#);
    let path = setup.path("home/.config/lakeija/config.json");
    assert_names(
        &setup.error(),
        &[path.to_str().unwrap(), "budgets.max_turn", "unknown"],
    );
}

#[test]
fn broken_json() {
    let error = Setup::new().project(r#"{"commands": "#).error();
    assert_names(&error, &["lakeija.json:1:13: "]);
    let error = Setup::new().project("{}\n{}").error();
    assert_names(&error, &["lakeija.json:2:1: "]);
}

#[test]
fn a_file_that_cannot_be_read() {
    let setup = Setup::new();
    std::fs::create_dir(setup.path("project/lakeija.json")).unwrap();
    assert_names(&setup.error(), &["lakeija.json", "cannot read"]);
}

#[test]
fn no_error_repeats_the_api_key() {
    for content in [
        r#""secret""#,
        r#"{"model": "secret"}"#,
        r#"{"model": ["secret"]}"#,
        r#"{"model": {"api_key": ["secret"]}}"#,
        r#"{"model": {"api_key": 5, "base_url": "secret"}}"#,
        r#"{"model": {"api_key": "secret", "base_url": 1}}"#,
        r#"{"model": {"api_key": "secret" "#,
        r#"{"budgets": {"max_turns": "x, expected secret"}}"#,
    ] {
        let error = Setup::new().home(content).error();
        assert_names(&error, &["config.json"]);
    }
    let error = Setup::new()
        .home(r#"{"model": {"api_key": 987654}}"#)
        .error();
    assert!(!error.contains("987654"), "{error}");
}

#[test]
fn arrays_are_not_objects() {
    for content in [
        "[]",
        r#"{"budgets": [1, 2, 3, 4, 5]}"#,
        r#"{"commands": {"t": [["x"], null, null, null]}}"#,
    ] {
        let error = Setup::new().project(content).error();
        assert_names(&error, &["lakeija.json"]);
    }
}

#[test]
fn commands_are_parsed() {
    let config = Setup::new()
        .project(
            r#"{"commands": {"cargo-t_1.x": {"argv": ["cargo", "test"], "description": "d",
                "timeout_secs": 9, "output_budget_bytes": 100}, "b": {"argv": ["b"]}}}"#,
        )
        .ok();
    let command = &config.commands["cargo-t_1.x"];
    assert_eq!(command.argv, ["cargo", "test"]);
    assert_eq!(command.description.as_deref(), Some("d"));
    assert_eq!(command.timeout, Some(Duration::from_secs(9)));
    assert_eq!(command.output_budget_bytes, Some(100));
    assert_eq!(config.commands["b"].timeout, None);
}

#[test]
fn bad_commands() {
    for (content, key) in [
        (r#"{"commands": {"-x": {"argv": ["x"]}}}"#, "commands.-x"),
        (r#"{"commands": {"a b": {"argv": ["x"]}}}"#, "commands.a b"),
        (r#"{"commands": {"": {"argv": ["x"]}}}"#, "commands."),
        (r#"{"commands": {"t": {"argv": []}}}"#, "commands.t.argv"),
        (r#"{"commands": {"t": {}}}"#, "commands.t"),
        (
            r#"{"commands": {"t": {"argv": ["x"], "env": 1}}}"#,
            "commands.t.env",
        ),
    ] {
        let error = Setup::new().project(content).error();
        assert_names(&error, &["lakeija.json", key]);
    }
}

#[test]
fn the_home_config_has_no_commands() {
    let error = Setup::new().home(r#"{"commands": {}}"#).error();
    assert_names(&error, &["config.json", "commands", "unknown"]);
}

/// A project registering one command `name`.
fn registering(name: &str) -> Setup {
    Setup::new().project(&format!(
        r#"{{"commands": {{"{name}": {{"argv": ["x"]}}}}}}"#
    ))
}

#[test]
fn a_shadowing_name() {
    for (name, what) in [
        ("cd", "a bash builtin"),
        ("make", "a command the shell provides"),
        ("grep", "a command the shell provides"),
        ("if", "a bash reserved word"),
        ("finish", "a lakeija command"),
        ("apply-patch", "a lakeija command"),
    ] {
        let error = registering(name).error();
        assert_names(
            &error,
            &["lakeija.json", &format!("commands.{name}: "), what],
        );
    }
}

#[test]
fn a_utility_the_shell_lacks_shadows_nothing() {
    assert!(registering("cc").ok().commands.contains_key("cc"));
}

/// A project with a command timeout budget of 60 s and a command `t`.
fn timing_out_after(seconds: u64) -> Setup {
    Setup::new().project(&format!(
        r#"{{"budgets": {{"command_timeout_secs": 60}},
            "commands": {{"t": {{"argv": ["x"], "timeout_secs": {seconds}}}}}}}"#
    ))
}

#[test]
fn a_command_timeout_above_the_budget() {
    let error = timing_out_after(61).error();
    let key = "commands.t.timeout_secs";
    let budget = "budgets.command_timeout_secs";
    assert_names(&error, &["lakeija.json", key, budget, "60 s"]);
}

#[test]
fn a_command_timeout_within_the_resolved_budget() {
    let config = timing_out_after(60).ok();
    assert_eq!(config.commands["t"].timeout, Some(Duration::from_secs(60)));
    // The budget is the resolved one, so the environment can raise it.
    timing_out_after(61)
        .env(&[("LAKEIJA_COMMAND_TIMEOUT_SECS", "90")])
        .ok();
}
