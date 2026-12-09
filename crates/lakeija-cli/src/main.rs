//! The `lakeija` command-line program.
//!
//! `lakeija run` runs the agent on a project directory. stdout carries the
//! result as one JSON object and nothing else; progress goes to stderr; the
//! exit code names the outcome.

#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use lakeija_agent::model::Usage;
use lakeija_agent::model::openai::OpenAiChat;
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
    /// Exit codes: 0 done, 1 failed, 2 usage error, 3 error (model failure,
    /// missing settings or a config error), 4 ask, 5 budget_exhausted.
    Run(RunArgs),
    /// Print the JSON Schema of a config file.
    Schema {
        /// Which file.
        file: ConfigFile,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ConfigFile {
    /// The home config, config.json.
    Home,
    /// The project config, lakeija.json.
    Project,
}

#[derive(Args)]
struct RunArgs {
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
        let brief = match &self.brief {
            Some(file) if file.as_os_str() == "-" => io::read_to_string(io::stdin())
                .map_err(|error| (ErrorKind::Io, format!("cannot read stdin: {error}")))?,
            Some(file) => std::fs::read_to_string(file).map_err(|error| {
                let file = file.display();
                (ErrorKind::Io, format!("cannot read {file}: {error}"))
            })?,
            None => self.words.join(" "),
        };
        if brief.trim().is_empty() {
            let message = "no brief: give it as arguments or with --brief <FILE>";
            return Err((ErrorKind::MissingRequiredArgument, message.into()));
        }
        Ok(brief)
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    // clap exits with 2 on a usage error by itself.
    let args = match Cli::parse().command {
        Command::Run(args) => args,
        Command::Schema { file } => return print_schema(file),
    };
    let brief = match args.read_brief() {
        Ok(brief) => brief,
        Err((kind, message)) => usage_error(kind, message),
    };

    let result = run(&brief, args.dir).await;
    if result.outcome == Outcome::Error {
        progress(format_args!("lakeija: {}", result.reason));
    }
    // A reader that has gone away must not change the exit code.
    if let Ok(json) = serde_json::to_string(&result) {
        let _ = writeln!(io::stdout(), "{json}");
    }
    exit_code(result.outcome)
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

/// Report a usage error of `run` the way clap does, and exit with 2.
fn usage_error(kind: ErrorKind, message: String) -> ! {
    let mut cli = Cli::command();
    // Gives the subcommands their full names for the usage line.
    cli.build();
    match cli.find_subcommand_mut("run") {
        Some(run) => run.error(kind, message).exit(),
        None => cli.error(kind, message).exit(),
    }
}

async fn run(brief: &str, project_dir: PathBuf) -> RunResult {
    // Variables that are not Unicode are none of lakeija's.
    let env: HashMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let dirs = Dirs::from_env(&env);
    let config = match lakeija_config::load(&env, &dirs, &project_dir, &shadowed) {
        Ok(config) => config,
        Err(error) => return not_started(error.to_string()),
    };
    let ModelSettings {
        base_url,
        model,
        api_key,
    } = config.model;
    let model = match OpenAiChat::new(&base_url, model, api_key) {
        Ok(model) => model,
        Err(error) => return not_started(error.to_string()),
    };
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
    lakeija_agent::run(brief, &model, settings, show).await
}

/// The result of a run that failed before its first turn.
fn not_started(reason: String) -> RunResult {
    RunResult {
        outcome: Outcome::Error,
        reason,
        turns: 0,
        usage: Usage::default(),
        session: None,
        transcript: Vec::new(),
    }
}

fn show(event: Event) {
    match event {
        Event::ModelText(text) => progress(format_args!("{}", text.trim_end())),
        Event::Command(command) => progress(format_args!("$ {}", command.trim_end())),
        Event::CommandDone { exit_code } => progress(format_args!("[exit {exit_code}]")),
        Event::Warning(warning) => progress(format_args!("lakeija: warning: {warning}")),
    }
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
