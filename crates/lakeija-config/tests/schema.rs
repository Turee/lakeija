//! The checked-in schemas and examples stay in step with the loader's types.

use std::collections::HashMap;
use std::path::Path;

use lakeija_config::{Dirs, home_schema, load, project_schema};
use serde_json::{Value, json};

fn repository(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn json_of(path: &str) -> Value {
    serde_json::from_str(&repository(path)).unwrap()
}

#[test]
fn checked_in_schemas_are_current() {
    for (file, which, schema) in [
        ("schemas/config.schema.json", "home", home_schema()),
        ("schemas/lakeija.schema.json", "project", project_schema()),
    ] {
        assert!(
            json_of(file) == schema,
            "{file} is out of date: run `cargo run -p lakeija-cli -- schema {which} > {file}`"
        );
    }
}

#[test]
fn schemas_allow_schema_and_forbid_unknown_keys() {
    for schema in [home_schema(), project_schema()] {
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&json!({"$schema": "x"})));
        assert!(!validator.is_valid(&json!({"other": 1})));
        assert!(!validator.is_valid(&json!({"budgets": {"other": 1}})));
        assert!(!validator.is_valid(&json!({"budgets": {"max_turns": 0}})));
    }
    let project = jsonschema::validator_for(&project_schema()).unwrap();
    assert!(!project.is_valid(&json!({"commands": {"-x": {"argv": ["x"]}}})));
    assert!(!project.is_valid(&json!({"commands": {"x": {"argv": []}}})));
    assert!(!project.is_valid(&json!({"model": {}})));
}

#[test]
fn the_examples_validate_and_load() {
    for (file, schema) in [
        ("examples/config.json", home_schema()),
        ("examples/lakeija.json", project_schema()),
    ] {
        let validator = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<_> = validator
            .iter_errors(&json_of(file))
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{file}: {errors:?}");
    }

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("lakeija")).unwrap();
    std::fs::write(
        root.path().join("lakeija/config.json"),
        repository("examples/config.json"),
    )
    .unwrap();
    std::fs::write(
        root.path().join("lakeija.json"),
        repository("examples/lakeija.json"),
    )
    .unwrap();
    let env = HashMap::from([(
        "XDG_CONFIG_HOME".to_string(),
        root.path().display().to_string(),
    )]);
    let config = load(
        &env,
        &Dirs::from_env(&env),
        root.path(),
        &lakeija_agent::shadowed,
    )
    .unwrap();
    assert_eq!(config.model.model, "example-model");
    assert_eq!(config.budgets.max_turns, 300);
    assert!(config.commands.contains_key("tests"));
}

#[test]
fn the_readme_holds_the_examples_verbatim() {
    let readme = repository("README.md");
    for file in ["examples/config.json", "examples/lakeija.json"] {
        let block = format!("```json\n{}```\n", repository(file));
        assert!(
            readme.contains(&block),
            "README.md must hold {file} verbatim in a json block"
        );
    }
}
