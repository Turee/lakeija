//! The agent loop: ask the model, run what it asks for in the shell, repeat
//! until it calls `finish`, a budget runs out or the model fails.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::apply_patch::ApplyPatch;
use crate::budget::BudgetMeter;
use crate::commands::{HostProcess, RegisteredCommand, prompt_listing, shadowing};
use crate::finish::{Finish, FinishSlot};
use crate::git::GitCommand;
use crate::model::{
    Message, ModelClient, ModelRequest, ToolArguments, ToolCall, ToolDefinition, Usage,
};
use crate::session::{Session, canonical};
use crate::shell::{
    BashkitShell, CommandResult, DEFAULT_OUTPUT_BUDGET, DEFAULT_TIMEOUT, HostCommand, Shell,
    ShellFactory, ShellSettings, ShellSetupError, TaskFile,
};

/// The default turn budget. Generous: a small local model may work for an hour.
pub const DEFAULT_MAX_TURNS: u32 = 1000;

/// The default token budget, input and output together.
pub const DEFAULT_MAX_TOKENS: u64 = 20_000_000;

/// The default wall-time budget of a run: 4 hours.
pub const DEFAULT_MAX_WALL_TIME: Duration = Duration::from_secs(4 * 60 * 60);

/// The name of the one tool the model gets.
const BASH: &str = "bash";

/// The system prompt of a run with `commands` registered.
fn system_prompt(options: &ShellOptions) -> String {
    let commands = &options.commands;
    let description = options
        .shell
        .as_ref()
        .and_then(|factory| factory.description());
    let (what, host) = match description {
        Some(text) => (format!("{text}. The project is at /work."), None),
        None => (
            "a virtual bash on the project at /work.".to_owned(),
            Some(if commands.is_empty() {
                "There is no network and no host process, except `git`."
            } else {
                "There is no network. No host process runs, except `git` and the project commands below."
            }),
        ),
    };
    let host = host.map(|line| format!("- {line}\n")).unwrap_or_default();
    format!(
        "\
You are a coding agent. You work through one tool, `bash`: {what}

- Your brief, the task to do, is in /task/brief.md (read-only).
- Your budgets, and what is left of them, are in /task/budget (read-only).
{host}- Edit files with `apply-patch`, a git diff on stdin: whole files added, deleted or changed, or \
nothing. Line numbers may be approximate; hunks are found by their context lines. New and \
deleted files use /dev/null. `git apply` works the same. Example:
apply-patch <<'EOF'
diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,3 +1,3 @@
 context line
-old line
+new line
 context line
diff --git a/new.txt b/new.txt
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+a new file
EOF
- `git` is the real git, for reading history (log, diff, show, blame, status). `.git` is \
read-only and git writes are not allowed, except `git apply`.
- End the run with `finish <done|ask|failed> <reason>`: `done` when the task is complete, `ask` \
when you need an answer from whoever gave you the task (the reason is your question), `failed` \
when you cannot do it. Nothing else ends the run.{}",
        prompt_listing(commands)
    )
}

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
    /// The most tokens, input and output summed over the replies, after which
    /// no further request is made.
    pub max_tokens: u64,
    /// How long the whole run may take.
    pub max_wall_time: Duration,
    /// How the run's shell is set up.
    pub shell: ShellOptions,
}

impl RunSettings {
    /// Default settings for a run on `project_dir`.
    pub fn new(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            project_dir: project_dir.into(),
            max_turns: DEFAULT_MAX_TURNS,
            max_tokens: DEFAULT_MAX_TOKENS,
            max_wall_time: DEFAULT_MAX_WALL_TIME,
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
    /// Project commands the model calls by name, run as host processes. A
    /// name that shadows another ([`crate::shadowed`]) ends the run with
    /// [`Outcome::Error`] before the first request.
    pub commands: Vec<RegisteredCommand>,
    /// Builds the run's shell in place of the bashkit shell, from the
    /// [`ShellSettings`] the run computes. A factory that fails ends the run
    /// with [`Outcome::Error`] before the first request. Its
    /// [`description`](ShellFactory::description) replaces the "virtual bash"
    /// and host-process lines of the system prompt. `None` by default.
    pub shell: Option<Arc<dyn ShellFactory>>,
}

impl Default for ShellOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            output_budget: DEFAULT_OUTPUT_BUDGET,
            host_commands: Vec::new(),
            commands: Vec::new(),
            shell: None,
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
    /// The session could not be written; the run goes on. Reported once for
    /// the messages, and once more if the end of the run cannot be recorded.
    Warning(String),
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The model finished the task.
    Done,
    /// The model has a question for whoever gave it the task.
    Ask,
    /// The model gave up.
    Failed,
    /// A budget ran out: turns, tokens or wall time. Set by the harness only.
    BudgetExhausted,
    /// The model or the shell setup failed. Set by the harness only.
    Error,
}

/// What a run returns. Serialises to `{"outcome","reason","turns","usage"}`,
/// and `"session"` when the run was in a session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunResult {
    pub outcome: Outcome,
    pub reason: String,
    /// The number of model requests made.
    pub turns: u32,
    /// Tokens spent, summed over the replies.
    pub usage: Usage,
    /// The id of the session the run was recorded in, if it ran in one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The whole conversation, including the results of the last commands,
    /// which the model never saw. Not part of the JSON.
    #[serde(skip)]
    pub transcript: Vec<Message>,
}

/// Run the agent on `brief` until it ends, reporting progress to `on_event`.
///
/// Never fails: whatever goes wrong comes back as [`Outcome::Error`]. Prints
/// nothing. Needs a tokio runtime with timers and I/O enabled.
pub async fn run(
    brief: &str,
    model: &dyn ModelClient,
    settings: RunSettings,
    on_event: impl FnMut(Event) + Send,
) -> RunResult {
    let conversation = vec![
        Message::System(system_prompt(&settings.shell)),
        Message::User(brief.into()),
    ];
    drive(brief, conversation, None, model, settings, on_event).await
}

/// Run a new session's brief, recording the conversation in `session` as the
/// run goes. A write that fails does not end the run: it is reported once as
/// [`Event::Warning`]. The result carries the session's id.
pub async fn run_in(
    session: &mut dyn Session,
    model: &dyn ModelClient,
    settings: RunSettings,
    on_event: impl FnMut(Event) + Send,
) -> RunResult {
    let brief = session.brief().to_owned();
    let conversation = vec![
        Message::System(system_prompt(&settings.shell)),
        Message::User(brief.clone()),
    ];
    drive(
        &brief,
        conversation,
        Some(session),
        model,
        settings,
        on_event,
    )
    .await
}

/// Continue the session's transcript with `message` from the parent, whatever
/// its last outcome, then run like a new run with budgets counted from zero.
///
/// In this order: a project directory other than the session's ends the run
/// with [`Outcome::Error`] before anything is written or asked; the system
/// prompt is replaced by the one `settings` give; unanswered tool calls are
/// closed; the resume note and `message` are added; `/task/brief.md` holds
/// the session's brief.
pub async fn resume(
    session: &mut dyn Session,
    message: &str,
    model: &dyn ModelClient,
    settings: RunSettings,
    on_event: impl FnMut(Event) + Send,
) -> RunResult {
    let project = canonical(&settings.project_dir);
    let belongs_to = session.info().project_dir.clone();
    if project != belongs_to {
        return RunResult {
            outcome: Outcome::Error,
            reason: format!(
                "the session belongs to the project {}, not {}",
                belongs_to.display(),
                project.display()
            ),
            turns: 0,
            usage: Usage::default(),
            session: Some(session.info().id.clone()),
            transcript: session.transcript().to_vec(),
        };
    }
    let brief = session.brief().to_owned();
    let conversation = resume_conversation(
        system_prompt(&settings.shell),
        session.transcript(),
        &brief,
        message,
    );
    drive(
        &brief,
        conversation,
        Some(session),
        model,
        settings,
        on_event,
    )
    .await
}

/// The note a resumed run starts with.
const RESUME_NOTE: &str = "[lakeija] The run was resumed with a new shell: the working \
directory is /work, variables and functions are gone, and only files under /work were kept.";

/// What the model of a resumed session is shown: `system`, then the stored
/// conversation without its old system prompt, its unanswered calls closed,
/// then the note and the parent's `message` in one user message.
fn resume_conversation(
    system: String,
    stored: &[Message],
    brief: &str,
    message: &str,
) -> Vec<Message> {
    let body = match stored.split_first() {
        Some((Message::System(_), rest)) => rest,
        _ => stored,
    };
    // A session killed before its start was recorded holds nothing but the brief.
    let mut conversation = if body.is_empty() {
        vec![Message::User(brief.into())]
    } else {
        close_unanswered(body)
    };
    let addition = format!("{RESUME_NOTE}\n\n{message}");
    match conversation.last_mut() {
        // No two user messages in a row.
        Some(Message::User(last)) => {
            last.push_str("\n\n");
            last.push_str(&addition);
        }
        _ => conversation.push(Message::User(addition)),
    }
    conversation.insert(0, Message::System(system));
    conversation
}

/// `messages` with a result for every tool call that has none, placed after
/// the other results of its assistant message.
fn close_unanswered(messages: &[Message]) -> Vec<Message> {
    let mut closed = Vec::with_capacity(messages.len());
    let mut rest = messages.iter().peekable();
    while let Some(message) = rest.next() {
        closed.push(message.clone());
        let Message::Assistant { tool_calls, .. } = message else {
            continue;
        };
        let mut answered = HashSet::new();
        while let Some(result @ Message::Tool { call_id, .. }) = rest.peek() {
            answered.insert(call_id.as_str());
            closed.push((*result).clone());
            rest.next();
        }
        for call in tool_calls
            .iter()
            .filter(|call| !answered.contains(call.id.as_str()))
        {
            closed.push(Message::Tool {
                call_id: call.id.clone(),
                content: NOT_RUN.into(),
            });
        }
    }
    closed
}

/// The result of a tool call the run ended before.
const NOT_RUN: &str = "[not run: the run ended before this call]";

/// Records a run in its session, if it has one. A failed write is reported
/// once and never ends the run.
struct Recorder<'a> {
    session: Option<&'a mut dyn Session>,
    warned: bool,
}

impl Recorder<'_> {
    fn append(&mut self, message: &Message, on_event: &mut (impl FnMut(Event) + Send)) {
        let Some(session) = self.session.as_deref_mut() else {
            return;
        };
        if let Err(error) = session.append(message)
            && !self.warned
        {
            self.warned = true;
            on_event(Event::Warning(format!(
                "the session could not be written, and the run goes on without it: {error}"
            )));
        }
    }
}

/// The loop behind [`run`], [`run_in`] and [`resume`]: runs `conversation`,
/// with `brief` in `/task/brief.md`.
async fn drive(
    brief: &str,
    conversation: Vec<Message>,
    session: Option<&mut dyn Session>,
    model: &dyn ModelClient,
    settings: RunSettings,
    mut on_event: impl FnMut(Event) + Send,
) -> RunResult {
    let session_id = session.as_ref().map(|session| session.info().id.clone());
    let mut recorder = Recorder {
        session,
        warned: false,
    };
    if let Some(session) = recorder.session.as_deref_mut()
        && let Err(error) = session.start(&conversation)
    {
        // Without a start there is nothing to resume.
        return RunResult {
            outcome: Outcome::Error,
            reason: error.to_string(),
            turns: 0,
            usage: Usage::default(),
            session: session_id,
            transcript: conversation,
        };
    }
    let finish = FinishSlot::default();
    let meter = BudgetMeter::new(&settings);
    let commands = settings.shell.commands;
    let shadows = shadowing(&commands);
    let root = std::fs::canonicalize(&settings.project_dir)
        .unwrap_or_else(|_| settings.project_dir.clone());
    // The run's own commands come first, so that a host command of the same
    // name replaces them.
    let mut host_commands: Vec<Arc<dyn HostCommand>> = vec![
        Arc::new(ApplyPatch::new("apply-patch")),
        Arc::new(ApplyPatch::new("apply_patch")),
        Arc::new(GitCommand::new(&settings.project_dir)),
    ];
    host_commands.extend(commands.iter().map(|command| {
        Arc::new(HostProcess::new(
            command.clone(),
            root.clone(),
            settings.shell.timeout,
            settings.shell.output_budget,
        )) as Arc<dyn HostCommand>
    }));
    host_commands.extend(settings.shell.host_commands);
    // Last, so that it wins over a host command of the same name.
    host_commands.push(Arc::new(Finish::new(finish.clone())));
    let budget_file = {
        let meter = meter.clone();
        TaskFile::new("budget", move || meter.report())
    };
    let factory = settings.shell.shell.clone();
    let shell_settings = ShellSettings {
        timeout: settings.shell.timeout,
        deadline: meter.deadline(),
        output_budget: settings.shell.output_budget,
        host_commands,
        task_files: vec![budget_file],
        ..ShellSettings::new(settings.project_dir, brief)
    };

    let mut request = ModelRequest {
        messages: conversation,
        tools: vec![bash_tool()],
    };
    let mut turns = 0;
    let mut usage = Usage::default();

    // Dropped when the wall-time budget runs out, along with the model request
    // or the command in flight.
    let work = async {
        if let Some(reason) = shadows {
            return (Outcome::Error, reason);
        }
        let built: Result<Box<dyn Shell>, ShellSetupError> = match &factory {
            Some(factory) => factory.create(shell_settings).await,
            None => BashkitShell::new(shell_settings)
                .await
                .map(|shell| Box::new(shell) as Box<dyn Shell>),
        };
        let mut shell = match built {
            Ok(shell) => shell,
            Err(error) => return (Outcome::Error, error.to_string()),
        };
        loop {
            if let Some(reason) = meter.exhausted() {
                return (Outcome::BudgetExhausted, reason);
            }
            turns += 1;
            meter.start_turn();
            let reply = match model.complete(&request).await {
                Ok(reply) => reply,
                Err(error) => return (Outcome::Error, error.to_string()),
            };
            usage.input_tokens = usage.input_tokens.saturating_add(reply.usage.input_tokens);
            usage.output_tokens = usage
                .output_tokens
                .saturating_add(reply.usage.output_tokens);
            meter.spend(reply.usage);
            if let Some(text) = reply.text.as_ref().filter(|text| !text.is_empty()) {
                on_event(Event::ModelText(text.clone()));
            }
            push(
                &mut request,
                &mut recorder,
                &mut on_event,
                Message::Assistant {
                    text: reply.text,
                    tool_calls: reply.tool_calls.clone(),
                },
            );
            if reply.tool_calls.is_empty() {
                push(
                    &mut request,
                    &mut recorder,
                    &mut on_event,
                    Message::User(REMINDER.into()),
                );
                continue;
            }
            for call in reply.tool_calls {
                let content = answer(&mut shell, &call, &mut on_event).await;
                push(
                    &mut request,
                    &mut recorder,
                    &mut on_event,
                    Message::Tool {
                        call_id: call.id,
                        content,
                    },
                );
                // The calls after a `finish` are not run.
                if let Some(finished) = finish.take() {
                    return finished;
                }
            }
        }
    };
    let (outcome, reason) = match tokio::time::timeout(settings.max_wall_time, work).await {
        Ok(ended) => ended,
        // A `finish` that ran before the time was up still wins.
        Err(_) => finish
            .take()
            .unwrap_or_else(|| (Outcome::BudgetExhausted, meter.out_of_wall_time())),
    };

    let result = RunResult {
        outcome,
        reason,
        turns,
        usage,
        session: session_id,
        transcript: request.messages,
    };
    if let Some(session) = recorder.session.as_deref_mut()
        && let Err(error) = session.end(&result)
    {
        on_event(Event::Warning(format!(
            "the end of the run could not be recorded in the session: {error}"
        )));
    }
    result
}

/// Add `message` to the conversation and to the session.
fn push(
    request: &mut ModelRequest,
    recorder: &mut Recorder<'_>,
    on_event: &mut (impl FnMut(Event) + Send),
    message: Message,
) {
    recorder.append(&message, on_event);
    request.messages.push(message);
}

fn bash_tool() -> ToolDefinition {
    ToolDefinition {
        name: BASH.into(),
        description: "Run a command in bash. The working directory, variables and functions \
                      carry over from one call to the next."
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
