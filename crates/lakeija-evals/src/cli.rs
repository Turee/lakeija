//! `lakeija-evals run`, as a function over arguments and an environment.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use lakeija_agent::shadowed;
use lakeija_config::{Dirs, ModelSettings};

use crate::agent::{self, Adapter};
use crate::attempt::{Arm, BudgetOverrides, ModelSource, Plan};
use crate::baseline::BaselineFactory;
use crate::delegate;
use crate::language;
use crate::parent::{self, ParentOptions};
use crate::polyglot;
use crate::relay;
use crate::sandbox::{self, DEFAULT_TIMEOUT};
use crate::suite::run_suite;
use crate::summary::{HostEntry, RunInfo, Summary, last_per_attempt, read_results, write_summary};
use crate::task::{load_tasks, prove_task_with};

/// Run coding tasks against a model and report how it did.
#[derive(Parser)]
#[command(name = "lakeija-evals", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run tasks x arms x repeats against the configured model.
    ///
    /// The model comes from LAKEIJA_BASE_URL, LAKEIJA_MODEL and LAKEIJA_API_KEY,
    /// or the home config, as for `lakeija run`; --model replaces the name.
    /// One line per finished attempt goes to stderr, the summary to stdout.
    ///
    /// Exit codes: 0 every attempt ran (passed or not), 1 an attempt was a
    /// harness error, 2 a usage error, a missing model setting, a malformed
    /// task or adapter, or an agent arm that cannot be located, jailed or
    /// probed.
    Run(RunArgs),
    /// Rebuild the summary from the results of one or more runs.
    ///
    /// Reads `results.jsonl` in each directory and prints the summary, so that
    /// runs of different models compare in one table. `--out` also writes
    /// `summary.json` and `summary.md` there.
    Report(ReportArgs),
    /// Run a language's tests in a jail over a copy of this directory.
    ///
    /// `sandbox-test python [ARG]...` runs `python3 -m pytest -q -p
    /// no:cacheprovider [ARG]...` once, in a bubblewrap jail with no network
    /// and no home, over a temporary copy of the working directory: nothing
    /// the tests write reaches it. Everything after the language goes to the
    /// test program.
    ///
    /// Exit codes: the test program's own, 124 past the time limit, 126 when
    /// no jail can be set up (the tests never run), 2 a usage error.
    #[command(override_usage = "lakeija-evals sandbox-test [OPTIONS] <LANGUAGE> [ARG]...")]
    SandboxTest(SandboxArgs),
    /// Run the self-test of every selected task, without a model.
    ///
    /// A task proves itself when its check fails on the fixture after setup,
    /// and passes after `solution.sh` (for an `ask` task: passes on the
    /// untouched fixture). One line per task goes to stdout.
    ///
    /// Exit codes: 0 every task proved itself, 1 one did not, 2 a usage error
    /// or a malformed task.
    Prove(ProveArgs),
    /// The Aider polyglot benchmark as tasks.
    Polyglot(PolyglotArgs),
    /// The `parent` arm's delegation shim, which its `bin/lakeija` runs.
    #[command(hide = true)]
    Delegate(DelegateArgs),
    /// An agent jail's half of the model relay: copies each connection on
    /// --listen to --socket, runs the command and exits with its code.
    #[command(hide = true)]
    AgentRelay(AgentRelayArgs),
}

#[derive(Args)]
struct AgentRelayArgs {
    /// The address to listen on, in the jail.
    #[arg(long, value_name = "ADDR")]
    listen: String,
    /// The relay's Unix socket.
    #[arg(long, value_name = "PATH")]
    socket: PathBuf,
    /// The command to run, after `--`.
    #[arg(last = true, required = true, allow_hyphen_values = true)]
    command: Vec<std::ffi::OsString>,
}

#[derive(Args)]
struct DelegateArgs {
    /// The attempt's state directory.
    #[arg(long, value_name = "DIR")]
    state: PathBuf,
    /// The attempt's copy.
    #[arg(long, value_name = "DIR")]
    work: PathBuf,
    /// The real lakeija.
    #[arg(long, value_name = "PATH")]
    lakeija_bin: PathBuf,
    #[arg(long, value_name = "N")]
    max_delegations: u32,
    /// What the parent gave `lakeija`.
    #[arg(last = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Args)]
struct ProveArgs {
    /// The tasks directory.
    #[arg(long, value_name = "DIR")]
    tasks: Option<PathBuf>,
    /// Prove only this task; repeatable.
    #[arg(long, value_name = "NAME")]
    task: Vec<String>,
}

#[derive(Args)]
struct PolyglotArgs {
    #[command(subcommand)]
    command: PolyglotCommand,
}

#[derive(Subcommand)]
enum PolyglotCommand {
    /// Write one task per benchmark exercise, and print the directory.
    ///
    /// Without --source, the benchmark is fetched with git at a pinned commit
    /// into the cache ($XDG_CACHE_HOME/lakeija-evals, else ~/.cache/
    /// lakeija-evals) and reused afterwards. The tasks go to --out, or to the
    /// cache, replacing what the directory held. Each task registers its test
    /// command by the path of this program, so a moved program needs a new
    /// import. An exercise that cannot be mapped is skipped with a warning.
    ///
    /// Exit codes: 0 imported, 1 the fetch or the import failed, 2 a usage
    /// error.
    Import(ImportArgs),
    /// Grade the attempt in the working directory (what `check.sh` of an
    /// imported task runs).
    ///
    /// The tests run in a new directory made from the task's `exercise/` and
    /// only the solution files of the working directory. Exit codes: the test
    /// program's own, 1 a missing solution file.
    Grade(GradeArgs),
}

#[derive(Args)]
struct ImportArgs {
    /// The language to import; only python is built.
    #[arg(long, value_name = "NAME", default_value = "python")]
    lang: String,
    /// Read the benchmark from this local checkout and use no network.
    #[arg(long, value_name = "DIR")]
    source: Option<PathBuf>,
    /// Fetch this commit (a full hash) instead of the pinned one.
    #[arg(long, value_name = "SHA", default_value = polyglot::PINNED_COMMIT)]
    commit: String,
    /// Where the tasks go. Default: in the cache, next to the source.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// The benchmark's repository, for tests.
    #[arg(long, value_name = "URL", default_value = polyglot::REPOSITORY_URL, hide = true)]
    url: String,
}

#[derive(Args)]
struct GradeArgs {
    /// The imported task's directory.
    task_dir: PathBuf,
    /// The language of the tests.
    #[arg(long, value_name = "NAME", default_value = "python", hide = true)]
    lang: String,
}

#[derive(Args)]
#[command(
    subcommand_value_name = "LANGUAGE",
    subcommand_help_heading = "Languages"
)]
struct SandboxArgs {
    /// Stop the tests, and everything they started, after this many seconds.
    #[arg(long, value_name = "SECS", default_value_t = DEFAULT_TIMEOUT.as_secs(),
          value_parser = clap::value_parser!(u64).range(1..))]
    timeout_secs: u64,
    /// The language (python), then the test program's arguments, verbatim:
    /// even `--help` and `--timeout-secs` after the language are the test
    /// program's.
    #[command(subcommand)]
    language: SandboxLanguage,
}

#[derive(Subcommand)]
enum SandboxLanguage {
    #[command(external_subcommand)]
    Named(Vec<String>),
}

#[derive(Args)]
struct ReportArgs {
    /// Result directories, each holding a `results.jsonl`.
    #[arg(required = true, value_name = "DIR")]
    dirs: Vec<PathBuf>,
    /// Write the summary files to this directory.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
}

#[derive(Args)]
struct RunArgs {
    /// The tasks directory.
    #[arg(long, value_name = "DIR")]
    tasks: Option<PathBuf>,
    /// Run only this task; repeatable.
    #[arg(long, value_name = "NAME")]
    task: Vec<String>,
    /// Run only this arm; repeatable. Default: lakeija and baseline. The
    /// baseline needs bubblewrap (bwrap) and user namespaces, and never runs
    /// without them. `parent` runs headless Claude Code (the `claude` CLI,
    /// logged in), which may only delegate to lakeija; `parent-alone` runs it
    /// on its own, and needs no lakeija model. The parent arms run only when
    /// named. So do the agent arms: the name of an adapter given with
    /// --agent, and `pi`, which ships with lakeija-evals. Each runs an outside
    /// coding agent in a bubblewrap jail on the configured model, through a
    /// relay that keeps the key outside.
    #[arg(long, value_name = "ARM")]
    arm: Vec<String>,
    /// Load an agent adapter from this directory (agent.json, locate, run and
    /// usage; see ADAPTERS.md); repeatable. It runs only when --arm names it.
    #[arg(long, value_name = "DIR")]
    agent: Vec<PathBuf>,
    /// Attempts per task and arm.
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    repeat: u32,
    /// Attempts at a time.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    jobs: u32,
    /// The model's name, over the configured one.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// The output directory. Default: evals-out/<UTC time>.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// Keep each attempt's copy of the project.
    #[arg(long)]
    keep: bool,
    /// Most model requests per attempt, over every task's and config's.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    max_turns: Option<u32>,
    /// Most tokens per attempt, over every task's and config's.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    max_tokens: Option<u64>,
    /// Longest wall time per attempt, over every task's and config's.
    #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..))]
    max_wall_time_secs: Option<u64>,
    /// Longest single command, over every task's and config's.
    #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..))]
    command_timeout_secs: Option<u64>,
    /// Continue the run in --out: skip the attempts its results.jsonl
    /// records, except harness errors, which run again. Needs --out and the
    /// same model.
    #[arg(long)]
    resume: bool,
    /// The parent's model, for the parent arms.
    #[arg(long, value_name = "NAME", default_value = parent::DEFAULT_MODEL)]
    parent_model: String,
    /// Kill the parent, and everything it started, after this many seconds.
    #[arg(long, value_name = "SECS", default_value_t = parent::DEFAULT_TIMEOUT.as_secs(),
          value_parser = clap::value_parser!(u64).range(1..))]
    parent_timeout_secs: u64,
    /// Stop the parent at this money budget (the CLI's --max-budget-usd).
    #[arg(long, value_name = "USD", value_parser = positive_usd)]
    parent_max_budget_usd: Option<f64>,
    /// The Claude CLI to run. Default: `claude` on the PATH.
    #[arg(long, value_name = "PATH", default_value = "claude")]
    claude_bin: PathBuf,
    /// lakeija calls per `parent` attempt, `run` and `resume` alike.
    #[arg(long, value_name = "N", default_value_t = delegate::DEFAULT_MAX_DELEGATIONS,
          value_parser = clap::value_parser!(u32).range(1..))]
    max_delegations: u32,
    /// The lakeija the `parent` arm delegates to. Default: the `lakeija`
    /// next to this program, else the one on the PATH.
    #[arg(long, value_name = "PATH")]
    lakeija_bin: Option<PathBuf>,
}

fn positive_usd(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(usd) if usd.is_finite() && usd > 0.0 => Ok(usd),
        _ => Err(format!("`{text}` is not a positive amount of dollars")),
    }
}

/// Builds the model source from the loaded model settings.
pub type BuildModels<'a> = &'a dyn Fn(&ModelSettings) -> Result<Arc<dyn ModelSource>, String>;

/// The model source of a run whose arms all have a parent: it names the
/// parent's model and hands out no client.
struct ParentOnly(String);

impl ModelSource for ParentOnly {
    fn model_name(&self) -> String {
        self.0.clone()
    }
    fn client(&self, _: &str, _: Arm, _: u32) -> Arc<dyn lakeija_agent::model::ModelClient> {
        unreachable!("an arm with a parent never asks for a lakeija model")
    }
}

/// The crate's own tasks directory.
fn default_tasks() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tasks"))
}

/// Run the program with `args` (without the program name) and return its exit
/// code. `build_models` turns the model settings into the model source.
pub async fn run_cli(
    args: &[String],
    env: &HashMap<String, String>,
    build_models: BuildModels<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let parsed = Cli::try_parse_from(
        std::iter::once("lakeija-evals".to_owned()).chain(args.iter().cloned()),
    );
    let command = match parsed {
        Ok(cli) => cli.command,
        Err(error) => {
            let code = match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                _ => 2,
            };
            let text = error.to_string();
            let _ = if code == 0 {
                write!(out, "{text}")
            } else {
                write!(err, "{text}")
            };
            return code;
        }
    };
    let args = match command {
        Command::Run(args) => args,
        Command::Report(args) => return report(&args, out, err),
        Command::SandboxTest(args) => return sandbox_test(&args, env, out, err).await,
        Command::Prove(args) => return prove(&args, out, err).await,
        Command::Polyglot(args) => return polyglot_command(&args, env, out, err).await,
        Command::Delegate(args) => {
            let shim = delegate::Shim {
                state: args.state,
                work: args.work,
                lakeija_bin: args.lakeija_bin,
                max_delegations: args.max_delegations,
            };
            return delegate::delegate(&shim, &args.args, out, err);
        }
        Command::AgentRelay(args) => {
            return match relay::run_jail_side(&args.listen, &args.socket, &args.command).await {
                // Exit codes are 0..=255, or 128 + a signal.
                Ok(code) => u8::try_from(code).unwrap_or(1),
                Err(message) => {
                    let _ = writeln!(err, "lakeija-evals agent-relay: {message}");
                    125
                }
            };
        }
    };
    let mut fail = |message: String| {
        let _ = writeln!(err, "lakeija-evals: {message}");
        2
    };
    // Every adapter given is loaded, selected or not: a malformed one is a
    // usage error. No script of one runs before it is selected.
    let adapters = match load_adapters(&args.agent) {
        Ok(adapters) => adapters,
        Err(message) => return fail(message),
    };
    // A shipped adapter is written out only when `--arm` names it, into a
    // directory that lives as long as the run.
    let (_shipped_dir, adapters) = match with_shipped(&args.arm, adapters) {
        Ok(found) => found,
        Err(message) => return fail(message),
    };
    let arms = match select_arms(&args.arm, &adapters) {
        Ok(arms) => arms,
        Err(message) => return fail(message),
    };

    // The parent arms need the Claude CLI: look at it before anything is set up.
    let mut parent_options = ParentOptions {
        model: args.parent_model.clone(),
        timeout: std::time::Duration::from_secs(args.parent_timeout_secs),
        max_budget_usd: args.parent_max_budget_usd,
        claude_bin: args.claude_bin.clone(),
        claude_version: None,
        max_delegations: args.max_delegations,
        lakeija_bin: None,
    };
    if arms.iter().any(|arm| arm.has_parent()) {
        match parent::probe(&parent_options, env.get("PATH").map(std::ffi::OsStr::new)).await {
            Ok(version) => parent_options.claude_version = Some(version),
            Err(message) => return fail(message),
        }
    }
    // The `parent` arm delegates to the real lakeija: find it first too.
    if arms.contains(&Arm::Parent) {
        match parent::find_lakeija(
            args.lakeija_bin.as_deref(),
            env.get("PATH").map(std::ffi::OsStr::new),
        ) {
            Ok(found) => parent_options.lakeija_bin = Some(found),
            Err(message) => return fail(message),
        }
    }

    let dirs = Dirs::from_env(env);
    // Without an arm that runs lakeija, no lakeija model is needed: the run's
    // model is the parent's.
    let needs_lakeija = arms.iter().any(|arm| arm.uses_lakeija_model());
    let settings = if needs_lakeija {
        // A scratch directory with no lakeija.json: the model is the home
        // config's and the environment's, never a project's.
        let scratch = match tempfile::tempdir() {
            Ok(dir) => dir,
            Err(error) => return fail(format!("cannot make a temporary directory: {error}")),
        };
        let mut settings = match lakeija_config::load(env, &dirs, scratch.path(), &shadowed) {
            Ok(config) => config.model,
            Err(error) => return fail(error.to_string()),
        };
        if let Some(model) = &args.model {
            settings.model.clone_from(model);
        }
        Some(settings)
    } else {
        None
    };
    let run_model = settings.as_ref().map_or_else(
        || args.parent_model.clone(),
        |settings| settings.model.clone(),
    );
    if args.resume {
        let Some(dir) = &args.out else {
            return fail("--resume needs --out <dir>, the directory of the run to continue".into());
        };
        let path = dir.join("results.jsonl");
        let (records, _) = match read_results(&path) {
            Ok(read) => read,
            Err(_) => {
                return fail(format!(
                    "--resume needs a results.jsonl, and {} has none",
                    path.display()
                ));
            }
        };
        // The parent's own records name the parent's model, in every run.
        if let Some(other) = records
            .iter()
            .filter(|record| record.arm.uses_lakeija_model() == needs_lakeija)
            .find(|record| record.model != run_model)
        {
            return fail(format!(
                "--resume: {} was started with model `{}`, and this run uses `{}`",
                dir.display(),
                other.model,
                run_model
            ));
        }
    }
    let models = match &settings {
        Some(settings) => match build_models(settings) {
            Ok(models) => models,
            Err(message) => return fail(message),
        },
        None => Arc::new(ParentOnly(run_model.clone())),
    };

    // An agent arm forwards to the model's own endpoint, through the relay:
    // a base URL the relay cannot take stops the run here, once, not in every
    // attempt.
    let agent_names: Vec<&str> = arms
        .iter()
        .filter(|arm| arm.is_agent())
        .map(Arm::as_str)
        .collect();
    if let Some(first) = agent_names.first()
        && models.endpoint().is_none()
    {
        return fail(format!(
            "agent arm `{first}`: the configured model base URL is not one the model relay can \
             forward to (it must be an http or https URL with a host, and no query or fragment)"
        ));
    }

    let tasks_dir = args.tasks.clone().unwrap_or_else(default_tasks);
    let all = match load_tasks(&tasks_dir) {
        Ok(tasks) => tasks,
        Err(error) => return fail(error.to_string()),
    };
    for wanted in &args.task {
        if !all.iter().any(|task| &task.name == wanted) {
            let known: Vec<&str> = all.iter().map(|task| task.name.as_str()).collect();
            return fail(format!(
                "unknown task `{wanted}` (tasks: {})",
                known.join(", ")
            ));
        }
    }
    let tasks: Vec<_> = all
        .into_iter()
        .filter(|task| args.task.is_empty() || args.task.contains(&task.name))
        .collect();

    // The baseline never runs unjailed: without a jail on this host, no
    // attempt of either arm runs.
    if arms.contains(&Arm::Baseline) {
        let factory = BaselineFactory::from_path(env.get("PATH").map(std::ffi::OsStr::new));
        if let Err(reason) = factory.probe().await {
            return fail(format!(
                "the baseline arm needs a bubblewrap jail, and this host cannot set one up: \
                 {reason} (run only the lakeija arm with `--arm lakeija`)"
            ));
        }
    }

    // Each agent arm is located and probed in its jail before any task is
    // set up, and never runs unjailed.
    let mut prepared = Vec::new();
    for adapter in adapters
        .iter()
        .filter(|adapter| arms.contains(&Arm::Agent(adapter.name.clone())))
    {
        match agent::prepare(
            adapter,
            env,
            &crate::attempt::current_evals_bin(),
            &run_model,
        )
        .await
        {
            Ok(ready) => prepared.push(ready),
            Err(message) => return fail(message),
        }
    }

    let out_dir = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from("evals-out").join(utc_stamp()));
    let mut plan = Plan::new(tasks, arms);
    plan.agents = prepared;
    plan.repeat = args.repeat;
    plan.jobs = args.jobs as usize;
    plan.keep = args.keep;
    plan.resume = args.resume;
    plan.overrides = BudgetOverrides {
        max_turns: args.max_turns,
        max_tokens: args.max_tokens,
        max_wall_time_secs: args.max_wall_time_secs,
        command_timeout_secs: args.command_timeout_secs,
    };
    plan.parent = parent_options;
    plan.env = env.clone();
    plan.dirs = dirs;
    let records = run_suite(Arc::new(plan), models, &out_dir, |record| {
        let verdict = if record.is_harness_error() {
            "harness error"
        } else if record.pass {
            "pass"
        } else {
            "fail"
        };
        let kept = record
            .kept
            .as_ref()
            .map(|path| format!(" (kept {})", path.display()))
            .unwrap_or_default();
        // An arm with a parent is as long as its parent ran.
        let wall = if record.arm.has_parent() {
            record.parent_wall_time_secs
        } else {
            record.wall_time_secs
        };
        let _ = writeln!(
            err,
            "{} {} #{}: {} [{}] in {wall:.1}s{kept}",
            record.task, record.arm, record.attempt, verdict, record.outcome
        );
    })
    .await;
    let records = match records {
        Ok(records) => records,
        Err(error) => {
            let _ = writeln!(err, "lakeija-evals: cannot write the results: {error}");
            return 1;
        }
    };
    let passed = records.iter().filter(|record| record.pass).count();
    let broken = records
        .iter()
        .filter(|record| record.is_harness_error())
        .count();
    let _ = writeln!(
        out,
        "{passed} of {} attempts passed, {broken} harness errors; results in {}",
        records.len(),
        out_dir.display()
    );
    if let Ok(summary) = std::fs::read_to_string(out_dir.join("summary.md")) {
        let _ = write!(out, "\n{summary}");
    }
    for record in records.iter().filter(|record| record.is_harness_error()) {
        let _ = writeln!(err, "lakeija-evals: {}", record.reason);
    }
    u8::from(broken > 0)
}

/// Load each `--agent` directory. The error names the directory and the
/// problem; two adapters of one name name both directories.
fn load_adapters(dirs: &[PathBuf]) -> Result<Vec<Adapter>, String> {
    let mut adapters: Vec<Adapter> = Vec::new();
    for dir in dirs {
        let adapter = Adapter::load(dir)?;
        if let Some(first) = adapters.iter().find(|other| other.name == adapter.name) {
            return Err(format!(
                "two agent adapters are named `{}`: {} and {}",
                adapter.name,
                first.dir.display(),
                adapter.dir.display()
            ));
        }
        adapters.push(adapter);
    }
    Ok(adapters)
}

/// `adapters` and the shipped adapters that `names` selects, written into a
/// temporary directory that the caller keeps until the run ends. A loaded
/// adapter that has a shipped one's name is the same clash as two loaded ones.
fn with_shipped(
    names: &[String],
    mut adapters: Vec<Adapter>,
) -> Result<(Option<tempfile::TempDir>, Vec<Adapter>), String> {
    let mut dir = None;
    for shipped in crate::shipped::ALL {
        let selected = names.iter().any(|name| name == shipped.name);
        if let Some(loaded) = adapters.iter().find(|loaded| loaded.name == shipped.name) {
            return Err(format!(
                "the adapter in {} is named `{}`, which is the name of a shipped adapter",
                loaded.dir.display(),
                shipped.name
            ));
        }
        if !selected {
            continue;
        }
        let root = match &dir {
            Some(root) => root,
            None => dir.insert(
                tempfile::Builder::new()
                    .prefix("lakeija-evals-agents-")
                    .tempdir()
                    .map_err(|error| format!("cannot make a temporary directory: {error}"))?,
            ),
        };
        let own = root.path().join(shipped.name);
        std::fs::create_dir(&own)
            .map_err(|error| format!("cannot make {}: {error}", own.display()))?;
        adapters.push(shipped.write(&own)?);
    }
    Ok((dir, adapters))
}

/// The arms `--arm` names, once each, in order: the built-in ones and the
/// loaded adapters'. No `--arm` is `lakeija` and `baseline`.
fn select_arms(names: &[String], adapters: &[Adapter]) -> Result<Vec<Arm>, String> {
    if names.is_empty() {
        return Ok(vec![Arm::Lakeija, Arm::Baseline]);
    }
    let mut arms = Vec::new();
    for name in names {
        let built_in = Arm::BUILT_IN.iter().find(|(known, _)| known == name);
        let arm = match built_in {
            Some((_, arm)) => arm.clone(),
            None if adapters.iter().any(|adapter| &adapter.name == name) => {
                Arm::Agent(name.clone())
            }
            None => {
                let known: Vec<&str> = Arm::BUILT_IN
                    .iter()
                    .map(|(name, _)| *name)
                    .chain(adapters.iter().map(|adapter| adapter.name.as_str()))
                    .chain(
                        crate::shipped::ALL
                            .iter()
                            .map(|shipped| shipped.name)
                            .filter(|name| !adapters.iter().any(|a| a.name == *name)),
                    )
                    .collect();
                return Err(format!("unknown arm `{name}` (arms: {})", known.join(", ")));
            }
        };
        if !arms.contains(&arm) {
            arms.push(arm);
        }
    }
    Ok(arms)
}

/// `lakeija-evals report`: merge the results of several runs into one summary.
fn report(args: &ReportArgs, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let mut records = Vec::new();
    let mut skipped = 0;
    let mut hosts = Vec::new();
    for dir in &args.dirs {
        let info = RunInfo::read(dir);
        hosts.push(HostEntry {
            source: dir.display().to_string(),
            tools: info.as_ref().map(|info| info.host.clone()),
            parent: info.and_then(|info| info.parent),
        });
        let path = dir.join("results.jsonl");
        match read_results(&path) {
            Ok((more, torn)) => {
                // A resumed run appends a new record for an attempt; only the
                // last of each counts, within this directory.
                records.extend(last_per_attempt(&more));
                skipped += torn;
            }
            Err(error) => {
                let _ = writeln!(
                    err,
                    "lakeija-evals: cannot read {}: {error}",
                    path.display()
                );
                return 2;
            }
        }
    }
    if skipped > 0 {
        let _ = writeln!(
            err,
            "lakeija-evals: skipped {skipped} unreadable line{} of results.jsonl",
            if skipped == 1 { "" } else { "s" }
        );
    }
    let mut summary = Summary::build(&records, hosts);
    summary.skipped_lines = skipped;
    if let Some(dir) = &args.out
        && let Err(error) = write_summary(dir, &summary)
    {
        let _ = writeln!(
            err,
            "lakeija-evals: cannot write {}: {error}",
            dir.display()
        );
        return 1;
    }
    let _ = write!(out, "{}", summary.to_markdown());
    0
}

/// `lakeija-evals sandbox-test`: the tests of a language, jailed, over a copy
/// of the working directory.
async fn sandbox_test(
    args: &SandboxArgs,
    env: &HashMap<String, String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let SandboxLanguage::Named(words) = &args.language;
    let (name, test_args) = words
        .split_first()
        .map_or(("", &[][..]), |(name, rest)| (name.as_str(), rest));
    let Some(language) = language::language(name) else {
        let _ = writeln!(
            err,
            "lakeija-evals: unknown language `{name}` (languages: {})",
            language::names().join(", ")
        );
        return 2;
    };
    let dir = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(error) => {
            let _ = writeln!(
                err,
                "lakeija-evals: cannot read the working directory: {error}"
            );
            return 126;
        }
    };
    let run = sandbox::run_tests(
        language,
        &dir,
        env.get("PATH").map(std::ffi::OsStr::new),
        std::time::Duration::from_secs(args.timeout_secs),
        test_args,
    )
    .await;
    let _ = out.write_all(&run.stdout);
    let _ = err.write_all(&run.stderr);
    u8::try_from(run.exit_code).unwrap_or(1)
}

/// `lakeija-evals prove`: the self-test of each selected task.
async fn prove(args: &ProveArgs, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let mut fail = |message: String| {
        let _ = writeln!(err, "lakeija-evals: {message}");
        2
    };
    let tasks_dir = args.tasks.clone().unwrap_or_else(default_tasks);
    let all = match load_tasks(&tasks_dir) {
        Ok(tasks) => tasks,
        Err(error) => return fail(error.to_string()),
    };
    for wanted in &args.task {
        if !all.iter().any(|task| &task.name == wanted) {
            let known: Vec<&str> = all.iter().map(|task| task.name.as_str()).collect();
            return fail(format!(
                "unknown task `{wanted}` (tasks: {})",
                known.join(", ")
            ));
        }
    }
    let evals_bin = crate::attempt::current_evals_bin();
    let mut broken = 0;
    for task in all
        .iter()
        .filter(|task| args.task.is_empty() || args.task.contains(&task.name))
    {
        match prove_task_with(task, &evals_bin).await {
            Ok(()) => {
                let _ = writeln!(out, "{}: proved", task.name);
            }
            Err(problem) => {
                broken += 1;
                let _ = writeln!(out, "{}: NOT proved: {problem}", task.name);
            }
        }
    }
    u8::from(broken > 0)
}

/// `lakeija-evals polyglot import` and `polyglot grade`.
async fn polyglot_command(
    args: &PolyglotArgs,
    env: &HashMap<String, String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let language_named = |name: &str, err: &mut dyn Write| {
        let found = language::language(name);
        if found.is_none() {
            let _ = writeln!(
                err,
                "lakeija-evals: unknown language `{name}` (accepted: {})",
                language::names().join(", ")
            );
        }
        found
    };
    match &args.command {
        PolyglotCommand::Import(args) => {
            let Some(language) = language_named(&args.lang, err) else {
                return 2;
            };
            let options = polyglot::ImportOptions {
                language,
                source: args.source.clone(),
                url: args.url.clone(),
                commit: args.commit.clone(),
                out: args.out.clone(),
                env,
                evals_bin: crate::attempt::current_evals_bin(),
            };
            let mut warnings = Vec::new();
            let result = polyglot::import(&options, &mut |line| warnings.push(line.to_owned()));
            for line in warnings {
                let _ = writeln!(err, "lakeija-evals: {line}");
            }
            match result {
                Ok(done) => {
                    let _ = writeln!(
                        err,
                        "lakeija-evals: imported {} tasks, {} skipped",
                        done.written, done.skipped
                    );
                    let _ = writeln!(out, "{}", done.out.display());
                    0
                }
                Err(error) => {
                    let _ = writeln!(err, "lakeija-evals: {error}");
                    error.exit_code()
                }
            }
        }
        PolyglotCommand::Grade(args) => {
            let Some(language) = language_named(&args.lang, err) else {
                return 2;
            };
            let work = match std::env::current_dir() {
                Ok(dir) => dir,
                Err(error) => {
                    let _ = writeln!(
                        err,
                        "lakeija-evals: cannot read the working directory: {error}"
                    );
                    return 1;
                }
            };
            let run = polyglot::grade(
                language,
                &args.task_dir,
                &work,
                env.get("PATH").map(std::ffi::OsStr::new),
            )
            .await;
            let _ = out.write_all(&run.stdout);
            let _ = err.write_all(&run.stderr);
            u8::try_from(run.exit_code).unwrap_or(1)
        }
    }
}

/// The current UTC time as `YYYYMMDDTHHMMSSZ`.
fn utc_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
