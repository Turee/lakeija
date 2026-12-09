//! The `agent-loop` requirements "Run in a session" and "Resume a session",
//! and the loop half of the `sessions` requirements: the scripted model
//! driving the real shell over a temporary project, recorded in a session.

use std::fs;
use std::time::Duration;

use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{Message, ModelReply, ModelRequest, ToolArguments, ToolCall};
use lakeija_agent::session::files::FileSessions;
use lakeija_agent::session::memory::MemorySessions;
use lakeija_agent::session::{Session, SessionStore, Status};
use lakeija_agent::{
    Event, Outcome, RegisteredCommand, RunResult, RunSettings, resume, run, run_in,
};
use serde_json::json;
use tempfile::TempDir;

const NOTE: &str = "[lakeija] The run was resumed with a new shell: the working directory is /work, variables and functions are gone, and only files under /work were kept.";

fn bash_call(id: &str, command: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "bash".into(),
        arguments: ToolArguments::Json(json!({ "command": command })),
    }
}

fn bash(command: &str) -> ModelReply {
    ModelReply {
        tool_calls: vec![bash_call("c1", command)],
        ..ModelReply::default()
    }
}

fn says(text: &str) -> ModelReply {
    ModelReply {
        text: Some(text.into()),
        ..ModelReply::default()
    }
}

/// A store of each kind. The temp dir lives as long as the store.
fn stores() -> Vec<(&'static str, Box<dyn SessionStore>, Option<TempDir>)> {
    let dir = tempfile::tempdir().unwrap();
    let files = FileSessions::new(dir.path().join("sessions"));
    vec![
        ("memory", Box::new(MemorySessions::new()), None),
        ("files", Box::new(files), Some(dir)),
    ]
}

fn project() -> TempDir {
    tempfile::tempdir().unwrap()
}

async fn first_run(
    session: &mut dyn Session,
    model: &ScriptedModel,
    settings: RunSettings,
) -> RunResult {
    run_in(session, model, settings, |_| {}).await
}

async fn resumed(
    session: &mut dyn Session,
    message: &str,
    model: &ScriptedModel,
    settings: RunSettings,
) -> RunResult {
    resume(session, message, model, settings, |_| {}).await
}

fn user_texts(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::User(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn no_two_users_in_a_row(messages: &[Message]) -> bool {
    messages
        .windows(2)
        .all(|pair| !matches!(pair, [Message::User(_), Message::User(_)]))
}

fn last_tool_result(request: &ModelRequest) -> &str {
    match request.messages.last() {
        Some(Message::Tool { content, .. }) => content,
        other => panic!("not a tool result: {other:?}"),
    }
}

// Requirement: Run in a session

#[tokio::test]
async fn the_transcript_is_the_sessions() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut session = store.create(dir.path(), "the brief").unwrap();
        let model = ScriptedModel::new([bash("echo hi"), bash("finish done ok")]);

        let result = first_run(session.as_mut(), &model, RunSettings::new(dir.path())).await;

        assert_eq!(result.outcome, Outcome::Done, "{name}");
        assert_eq!(session.transcript(), result.transcript, "{name}");
        assert_eq!(result.session.as_deref(), Some(session.info().id.as_str()));
        assert_eq!(session.info().status, Status::Ended, "{name}");
        assert_eq!(session.info().outcome, Some(Outcome::Done), "{name}");
        assert_eq!(session.info().invocations, 1, "{name}");
        assert_eq!(session.info().turns, 2, "{name}");
        // The system prompt and the brief come first.
        assert!(matches!(result.transcript[0], Message::System(_)));
        assert_eq!(result.transcript[1], Message::User("the brief".into()));
    }
}

#[tokio::test]
async fn a_store_that_fails_to_write_is_one_warning_and_the_run_goes_on() {
    // A session whose appends fail and whose start and end work.
    let dir = project();
    let store = MemorySessions::new();
    let mut inner = store.create(dir.path(), "the brief").unwrap();
    let mut failing = FailingAppends {
        inner: inner.as_mut(),
    };
    let model = ScriptedModel::new([bash("echo hi"), bash("echo again"), bash("finish done ok")]);
    let mut warnings = Vec::new();

    let result = run_in(
        &mut failing,
        &model,
        RunSettings::new(dir.path()),
        |event| {
            if let Event::Warning(text) = event {
                warnings.push(text);
            }
        },
    )
    .await;

    assert_eq!(result.outcome, Outcome::Done);
    assert_eq!(result.reason, "ok");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// Wraps a session so that every `append` fails.
struct FailingAppends<'a> {
    inner: &'a mut dyn Session,
}

impl Session for FailingAppends<'_> {
    fn info(&self) -> &lakeija_agent::session::SessionInfo {
        self.inner.info()
    }
    fn brief(&self) -> &str {
        self.inner.brief()
    }
    fn transcript(&self) -> &[Message] {
        self.inner.transcript()
    }
    fn start(
        &mut self,
        conversation: &[Message],
    ) -> Result<(), lakeija_agent::session::SessionError> {
        self.inner.start(conversation)
    }
    fn append(&mut self, _: &Message) -> Result<(), lakeija_agent::session::SessionError> {
        Err(lakeija_agent::session::SessionError::WriteFailed(
            "disk full".into(),
        ))
    }
    fn end(&mut self, result: &RunResult) -> Result<(), lakeija_agent::session::SessionError> {
        self.inner.end(result)
    }
}

#[tokio::test]
async fn a_failed_start_is_an_error_before_the_first_request() {
    let store = MemorySessions::new();
    let dir = project();
    let mut session = store.create(dir.path(), "the brief").unwrap();
    store.fail_writes(true);
    let model = ScriptedModel::new([bash("finish done ok")]);

    let result = first_run(session.as_mut(), &model, RunSettings::new(dir.path())).await;

    assert_eq!(result.outcome, Outcome::Error);
    assert!(
        result.reason.contains("cannot write the session"),
        "{}",
        result.reason
    );
    assert_eq!(result.turns, 0);
    assert!(model.requests().is_empty());
}

#[tokio::test]
async fn a_failed_end_is_its_own_warning() {
    let dir = project();
    let store = MemorySessions::new();
    let mut inner = store.create(dir.path(), "the brief").unwrap();
    let mut failing = FailingEnd {
        inner: inner.as_mut(),
    };
    let model = ScriptedModel::new([bash("finish done ok")]);
    let mut warnings = Vec::new();

    let result = run_in(
        &mut failing,
        &model,
        RunSettings::new(dir.path()),
        |event| {
            if let Event::Warning(text) = event {
                warnings.push(text);
            }
        },
    )
    .await;

    assert_eq!(result.outcome, Outcome::Done);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("end of the run"), "{warnings:?}");
}

struct FailingEnd<'a> {
    inner: &'a mut dyn Session,
}

impl Session for FailingEnd<'_> {
    fn info(&self) -> &lakeija_agent::session::SessionInfo {
        self.inner.info()
    }
    fn brief(&self) -> &str {
        self.inner.brief()
    }
    fn transcript(&self) -> &[Message] {
        self.inner.transcript()
    }
    fn start(
        &mut self,
        conversation: &[Message],
    ) -> Result<(), lakeija_agent::session::SessionError> {
        self.inner.start(conversation)
    }
    fn append(&mut self, message: &Message) -> Result<(), lakeija_agent::session::SessionError> {
        self.inner.append(message)
    }
    fn end(&mut self, _: &RunResult) -> Result<(), lakeija_agent::session::SessionError> {
        Err(lakeija_agent::session::SessionError::WriteFailed(
            "disk full".into(),
        ))
    }
}

#[tokio::test]
async fn without_a_session_the_result_has_no_session_key() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish done ok")]);

    let result = run("brief", &model, RunSettings::new(dir.path()), |_| {}).await;

    assert_eq!(result.session, None);
    let json = serde_json::to_value(&result).unwrap();
    assert!(json.get("session").is_none(), "{json}");
}

#[tokio::test]
async fn in_a_session_the_json_has_the_session_id() {
    let store = MemorySessions::new();
    let dir = project();
    let mut session = store.create(dir.path(), "brief").unwrap();
    let model = ScriptedModel::new([bash("finish done ok")]);

    let result = first_run(session.as_mut(), &model, RunSettings::new(dir.path())).await;

    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["session"], session.info().id.as_str());
}

// Requirement: Resume a session

#[tokio::test]
async fn answering_an_ask() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut session = store.create(dir.path(), "pick a port").unwrap();
        let first = ScriptedModel::new([bash("finish ask which port?")]);
        let asked = first_run(session.as_mut(), &first, RunSettings::new(dir.path())).await;
        assert_eq!(asked.outcome, Outcome::Ask, "{name}");
        let before = session.transcript().to_vec();
        let id = session.info().id.clone();
        drop(session);

        let mut session = store.open(&id).unwrap();
        let second = ScriptedModel::new([bash("finish done using 8080")]);
        let result = resumed(
            session.as_mut(),
            "8080",
            &second,
            RunSettings::new(dir.path()),
        )
        .await;

        assert_eq!(result.outcome, Outcome::Done, "{name}");
        assert_eq!(result.reason, "using 8080", "{name}");
        assert_eq!(result.turns, 1, "{name}");
        assert_eq!(result.session.as_deref(), Some(id.as_str()), "{name}");
        let requests = second.requests();
        assert_eq!(requests.len(), 1, "{name}");
        let messages = &requests[0].messages;
        // The earlier conversation, then one user message holding the answer.
        assert_eq!(messages[1..before.len()], before[1..], "{name}");
        match messages.last() {
            Some(Message::User(text)) => {
                assert_eq!(text, &format!("{NOTE}\n\n8080"), "{name}");
            }
            other => panic!("{name}: {other:?}"),
        }
        assert!(no_two_users_in_a_row(messages), "{name}");
        // The session now holds the whole conversation, and counts both runs.
        assert_eq!(session.transcript(), result.transcript, "{name}");
        assert_eq!(session.info().invocations, 2, "{name}");
        assert_eq!(session.info().turns, 2, "{name}");
        assert_eq!(session.info().outcome, Some(Outcome::Done), "{name}");
    }
}

#[tokio::test]
async fn more_budget_counts_from_zero() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut settings = RunSettings::new(dir.path());
        settings.max_turns = 2;
        let mut session = store.create(dir.path(), "work").unwrap();
        let first = ScriptedModel::new([bash("true"), bash("true")]);
        let result = first_run(session.as_mut(), &first, settings.clone()).await;
        assert_eq!(result.outcome, Outcome::BudgetExhausted, "{name}");
        assert_eq!(result.turns, 2, "{name}");

        let second = ScriptedModel::new([bash("cat /task/budget"), bash("finish done more")]);
        let result = resumed(session.as_mut(), "continue", &second, settings).await;

        assert_eq!(result.outcome, Outcome::Done, "{name}");
        assert_eq!(result.turns, 2, "{name}");
        let requests = second.requests();
        assert_eq!(requests.len(), 2, "{name}");
        assert!(
            last_tool_result(&requests[1]).contains("turns: 1 used, 1 left of 2"),
            "{name}: {}",
            last_tool_result(&requests[1])
        );
        assert_eq!(session.info().turns, 4, "{name}");
        assert_eq!(session.info().invocations, 2, "{name}");
    }
}

#[tokio::test]
async fn the_prompt_lists_the_current_commands() {
    let store = MemorySessions::new();
    let dir = project();
    let mut session = store.create(dir.path(), "work").unwrap();
    let first = ScriptedModel::new([bash("finish done ok")]);
    first_run(session.as_mut(), &first, RunSettings::new(dir.path())).await;
    assert!(!system_prompt_of(&first.requests()[0]).contains("mytool"));

    let mut settings = RunSettings::new(dir.path());
    settings.shell.commands = vec![RegisteredCommand {
        description: Some("runs my tool".into()),
        ..RegisteredCommand::new("mytool", ["true"])
    }];
    let second = ScriptedModel::new([bash("finish done ok")]);
    resumed(session.as_mut(), "again", &second, settings).await;

    let request = &second.requests()[0];
    assert!(system_prompt_of(request).contains("- mytool [args...]: runs my tool"));
    let systems = request
        .messages
        .iter()
        .filter(|message| matches!(message, Message::System(_)))
        .count();
    assert_eq!(systems, 1);
    // And the session keeps the new prompt, not the old.
    assert!(matches!(&session.transcript()[0], Message::System(text) if text.contains("mytool")));
}

fn system_prompt_of(request: &ModelRequest) -> &str {
    match &request.messages[0] {
        Message::System(text) => text,
        other => panic!("{other:?}"),
    }
}

// Requirement: Closing unanswered tool calls, Resuming a transcript

#[tokio::test]
async fn calls_after_finish_are_closed_and_the_answer_follows() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut session = store.create(dir.path(), "pick a port").unwrap();
        let first = ScriptedModel::new([ModelReply {
            tool_calls: vec![
                bash_call("a", "echo one"),
                bash_call("b", "finish ask which port?"),
                bash_call("c", "touch late"),
            ],
            ..ModelReply::default()
        }]);
        let asked = first_run(session.as_mut(), &first, RunSettings::new(dir.path())).await;
        assert_eq!(asked.outcome, Outcome::Ask, "{name}");
        // The call after finish never ran, and has no result yet.
        assert!(!dir.path().join("late").exists(), "{name}");
        assert_eq!(tool_ids(session.transcript()), ["a", "b"], "{name}");

        let second = ScriptedModel::new([bash("finish done using 8080")]);
        resumed(
            session.as_mut(),
            "8080",
            &second,
            RunSettings::new(dir.path()),
        )
        .await;

        let messages = &second.requests()[0].messages;
        let n = messages.len();
        assert_eq!(tool_ids(messages), ["a", "b", "c"], "{name}");
        assert_eq!(
            messages[n - 2],
            Message::Tool {
                call_id: "c".into(),
                content: "[not run: the run ended before this call]".into()
            },
            "{name}"
        );
        assert_eq!(
            messages[n - 1],
            Message::User(format!("{NOTE}\n\n8080")),
            "{name}"
        );
        assert!(!dir.path().join("late").exists(), "{name}");
    }
}

fn tool_ids(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .filter_map(|message| match message {
            Message::Tool { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_kill_between_a_reply_and_its_results_is_closed() {
    let store = MemorySessions::new();
    let dir = project();
    let mut session = store.create(dir.path(), "work").unwrap();
    session
        .start(&[
            Message::System("old prompt".into()),
            Message::User("work".into()),
        ])
        .unwrap();
    session
        .append(&Message::Assistant {
            text: None,
            tool_calls: vec![bash_call("x", "echo one"), bash_call("y", "echo two")],
        })
        .unwrap();
    session
        .append(&Message::Tool {
            call_id: "x".into(),
            content: "one\n[exit 0]".into(),
        })
        .unwrap();
    let id = session.info().id.clone();
    drop(session);

    let mut session = store.open(&id).unwrap();
    assert!(session.info().interrupted());
    let model = ScriptedModel::new([bash("finish done ok")]);
    let result = resumed(
        session.as_mut(),
        "go on",
        &model,
        RunSettings::new(dir.path()),
    )
    .await;

    assert_eq!(result.outcome, Outcome::Done);
    let messages = &model.requests()[0].messages;
    assert_eq!(tool_ids(messages), ["x", "y"]);
    assert!(matches!(&messages[0], Message::System(text) if text != "old prompt"));
    assert!(no_two_users_in_a_row(messages));
    assert!(!session.info().interrupted());
}

// Requirement: No two user messages in a row

#[tokio::test]
async fn killed_right_after_the_brief() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut session = store.create(dir.path(), "fix the typo").unwrap();
        session
            .start(&[
                Message::System("old prompt".into()),
                Message::User("fix the typo".into()),
            ])
            .unwrap();
        let id = session.info().id.clone();
        drop(session);

        let mut session = store.open(&id).unwrap();
        let model = ScriptedModel::new([bash("finish done ok")]);
        resumed(
            session.as_mut(),
            "go on",
            &model,
            RunSettings::new(dir.path()),
        )
        .await;

        let messages = &model.requests()[0].messages;
        assert_eq!(messages.len(), 2, "{name}");
        assert!(matches!(messages[0], Message::System(_)), "{name}");
        assert_eq!(
            messages[1],
            Message::User(format!("fix the typo\n\n{NOTE}\n\ngo on")),
            "{name}"
        );
    }
}

#[tokio::test]
async fn killed_before_the_start_was_recorded() {
    let store = MemorySessions::new();
    let dir = project();
    let session = store.create(dir.path(), "fix the typo").unwrap();
    let id = session.info().id.clone();
    drop(session);

    let mut session = store.open(&id).unwrap();
    let model = ScriptedModel::new([bash("finish done ok")]);
    resumed(
        session.as_mut(),
        "go on",
        &model,
        RunSettings::new(dir.path()),
    )
    .await;

    let messages = &model.requests()[0].messages;
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[1],
        Message::User(format!("fix the typo\n\n{NOTE}\n\ngo on"))
    );
}

#[tokio::test]
async fn after_the_reminder() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut settings = RunSettings::new(dir.path());
        settings.max_turns = 1;
        let mut session = store.create(dir.path(), "work").unwrap();
        let first = ScriptedModel::new([says("I am thinking")]);
        let result = first_run(session.as_mut(), &first, settings).await;
        assert_eq!(result.outcome, Outcome::BudgetExhausted, "{name}");
        assert!(
            matches!(session.transcript().last(), Some(Message::User(_))),
            "{name}"
        );

        let second = ScriptedModel::new([bash("finish done ok")]);
        resumed(
            session.as_mut(),
            "continue",
            &second,
            RunSettings::new(dir.path()),
        )
        .await;

        let messages = &second.requests()[0].messages;
        assert!(no_two_users_in_a_row(messages), "{name}");
        match messages.last() {
            Some(Message::User(text)) => {
                assert!(
                    text.starts_with("Your answer called no tool."),
                    "{name}: {text}"
                );
                assert!(
                    text.ends_with(&format!("{NOTE}\n\ncontinue")),
                    "{name}: {text}"
                );
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn after_an_earlier_resume_message_that_got_no_answer() {
    // The resumed run failed on its first request: the transcript ends with
    // the resume message, which the next resume extends.
    let store = MemorySessions::new();
    let dir = project();
    let mut session = store.create(dir.path(), "work").unwrap();
    let first = ScriptedModel::new([bash("finish ask which?")]);
    first_run(session.as_mut(), &first, RunSettings::new(dir.path())).await;
    let broken = ScriptedModel::new([]);
    let result = resumed(
        session.as_mut(),
        "one",
        &broken,
        RunSettings::new(dir.path()),
    )
    .await;
    assert_eq!(result.outcome, Outcome::Error);

    let model = ScriptedModel::new([bash("finish done ok")]);
    resumed(
        session.as_mut(),
        "two",
        &model,
        RunSettings::new(dir.path()),
    )
    .await;

    let messages = &model.requests()[0].messages;
    assert!(no_two_users_in_a_row(messages));
    assert_eq!(
        user_texts(messages).last().copied(),
        Some(format!("{NOTE}\n\none\n\n{NOTE}\n\ntwo").as_str())
    );
}

#[tokio::test]
async fn the_brief_stays_in_the_shell() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut session = store.create(dir.path(), "the original brief").unwrap();
        let first = ScriptedModel::new([bash("finish ask what?")]);
        first_run(session.as_mut(), &first, RunSettings::new(dir.path())).await;

        let second = ScriptedModel::new([bash("cat /task/brief.md"), bash("finish done ok")]);
        resumed(
            session.as_mut(),
            "this",
            &second,
            RunSettings::new(dir.path()),
        )
        .await;

        assert_eq!(
            last_tool_result(&second.requests()[1]),
            "the original brief\n[exit 0]",
            "{name}"
        );
    }
}

// Requirement: One project per session

#[tokio::test]
async fn another_project() {
    for (name, store, _keep) in stores() {
        let a = project();
        let b = project();
        let mut session = store.create(a.path(), "work").unwrap();
        let first = ScriptedModel::new([bash("finish ask what?")]);
        first_run(session.as_mut(), &first, RunSettings::new(a.path())).await;
        let before = session.transcript().to_vec();
        let info_before = session.info().clone();

        let model = ScriptedModel::new([bash("finish done ok")]);
        let result = resumed(session.as_mut(), "go", &model, RunSettings::new(b.path())).await;

        assert_eq!(result.outcome, Outcome::Error, "{name}");
        let a_name = fs::canonicalize(a.path()).unwrap();
        let b_name = fs::canonicalize(b.path()).unwrap();
        assert!(
            result.reason.contains(a_name.to_str().unwrap()),
            "{name}: {}",
            result.reason
        );
        assert!(
            result.reason.contains(b_name.to_str().unwrap()),
            "{name}: {}",
            result.reason
        );
        assert!(model.requests().is_empty(), "{name}");
        assert_eq!(session.transcript(), before, "{name}");
        assert_eq!(session.info(), &info_before, "{name}");
    }
}

#[tokio::test]
async fn the_same_project_by_another_spelling_is_the_same_project() {
    let store = MemorySessions::new();
    let a = project();
    let mut session = store.create(a.path(), "work").unwrap();
    let first = ScriptedModel::new([bash("finish ask what?")]);
    first_run(session.as_mut(), &first, RunSettings::new(a.path())).await;

    let roundabout = a
        .path()
        .join(".")
        .join("..")
        .join(a.path().file_name().unwrap());
    let model = ScriptedModel::new([bash("finish done ok")]);
    let result = resumed(session.as_mut(), "go", &model, RunSettings::new(roundabout)).await;

    assert_eq!(result.outcome, Outcome::Done);
}

// A wall-time cut during a command

#[tokio::test]
async fn a_session_that_ended_by_wall_time_during_a_command_resumes() {
    for (name, store, _keep) in stores() {
        let dir = project();
        let mut settings = RunSettings::new(dir.path());
        settings.max_wall_time = Duration::from_secs(1);
        let mut session = store.create(dir.path(), "work").unwrap();
        let first = ScriptedModel::new([bash("sleep 30; touch late")]);
        let cut = first_run(session.as_mut(), &first, settings).await;
        assert_eq!(cut.outcome, Outcome::BudgetExhausted, "{name}");
        // The call was recorded without a result.
        assert!(tool_ids(session.transcript()).is_empty(), "{name}");

        let second = ScriptedModel::new([bash("finish done ok")]);
        let result = resumed(
            session.as_mut(),
            "go on",
            &second,
            RunSettings::new(dir.path()),
        )
        .await;

        assert_eq!(result.outcome, Outcome::Done, "{name}");
        let messages = &second.requests()[0].messages;
        assert!(
            messages.contains(&Message::Tool {
                call_id: "c1".into(),
                content: "[not run: the run ended before this call]".into()
            }),
            "{name}: {messages:?}"
        );
        assert!(no_two_users_in_a_row(messages), "{name}");
        assert!(!dir.path().join("late").exists(), "{name}");
    }
}

// Requirement: No config in a session (library half)

#[tokio::test]
async fn nothing_of_the_settings_is_stored() {
    let store_dir = tempfile::tempdir().unwrap();
    let store = FileSessions::new(store_dir.path().join("sessions"));
    let dir = project();
    let mut settings = RunSettings::new(dir.path());
    settings.shell.commands = vec![RegisteredCommand {
        description: Some("runs it".into()),
        ..RegisteredCommand::new("mytool", ["true", "--token=sk-test-secret"])
    }];
    let mut session = store.create(dir.path(), "work").unwrap();
    let model = ScriptedModel::new([bash("finish done ok")]);
    first_run(session.as_mut(), &model, settings).await;

    let mut seen = 0;
    for entry in fs::read_dir(store_dir.path().join("sessions").join(&session.info().id)).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains("sk-test-secret"));
        seen += 1;
    }
    assert!(seen >= 3);
}
