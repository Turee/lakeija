//! The `lakeija` command-line program.
//!
//! `lakeija run` runs the agent on a project directory, as a session on disk;
//! `lakeija resume` carries a session on with a message. stdout carries the
//! result as one JSON object and nothing else; progress goes to stderr; the
//! exit code names the outcome.

#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::OnceLock;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use lakeija_agent::model::Usage;
use lakeija_agent::model::openai::OpenAiChat;
use lakeija_agent::session::SessionStore;
use lakeija_agent::session::files::FileSessions;
use lakeija_agent::{Event, Outcome, RegisteredCommand, RunResult, RunSettings, shadowed};
use lakeija_config::{Dirs, ModelSettings};

/// A small coding agent that works through a virtual bash.
#[derive(Parser)]
#[command(name = "lakeija", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the agent on a project until the task ends.
    ///
    /// The model comes from LAKEIJA_BASE_URL, LAKEIJA_MODEL and, if the
    /// endpoint needs one, LAKEIJA_API_KEY, or from `model` in the home
    /// config, $XDG_CONFIG_HOME/lakeija/config.json
    /// (~/.config/lakeija/config.json). Budgets come from LAKEIJA_*
    /// variables, lakeija.json in the project directory or the home config.
    /// Commands registered in lakeija.json run as processes on this host,
    /// with your rights, when the model calls them.
    /// The result is printed on stdout as JSON, progress on stderr.
    ///
    /// Every run is a session: its brief and conversation are kept in
    /// $XDG_STATE_HOME/lakeija/sessions/<id> (~/.local/state/lakeija/sessions),
    /// its id is on stderr and in the result's `session`, and `lakeija resume`
    /// carries it on. The conversation may hold secrets the model read.
    ///
    /// Exit codes: 0 done, 1 failed, 2 usage error, 3 error (model failure,
    /// missing settings, a config error or a session that cannot be created),
    /// 4 ask, 5 budget_exhausted.
    Run(RunArgs),
    /// Carry a session on with a message: answer an ask, add budget, retry.
    ///
    /// Works from the session's conversation, whatever its last outcome, with
    /// the budgets of the config as they are now (each run or resume counts
    /// its own turns and time). The message is the remaining arguments, a
    /// file with --message <FILE>, or stdin with --message -. The model sees
    /// a note that the shell is new: only files under /work were kept, not
    /// the working directory, variables or /tmp. The session must belong to
    /// --dir. The config is read again, as for `run`, and prints the same
    /// result.
    ///
    /// Exit codes as for `run`: 0 done, 1 failed, 2 usage error (no
    /// message), 3 error (also an unknown, malformed or busy session, or one
    /// of another project), 4 ask, 5 budget_exhausted.
    Resume(ResumeArgs),
    /// Work with the sessions kept in the state directory.
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
    /// Print the JSON Schema of a config file.
    Schema {
        /// Which file.
        file: ConfigFile,
    },
}

#[derive(Subcommand)]
enum SessionsCommand {
    /// Print each session's metadata as a JSON line, newest first.
    ///
    /// A session whose metadata cannot be read is skipped, with a warning
    /// on stderr. A running session is listed as it is; no hold is taken.
    List {
        /// List only the sessions of this project directory.
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
    },
}

/// How progress is written on stderr.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ProgressFormat {
    /// Human-readable lines.
    Text,
    /// One JSON object per line, and nothing else.
    Jsonl,
}

static PROGRESS: OnceLock<ProgressFormat> = OnceLock::new();

fn jsonl() -> bool {
    PROGRESS.get() == Some(&ProgressFormat::Jsonl)
}

#[derive(Clone, Copy, ValueEnum)]
enum ConfigFile {
    /// The home config, config.json.
    Home,
    /// The project config, lakeija.json.
    Project,
}

#[derive(Args)]
struct ResumeArgs {
    /// How progress is written on stderr.
    #[arg(long, value_enum, default_value = "text")]
    progress: ProgressFormat,
    /// The session to resume: its id, as `run` reported it.
    #[arg(value_name = "SESSION")]
    session: String,
    /// The project directory the session belongs to.
    #[arg(long, value_name = "PATH", default_value = ".")]
    dir: PathBuf,
    /// Read the message from a file, or from stdin with `-`.
    #[arg(long, value_name = "FILE", conflicts_with = "words")]
    message: Option<PathBuf>,
    /// The message for the agent: an answer, or `continue`.
    #[arg(value_name = "MESSAGE")]
    words: Vec<String>,
}

#[derive(Args)]
struct RunArgs {
    /// How progress is written on stderr.
    #[arg(long, value_enum, default_value = "text")]
    progress: ProgressFormat,
    /// The project directory the agent works in.
    #[arg(long, value_name = "PATH", default_value = ".")]
    dir: PathBuf,
    /// Read the brief from a file, or from stdin with `-`.
    #[arg(long, value_name = "FILE", conflicts_with = "words")]
    brief: Option<PathBuf>,
    /// The brief: what the agent should do.
    #[arg(value_name = "BRIEF")]
    words: Vec<String>,
}

impl RunArgs {
    /// The brief from wherever it was given, or what is wrong with it.
    fn read_brief(&self) -> Result<String, (ErrorKind, String)> {
        read_text(
            self.brief.as_deref(),
            &self.words,
            "no brief: give it as arguments or with --brief <FILE>",
        )
    }
}

impl ResumeArgs {
    /// The message from wherever it was given, or what is wrong with it.
    fn read_message(&self) -> Result<String, (ErrorKind, String)> {
        read_text(
            self.message.as_deref(),
            &self.words,
            "no message: give it as arguments or with --message <FILE>",
        )
    }
}

/// Text from a file, from stdin when the file is `-`, or from `words`. Blank
/// text is `missing`.
fn read_text(
    file: Option<&Path>,
    words: &[String],
    missing: &str,
) -> Result<String, (ErrorKind, String)> {
    let text = match file {
        Some(file) if file.as_os_str() == "-" => io::read_to_string(io::stdin())
            .map_err(|error| (ErrorKind::Io, format!("cannot read stdin: {error}")))?,
        Some(file) => std::fs::read_to_string(file).map_err(|error| {
            let file = file.display();
            (ErrorKind::Io, format!("cannot read {file}: {error}"))
        })?,
        None => words.join(" "),
    };
    if text.trim().is_empty() {
        return Err((ErrorKind::MissingRequiredArgument, missing.into()));
    }
    Ok(text)
}

#[tokio::main]
async fn main() -> ExitCode {
    // clap exits with 2 on a usage error by itself.
    let result = match Cli::parse().command {
        Command::Run(args) => {
            let _ = PROGRESS.set(args.progress);
            let brief = match args.read_brief() {
                Ok(brief) => brief,
                Err((kind, message)) => usage_error("run", kind, message),
            };
            run(&brief, args.dir).await
        }
        Command::Resume(args) => {
            let _ = PROGRESS.set(args.progress);
            let message = match args.read_message() {
                Ok(message) => message,
                Err((kind, message)) => usage_error("resume", kind, message),
            };
            resume(&args.session, &message, args.dir).await
        }
        Command::Sessions {
            command: SessionsCommand::List { dir },
        } => return list_sessions(dir),
        Command::Schema { file } => return print_schema(file),
    };
    if result.outcome == Outcome::Error {
        if jsonl() {
            emit(&serde_json::json!({"event": "warning", "message": result.reason}));
        } else {
            progress(format_args!("lakeija: {}", result.reason));
        }
    }
    // A reader that has gone away must not change the exit code.
    if let Ok(json) = serde_json::to_string(&result) {
        let _ = writeln!(io::stdout(), "{json}");
    }
    exit_code(result.outcome)
}

fn list_sessions(dir: Option<PathBuf>) -> ExitCode {
    let (_, dirs) = environment();
    let store = match sessions(&dirs) {
        Ok(store) => store,
        Err(reason) => {
            progress(format_args!("lakeija: {reason}"));
            return ExitCode::from(3);
        }
    };
    let entries = match store.list() {
        Ok(entries) => entries,
        Err(error) => {
            progress(format_args!("lakeija: {error}"));
            return ExitCode::from(3);
        }
    };
    let wanted = dir.map(|dir| std::fs::canonicalize(&dir).unwrap_or(dir));
    for entry in entries {
        match entry {
            Ok(info) => {
                if wanted.as_ref().is_some_and(|dir| *dir != info.project_dir) {
                    continue;
                }
                if let Ok(json) = serde_json::to_string(&info)
                    && writeln!(io::stdout(), "{json}").is_err()
                {
                    break;
                }
            }
            Err(error) => progress(format_args!("lakeija: warning: skipped a session: {error}")),
        }
    }
    ExitCode::SUCCESS
}

fn print_schema(file: ConfigFile) -> ExitCode {
    let schema = match file {
        ConfigFile::Home => lakeija_config::home_schema(),
        ConfigFile::Project => lakeija_config::project_schema(),
    };
    match writeln!(io::stdout(), "{schema:#}") {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Report a usage error of the subcommand `name` the way clap does, and exit
/// with 2.
fn usage_error(name: &str, kind: ErrorKind, message: String) -> ! {
    let mut cli = Cli::command();
    // Gives the subcommands their full names for the usage line.
    cli.build();
    match cli.find_subcommand_mut(name) {
        Some(command) => command.error(kind, message).exit(),
        None => cli.error(kind, message).exit(),
    }
}

/// What a run or a resume needs from the files and the environment.
struct Setup {
    model: OpenAiChat,
    settings: RunSettings,
}

/// The directories of the process's environment, and the environment.
fn environment() -> (HashMap<String, String>, Dirs) {
    // Variables that are not Unicode are none of lakeija's.
    let env: HashMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let dirs = Dirs::from_env(&env);
    (env, dirs)
}

/// Load the config for `project_dir` and build the model and the settings.
fn setup(
    env: &HashMap<String, String>,
    dirs: &Dirs,
    project_dir: PathBuf,
) -> Result<Setup, String> {
    let config = lakeija_config::load(env, dirs, &project_dir, &shadowed)
        .map_err(|error| error.to_string())?;
    let ModelSettings {
        base_url,
        model,
        api_key,
    } = config.model;
    let model = OpenAiChat::new(&base_url, model, api_key).map_err(|error| error.to_string())?;
    let mut settings = RunSettings::new(project_dir);
    settings.max_turns = config.budgets.max_turns;
    settings.max_tokens = config.budgets.max_tokens;
    settings.max_wall_time = config.budgets.max_wall_time;
    settings.shell.timeout = config.budgets.command_timeout;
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
    Ok(Setup { model, settings })
}

/// The session store in the state directory.
fn sessions(dirs: &Dirs) -> Result<FileSessions, String> {
    dirs.sessions_dir()
        .map(FileSessions::new)
        .ok_or_else(|| "cannot keep the session: neither XDG_STATE_HOME nor HOME is set".to_owned())
}

async fn run(brief: &str, project_dir: PathBuf) -> RunResult {
    let (env, dirs) = environment();
    let Setup { model, settings } = match setup(&env, &dirs, project_dir.clone()) {
        Ok(setup) => setup,
        Err(reason) => return not_started(reason, None),
    };
    let store = match sessions(&dirs) {
        Ok(store) => store,
        Err(reason) => return not_started(reason, None),
    };
    let mut session = match store.create(&project_dir, brief) {
        Ok(session) => session,
        Err(error) => return not_started(error.to_string(), None),
    };
    announce(&session.info().id);
    lakeija_agent::run_in(&mut *session, &model, settings, show).await
}

async fn resume(id: &str, message: &str, project_dir: PathBuf) -> RunResult {
    let (env, dirs) = environment();
    let store = match sessions(&dirs) {
        Ok(store) => store,
        Err(reason) => return not_started(reason, None),
    };
    let mut session = match store.open(id) {
        Ok(session) => session,
        Err(error) => return not_started(error.to_string(), None),
    };
    let id = session.info().id.clone();
    announce(&id);
    let Setup { model, settings } = match setup(&env, &dirs, project_dir) {
        Ok(setup) => setup,
        Err(reason) => return not_started(reason, Some(id)),
    };
    lakeija_agent::resume(&mut *session, message, &model, settings, show).await
}

/// The result of a run that failed before its first turn. `session` is the
/// session it was to run in, if there was one.
fn not_started(reason: String, session: Option<String>) -> RunResult {
    RunResult {
        outcome: Outcome::Error,
        reason,
        turns: 0,
        usage: Usage::default(),
        session,
        transcript: Vec::new(),
    }
}

fn announce(id: &str) {
    if jsonl() {
        emit(&serde_json::json!({"event": "session", "id": id}));
    } else {
        progress(format_args!("lakeija: session {id}"));
    }
}

fn show(event: Event) {
    if jsonl() {
        let value = match event {
            Event::ModelText(text) => serde_json::json!({"event": "model_text", "text": text}),
            Event::Command(command) => serde_json::json!({"event": "command", "command": command}),
            Event::CommandDone { exit_code } => {
                serde_json::json!({"event": "command_done", "exit_code": exit_code})
            }
            Event::Warning(message) => serde_json::json!({"event": "warning", "message": message}),
        };
        emit(&value);
        return;
    }
    match event {
        Event::ModelText(text) => progress(format_args!("{}", text.trim_end())),
        Event::Command(command) => progress(format_args!("$ {}", command.trim_end())),
        Event::CommandDone { exit_code } => progress(format_args!("[exit {exit_code}]")),
        Event::Warning(warning) => progress(format_args!("lakeija: warning: {warning}")),
    }
}

/// One JSON line on stderr.
fn emit(value: &serde_json::Value) {
    let _ = writeln!(io::stderr(), "{value}");
}

/// One line on stderr. A closed stderr does not stop the run.
fn progress(line: std::fmt::Arguments<'_>) {
    let _ = writeln!(io::stderr(), "{line}");
}

fn exit_code(outcome: Outcome) -> ExitCode {
    // 2 is the usage error.
    ExitCode::from(match outcome {
        Outcome::Done => 0,
        Outcome::Failed => 1,
        Outcome::Error => 3,
        Outcome::Ask => 4,
        Outcome::BudgetExhausted => 5,
    })
}
