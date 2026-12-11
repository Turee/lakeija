#![allow(dead_code)]

pub mod model_server;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{ModelClient, ModelReply, ToolArguments, ToolCall};
use lakeija_evals::{Arm, ModelSource};
use serde_json::json;

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tasks")
}

/// A reply that runs `command` in the bash tool.
pub fn bash(command: &str) -> ModelReply {
    ModelReply {
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: ToolArguments::Json(json!({ "command": command })),
        }],
        usage: lakeija_agent::model::Usage {
            input_tokens: 10,
            output_tokens: 5,
        },
        ..ModelReply::default()
    }
}

pub type Made = (String, Arm, u32, Arc<ScriptedModel>);
type Script = dyn Fn(&str, Arm, u32) -> Vec<ModelReply> + Send + Sync;

/// Hands every attempt a fresh scripted model and remembers it.
pub struct Scripts {
    pub name: String,
    script: Box<Script>,
    pub made: Mutex<Vec<Made>>,
}

impl Scripts {
    pub fn new(
        name: &str,
        script: impl Fn(&str, Arm, u32) -> Vec<ModelReply> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            script: Box::new(script),
            made: Mutex::new(Vec::new()),
        })
    }

    pub fn requests_of(&self, task: &str, attempt: u32) -> usize {
        self.made
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _, n, _)| t == task && *n == attempt)
            .map(|(.., model)| model.requests().len())
            .sum()
    }
}

impl ModelSource for Scripts {
    fn model_name(&self) -> String {
        self.name.clone()
    }
    fn client(&self, task: &str, arm: Arm, attempt: u32) -> Arc<dyn ModelClient> {
        let model = Arc::new(ScriptedModel::new((self.script)(
            task,
            arm.clone(),
            attempt,
        )));
        self.made
            .lock()
            .unwrap()
            .push((task.into(), arm, attempt, model.clone()));
        model
    }
}

/// The right answer to each fixture task.
pub fn solve(task: &str) -> Vec<ModelReply> {
    let finish = |outcome: &str| bash(&format!("finish {outcome} ok"));
    match task {
        "a-task" => vec![bash("echo fixed > out.txt; finish done ok")],
        "b-task" => vec![bash("tests > result.txt"), finish("done")],
        "ask-task" => vec![finish("ask")],
        "git-task" => vec![bash("echo x > out.txt"), finish("done")],
        _ => vec![finish("done")],
    }
}

pub fn env_with_model() -> HashMap<String, String> {
    [
        ("LAKEIJA_BASE_URL", "http://fake-endpoint.invalid/v1"),
        ("LAKEIJA_MODEL", "small"),
        ("LAKEIJA_API_KEY", "sk-test-123"),
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

/// Write a task directory under `root`.
pub fn write_task(root: &Path, name: &str, files: &[(&str, &str)]) {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("project")).unwrap();
    for (file, text) in files {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// A valid minimal task's files.
pub fn minimal() -> Vec<(&'static str, &'static str)> {
    vec![
        ("task.json", "{}"),
        ("brief.md", "Do it."),
        ("check.sh", "true"),
        ("solution.sh", "true"),
    ]
}

/// A directory whose `bwrap` fails as bwrap does without user namespaces.
pub fn failing_bwrap() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bwrap = dir.path().join("bwrap");
    write_executable(
        &bwrap,
        "#!/bin/sh\necho 'bwrap: setting up uid map: Permission denied' >&2\nexit 1\n",
    );
    let path = std::env::join_paths(
        std::iter::once(dir.path().to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    (dir, PathBuf::from(path))
}

/// The fake agent adapter's directory.
pub fn fake_adapter() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agents/fake")
}

/// Write `text` to `path` as an executable: created with its mode and
/// written in one call, then closed.
///
/// A test process has other threads that fork. A child forked while this
/// file is open for writing holds the descriptor until its `exec`, and `exec`
/// of this file fails with `ETXTBSY` until then. So the descriptor is held
/// as briefly as possible: no `copy`, no `chmod` after the write, no second
/// write. (The harness retries a spawn that still meets `ETXTBSY`; see
/// `lakeija_evals::spawn`.)
pub fn write_executable(path: impl AsRef<Path>, text: impl AsRef<[u8]>) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(path.as_ref())
        .unwrap();
    file.write_all(text.as_ref()).unwrap();
}

/// A copy of the fake adapter, with the test's files (`scenario.sh`,
/// `locate.sh`, `usage.sh`, or a replacement `run`).
pub fn adapter_copy(files: &[(&str, &str)]) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(fake_adapter()).unwrap() {
        let entry = entry.unwrap();
        let text = std::fs::read(entry.path()).unwrap();
        let target = dir.path().join(entry.file_name());
        if entry.metadata().unwrap().permissions().mode() & 0o111 != 0 {
            write_executable(&target, text);
        } else {
            std::fs::write(&target, text).unwrap();
        }
    }
    for (name, text) in files {
        let target = dir.path().join(name);
        // A replaced file keeps its kind: remove, then write anew.
        let _ = std::fs::remove_file(&target);
        if name.ends_with(".json") {
            std::fs::write(&target, text).unwrap();
        } else {
            write_executable(&target, text);
        }
    }
    dir
}
