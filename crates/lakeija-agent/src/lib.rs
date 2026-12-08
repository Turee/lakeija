//! The lakeija agent: one run of a model that works through a virtual bash.
//!
//! The model gets one tool, `bash`, and that bash is [`shell::Shell`]: a
//! virtual shell over the project directory, in-process. The model itself is
//! reached through [`model::ModelClient`].

pub mod model;
pub mod shell;
