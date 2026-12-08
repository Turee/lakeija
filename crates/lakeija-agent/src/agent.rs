//! The agent loop: ask the model, run what it asks for in the shell, repeat
//! until it calls `finish`, the turns run out or the model fails.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;

use crate::finish::{Finish, FinishSlot};
use crate::model::{
    Message, ModelClient, ModelRequest, ToolArguments, ToolCall, ToolDefinition, Usage,
};
use crate::shell::{
    BashkitShell, CommandResult, DEFAULT_OUTPUT_BUDGET, DEFAULT_TIMEOUT, HostCommand, Shell,
    ShellSettings,
};

/// The default turn budget. Generous: a small local model may work for an hour.
pub const DEFAULT_MAX_TURNS: u32 = 1000;

/// The name of the one tool the model gets.
const BASH: &str = "bash";

const SYSTEM_PROMPT: &str = "\
You are a coding agent. You work through one tool, `bash`: a virtual bash on the project at /work.

- Your brief, the task to do, is in /task/brief.md (read-only).
- There is no network and no host process: only the shell's own commands run.
- .git is read-only and git writes are not allowed.
- End the run with `finish <done|ask|failed> <reason>`: `done` when the task is complete, `ask` \
when you need an answer from whoever gave you the task (the reason is your question), `failed` \
when you cannot do it. Nothing else ends the run.";

const REMINDER: &str = "\
Your answer called no tool. Work through the `bash` tool, and end the run by running \
`finish <done|ask|failed> <reason>` in it.";

/// How to run the agent on one project.
#[derive(Clone)]
pub struct RunSettings {
    /// The project directory, mounted read-write at `/work`.
    pub project_dir: PathBuf,
    /// The most model requests one run makes.
    pub max_turns: u32,
    /// How the run's shell is set up.
    pub shell: ShellOptions,
}

impl RunSettings {
    /// Default settings for a run on `project_dir`.
    pub fn new(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            project_dir: project_dir.into(),
            max_turns: DEFAULT_MAX_TURNS,
            shell: ShellOptions::default(),
        }
    }
}

/// The part of [`ShellSettings`] a host chooses; the run supplies the rest.
#[derive(Clone)]
pub struct ShellOptions {
    /// The wall-clock limit of one command.
    pub timeout: Duration,
    /// The most bytes of stdout and stderr together one command passes on.
    pub output_budget: usize,
    /// Commands the host provides. `finish` is the run's own and replaces a
    /// host command of that name.
    pub host_commands: Vec<Arc<dyn HostCommand>>,
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            output_budget: DEFAULT_OUTPUT_BUDGET,
            host_commands: Vec::new(),
        }
    }
}

/// Progress of a run, reported to the host as it happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Text the model answered with.
    ModelText(String),
    /// A command about to run.
    Command(String),
    /// The command last reported has finished.
    CommandDone { exit_code: i32 },
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The model finished the task.
    Done,
    /// The model has a question for whoever gave it the task.
    Ask,
    /// The model gave up.
    Failed,
    /// The turn budget ran out. Set by the harness only.
    BudgetExhausted,
    /// The model or the shell setup failed. Set by the harness only.
    Error,
}

/// What a run returns. Serialises to `{"outcome","reason","turns","usage"}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunResult {
    pub outcome: Outcome,
    pub reason: String,
    /// The number of model requests made.
    pub turns: u32,
    /// Tokens spent, summed over the replies.
    pub usage: Usage,
    /// The whole conversation, including the results of the last commands,
    /// which the model never saw. Not part of the JSON.
    #[serde(skip)]
    pub transcript: Vec<Message>,
}

/// Run the agent on `brief` until it ends, reporting progress to `on_event`.
///
/// Never fails: whatever goes wrong comes back as [`Outcome::Error`]. Prints
/// nothing. Needs a tokio runtime with timers enabled.
pub async fn run(
    brief: &str,
    model: &dyn ModelClient,
    settings: RunSettings,
    mut on_event: impl FnMut(Event) + Send,
) -> RunResult {
    let finish = FinishSlot::default();
    let mut host_commands = settings.shell.host_commands;
    // Last, so that it wins over a host command of the same name.
    host_commands.push(Arc::new(Finish::new(finish.clone())));
    let shell_settings = ShellSettings {
        timeout: settings.shell.timeout,
        output_budget: settings.shell.output_budget,
        host_commands,
        ..ShellSettings::new(settings.project_dir, brief)
    };

    let mut request = ModelRequest {
        messages: vec![
            Message::System(SYSTEM_PROMPT.into()),
            Message::User(brief.into()),
        ],
        tools: vec![bash_tool()],
    };
    let mut turns = 0;
    let mut usage = Usage::default();

    let (outcome, reason) = 'run: {
        let mut shell = match BashkitShell::new(shell_settings).await {
            Ok(shell) => shell,
            Err(error) => break 'run (Outcome::Error, error.to_string()),
        };
        while turns < settings.max_turns {
            turns += 1;
            let reply = match model.complete(&request).await {
                Ok(reply) => reply,
                Err(error) => break 'run (Outcome::Error, error.to_string()),
            };
            usage.input_tokens = usage.input_tokens.saturating_add(reply.usage.input_tokens);
            usage.output_tokens = usage
                .output_tokens
                .saturating_add(reply.usage.output_tokens);
            if let Some(text) = reply.text.as_ref().filter(|text| !text.is_empty()) {
                on_event(Event::ModelText(text.clone()));
            }
            request.messages.push(Message::Assistant {
                text: reply.text,
                tool_calls: reply.tool_calls.clone(),
            });
            if reply.tool_calls.is_empty() {
                request.messages.push(Message::User(REMINDER.into()));
                continue;
            }
            for call in reply.tool_calls {
                let content = answer(&mut shell, &call, &mut on_event).await;
                request.messages.push(Message::Tool {
                    call_id: call.id,
                    content,
                });
                // The calls after a `finish` are not run.
                if let Some(finished) = finish.take() {
                    break 'run finished;
                }
            }
        }
        (
            Outcome::BudgetExhausted,
            format!("the turn budget of {} turns ran out", settings.max_turns),
        )
    };

    RunResult {
        outcome,
        reason,
        turns,
        usage,
        transcript: request.messages,
    }
}

fn bash_tool() -> ToolDefinition {
    ToolDefinition {
        name: BASH.into(),
        description: "Run a command in the virtual bash. The working directory, variables and \
                      functions carry over from one call to the next."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "The bash script to run." },
            },
            "required": ["command"],
        }),
    }
}

/// The tool result for `call`: what its command produced, or what was wrong
/// with the call.
async fn answer(
    shell: &mut dyn Shell,
    call: &ToolCall,
    on_event: &mut (impl FnMut(Event) + Send),
) -> String {
    let command = match command_of(call) {
        Ok(command) => command,
        Err(complaint) => return complaint,
    };
    on_event(Event::Command(command.to_owned()));
    let result = shell.run(command).await;
    on_event(Event::CommandDone {
        exit_code: result.exit_code,
    });
    result_text(&result)
}

fn command_of(call: &ToolCall) -> Result<&str, String> {
    if call.name != BASH {
        return Err(format!(
            "error: unknown tool `{}`; the only tool is `{BASH}`",
            call.name
        ));
    }
    match &call.arguments {
        ToolArguments::Json(arguments) => arguments["command"].as_str().ok_or_else(|| {
            format!("error: `{BASH}` needs a string argument `command`, got {arguments}")
        }),
        ToolArguments::Invalid(raw) => Err(format!(
            "error: the arguments of `{BASH}` are not valid JSON: {raw}"
        )),
    }
}

/// stdout, then `[stderr]` and stderr when there is any, then `[exit N]`, each
/// marker on a line of its own.
fn result_text(result: &CommandResult) -> String {
    fn end_line(text: &mut String) {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
    }

    let mut text = result.stdout.clone();
    end_line(&mut text);
    if !result.stderr.is_empty() {
        text.push_str("[stderr]\n");
        text.push_str(&result.stderr);
        end_line(&mut text);
    }
    text.push_str(&format!("[exit {}]", result.exit_code));
    text
}
