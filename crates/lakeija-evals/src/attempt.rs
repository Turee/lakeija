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

use crate::agent::{self, AgentArm, AttemptSettings};
use crate::baseline::BaselineFactory;
use crate::delegate;
use crate::measure::{
    CommandFailure, FormatStats, PatchLog, PatchRecord, RecordingGit, RecordingPatch,
    command_stats, patch_call_stats,
};
use crate::parent::{self, ParentOptions};
use crate::relay::Upstream;
use crate::task::{Expect, Task};

/// The shell an attempt works through. It serializes as its plain name, so an
/// agent arm's records name the adapter.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Arm {
    /// lakeija's virtual shell, as `lakeija run` has it.
    Lakeija,
    /// A real bash in a bubblewrap jail, with lakeija's own commands
    /// bridged in.
    Baseline,
    /// Headless Claude Code leads and lakeija does the work: the parent may
    /// only read, run `test-python`, and delegate with `lakeija run` and
    /// `lakeija resume`.
    Parent,
    /// Headless Claude Code does the work alone, with file tools and
    /// `test-python`, and no lakeija.
    ParentAlone,
    /// An outside coding agent, started by the adapter of this name, in its
    /// own jail ([`crate::agent`]).
    Agent(String),
}

impl Arm {
    /// The built-in arms, by name.
    pub const BUILT_IN: &[(&str, Arm)] = &[
        ("lakeija", Arm::Lakeija),
        ("baseline", Arm::Baseline),
        ("parent", Arm::Parent),
        ("parent-alone", Arm::ParentAlone),
    ];

    /// The arm called `name`: a built-in one, else an agent arm.
    pub fn from_name(name: &str) -> Self {
        Self::BUILT_IN
            .iter()
            .find(|(built_in, _)| *built_in == name)
            .map_or_else(|| Self::Agent(name.to_owned()), |(_, arm)| arm.clone())
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Lakeija => "lakeija",
            Self::Baseline => "baseline",
            Self::Parent => "parent",
            Self::ParentAlone => "parent-alone",
            Self::Agent(name) => name,
        }
    }

    /// The arm's agent is headless Claude Code.
    pub fn has_parent(&self) -> bool {
        matches!(self, Self::Parent | Self::ParentAlone)
    }

    /// The arm is an outside agent's.
    pub fn is_agent(&self) -> bool {
        matches!(self, Self::Agent(_))
    }

    /// The arm works on lakeija's model (it runs lakeija, or it is an agent
    /// arm on the same model), so it needs one.
    pub fn uses_lakeija_model(&self) -> bool {
        !matches!(self, Self::ParentAlone)
    }
}

impl fmt::Display for Arm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Arm {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Arm {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        if name.is_empty() {
            return Err(serde::de::Error::custom("an arm's name is empty"));
        }
        Ok(Self::from_name(&name))
    }
}

/// Where an attempt's model comes from: one client per attempt.
pub trait ModelSource: Send + Sync {
    /// The model's name, as records carry it.
    fn model_name(&self) -> String;
    /// The client for one attempt. Tests hand out a fresh scripted model.
    fn client(&self, task: &str, arm: Arm, attempt: u32) -> Arc<dyn ModelClient>;
    /// The endpoint the agent arms' relay forwards to: the model's base URL
    /// and key, held in memory. None: this source has no endpoint.
    fn endpoint(&self) -> Option<Upstream> {
        None
    }
}

/// One client for every attempt.
pub struct FixedModel {
    pub name: String,
    pub client: Arc<dyn ModelClient>,
    /// The same model's endpoint, for the agent arms.
    pub endpoint: Option<Upstream>,
}

impl ModelSource for FixedModel {
    fn model_name(&self) -> String {
        self.name.clone()
    }
    fn client(&self, _: &str, _: Arm, _: u32) -> Arc<dyn ModelClient> {
        self.client.clone()
    }
    fn endpoint(&self) -> Option<Upstream> {
        self.endpoint.clone()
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
    /// How the parent arms run the Claude CLI.
    pub parent: ParentOptions,
    /// The selected agent arms, located and probed.
    pub agents: Vec<AgentArm>,
}

/// Budgets given on the command line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BudgetOverrides {
    pub max_turns: Option<u32>,
    pub max_tokens: Option<u64>,
    pub max_wall_time_secs: Option<u64>,
    pub command_timeout_secs: Option<u64>,
}

impl BudgetOverrides {
    /// The overrides given, as `name value` words for the summary: empty when
    /// none is.
    pub fn describe(&self) -> Vec<String> {
        let mut words = Vec::new();
        if let Some(turns) = self.max_turns {
            words.push(format!("max-turns {turns}"));
        }
        if let Some(tokens) = self.max_tokens {
            words.push(format!("max-tokens {tokens}"));
        }
        if let Some(secs) = self.max_wall_time_secs {
            words.push(format!("max-wall-time-secs {secs}"));
        }
        if let Some(secs) = self.command_timeout_secs {
            words.push(format!("command-timeout-secs {secs}"));
        }
        words
    }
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
            parent: ParentOptions::default(),
            agents: Vec::new(),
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
    /// The parent's side, in the arms with a parent (all zero elsewhere): the
    /// models in its usage, tokens summed over them, cost, turns, permission
    /// denials and the wall time the harness measured.
    #[serde(default)]
    pub parent_models: Vec<String>,
    #[serde(default)]
    pub parent_input_tokens: u64,
    #[serde(default)]
    pub parent_output_tokens: u64,
    #[serde(default)]
    pub parent_cache_read_tokens: u64,
    #[serde(default)]
    pub parent_cache_creation_tokens: u64,
    #[serde(default)]
    pub parent_cost_usd: f64,
    #[serde(default)]
    pub parent_turns: u32,
    #[serde(default)]
    pub parent_wall_time_secs: f64,
    #[serde(default)]
    pub parent_permission_denials: u32,
    /// In the `parent` arm, from the delegation log: the calls that ran
    /// lakeija, the calls the shim refused, the calls whose lakeija outcome
    /// was `done`, and the outcome of the last call that ran.
    #[serde(default)]
    pub lakeija_invocations: u32,
    #[serde(default)]
    pub lakeija_refused: u32,
    #[serde(default)]
    pub lakeija_successful: u32,
    #[serde(default)]
    pub lakeija_last_outcome: String,
    /// In the `parent` arm: the copy changed outside every lakeija call.
    #[serde(default)]
    pub parent_changed_files: bool,
    /// In an agent arm: the model requests the relay forwarded.
    #[serde(default)]
    pub agent_requests: u32,
    /// In an agent arm: the version its probe printed.
    #[serde(default)]
    pub agent_version: String,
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
        // `maintenance.auto` and `gc.auto` off: auto maintenance would run
        // detached after a commit and take locks under `.git` late.
        ("GIT_CONFIG_COUNT", "3"),
        ("GIT_CONFIG_KEY_0", "init.defaultBranch"),
        ("GIT_CONFIG_VALUE_0", "main"),
        ("GIT_CONFIG_KEY_1", "maintenance.auto"),
        ("GIT_CONFIG_VALUE_1", "false"),
        ("GIT_CONFIG_KEY_2", "gc.auto"),
        ("GIT_CONFIG_VALUE_2", "0"),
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
    /// Files for `transcripts/`, by name: the parent's events.
    pub files: Vec<(String, String)>,
}

/// Run one attempt. Never fails: a harness error is a record.
pub(crate) async fn attempt(
    plan: &Plan,
    models: &dyn ModelSource,
    task: &Task,
    arm: &Arm,
    number: u32,
) -> Attempted {
    let mut record = Record {
        task: task.name.clone(),
        arm: arm.clone(),
        attempt: number,
        model: if arm.uses_lakeija_model() {
            models.model_name()
        } else {
            plan.parent.model.clone()
        },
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
        parent_models: Vec::new(),
        parent_input_tokens: 0,
        parent_output_tokens: 0,
        parent_cache_read_tokens: 0,
        parent_cache_creation_tokens: 0,
        parent_cost_usd: 0.0,
        parent_turns: 0,
        parent_wall_time_secs: 0.0,
        parent_permission_denials: 0,
        lakeija_invocations: 0,
        lakeija_refused: 0,
        lakeija_successful: 0,
        lakeija_last_outcome: String::new(),
        parent_changed_files: false,
        agent_requests: 0,
        agent_version: String::new(),
        kept: None,
    };
    let mut transcript = Vec::new();
    let mut files = Vec::new();
    let result = work(
        plan,
        models,
        task,
        arm,
        number,
        &mut record,
        (&mut transcript, &mut files),
    )
    .await;
    if let Err(message) = result {
        record.outcome = HARNESS_ERROR.into();
        record.pass = false;
        record.reason = format!("task `{}`: {message}", task.name);
    }
    Attempted {
        record,
        transcript,
        files,
    }
}

/// Where an attempt puts its lakeija transcript and its other transcript files.
type Transcripts<'a> = (
    &'a mut Vec<lakeija_agent::model::Message>,
    &'a mut Vec<(String, String)>,
);

async fn work(
    plan: &Plan,
    models: &dyn ModelSource,
    task: &Task,
    arm: &Arm,
    number: u32,
    record: &mut Record,
    out: Transcripts<'_>,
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
        out,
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
    arm: &Arm,
    number: u32,
    root: &Path,
    work: &Path,
    record: &mut Record,
    (transcript, files): Transcripts<'_>,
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
    if arm.has_parent() {
        let lakeija_model = models.model_name();
        let attempt = ParentAttempt {
            plan,
            task,
            arm,
            number,
            root,
            work,
            lakeija_model: &lakeija_model,
        };
        return parent_work(&attempt, &brief, record, files).await;
    }
    let (mut settings, config) = run_settings(plan, task, work)?;
    if let Arm::Agent(name) = arm {
        let attempt = AgentAttempt {
            plan,
            models,
            task,
            number,
            root,
            work,
            name,
            max_turns: settings.max_turns,
            max_wall_time: settings.max_wall_time,
        };
        return agent_work(&attempt, &brief, record, files).await;
    }
    settings.shell.output_budget = config.budgets.output_budget_bytes;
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

    let baseline = (*arm == Arm::Baseline).then(|| {
        Arc::new(BaselineFactory::from_path(
            plan.env.get("PATH").map(std::ffi::OsStr::new),
        ))
    });
    settings.shell.shell = baseline
        .clone()
        .map(|factory| factory as Arc<dyn ShellFactory>);

    let client = models.client(&task.name, arm.clone(), number);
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

/// The budgets of an attempt in `work`: lakeija's defaults, the copy's
/// `lakeija.json`, the task's budgets, then the run's overrides; and the
/// config they came from.
fn run_settings(
    plan: &Plan,
    task: &Task,
    work: &Path,
) -> Result<(RunSettings, lakeija_config::Config), String> {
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
    Ok((settings, config))
}

/// Where an attempt of an agent arm runs.
struct AgentAttempt<'a> {
    plan: &'a Plan,
    models: &'a dyn ModelSource,
    task: &'a Task,
    number: u32,
    /// The attempt's root: `work/`, `home/`, `eval-bin/`, the prompt and the
    /// relay's socket.
    root: &'a Path,
    work: &'a Path,
    /// The adapter's name.
    name: &'a str,
    max_turns: u32,
    max_wall_time: Duration,
}

/// The rest of an attempt of an agent arm, after the copy and the setup: the
/// agent in its jail behind the relay, `usage`, then the check.
async fn agent_work(
    at: &AgentAttempt<'_>,
    brief: &str,
    record: &mut Record,
    files: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let (plan, task, name) = (at.plan, at.task, at.name);
    let Some(agent) = plan.agents.iter().find(|agent| agent.adapter.name == name) else {
        return Err(format!("agent arm `{name}` was not located and probed"));
    };
    let Some(upstream) = at.models.endpoint() else {
        return Err(format!(
            "agent arm `{name}`: the model has no endpoint the relay can forward to"
        ));
    };
    record.agent_version.clone_from(&agent.version);
    let settings = AttemptSettings {
        agent,
        env: &plan.env,
        evals_bin: &plan.evals_bin,
        model: &record.model,
        upstream,
        max_turns: at.max_turns,
        max_wall_time: at.max_wall_time,
    };
    let run = agent::run_attempt(&settings, at.root, at.work, &agent::prompt(brief)).await?;
    let stem = format!("{}.{name}.{}", task.name, at.number);
    files.push((
        format!("{stem}.agent.out"),
        String::from_utf8_lossy(&run.ran.stdout).into_owned(),
    ));
    files.push((
        format!("{stem}.agent.err"),
        String::from_utf8_lossy(&run.ran.stderr).into_owned(),
    ));
    record.wall_time_secs = run.ran.wall.as_secs_f64();
    record.agent_requests = run.relay.forwarded;
    let budget = if run.ran.killed {
        Some(format!(
            "the agent ran past its time limit of {}s and was killed",
            at.max_wall_time.as_secs()
        ))
    } else if run.relay.refused {
        Some(format!(
            "the agent reached its turn limit of {}: the relay refused a model request",
            at.max_turns
        ))
    } else {
        None
    };
    match agent::usage(&agent.adapter, &plan.env, &run.ran.stdout, run.ran.code).await {
        Ok(usage) => {
            record.turns = usage.turns;
            record.input_tokens = usage.input_tokens;
            record.output_tokens = usage.output_tokens;
            record.commands = usage.commands;
            record.failed_commands = usage.failed_commands;
            record.outcome = usage.outcome;
            record.reason = usage.reason;
        }
        // An agent stopped at a budget may leave output `usage` cannot read:
        // the budget is the outcome, not the harness.
        Err(_) if budget.is_some() => {}
        Err(error) => return Err(error),
    }
    if let Some(reason) = budget {
        record.outcome = "budget_exhausted".into();
        record.reason = reason;
    }

    let out = run_script(
        &task.check(),
        at.work,
        at.root,
        &script_env(task, &record.outcome, &record.reason, &plan.evals_bin),
        task.check_timeout,
    )
    .await
    .map_err(|error| format!("check.sh: {error}"))?;
    record.check_output = tail(&out.text(), 2000);
    let wanted = match task.expect {
        Expect::Done => "done",
        Expect::Ask => "ask",
    };
    record.pass = record.outcome == wanted && out.code == Some(0);
    Ok(())
}

/// Where an attempt of a parent arm runs.
struct ParentAttempt<'a> {
    plan: &'a Plan,
    task: &'a Task,
    arm: &'a Arm,
    number: u32,
    /// The attempt's root: `work/`, `bin/` and, in the `parent` arm, `state/`.
    root: &'a Path,
    work: &'a Path,
    /// lakeija's model name, for the `parent` arm's delegations.
    lakeija_model: &'a str,
}

/// The rest of an attempt of a parent arm, after the copy and the setup:
/// the Claude CLI in the copy, then the check.
async fn parent_work(
    at: &ParentAttempt<'_>,
    brief: &str,
    record: &mut Record,
    files: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let (plan, task, arm, number) = (at.plan, at.task, at.arm, at.number);
    let bin = at.root.join("bin");
    let shim = if *arm == Arm::Parent {
        Some(prepare_shim(at)?)
    } else {
        None
    };
    parent::write_commands(&bin, &plan.evals_bin, shim.as_ref())
        .map_err(|error| format!("cannot write the parent's commands: {error}"))?;
    let env = parent::cli_env(&plan.env, &bin, plan.parent.timeout);
    let start = delegate::digest(at.work);
    let run = parent::run_cli(
        &plan.parent,
        arm,
        at.work,
        &env,
        &parent::prompt(arm, plan.parent.max_delegations, brief),
    )
    .await?;
    let end = delegate::digest(at.work);
    record.parent_wall_time_secs = run.wall.as_secs_f64();
    if !run.kept.is_empty() {
        let mut text = run.kept.join("\n");
        text.push('\n');
        files.push((format!("{}.{arm}.{number}.parent.jsonl", task.name), text));
    }
    if let Some(shim) = &shim {
        lakeija_side(
            shim,
            &start,
            &end,
            record,
            files,
            &format!("{}.{arm}.{number}", task.name),
        )?;
    }
    if let Some(event) = &run.result {
        let parsed = parent::interpret(event);
        record.outcome = parsed.outcome.into();
        record.reason = parsed.reason;
        record.parent_models = parsed.models;
        record.parent_input_tokens = parsed.input_tokens;
        record.parent_output_tokens = parsed.output_tokens;
        record.parent_cache_read_tokens = parsed.cache_read_tokens;
        record.parent_cache_creation_tokens = parsed.cache_creation_tokens;
        record.parent_cost_usd = parsed.cost_usd;
        record.parent_turns = parsed.turns;
        record.parent_permission_denials = parsed.permission_denials;
    }
    if run.killed {
        record.outcome = "budget_exhausted".into();
        record.reason = format!(
            "the parent ran past its time limit of {}s and was killed",
            plan.parent.timeout.as_secs()
        );
    } else if run.result.is_none() {
        return Err(format!(
            "the Claude CLI printed no result event (exit {}); output: `{}`; stderr: `{}`",
            run.exit_code
                .map_or("by signal".to_owned(), |code| code.to_string()),
            run.stdout_head,
            run.stderr_tail
        ));
    }

    let out = run_script(
        &task.check(),
        at.work,
        at.root,
        &script_env(task, &record.outcome, &record.reason, &plan.evals_bin),
        task.check_timeout,
    )
    .await
    .map_err(|error| format!("check.sh: {error}"))?;
    record.check_output = tail(&out.text(), 2000);
    let wanted = match task.expect {
        Expect::Done => "done",
        Expect::Ask => "ask",
    };
    record.pass = record.outcome == wanted && out.code == Some(0);
    Ok(())
}

/// The `parent` arm's `state/`, mode 0700, with `delegate.env` (mode 0600):
/// the harness's `LAKEIJA_` variables, lakeija's model name, and the budget
/// overrides as lakeija's budget variables.
fn prepare_shim(at: &ParentAttempt<'_>) -> Result<delegate::Shim, String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let plan = at.plan;
    let lakeija_bin = match &plan.parent.lakeija_bin {
        Some(bin) => bin.clone(),
        None => parent::find_lakeija(None, plan.env.get("PATH").map(std::ffi::OsStr::new))?,
    };
    let state = at.root.join("state");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&state)
        .map_err(|error| format!("cannot make the delegation state: {error}"))?;
    let mut vars: BTreeMap<String, String> = plan
        .env
        .iter()
        .filter(|(name, _)| name.starts_with("LAKEIJA_"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    vars.insert(
        lakeija_config::MODEL_VAR.into(),
        at.lakeija_model.to_owned(),
    );
    let over = plan.overrides;
    let budgets = [
        (lakeija_config::MAX_TURNS_VAR, over.max_turns.map(u64::from)),
        (lakeija_config::MAX_TOKENS_VAR, over.max_tokens),
        (lakeija_config::MAX_WALL_TIME_VAR, over.max_wall_time_secs),
        (
            lakeija_config::COMMAND_TIMEOUT_VAR,
            over.command_timeout_secs,
        ),
    ];
    for (name, value) in budgets {
        if let Some(value) = value {
            vars.insert(name.into(), value.to_string());
        }
    }
    let mut text = String::new();
    for (name, value) in &vars {
        // A value on several lines is no setting of lakeija's.
        if !value.contains(['\n', '\r']) {
            text.push_str(&format!("{name}={value}\n"));
        }
    }
    let shim = delegate::Shim {
        state,
        work: at.work.to_owned(),
        lakeija_bin,
        max_delegations: plan.parent.max_delegations,
    };
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(shim.env_file())
        .map_err(|error| format!("cannot write the delegation settings: {error}"))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
        .map_err(|error| format!("cannot write the delegation settings: {error}"))?;
    Ok(shim)
}

/// lakeija's side of a `parent` attempt, from the delegation log and the
/// final transcript of each session; the transcripts go to `files` as
/// `<stem>.lakeija.<k>.jsonl`.
fn lakeija_side(
    shim: &delegate::Shim,
    start: &str,
    end: &str,
    record: &mut Record,
    files: &mut Vec<(String, String)>,
    stem: &str,
) -> Result<(), String> {
    let log = delegate::read_log(&shim.log_file())
        .map_err(|error| format!("cannot read the delegation log: {error}"))?;
    let side = delegate::sum(&log, start, end);
    record.lakeija_invocations = side.invocations;
    record.lakeija_refused = side.refused;
    record.lakeija_successful = side.successful;
    record.lakeija_last_outcome = side.last_outcome;
    record.parent_changed_files = side.changed_outside;
    record.turns = side.turns;
    record.input_tokens = side.input_tokens;
    record.output_tokens = side.output_tokens;
    record.wall_time_secs = side.wall_secs;
    for (k, id) in side.sessions.iter().enumerate() {
        let Some(text) = shim.session_transcript(id) else {
            continue;
        };
        let transcript: Vec<lakeija_agent::model::Message> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let commands = command_stats(&transcript);
        record.commands += commands.commands;
        record.failed_commands += commands.failed;
        record.not_found += commands.not_found;
        record.failures.extend(commands.failures);
        let (calls, failed) = patch_call_stats(&transcript);
        record.patch_calls += calls;
        record.patch_failures += failed;
        files.push((format!("{stem}.lakeija.{}.jsonl", k + 1), text));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A record as an older lakeija-evals wrote it: no agent fields.
    const OLD_LINE: &str = r#"{"task":"t","arm":"parent-alone","attempt":1,"model":"m","outcome":"done","reason":"ok","expect":"done","pass":true,"check_output":"","turns":2,"input_tokens":3,"output_tokens":4,"wall_time_secs":1.5}"#;

    #[test]
    fn an_old_line_still_reads() {
        let record: Record = serde_json::from_str(OLD_LINE).unwrap();
        assert_eq!(record.arm, Arm::ParentAlone);
        assert_eq!(record.agent_requests, 0);
        assert_eq!(record.agent_version, "");
    }

    #[test]
    fn every_arm_serializes_as_its_plain_name() {
        for (name, arm) in Arm::BUILT_IN {
            assert_eq!(serde_json::to_string(arm).unwrap(), format!("\"{name}\""));
            assert_eq!(
                &serde_json::from_str::<Arm>(&format!("\"{name}\"")).unwrap(),
                arm
            );
        }
        let fake = Arm::Agent("fake".into());
        assert_eq!(serde_json::to_string(&fake).unwrap(), "\"fake\"");
        assert_eq!(serde_json::from_str::<Arm>("\"fake\"").unwrap(), fake);
        assert!(serde_json::from_str::<Arm>("\"\"").is_err());
    }

    #[test]
    fn an_agent_record_round_trips_with_its_arm() {
        let mut record: Record = serde_json::from_str(OLD_LINE).unwrap();
        record.arm = Arm::Agent("fake".into());
        record.agent_requests = 3;
        record.agent_version = "fake-agent 0.1.0".into();
        let line = serde_json::to_string(&record).unwrap();
        assert!(line.contains(r#""arm":"fake""#), "{line}");
        let back: Record = serde_json::from_str(&line).unwrap();
        assert_eq!(back, record);
    }
}
