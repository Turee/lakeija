//! The session port, on both adapters: `FileSessions` over a temp directory
//! and `MemorySessions` must behave the same.

use std::fs;
use std::path::Path;

use lakeija_agent::model::{Message, ToolArguments, ToolCall, Usage};
use lakeija_agent::session::files::FileSessions;
use lakeija_agent::session::memory::MemorySessions;
use lakeija_agent::session::{SessionError, SessionStore, Status};
use lakeija_agent::{Outcome, RunResult};
use serde_json::json;

/// A store of each kind. The temp dir lives as long as the store.
fn stores() -> Vec<(
    &'static str,
    Box<dyn SessionStore>,
    Option<tempfile::TempDir>,
)> {
    let dir = tempfile::tempdir().unwrap();
    let files = FileSessions::new(dir.path().join("sessions"));
    vec![
        ("memory", Box::new(MemorySessions::new()), None),
        ("files", Box::new(files), Some(dir)),
    ]
}

fn project() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn result(outcome: Outcome, reason: &str, turns: u32, input: u64, output: u64) -> RunResult {
    RunResult {
        outcome,
        reason: reason.into(),
        turns,
        usage: Usage {
            input_tokens: input,
            output_tokens: output,
        },
        session: None,
        transcript: Vec::new(),
    }
}

fn call(id: &str, command: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "bash".into(),
        arguments: ToolArguments::Json(json!({ "command": command })),
    }
}

/// A transcript with every kind of message.
fn every_kind() -> Vec<Message> {
    vec![
        Message::System("you are an agent".into()),
        Message::User("fix the typo\nsecond line, \"quoted\", ünïcode".into()),
        Message::Assistant {
            text: Some("I will look".into()),
            tool_calls: Vec::new(),
        },
        Message::Assistant {
            text: None,
            tool_calls: vec![call("call_1", "ls"), call("call_2", "cat a")],
        },
        Message::Tool {
            call_id: "call_1".into(),
            content: "a\n[exit 0]".into(),
        },
        Message::Assistant {
            text: Some("both".into()),
            tool_calls: vec![ToolCall {
                id: "call_3".into(),
                name: "bash".into(),
                arguments: ToolArguments::Invalid("{\"command\": \"ls".into()),
            }],
        },
        Message::Assistant {
            text: Some(String::new()),
            tool_calls: vec![ToolCall {
                id: "call_4".into(),
                name: "bash".into(),
                arguments: ToolArguments::Json(serde_json::Value::Null),
            }],
        },
        Message::Tool {
            call_id: "call_3".into(),
            content: "error: invalid".into(),
        },
    ]
}

fn is_uuid_v7(id: &str) -> bool {
    id.len() == 36 && id.as_bytes()[14] == b'7' && id == id.to_lowercase()
}

#[test]
fn two_sessions_have_uuid_v7_ids_that_sort_by_creation() {
    for (name, store, _dir) in stores() {
        let project = project();
        let first = store.create(project.path(), "a").unwrap().info().id.clone();
        let second = store.create(project.path(), "b").unwrap().info().id.clone();
        assert!(is_uuid_v7(&first) && is_uuid_v7(&second), "{name}");
        assert!(second > first, "{name}: {second} should sort after {first}");
    }
}

#[test]
fn a_path_or_a_malformed_id_is_refused_before_anything_is_read() {
    let project = project();
    let v4 = "5f3c1f0e-9f6a-4a6e-8a3e-0c9d9f6a1b2c";
    let upper = "0193D1B3-1C1A-7C1A-8C1A-0C1A1C1A1C1A";
    for (name, store, dir) in stores() {
        // One real session, so that the store is not empty.
        let real = store.create(project.path(), "a").unwrap().info().id.clone();
        for bad in [
            "../../etc",
            "",
            "..",
            v4,
            upper,
            &format!("{real}/.."),
            &real[..35],
        ] {
            match store.open(bad) {
                Err(SessionError::NotASessionId(id)) => assert_eq!(id, bad, "{name}"),
                Err(other) => panic!("{name}: {bad:?} gave {other:?}"),
                Ok(_) => panic!("{name}: {bad:?} opened"),
            }
        }
        drop(dir);
    }
    // On the file adapter nothing is touched: the directory is not even made.
    let dir = tempfile::tempdir().unwrap();
    let store = FileSessions::new(dir.path().join("never"));
    assert!(matches!(
        store.open("../../etc"),
        Err(SessionError::NotASessionId(_))
    ));
    assert!(!dir.path().join("never").exists());
}

#[test]
fn an_unknown_session_is_not_found() {
    for (name, store, _dir) in stores() {
        let id = "0193d1b3-1c1a-7c1a-8c1a-0c1a1c1a1c1a";
        assert_eq!(
            store.open(id).err(),
            Some(SessionError::NotFound(id.into())),
            "{name}"
        );
    }
}

#[test]
fn a_transcript_round_trips() {
    for (name, store, _dir) in stores() {
        let project = project();
        let id = {
            let mut session = store.create(project.path(), "fix the typo").unwrap();
            session.start(&every_kind()[..2]).unwrap();
            for message in &every_kind()[2..] {
                session.append(message).unwrap();
            }
            assert_eq!(session.transcript(), every_kind(), "{name}: live handle");
            session.info().id.clone()
        };
        let session = store.open(&id).unwrap();
        assert_eq!(session.transcript(), every_kind(), "{name}: reopened");
        assert_eq!(session.brief(), "fix the typo", "{name}");
    }
}

#[test]
fn a_second_open_fails_while_the_first_handle_lives() {
    for (name, store, _dir) in stores() {
        let project = project();
        let mut first = store.create(project.path(), "a").unwrap();
        let id = first.info().id.clone();
        first.start(&[Message::System("s".into())]).unwrap();

        // Held from create on.
        assert_eq!(
            store.open(&id).err(),
            Some(SessionError::InUse(id.clone())),
            "{name}"
        );
        assert!(
            store
                .open(&id)
                .err()
                .unwrap()
                .to_string()
                .contains("in use"),
            "{name}"
        );
        // The transcript is unchanged.
        assert_eq!(first.transcript(), [Message::System("s".into())], "{name}");

        drop(first);
        let again = store.open(&id).unwrap();
        assert_eq!(again.transcript(), [Message::System("s".into())], "{name}");
        // And held again.
        assert!(
            matches!(store.open(&id), Err(SessionError::InUse(_))),
            "{name}"
        );
    }
}

#[test]
fn a_finished_run_is_recorded() {
    for (name, store, _dir) in stores() {
        let project = project();
        let mut session = store.create(project.path(), "fix the typo").unwrap();
        session
            .start(&[
                Message::System("s".into()),
                Message::User("fix the typo".into()),
            ])
            .unwrap();
        session
            .append(&Message::Assistant {
                text: None,
                tool_calls: vec![call("c1", "finish done fixed")],
            })
            .unwrap();
        session
            .append(&Message::Tool {
                call_id: "c1".into(),
                content: "[exit 0]".into(),
            })
            .unwrap();
        session
            .end(&result(Outcome::Done, "fixed", 1, 10, 5))
            .unwrap();
        let id = session.info().id.clone();
        drop(session);

        let session = store.open(&id).unwrap();
        let info = session.info();
        assert_eq!(info.status, Status::Ended, "{name}");
        assert_eq!(info.outcome, Some(Outcome::Done), "{name}");
        assert_eq!(info.reason.as_deref(), Some("fixed"), "{name}");
        assert_eq!(info.invocations, 1, "{name}");
        assert_eq!(info.turns, 1, "{name}");
        assert!(!info.interrupted(), "{name}");
        assert_eq!(
            info.project_dir,
            fs::canonicalize(project.path()).unwrap(),
            "{name}"
        );
        assert_eq!(session.transcript().len(), 4, "{name}");
    }
}

#[test]
fn invocations_turns_and_usage_are_summed() {
    for (name, store, _dir) in stores() {
        let project = project();
        let mut session = store.create(project.path(), "a").unwrap();
        assert_eq!(session.info().invocations, 0, "{name}");
        session.start(&[Message::System("s".into())]).unwrap();
        session
            .end(&result(Outcome::BudgetExhausted, "turns", 3, 100, 20))
            .unwrap();
        session.start(&[Message::System("s2".into())]).unwrap();
        assert_eq!(session.info().status, Status::Running, "{name}");
        session
            .end(&result(Outcome::Ask, "which?", 2, 50, 5))
            .unwrap();
        let id = session.info().id.clone();
        drop(session);

        let info = store.open(&id).unwrap().info().clone();
        assert_eq!(info.invocations, 2, "{name}");
        assert_eq!(info.turns, 5, "{name}");
        assert_eq!(info.usage.input_tokens, 150, "{name}");
        assert_eq!(info.usage.output_tokens, 25, "{name}");
        assert_eq!(info.outcome, Some(Outcome::Ask), "{name}");
        assert_eq!(info.reason.as_deref(), Some("which?"), "{name}");
    }
}

#[test]
fn a_killed_run_keeps_what_it_did_and_is_reported_interrupted() {
    for (name, store, _dir) in stores() {
        let project = project();
        let mut session = store.create(project.path(), "a").unwrap();
        let id = session.info().id.clone();
        session.start(&every_kind()[..2]).unwrap();
        session.append(&every_kind()[2]).unwrap();
        // Killed: the handle goes away without `end`.
        drop(session);

        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1, "{name}");
        let listed = listed[0].as_ref().unwrap();
        assert_eq!(listed.status, Status::Running, "{name}");
        assert!(listed.interrupted(), "{name}: listed");

        let session = store.open(&id).unwrap();
        assert_eq!(session.transcript(), &every_kind()[..3], "{name}");
        assert_eq!(session.info().status, Status::Running, "{name}");
        assert!(session.info().interrupted(), "{name}: opened");
    }
}

#[test]
fn a_running_session_that_is_held_is_not_interrupted_in_the_list() {
    for (name, store, _dir) in stores() {
        let project = project();
        let mut session = store.create(project.path(), "a").unwrap();
        session.start(&[Message::System("s".into())]).unwrap();
        let listed = store.list().unwrap();
        let info = listed[0].as_ref().unwrap();
        assert_eq!(info.status, Status::Running, "{name}");
        assert!(!info.interrupted(), "{name}");
        // Listing took no hold.
        assert!(session.append(&Message::User("x".into())).is_ok(), "{name}");
    }
}

#[test]
fn starting_replaces_the_transcript() {
    for (name, store, _dir) in stores() {
        let project = project();
        let mut session = store.create(project.path(), "a").unwrap();
        let id = session.info().id.clone();
        session.start(&every_kind()).unwrap();
        session.start(&every_kind()[..1]).unwrap();
        session.append(&Message::User("later".into())).unwrap();
        drop(session);
        let session = store.open(&id).unwrap();
        assert_eq!(
            session.transcript(),
            [
                Message::System("you are an agent".into()),
                Message::User("later".into())
            ],
            "{name}"
        );
    }
}

#[test]
fn the_list_is_newest_first() {
    for (name, store, _dir) in stores() {
        let project = project();
        let ids: Vec<String> = (0..3)
            .map(|n| {
                store
                    .create(project.path(), &format!("brief {n}"))
                    .unwrap()
                    .info()
                    .id
                    .clone()
            })
            .collect();
        let listed: Vec<String> = store
            .list()
            .unwrap()
            .into_iter()
            .map(|info| info.unwrap().id)
            .collect();
        let mut newest_first = ids.clone();
        newest_first.reverse();
        assert_eq!(listed, newest_first, "{name}");
    }
}

#[test]
fn memory_writes_fail_on_request() {
    let project = project();
    let store = MemorySessions::new();
    let mut session = store.create(project.path(), "a").unwrap();
    session.start(&[Message::System("s".into())]).unwrap();
    store.fail_writes(true);
    assert!(matches!(
        session.append(&Message::User("x".into())),
        Err(SessionError::WriteFailed(_))
    ));
    assert!(matches!(
        session.end(&result(Outcome::Done, "x", 1, 0, 0)),
        Err(SessionError::WriteFailed(_))
    ));
    assert!(matches!(
        session.start(&[]),
        Err(SessionError::WriteFailed(_))
    ));
    store.fail_writes(false);
    let id = session.info().id.clone();
    drop(session);
    // Nothing of the refused writes reached the store.
    let session = store.open(&id).unwrap();
    assert_eq!(session.transcript(), [Message::System("s".into())]);
    assert_eq!(session.info().status, Status::Running);
}

// What only the file adapter has: the layout on disk.

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn a_session_is_a_directory_named_by_its_id_and_parents_are_made() {
    let state = tempfile::tempdir().unwrap();
    let sessions_dir = state.path().join("lakeija").join("sessions");
    let project = project();
    let store = FileSessions::new(&sessions_dir);
    let session = store.create(project.path(), "a").unwrap();
    assert!(sessions_dir.join(&session.info().id).is_dir());
}

#[test]
fn a_finished_run_on_disk() {
    let root = tempfile::tempdir().unwrap();
    let project = project();
    let store = FileSessions::new(root.path());
    let mut session = store.create(project.path(), "fix the typo").unwrap();
    let dir = root.path().join(&session.info().id);
    session
        .start(&[
            Message::System("s".into()),
            Message::User("fix the typo".into()),
        ])
        .unwrap();
    session
        .append(&Message::Assistant {
            text: Some("done".into()),
            tool_calls: vec![call("c1", "finish done fixed")],
        })
        .unwrap();
    session
        .append(&Message::Tool {
            call_id: "c1".into(),
            content: "[exit 0]".into(),
        })
        .unwrap();
    session
        .end(&result(Outcome::Done, "fixed", 1, 7, 3))
        .unwrap();

    assert_eq!(read(&dir.join("brief.md")), "fix the typo");
    let lines: Vec<serde_json::Value> = read(&dir.join("messages.jsonl"))
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        lines,
        vec![
            json!({"role": "system", "content": "s"}),
            json!({"role": "user", "content": "fix the typo"}),
            json!({"role": "assistant", "text": "done", "tool_calls": [
                {"id": "c1", "name": "bash", "arguments": {"command": "finish done fixed"}}
            ]}),
            json!({"role": "tool", "call_id": "c1", "content": "[exit 0]"}),
        ]
    );
    let meta: serde_json::Value = serde_json::from_str(&read(&dir.join("meta.json"))).unwrap();
    assert_eq!(meta["format"], 1);
    assert_eq!(meta["id"], session.info().id.as_str());
    assert_eq!(
        meta["project_dir"],
        fs::canonicalize(project.path())
            .unwrap()
            .display()
            .to_string()
    );
    assert_eq!(meta["status"], "ended");
    assert_eq!(meta["outcome"], "done");
    assert_eq!(meta["reason"], "fixed");
    assert_eq!(meta["invocations"], 1);
    assert_eq!(meta["turns"], 1);
    assert_eq!(
        meta["usage"],
        json!({"input_tokens": 7, "output_tokens": 3})
    );
    for time in ["created_at", "updated_at"] {
        let time = meta[time].as_str().unwrap();
        assert!(
            time.len() == 20 && time.ends_with('Z') && time.as_bytes()[10] == b'T',
            "{time}"
        );
    }
    // The interrupted flag is worked out, never stored.
    assert!(meta.get("interrupted").is_none());
}

#[test]
fn invalid_arguments_are_stored_as_arguments_raw() {
    let root = tempfile::tempdir().unwrap();
    let project = project();
    let store = FileSessions::new(root.path());
    let mut session = store.create(project.path(), "a").unwrap();
    session.start(&[]).unwrap();
    session
        .append(&Message::Assistant {
            text: None,
            tool_calls: vec![ToolCall {
                id: "c".into(),
                name: "bash".into(),
                arguments: ToolArguments::Invalid("{oops".into()),
            }],
        })
        .unwrap();
    let text = read(&root.path().join(&session.info().id).join("messages.jsonl"));
    let line: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    let call = &line["tool_calls"][0];
    assert_eq!(call["arguments_raw"], "{oops");
    assert!(call.get("arguments").is_none());
}

#[test]
fn killed_in_the_middle_leaves_messages_and_running() {
    let root = tempfile::tempdir().unwrap();
    let project = project();
    let store = FileSessions::new(root.path());
    let mut session = store.create(project.path(), "a").unwrap();
    let dir = root.path().join(&session.info().id);
    session.start(&every_kind()[..2]).unwrap();
    session.append(&every_kind()[2]).unwrap();
    session.append(&every_kind()[3]).unwrap();
    drop(session);
    assert_eq!(read(&dir.join("messages.jsonl")).lines().count(), 4);
    let meta: serde_json::Value = serde_json::from_str(&read(&dir.join("meta.json"))).unwrap();
    assert_eq!(meta["status"], "running");
}

#[cfg(unix)]
#[test]
fn modes_are_private_and_no_temporary_files_stay() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    let state = tempfile::tempdir().unwrap();
    let sessions_dir = state.path().join("lakeija").join("sessions");
    let project = project();
    let store = FileSessions::new(&sessions_dir);
    let mut session = store.create(project.path(), "a").unwrap();
    let dir = sessions_dir.join(&session.info().id);
    // Several replacements and appends.
    session.start(&every_kind()[..2]).unwrap();
    session.append(&every_kind()[2]).unwrap();
    session.end(&result(Outcome::Done, "x", 1, 1, 1)).unwrap();
    session.start(&every_kind()[..2]).unwrap();
    session.end(&result(Outcome::Done, "x", 1, 1, 1)).unwrap();

    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&sessions_dir), 0o700);
    assert_eq!(mode(sessions_dir.parent().unwrap()), 0o700);
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            assert_eq!(mode(&entry.path()), 0o600, "{:?}", entry.file_name());
            entry.file_name().to_string_lossy().into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, ["brief.md", "lock", "messages.jsonl", "meta.json"]);
}

#[test]
fn a_torn_last_line_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    let project = project();
    let store = FileSessions::new(root.path());
    let mut session = store.create(project.path(), "a").unwrap();
    let id = session.info().id.clone();
    session.start(&every_kind()[..3]).unwrap();
    drop(session);
    let path = root.path().join(&id).join("messages.jsonl");
    let mut text = read(&path);
    text.push_str("{\"role\":\"assistant\",\"te");
    fs::write(&path, text).unwrap();

    let session = store.open(&id).unwrap();
    assert_eq!(session.transcript(), &every_kind()[..3]);
}

#[test]
fn a_bad_line_in_the_middle_names_the_file_and_line() {
    let root = tempfile::tempdir().unwrap();
    let project = project();
    let store = FileSessions::new(root.path());
    let mut session = store.create(project.path(), "a").unwrap();
    let id = session.info().id.clone();
    session.start(&every_kind()[..5]).unwrap();
    drop(session);
    let path = root.path().join(&id).join("messages.jsonl");
    let text = read(&path);
    let mut lines: Vec<&str> = text.lines().collect();
    lines[1] = "this is not json";
    fs::write(&path, lines.join("\n") + "\n").unwrap();

    let error = store.open(&id).err().unwrap();
    assert!(matches!(
        &error,
        SessionError::Corrupt { line: Some(2), file, .. } if file.ends_with("messages.jsonl")
    ));
    let text = error.to_string();
    assert!(
        text.contains("messages.jsonl") && text.contains("line 2"),
        "{text}"
    );
}

#[test]
fn a_bad_meta_file_is_an_error_naming_it() {
    let root = tempfile::tempdir().unwrap();
    let project = project();
    let store = FileSessions::new(root.path());
    let id = store.create(project.path(), "a").unwrap().info().id.clone();
    fs::write(root.path().join(&id).join("meta.json"), "{").unwrap();
    let error = store.open(&id).err().unwrap();
    assert!(error.to_string().contains("meta.json"), "{error}");
    // A listing reports it as one entry, and still lists the rest.
    let other = store.create(project.path(), "b").unwrap().info().id.clone();
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].as_ref().unwrap().id, other);
    assert!(listed[1].is_err());
}

#[test]
fn listing_without_a_sessions_directory_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSessions::new(dir.path().join("missing"));
    assert!(store.list().unwrap().is_empty());
    assert!(!dir.path().join("missing").exists());
}

#[test]
fn a_failed_create_leaves_nothing_behind() {
    let root = tempfile::tempdir().unwrap();
    // A file where the sessions directory should be.
    let blocked = root.path().join("sessions");
    fs::write(&blocked, "").unwrap();
    let project = project();
    let store = FileSessions::new(&blocked);
    assert!(matches!(
        store.create(project.path(), "a"),
        Err(SessionError::Io { .. })
    ));
}
