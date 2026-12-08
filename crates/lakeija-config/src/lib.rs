//! Configuration for lakeija.
//!
//! For now the model settings come from environment variables only. The
//! caller hands the environment in as a map, so this crate never reads (or
//! sets) the variables of its own process.

use std::collections::HashMap;
use std::fmt;

/// The endpoint's base URL, for example `http://localhost:8080/v1`. Required.
pub const BASE_URL_VAR: &str = "LAKEIJA_BASE_URL";
/// The model id. Required.
pub const MODEL_VAR: &str = "LAKEIJA_MODEL";
/// The endpoint's API key. Optional.
pub const API_KEY_VAR: &str = "LAKEIJA_API_KEY";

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

/// Required variables that are unset or empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSettings {
    pub variables: Vec<&'static str>,
}

impl fmt::Display for MissingSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "missing model settings: set {}",
            self.variables.join(" and ")
        )
    }
}

impl std::error::Error for MissingSettings {}

/// The model named by `env`. An empty variable counts as unset.
pub fn resolve_model(env: &HashMap<String, String>) -> Result<ModelSettings, MissingSettings> {
    let get = |name: &str| env.get(name).filter(|value| !value.is_empty()).cloned();
    match (get(BASE_URL_VAR), get(MODEL_VAR)) {
        (Some(base_url), Some(model)) => Ok(ModelSettings {
            base_url,
            model,
            api_key: get(API_KEY_VAR),
        }),
        (base_url, model) => Err(MissingSettings {
            variables: [(BASE_URL_VAR, base_url), (MODEL_VAR, model)]
                .into_iter()
                .filter(|(_, value)| value.is_none())
                .map(|(name, _)| name)
                .collect(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(variables: &[(&str, &str)]) -> HashMap<String, String> {
        variables
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn all_set() {
        let settings = resolve_model(&env(&[
            ("LAKEIJA_BASE_URL", "http://localhost:8080/v1"),
            ("LAKEIJA_MODEL", "some-model"),
            ("LAKEIJA_API_KEY", "secret"),
        ]))
        .unwrap();

        assert_eq!(settings.base_url, "http://localhost:8080/v1");
        assert_eq!(settings.model, "some-model");
        assert_eq!(settings.api_key.as_deref(), Some("secret"));
        assert!(!format!("{settings:?}").contains("secret"));
    }

    #[test]
    fn no_key() {
        let mut variables = env(&[
            ("LAKEIJA_BASE_URL", "http://localhost:8080/v1"),
            ("LAKEIJA_MODEL", "some-model"),
        ]);
        assert_eq!(resolve_model(&variables).unwrap().api_key, None);

        variables.insert("LAKEIJA_API_KEY".into(), String::new());
        assert_eq!(resolve_model(&variables).unwrap().api_key, None);
    }

    #[test]
    fn missing_settings_names_every_missing_variable() {
        type Case<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str]);
        let cases: [Case; 4] = [
            (&[], &["LAKEIJA_BASE_URL", "LAKEIJA_MODEL"]),
            (&[("LAKEIJA_MODEL", "m")], &["LAKEIJA_BASE_URL"]),
            (&[("LAKEIJA_BASE_URL", "u")], &["LAKEIJA_MODEL"]),
            (
                &[("LAKEIJA_BASE_URL", ""), ("LAKEIJA_MODEL", "")],
                &["LAKEIJA_BASE_URL", "LAKEIJA_MODEL"],
            ),
        ];
        for (variables, missing) in cases {
            let error = resolve_model(&env(variables)).unwrap_err();
            assert_eq!(error.variables, missing);
            for name in missing {
                assert!(error.to_string().contains(name), "{error}");
            }
        }
    }
}
