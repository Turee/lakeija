//! The lakeija eval harness: tasks, arms, and a results directory.
//!
//! A task is a directory (see [`task`]). [`run_suite`] runs task x arm x
//! repeat against one model and appends a [`Record`] per attempt to
//! `results.jsonl`. [`cli::run_cli`] is the `lakeija-evals` program as a
//! library function, so that tests can inject the model.

#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

pub mod agent;
pub mod attempt;
pub mod baseline;
pub mod cli;
pub mod delegate;
pub mod jail;
pub mod language;
pub mod measure;
pub mod parent;
pub mod polyglot;
pub mod relay;
pub mod sandbox;
pub mod shipped;
pub mod spawn;
pub mod suite;
pub mod summary;
pub mod task;

pub use attempt::{Arm, BudgetOverrides, FixedModel, ModelSource, Plan, Record};
pub use baseline::{BaselineFactory, BaselineShell};
pub use suite::run_suite;
pub use task::{Expect, Task, TaskBudgets, load_task, load_tasks, prove_task, prove_task_with};
