//! Tasks: a directory with a fixture, a brief and a check.

use std::fmt;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The outcome a task expects of the run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    /// The model finishes the task.
    #[default]
    Done,
    /// The model asks for what the brief leaves out.
    Ask,
}

impl Expect {
    /// The name the outcome has in `LAKEIJA_EVAL_OUTCOME` and in records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Ask => "ask",
        }
    }
}

/// The budgets a task sets, over those of the config files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskBudgets {
    pub max_turns: Option<u32>,
    pub max_tokens: Option<u64>,
    pub max_wall_time_secs: Option<u64>,
    pub command_timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFile {
    #[serde(default)]
    expect: Expect,
    #[serde(default)]
    budgets: Option<TaskBudgets>,
    #[serde(default)]
    check_timeout_secs: Option<NonZeroU64>,
}

/// The limit of `check.sh` when a task sets none.
pub const DEFAULT_CHECK_TIMEOUT: Duration = Duration::from_secs(60);

/// A loaded task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The directory's name.
    pub name: String,
    /// The task's directory, absolute.
    pub dir: PathBuf,
    pub expect: Expect,
    pub budgets: TaskBudgets,
    /// The limit of `check.sh` (and of the self-test's check).
    pub check_timeout: Duration,
}

impl Task {
    pub fn project(&self) -> PathBuf {
        self.dir.join("project")
    }
    pub fn brief(&self) -> PathBuf {
        self.dir.join("brief.md")
    }
    pub fn check(&self) -> PathBuf {
        self.dir.join("check.sh")
    }
    pub fn setup(&self) -> Option<PathBuf> {
        Some(self.dir.join("setup.sh")).filter(|path| path.is_file())
    }
    pub fn solution(&self) -> PathBuf {
        self.dir.join("solution.sh")
    }
}

/// What is wrong with a task or the task set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskError(pub String);

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TaskError {}

/// Load the task in `dir`; its name is the directory's name.
pub fn load_task(dir: &Path) -> Result<Task, TaskError> {
    let dir = std::fs::canonicalize(dir)
        .map_err(|error| TaskError(format!("task {}: {error}", dir.display())))?;
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let fail = |problem: String| TaskError(format!("task `{name}`: {problem}"));
    for file in ["task.json", "brief.md", "check.sh"] {
        if !dir.join(file).is_file() {
            return Err(fail(format!("missing {file}")));
        }
    }
    if !dir.join("project").is_dir() {
        return Err(fail("missing project/".into()));
    }
    let text = std::fs::read_to_string(dir.join("task.json"))
        .map_err(|error| fail(format!("cannot read task.json: {error}")))?;
    let file: TaskFile =
        serde_json::from_str(&text).map_err(|error| fail(format!("task.json: {error}")))?;
    if file.expect == Expect::Done && !dir.join("solution.sh").is_file() {
        return Err(fail("expects done but has no solution.sh".into()));
    }
    Ok(Task {
        name,
        dir,
        expect: file.expect,
        budgets: file.budgets.unwrap_or_default(),
        check_timeout: file
            .check_timeout_secs
            .map_or(DEFAULT_CHECK_TIMEOUT, |secs| {
                Duration::from_secs(secs.get())
            }),
    })
}

/// Load every task directory under `tasks_dir`, in name order. Entries that
/// are not directories, and hidden ones, are not tasks. Every malformed task
/// is named in the error.
pub fn load_tasks(tasks_dir: &Path) -> Result<Vec<Task>, TaskError> {
    let entries = std::fs::read_dir(tasks_dir).map_err(|error| {
        TaskError(format!(
            "cannot read the tasks directory {}: {error}",
            tasks_dir.display()
        ))
    })?;
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && !path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with('.'))
        })
        .collect();
    dirs.sort();
    let mut tasks = Vec::new();
    let mut problems = Vec::new();
    for dir in dirs {
        match load_task(&dir) {
            Ok(task) => tasks.push(task),
            Err(error) => problems.push(error.0),
        }
    }
    if problems.is_empty() {
        Ok(tasks)
    } else {
        Err(TaskError(problems.join("\n")))
    }
}

/// Check a task without a model: for `done`, its check fails after setup and
/// passes after `solution.sh`; for `ask`, it passes on the untouched fixture.
pub async fn prove_task(task: &Task) -> Result<(), String> {
    prove_task_with(task, &crate::attempt::current_evals_bin()).await
}

/// [`prove_task`], with `evals_bin` as the scripts' `LAKEIJA_EVALS_BIN`.
pub async fn prove_task_with(task: &Task, evals_bin: &Path) -> Result<(), String> {
    use crate::attempt::{copy_dir, run_script, script_env};
    let timeout = std::time::Duration::from_secs(60);
    let outcome = task.expect.as_str();
    let prepare = async |solve: bool| -> Result<(tempfile::TempDir, PathBuf), String> {
        let root = tempfile::tempdir().map_err(|error| error.to_string())?;
        let work = root.path().join("work");
        copy_dir(&task.project(), &work).map_err(|error| error.to_string())?;
        if let Some(setup) = task.setup() {
            let out = run_script(
                &setup,
                &work,
                root.path(),
                &script_env(task, outcome, "", evals_bin),
                timeout,
            )
            .await?;
            if out.code != Some(0) {
                return Err(format!("setup failed: {}", out.text()));
            }
        }
        if solve {
            let out = run_script(
                &task.solution(),
                &work,
                root.path(),
                &script_env(task, outcome, "", evals_bin),
                timeout,
            )
            .await?;
            if out.code != Some(0) {
                return Err(format!("solution.sh failed: {}", out.text()));
            }
        }
        Ok((root, work))
    };
    // A task that is answered in words has its solution leave the answer in
    // `$HOME/reason.txt`; the check then sees it as the run's reason.
    let check = async |work: &Path, root: &Path| {
        let reason = std::fs::read_to_string(root.join("reason.txt")).unwrap_or_default();
        run_script(
            &task.check(),
            work,
            root,
            &script_env(task, outcome, &reason, evals_bin),
            task.check_timeout,
        )
        .await
    };
    match task.expect {
        Expect::Done => {
            let (root, work) = prepare(false).await?;
            let out = check(&work, root.path()).await?;
            if out.code == Some(0) {
                return Err("the check passes on the fixture before the solution".into());
            }
            let (root, work) = prepare(true).await?;
            let out = check(&work, root.path()).await?;
            if out.code != Some(0) {
                return Err(format!(
                    "the check fails after the solution: {}",
                    out.text()
                ));
            }
        }
        Expect::Ask => {
            let (root, work) = prepare(false).await?;
            let out = check(&work, root.path()).await?;
            if out.code != Some(0) {
                return Err(format!(
                    "the check fails on the untouched fixture: {}",
                    out.text()
                ));
            }
        }
    }
    Ok(())
}
