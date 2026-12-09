//! The one error of loading the config.

use std::fmt;

/// What is wrong with the config, and where. Holds no value read from a file
/// or a variable, so that it cannot carry the API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// The file's path or the variable's name.
    pub source: Option<String>,
    /// The key's path in dotted form.
    pub key: Option<String>,
    /// Line and column in the file.
    pub position: Option<(usize, usize)>,
    pub message: String,
}

impl ConfigError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            source: None,
            key: None,
            position: None,
            message: message.into(),
        }
    }

    pub(crate) fn in_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    pub(crate) fn at_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }
}

/// `<source>[:<line>:<column>]: [<key>: ]<message>`
impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(source) = &self.source {
            f.write_str(source)?;
            if let Some((line, column)) = self.position {
                write!(f, ":{line}:{column}")?;
            }
            f.write_str(": ")?;
        }
        if let Some(key) = &self.key {
            write!(f, "{key}: ")?;
        }
        f.write_str(&self.message)
    }
}

// `source` is a field name here, not the error's cause: there is none.
impl std::error::Error for ConfigError {}
