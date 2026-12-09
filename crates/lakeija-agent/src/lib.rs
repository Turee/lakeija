//! The lakeija agent: one run of a model that works through a virtual bash.
//!
//! A host calls [`run`] with a brief, a model and [`RunSettings`], and gets a
//! [`RunResult`] back. The library prints nothing: progress reaches the host
//! as [`Event`]s.
//!
//! The model gets one tool, `bash`, and that bash is [`shell::Shell`]: a
//! virtual shell over the project directory, in-process. The model itself is
//! reached through [`model::ModelClient`].
//!
//! A run may also have [`RegisteredCommand`]s: project commands the model
//! calls by name, which run as real processes on the host.

#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

mod agent;
pub mod apply_patch;
mod budget;
mod commands;
mod finish;
mod git;
pub mod model;
pub mod session;
pub mod shell;

pub use agent::{
    DEFAULT_MAX_TOKENS, DEFAULT_MAX_TURNS, DEFAULT_MAX_WALL_TIME, Event, Outcome, RunResult,
    RunSettings, ShellOptions, resume, run, run_in,
};
pub use apply_patch::ApplyPatch;
pub use commands::{RegisteredCommand, shadowed};
pub use git::GitCommand;
