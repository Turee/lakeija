//! One attempt: copy, setup, the agent, the check, a record.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lakeija_agent::model::ModelClient;
use lakeija_agent::shell::ShellFactory;
use lakeija_agent::{Outcome, RegisteredCommand, RunSettings, shadowed};
use lakeija_config::Dirs;
use serde::{Deserialize, Serialize};

use crate::baseline::BaselineFactory;
use crate::measure::{
    CommandFailure, FormatStats, PatchLog, PatchRecord, RecordingGit, RecordingPatch, command_stats,
};
use crate::task::{Expect, Task};

/// The shell an attempt works through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    /// lakeija's virtual shell, as `lakeija run` has it.
    Lakeija,
    /// A real bash in a bubblewrap jail, with lakeija's own commands
    /// bridged in.
    Baseline,
}

impl Arm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lakeija => "lakeija",
            Self::Baseline => "baseline",
        }
    }
}

impl fmt::Display for Arm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where an attempt's model comes from: one client per attempt.
pub trait ModelSource: Send + Sync {
    /// The model's name, as records carry it.
    fn model_name(&self) -> String;
    /// The client for one attempt. Tests hand out a fresh scripted model.
    fn client(&self, task: &str, arm: Arm, attempt: u32) -> Arc<dyn ModelClient>;
}

/// One client for every attempt.
pub struct FixedModel {
    pub name: String,
    pub client: Arc<dyn ModelClient>,
}

impl ModelSource for FixedModel {
    fn model_name(&self) -> String {
        self.name.clone()
    }
    fn client(&self, _: &str, _: Arm, _: u32) -> Arc<dyn ModelClient> {
        self.client.clone()
    }
}

/// What to run.
#[derive(Clone)]
pub struct Plan {
    pub tasks: Vec<Task>,
    pub arms: Vec<Arm>,
    pub repeat: u32,
    pub jobs: usize,
    /// Keep each attempt's copy of the project.
    pub keep: bool,
    /// The process environment as `lakeija run` sees it.
    pub env: HashMap<String, String>,
    pub dirs: Dirs,
    /// The limit of `setup.sh`: 60 seconds. `check.sh` has its task's own.
    pub script_timeout: Duration,
    /// The program the scripts see as `LAKEIJA_EVALS_BIN`.
    pub evals_bin: PathBuf,
    /// Budgets from the command line; each replaces a task's, the config's
    /// and the default.
    pub overrides: BudgetOverrides,
    /// Continue the run in the output directory: skip the attempts it
    /// records, except harness errors.
    pub resume: bool,
}

/// Budgets given on the command line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BudgetOverrides {
    pub max_turns: Option<u32>,
    pub max_tokens: Option<u64>,
    pub max_wall_time_secs: Option<u64>,
    pub command_timeout_secs: Option<u64>,
}

impl Plan {
    pub fn new(tasks: Vec<Task>, arms: Vec<Arm>) -> Self {
        Self {
            tasks,
            arms,
            repeat: 1,
            jobs: 1,
            keep: false,
            env: HashMap::new(),
            dirs: Dirs::default(),
            script_timeout: Duration::from_secs(60),
            evals_bin: current_evals_bin(),
            overrides: BudgetOverrides::default(),
            resume: false,
        }
    }
}

/// The absolute path of the running program, for `LAKEIJA_EVALS_BIN`.
pub(crate) fn current_evals_bin() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lakeija-evals"))
}

/// The outcome recorded when the harness failed, not the agent.
pub const HARNESS_ERROR: &str = "harness_error";

/// One line of `results.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub task: String,
    pub arm: Arm,
    pub attempt: u32,
    pub model: String,
    /// The run's outcome, or `harness_error`.
    pub outcome: String,
    pub reason: String,
    pub expect: Expect,
    pub pass: bool,
    /// The last 2000 bytes of the check's output.
    pub check_output: String,
    pub turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub wall_time_secs: f64,
    /// `bash` calls, from the transcript.
    #[serde(default)]
    pub commands: u32,
    /// The calls that exited non-zero.
    #[serde(default)]
    pub failed_commands: u32,
    /// The calls that answered exit 127 or "not found".
    #[serde(default)]
    pub not_found: u32,
    /// Each failed call: its first word and the first line of its stderr.
    #[serde(default)]
    pub failures: Vec<CommandFailure>,
    /// Calls of `apply-patch`, `apply_patch` or `git apply`.
    #[serde(default)]
    pub patch_calls: u32,
    #[serde(default)]
    pub patch_failures: u32,
    /// Failed patch calls followed by a success on a file they named.
    #[serde(default)]
    pub patch_recoveries: u32,
    /// The first stderr line of each failed patch call.
    #[serde(default)]
    pub patch_failure_lines: Vec<String>,
    /// Fuzzy hunks over all patch calls.
    #[serde(default)]
    pub patch_fuzzy: u32,
    /// The patch counts per format name (`git-diff`, `envelope`, `none`).
    #[serde(default)]
    pub patch_formats: BTreeMap<String, FormatStats>,
    /// Each patch call: format, name, exit code, fuzzy hunks.
    #[serde(default)]
    pub patches: Vec<PatchRecord>,
    /// The attempt's copy, when it was kept. Not part of the JSON.
    #[serde(skip)]
    pub kept: Option<PathBuf>,
}

impl Record {
    pub fn is_harness_error(&self) -> bool {
        self.outcome == HARNESS_ERROR
    }
}

/// What a script printed and how it ended.
pub(crate) struct ScriptOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ScriptOutput {
    /// Stdout and stderr together.
    pub fn text(&self) -> String {
        let mut bytes = self.stdout.clone();
        bytes.extend_from_slice(&self.stderr);
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }
}

/// The environment of `setup.sh`, `solution.sh` and `check.sh`: a fixed git
/// identity and dates, `main` as the default branch, no host git config, and
/// the harness's own path.
pub(crate) fn script_env(
    task: &Task,
    outcome: &str,
    reason: &str,
    evals_bin: &Path,
) -> Vec<(String, String)> {
    let date = "2026-01-01T12:00:00+0000";
    let mut env: Vec<(String, String)> = [
        ("GIT_AUTHOR_NAME", "lakeija evals"),
        ("GIT_AUTHOR_EMAIL", "evals@lakeija.invalid"),
        ("GIT_AUTHOR_DATE", date),
        ("GIT_COMMITTER_NAME", "lakeija evals"),
        ("GIT_COMMITTER_EMAIL", "evals@lakeija.invalid"),
        ("GIT_COMMITTER_DATE", date),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "init.defaultBranch"),
        ("GIT_CONFIG_VALUE_0", "main"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("LANG", "C.UTF-8"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .collect();
    env.push(("LAKEIJA_EVAL_OUTCOME".into(), outcome.to_owned()));
    env.push(("LAKEIJA_EVAL_REASON".into(), reason.to_owned()));
    env.push(("LAKEIJA_EVAL_TASK".into(), task.dir.display().to_string()));
    env.push(("LAKEIJA_EVALS_BIN".into(), evals_bin.display().to_string()));
    env
}

/// Run `script` with the host's bash in `cwd`, with a clean environment plus
/// `env`, stdin from /dev/null, killed after `timeout`.
pub(crate) async fn run_script(
    script: &Path,
    cwd: &Path,
    home: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<ScriptOutput, String> {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    let child = tokio::process::Command::new("bash")
        .arg(script)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("cannot start bash: {error}"))?;
    let name = script
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => Ok(ScriptOutput {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        }),
        Ok(Err(error)) => Err(format!("{name}: {error}")),
        Err(_) => Err(format!("{name} timed out after {}s", timeout.as_secs())),
    }
}

/// Copy `from` to `to`, keeping permissions and symlinks. Sockets, fifos and
/// devices are left out: reading a fifo would block.
pub(crate) fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())?;
    Ok(())
}

/// The last `max` bytes of `text`, on a character boundary.
fn tail(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// What an attempt produced besides its record.
pub(crate) struct Attempted {
    pub record: Record,
    pub transcript: Vec<lakeija_agent::model::Message>,
}

/// Run one attempt. Never fails: a harness error is a record.
pub(crate) async fn attempt(
    plan: &Plan,
    models: &dyn ModelSource,
    task: &Task,
    arm: Arm,
    number: u32,
) -> Attempted {
    let mut record = Record {
        task: task.name.clone(),
        arm,
        attempt: number,
        model: models.model_name(),
        outcome: HARNESS_ERROR.into(),
        reason: String::new(),
        expect: task.expect,
        pass: false,
        check_output: String::new(),
        turns: 0,
        input_tokens: 0,
        output_tokens: 0,
        wall_time_secs: 0.0,
        commands: 0,
        failed_commands: 0,
        not_found: 0,
        failures: Vec::new(),
        patch_calls: 0,
        patch_failures: 0,
        patch_recoveries: 0,
        patch_failure_lines: Vec::new(),
        patch_fuzzy: 0,
        patch_formats: BTreeMap::new(),
        patches: Vec::new(),
        kept: None,
    };
    let mut transcript = Vec::new();
    let result = work(
        plan,
        models,
        task,
        arm,
        number,
        &mut record,
        &mut transcript,
    )
    .await;
    if let Err(message) = result {
        record.outcome = HARNESS_ERROR.into();
        record.pass = false;
        record.reason = format!("task `{}`: {message}", task.name);
    }
    Attempted { record, transcript }
}

async fn work(
    plan: &Plan,
    models: &dyn ModelSource,
    task: &Task,
    arm: Arm,
    number: u32,
    record: &mut Record,
    transcript: &mut Vec<lakeija_agent::model::Message>,
) -> Result<(), String> {
    let root = tempfile::Builder::new()
        .prefix("lakeija-eval-")
        .tempdir()
        .map_err(|error| format!("cannot make a temporary directory: {error}"))?;
    let work = root.path().join("work");
    let outcome = work_in(
        plan,
        models,
        task,
        arm,
        number,
        root.path(),
        &work,
        record,
        transcript,
    )
    .await;
    if plan.keep {
        record.kept = Some(root.keep());
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn work_in(
    plan: &Plan,
    models: &dyn ModelSource,
    task: &Task,
    arm: Arm,
    number: u32,
    root: &Path,
    work: &Path,
    record: &mut Record,
    transcript: &mut Vec<lakeija_agent::model::Message>,
) -> Result<(), String> {
    copy_dir(&task.project(), work).map_err(|error| format!("cannot copy project/: {error}"))?;
    if let Some(setup) = task.setup() {
        let out = run_script(
            &setup,
            work,
            root,
            &script_env(task, task.expect.as_str(), "", &plan.evals_bin),
            plan.script_timeout,
        )
        .await
        .map_err(|error| format!("setup.sh: {error}"))?;
        if out.code != Some(0) {
            return Err(format!(
                "setup.sh failed ({}): {}",
                out.code
                    .map_or("killed".to_owned(), |code| format!("exit {code}")),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    let brief = std::fs::read_to_string(task.brief())
        .map_err(|error| format!("cannot read brief.md: {error}"))?;
    let config = lakeija_config::load(&plan.env, &plan.dirs, work, &shadowed)
        .map_err(|error| format!("config: {error}"))?;
    let mut settings = RunSettings::new(work);
    let budgets = config.budgets;
    settings.max_turns = task.budgets.max_turns.unwrap_or(budgets.max_turns);
    settings.max_tokens = task.budgets.max_tokens.unwrap_or(budgets.max_tokens);
    settings.max_wall_time = task
        .budgets
        .max_wall_time_secs
        .map_or(budgets.max_wall_time, Duration::from_secs);
    settings.shell.timeout = task
        .budgets
        .command_timeout_secs
        .map_or(budgets.command_timeout, Duration::from_secs);
    let over = plan.overrides;
    if let Some(turns) = over.max_turns {
        settings.max_turns = turns;
    }
    if let Some(tokens) = over.max_tokens {
        settings.max_tokens = tokens;
    }
    if let Some(secs) = over.max_wall_time_secs {
        settings.max_wall_time = Duration::from_secs(secs);
    }
    if let Some(secs) = over.command_timeout_secs {
        settings.shell.timeout = Duration::from_secs(secs);
    }
    settings.shell.output_budget = budgets.output_budget_bytes;
    settings.shell.commands = config
        .commands
        .into_iter()
        .map(|(name, command)| RegisteredCommand {
            name,
            argv: command.argv,
            description: command.description,
            timeout: command.timeout,
            output_budget: command.output_budget_bytes,
        })
        .collect();

    let patches = PatchLog::new();
    settings.shell.host_commands = vec![
        Arc::new(RecordingPatch::new("apply-patch", patches.clone())),
        Arc::new(RecordingPatch::new("apply_patch", patches.clone())),
        Arc::new(RecordingGit::new(&settings.project_dir, patches.clone())),
    ];

    let baseline = (arm == Arm::Baseline).then(|| {
        Arc::new(BaselineFactory::from_path(
            plan.env.get("PATH").map(std::ffi::OsStr::new),
        ))
    });
    settings.shell.shell = baseline
        .clone()
        .map(|factory| factory as Arc<dyn ShellFactory>);

    let client = models.client(&task.name, arm, number);
    let started = Instant::now();
    let result = lakeija_agent::run(&brief, &*client, settings, |_| {}).await;
    record.wall_time_secs = started.elapsed().as_secs_f64();
    record.turns = result.turns;
    record.input_tokens = result.usage.input_tokens;
    record.output_tokens = result.usage.output_tokens;
    record.reason = result.reason.clone();
    record.outcome = outcome_name(result.outcome).into();
    *transcript = result.transcript;
    let commands = command_stats(transcript);
    record.commands = commands.commands;
    record.failed_commands = commands.failed;
    record.not_found = commands.not_found;
    record.failures = commands.failures;
    let patch = patches.stats();
    record.patch_calls = patch.calls;
    record.patch_failures = patch.failures;
    record.patch_recoveries = patch.recoveries;
    record.patch_failure_lines = patch.failure_lines;
    record.patch_fuzzy = patch.fuzzy;
    record.patch_formats = patch.by_format;
    record.patches = patches.records();
    // Never a model's failure: the attempt did not get the shell it is about.
    if let Some(failure) = baseline.and_then(|factory| factory.failure()) {
        return Err(format!("the baseline's jail failed: {failure}"));
    }

    let out = run_script(
        &task.check(),
        work,
        root,
        &script_env(task, &record.outcome, &result.reason, &plan.evals_bin),
        task.check_timeout,
    )
    .await
    .map_err(|error| format!("check.sh: {error}"))?;
    record.check_output = tail(&out.text(), 2000);
    let wanted = match task.expect {
        Expect::Done => Outcome::Done,
        Expect::Ask => Outcome::Ask,
    };
    record.pass = result.outcome == wanted && out.code == Some(0);
    Ok(())
}

fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Done => "done",
        Outcome::Ask => "ask",
        Outcome::Failed => "failed",
        Outcome::BudgetExhausted => "budget_exhausted",
        Outcome::Error => "error",
    }
}
