//! The `agent-arms` specs of the agent attempt (vertical 2): the fake
//! adapter in `tests/fixtures/agents/fake/`, with a per-test `scenario.sh`,
//! run through the library's attempt runner against the fake model server.
//! They need bwrap and user namespaces and are never skipped.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::model_server::{Answer, ModelServer};
use common::{env_with_model, failing_bwrap, fake_adapter, write_task};
use lakeija_agent::model::ModelClient;
use lakeija_evals::agent::{self, Adapter, AgentArm, RELAY_PORT};
use lakeija_evals::relay::Upstream;
use lakeija_evals::{Arm, BudgetOverrides, ModelSource, Plan, Record, load_tasks, run_suite};

/// The run's key: it must never reach the jail or a file.
const KEY: &str = "sk-test-123";

fn evals_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lakeija-evals"))
}

/// The model `small` at the fake server's endpoint, with the key.
struct Endpoint(Upstream);

impl ModelSource for Endpoint {
    fn model_name(&self) -> String {
        "small".into()
    }
    fn client(&self, _: &str, _: Arm, _: u32) -> Arc<dyn ModelClient> {
        unreachable!("an agent arm never asks for a lakeija client")
    }
    fn endpoint(&self) -> Option<Upstream> {
        Some(self.0.clone())
    }
}

/// A fake model server whose port is not the relay's, so that the relay's
/// address in the jail never looks like the server's.
async fn server() -> ModelServer {
    loop {
        let server = ModelServer::start(|_| Answer::json(r#"{"choices":[],"usage":{}}"#)).await;
        if server.addr.port() != RELAY_PORT {
            return server;
        }
    }
}

fn adapter(files: &[(&str, &str)]) -> tempfile::TempDir {
    common::adapter_copy(files)
}

/// One run of the arm `fake` on the tasks in `tasks`.
struct Run {
    records: Vec<Record>,
    out: tempfile::TempDir,
    elapsed: Duration,
}

impl Run {
    fn record(&self) -> &Record {
        assert_eq!(self.records.len(), 1, "{:?}", self.records);
        &self.records[0]
    }

    /// The kept copy of the one attempt.
    fn kept(&self) -> &Path {
        self.record().kept.as_deref().expect("the attempt was kept")
    }

    fn work_file(&self, name: &str) -> String {
        std::fs::read_to_string(self.kept().join("work").join(name)).unwrap_or_default()
    }

    fn transcript(&self, name: &str) -> String {
        std::fs::read_to_string(self.out.path().join("transcripts").join(name)).unwrap_or_default()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        for record in &self.records {
            if let Some(kept) = &record.kept {
                let _ = std::fs::remove_dir_all(kept);
            }
        }
    }
}

/// What a test may change about a run.
struct Setup {
    keep: bool,
    overrides: BudgetOverrides,
    /// The harness's environment for the attempts (the probe always gets the
    /// test's own).
    env: HashMap<String, String>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            keep: true,
            overrides: BudgetOverrides::default(),
            env: env_with_model(),
        }
    }
}

/// A plain task: a brief, and a check that says it ran.
fn plain_task(root: &Path) -> PathBuf {
    let tasks = root.join("tasks");
    write_task(
        &tasks,
        "a-task",
        &[
            ("task.json", "{}"),
            ("brief.md", "Write the answer."),
            ("check.sh", "echo checked\n"),
            ("solution.sh", "true"),
        ],
    );
    tasks
}

async fn prepare(adapter: &Path) -> AgentArm {
    let adapter = Adapter::load(adapter).unwrap();
    agent::prepare(&adapter, &env_with_model(), &evals_bin(), "small")
        .await
        .unwrap()
}

async fn run_on(
    tasks: &Path,
    task: &str,
    adapter: &Path,
    server: &ModelServer,
    setup: Setup,
) -> Run {
    let tasks: Vec<_> = load_tasks(tasks)
        .unwrap()
        .into_iter()
        .filter(|t| t.name == task)
        .collect();
    let agent = prepare(adapter).await;
    let mut plan = Plan::new(tasks, vec![Arm::Agent(agent.adapter.name.clone())]);
    plan.env = setup.env;
    plan.evals_bin = evals_bin();
    plan.keep = setup.keep;
    plan.overrides = setup.overrides;
    plan.agents = vec![agent];
    let models = Arc::new(Endpoint(
        Upstream::new(&server.base_url(), Some(KEY)).unwrap(),
    ));
    let out = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let records = run_suite(Arc::new(plan), models, out.path(), |_| {})
        .await
        .unwrap();
    Run {
        records,
        out,
        elapsed: started.elapsed(),
    }
}

async fn run(scenario: &str, server: &ModelServer, setup: Setup) -> Run {
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let adapter = adapter(&[("scenario.sh", scenario)]);
    run_on(&tasks, "a-task", adapter.path(), server, setup).await
}

/// Every file under `dir`, with its text.
fn files_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            found.extend(files_under(&path));
        } else if kind.is_file() {
            let bytes = std::fs::read(&path).unwrap_or_default();
            found.push((path, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    found
}

/// The host's processes whose command line holds `marker`, after up to two
/// seconds of waiting for them to go.
async fn processes_left(marker: &str) -> Vec<String> {
    let start = Instant::now();
    loop {
        let left: Vec<String> = std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().parse::<u32>().is_ok())
            .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
            .map(|cmdline| String::from_utf8_lossy(&cmdline).replace('\0', " "))
            .filter(|cmdline| cmdline.contains(marker))
            .collect();
        if left.is_empty() || start.elapsed() > Duration::from_secs(2) {
            return left;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn harness_home() -> String {
    std::env::var("HOME").expect("the tests need a HOME")
}

// ---- Adapter loading (2.1) ----

#[test]
fn the_fake_adapter_loads() {
    let adapter = Adapter::load(&fake_adapter()).unwrap();
    assert_eq!(adapter.name, "fake");
}

#[test]
fn a_bad_name_is_refused_naming_the_directory_and_the_name() {
    let dir = adapter(&[("agent.json", r#"{"contract": 1, "name": "baseline"}"#)]);
    let error = Adapter::load(dir.path()).unwrap_err();
    assert!(error.contains(&dir.path().display().to_string()), "{error}");
    assert!(error.contains("baseline"), "{error}");
}

// ---- locate (2.2) ----

#[tokio::test]
async fn locate_runs_without_lakeija_variables_and_its_finds_reach_run() {
    use std::os::unix::fs::PermissionsExt;
    let server = server().await;
    let tools = tempfile::tempdir().unwrap();
    let tool = tools.path().join("tool.sh");
    std::fs::write(&tool, "#!/bin/sh\necho tool-ran\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dir = tools.path().display().to_string();
    let locate = format!(
        "env > locate.env\npwd > locate.pwd\n\
         echo '{{\"binds\":[\"{dir}\"],\"path\":[\"{dir}\"],\"env\":{{\"FAKE_X\":\"1\"}}}}'\n"
    );
    let scenario = format!(
        "tool.sh > /work/tool.out\n\
         touch {dir}/new 2>/dev/null; echo $? > /work/ro.code\n\
         echo \"$FAKE_X\" > /work/fake_x\n"
    );
    let adapter = adapter(&[("locate.sh", &locate), ("scenario.sh", &scenario)]);
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let run = run_on(&tasks, "a-task", adapter.path(), &server, Setup::default()).await;
    assert_eq!(run.record().outcome, "done", "{:?}", run.record());

    let env = std::fs::read_to_string(adapter.path().join("locate.env")).unwrap();
    assert!(env.lines().any(|line| line.starts_with("PATH=")), "{env}");
    assert!(!env.contains("LAKEIJA_"), "{env}");
    let pwd = std::fs::read_to_string(adapter.path().join("locate.pwd")).unwrap();
    assert_eq!(
        Path::new(pwd.trim()).canonicalize().unwrap(),
        adapter.path().canonicalize().unwrap()
    );
    assert_eq!(run.work_file("tool.out"), "tool-ran\n");
    assert_ne!(
        run.work_file("ro.code").trim(),
        "0",
        "the bind is read-only"
    );
    assert!(!tools.path().join("new").exists());
    assert_eq!(run.work_file("fake_x"), "1\n");
}

async fn locate_error(locate: &str) -> String {
    let adapter = adapter(&[("locate.sh", locate)]);
    let adapter = Adapter::load(adapter.path()).unwrap();
    agent::locate(&adapter, &env_with_model())
        .await
        .unwrap_err()
}

#[tokio::test]
async fn a_failing_locate_names_the_arm_and_its_stderr() {
    let error = locate_error("echo 'fake-agent is not on the PATH' >&2\nexit 1\n").await;
    assert!(error.contains("`fake`"), "{error}");
    assert!(error.contains("fake-agent is not on the PATH"), "{error}");
}

#[tokio::test]
async fn locate_must_print_absolute_existing_paths_and_free_names() {
    for (locate, problem) in [
        (r#"echo '{"binds":["relative/dir"]}'"#, "relative/dir"),
        (r#"echo '{"path":["bin"]}'"#, "not an absolute path"),
        (
            r#"echo '{"binds":["/no/such/dir/here"]}'"#,
            "does not exist",
        ),
        (r#"echo '{"binds":["/home"]}'"#, "/home/agent"),
        (r#"echo '{"env":{"AGENT_MODEL":"x"}}'"#, "AGENT_MODEL"),
        (r#"echo '{"env":{"LAKEIJA_MODEL":"x"}}'"#, "LAKEIJA_MODEL"),
        (r#"echo '{"env":{"PATH":"/x"}}'"#, "PATH"),
        (r#"echo '{"bind":[]}'"#, "unknown field"),
        ("echo 'not json'", "no valid JSON"),
    ] {
        let error = locate_error(&format!("{locate}\n")).await;
        assert!(error.contains("`fake`"), "{locate}: {error}");
        assert!(error.contains(problem), "{locate}: {error}");
    }
}

// ---- The jail and what run is given (2.3, 2.9) ----

#[tokio::test]
async fn run_works_in_a_jail_with_the_tools_a_task_needs_and_nothing_else() {
    let server = server().await;
    let home = harness_home();
    let scenario = format!(
        "pwd > /work/pwd.txt\n\
         tr '\\0' '\\n' < /proc/$$/environ > /work/env.txt\n\
         cat > /work/stdin.txt\n\
         cat \"$AGENT_PROMPT_FILE\" > /work/prompt_file.txt\n\
         python3 -c 'import pytest' > /dev/null 2>&1; echo $? > /work/pytest.code\n\
         git --version > /dev/null 2>&1; echo $? > /work/git.code\n\
         sed --version > /dev/null 2>&1; echo $? > /work/sed.code\n\
         grep --version > /dev/null 2>&1; echo $? > /work/grep.code\n\
         ls '{home}' > /dev/null 2>&1; echo $? > /work/home.code\n\
         touch \"$HOME/h\" && touch \"$TMPDIR/t\"; echo $? > /work/writes.code\n\
         for f in /proc/[0-9]*/cmdline; do tr '\\0' ' ' < \"$f\"; echo; done > /work/cmdlines.txt\n\
         ls -la /eval > /work/eval.txt\n\
         post > /work/post.txt\n"
    );
    let run = run(&scenario, &server, Setup::default()).await;
    let record = run.record();
    assert_eq!(record.outcome, "done", "{record:?}");
    assert_eq!(record.arm, Arm::Agent("fake".into()));
    assert_eq!(record.model, "small");

    assert_eq!(run.work_file("pwd.txt"), "/work\n");
    let env: HashMap<String, String> = run
        .work_file("env.txt")
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let mut names: Vec<&str> = env.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "AGENT_API_KEY",
            "AGENT_BASE_URL",
            "AGENT_MODE",
            "AGENT_MODEL",
            "AGENT_PROMPT_FILE",
            "HOME",
            "LANG",
            "PATH",
            "PYTHONDONTWRITEBYTECODE",
            "TMPDIR",
        ]
    );
    assert_eq!(env["HOME"], "/home/agent");
    assert_eq!(env["TMPDIR"], "/tmp");
    assert_eq!(env["AGENT_MODE"], "attempt");
    assert_eq!(env["AGENT_MODEL"], "small");
    assert_eq!(
        env["AGENT_BASE_URL"],
        format!("http://127.0.0.1:{RELAY_PORT}/v1")
    );
    assert_ne!(env["AGENT_API_KEY"], KEY);
    assert!(env["PATH"].starts_with("/eval/bin:"), "{}", env["PATH"]);
    assert!(!env["PATH"].contains(&home), "{}", env["PATH"]);

    let stdin = run.work_file("stdin.txt");
    assert!(stdin.contains("`test-python`"), "{stdin}");
    assert!(stdin.ends_with("Write the answer."), "{stdin}");
    assert_eq!(run.work_file("prompt_file.txt"), stdin);
    for tool in ["pytest", "git", "sed", "grep"] {
        assert_eq!(run.work_file(&format!("{tool}.code")), "0\n", "{tool}");
    }
    assert_ne!(
        run.work_file("home.code"),
        "0\n",
        "the harness's home is seen"
    );
    assert_eq!(run.work_file("writes.code"), "0\n");
    let eval = run.work_file("eval.txt");
    for name in ["adapter", "bin", "prompt.md", "lakeija-evals", "model.sock"] {
        assert!(eval.contains(name), "{eval}");
    }

    // The model request went through the relay with the real key added.
    assert!(
        run.work_file("post.txt").contains(" 200"),
        "{}",
        run.work_file("post.txt")
    );
    let got = server.got();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].path, "/v1/chat/completions");
    assert_eq!(
        got[0].header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(record.agent_requests, 1);

    // 2.9: the key and the server's address are nowhere to be found.
    let address = server.addr.to_string();
    let mut files = files_under(run.out.path());
    files.extend(files_under(&run.kept().join("work")));
    files.extend(files_under(&run.kept().join("home")));
    assert!(files.len() > 5, "{files:?}");
    for (path, text) in files {
        assert!(!text.contains(KEY), "{} holds the key", path.display());
        assert!(
            !text.contains(&address),
            "{} holds the server's address",
            path.display()
        );
    }
    let cmdlines = run.work_file("cmdlines.txt");
    assert!(cmdlines.contains("agent-relay"), "{cmdlines}");
}

// ---- Writes (2.4) ----

#[tokio::test]
async fn writes_outside_the_copy_stay_in_the_attempts_own_directories() {
    let server = server().await;
    let tag = format!("tag-{}", std::process::id());
    let scenario = format!(
        "echo a > /work/a.txt\necho b > \"$HOME/b-{tag}.txt\"\necho c > \"/tmp/c-{tag}.txt\"\n"
    );
    let kept = run(&scenario, &server, Setup::default()).await;
    assert_eq!(kept.work_file("a.txt"), "a\n");
    assert!(kept.kept().join(format!("home/b-{tag}.txt")).is_file());
    let host_tmp = std::env::temp_dir();
    assert!(!host_tmp.join(format!("c-{tag}.txt")).exists());
    assert!(!Path::new("/tmp").join(format!("c-{tag}.txt")).exists());
    assert!(
        !Path::new(&harness_home())
            .join(format!("b-{tag}.txt"))
            .exists()
    );
    drop(kept);

    // Without --keep the home goes with the copy.
    let gone = run(
        &scenario,
        &server,
        Setup {
            keep: false,
            ..Setup::default()
        },
    )
    .await;
    assert_eq!(gone.record().outcome, "done", "{:?}", gone.record());
    assert!(gone.record().kept.is_none());
    let left: Vec<PathBuf> = std::fs::read_dir(&host_tmp)
        .unwrap()
        .flatten()
        .map(|entry| entry.path().join(format!("home/b-{tag}.txt")))
        .filter(|path| path.exists())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

// ---- Budgets (2.5) ----

#[tokio::test]
async fn a_turn_past_the_budget_is_refused_and_ends_the_attempt() {
    let server = server().await;
    let scenario = "post >> /work/posts.txt\npost >> /work/posts.txt\npost >> /work/posts.txt\n";
    let run = run(
        scenario,
        &server,
        Setup {
            overrides: BudgetOverrides {
                max_turns: Some(2),
                ..BudgetOverrides::default()
            },
            ..Setup::default()
        },
    )
    .await;
    let record = run.record();
    assert_eq!(server.got().len(), 2);
    let posts = run.work_file("posts.txt");
    assert_eq!(
        posts.lines().filter(|l| l.contains(" 200")).count(),
        2,
        "{posts}"
    );
    assert!(
        posts.lines().nth(2).unwrap_or("").contains(" 429"),
        "{posts}"
    );
    assert_eq!(record.outcome, "budget_exhausted", "{record:?}");
    assert!(record.reason.contains("turn limit of 2"), "{record:?}");
    assert_eq!(record.agent_requests, 2);
    assert!(record.check_output.contains("checked"), "{record:?}");
}

#[tokio::test]
async fn an_agent_past_its_wall_time_is_killed_with_its_jail() {
    let server = server().await;
    let marker = format!("98{}.5", std::process::id());
    let scenario = format!("sleep {marker} &\nsleep {marker}\n");
    let run = run(
        &scenario,
        &server,
        Setup {
            overrides: BudgetOverrides {
                max_wall_time_secs: Some(1),
                ..BudgetOverrides::default()
            },
            ..Setup::default()
        },
    )
    .await;
    let record = run.record();
    assert!(run.elapsed < Duration::from_secs(10), "{:?}", run.elapsed);
    assert_eq!(record.outcome, "budget_exhausted", "{record:?}");
    assert!(record.reason.contains("time limit of 1s"), "{record:?}");
    assert!(record.check_output.contains("checked"), "{record:?}");
    assert!(record.wall_time_secs < 5.0, "{record:?}");
    let left = processes_left(&marker).await;
    assert!(left.is_empty(), "{left:?}");
}

// ---- The solvability test (2.6) ----

#[tokio::test]
async fn an_agent_can_solve_an_imported_task_in_the_jail() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = root.path().join("tasks");
    let imported = Command::new(evals_bin())
        .args(["polyglot", "import", "--source"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/polyglot"))
        .arg("--out")
        .arg(&tasks)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root.path())
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .output()
        .unwrap();
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let scenario = "command -v test-python > /work/which.txt\n\
         command -v python3 >> /work/which.txt\n\
         test-python > /work/first.log 2>&1; echo $? > /work/first.code\n\
         sed -i 's/^    pass$/    return number + 2/' add_two.py\n\
         test-python > /work/second.log 2>&1; echo $? > /work/second.code\n";
    let adapter = adapter(&[("scenario.sh", scenario)]);
    let run = run_on(&tasks, "add-two", adapter.path(), &server, Setup::default()).await;
    let record = run.record();

    let which = run.work_file("which.txt");
    let mut which = which.lines();
    assert_eq!(which.next(), Some("/eval/bin/test-python"));
    let python = which.next().unwrap_or("");
    assert!(
        python.starts_with("/nix/store/")
            || python.starts_with("/usr/")
            || python.starts_with("/run/"),
        "{python}"
    );
    assert_ne!(
        run.work_file("first.code"),
        "0\n",
        "{}",
        run.work_file("first.log")
    );
    assert_eq!(
        run.work_file("second.code"),
        "0\n",
        "{}",
        run.work_file("second.log")
    );
    assert!(
        run.work_file("second.log").contains("3 passed"),
        "{}",
        run.work_file("second.log")
    );
    assert_eq!(record.outcome, "done", "{record:?}");
    assert!(record.pass, "{record:?}");
    assert!(record.check_output.contains("3 passed"), "{record:?}");
}

// ---- usage (2.7) ----

#[tokio::test]
async fn usage_fills_the_numbers() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let usage = "cat > /dev/null\n\
        echo '{\"outcome\":\"done\",\"reason\":\"ok\",\"turns\":3,\"input_tokens\":900,\
        \"output_tokens\":120,\"commands\":4,\"failed_commands\":1}'\n";
    let adapter = adapter(&[("usage.sh", usage)]);
    let run = run_on(&tasks, "a-task", adapter.path(), &server, Setup::default()).await;
    let record = run.record();
    assert_eq!(
        (
            record.turns,
            record.input_tokens,
            record.output_tokens,
            record.commands,
            record.failed_commands
        ),
        (3, 900, 120, 4, 1),
        "{record:?}"
    );
    assert_eq!(record.outcome, "done");
}

#[tokio::test]
async fn a_failed_agent_keeps_its_reason_and_usage_reads_runs_output() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let scenario = "echo line one\necho line two\necho 'an error line' >&2\nexit 3\n";
    let usage = "cat > usage.stdin\necho \"$AGENT_EXIT_CODE\" > usage.code\n\
        echo '{\"outcome\":\"failed\",\"reason\":\"model error\",\"turns\":0,\
        \"input_tokens\":0,\"output_tokens\":0}'\n";
    let adapter = adapter(&[("scenario.sh", scenario), ("usage.sh", usage)]);
    let run = run_on(&tasks, "a-task", adapter.path(), &server, Setup::default()).await;
    let record = run.record();
    assert_eq!(record.outcome, "failed", "{record:?}");
    assert_eq!(record.reason, "model error");
    assert!(record.check_output.contains("checked"), "{record:?}");
    assert_eq!(
        std::fs::read_to_string(adapter.path().join("usage.stdin")).unwrap(),
        "line one\nline two\n"
    );
    assert_eq!(
        std::fs::read_to_string(adapter.path().join("usage.code")).unwrap(),
        "3\n"
    );
    // 2.8: the transcripts.
    assert_eq!(
        run.transcript("a-task.fake.1.agent.out"),
        "line one\nline two\n"
    );
    assert_eq!(run.transcript("a-task.fake.1.agent.err"), "an error line\n");
}

#[tokio::test]
async fn a_broken_usage_is_a_harness_error_naming_the_arm_and_usage() {
    let server = server().await;
    for usage in [
        "cat > /dev/null\necho 'not json'\n",
        "cat > /dev/null\nexit 4\n",
    ] {
        let root = tempfile::tempdir().unwrap();
        let tasks = plain_task(root.path());
        let adapter = adapter(&[("usage.sh", usage)]);
        let run = run_on(&tasks, "a-task", adapter.path(), &server, Setup::default()).await;
        let record = run.record();
        assert!(record.is_harness_error(), "{usage}: {record:?}");
        assert!(record.reason.contains("`fake`"), "{usage}: {record:?}");
        assert!(record.reason.contains("usage"), "{usage}: {record:?}");
    }
}

// ---- What is kept (2.8) ----

#[tokio::test]
async fn the_record_holds_the_relays_count_and_the_agents_version() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let usage = "cat > /dev/null\n\
        echo '{\"outcome\":\"done\",\"reason\":\"ok\",\"turns\":2,\"input_tokens\":1,\"output_tokens\":1}'\n";
    let adapter = adapter(&[
        ("scenario.sh", "post > /dev/null\npost > /dev/null\n"),
        ("usage.sh", usage),
    ]);
    let run = run_on(&tasks, "a-task", adapter.path(), &server, Setup::default()).await;
    let record = run.record();
    assert_eq!((record.turns, record.agent_requests), (2, 2), "{record:?}");
    assert_eq!(record.agent_version, "fake-agent 0.1.0");
    // The record round-trips through results.jsonl with its arm's name.
    let line = std::fs::read_to_string(run.out.path().join("results.jsonl")).unwrap();
    assert!(line.contains("\"arm\":\"fake\""), "{line}");
    let read: Record = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(read.arm, Arm::Agent("fake".into()));
    assert_eq!(read.agent_requests, 2);
    assert_eq!(read.agent_version, "fake-agent 0.1.0");
}

#[tokio::test]
async fn the_agents_output_is_capped() {
    let server = server().await;
    let scenario = "head -c 9000000 /dev/zero | tr '\\0' a\n";
    let run = run(scenario, &server, Setup::default()).await;
    assert_eq!(run.record().outcome, "done", "{:?}", run.record());
    let size = std::fs::metadata(run.out.path().join("transcripts/a-task.fake.1.agent.out"))
        .unwrap()
        .len();
    assert!(size <= 8 * 1024 * 1024 + 100, "{size}");
    assert!(size >= 8 * 1024 * 1024, "{size}");
}

// ---- The probe, and a jail that fails ----

#[tokio::test]
async fn the_probe_gives_the_version_and_names_a_failing_run() {
    let agent = prepare(&fake_adapter()).await;
    assert_eq!(agent.version, "fake-agent 0.1.0");
    assert!(agent.located.binds.is_empty());

    let dir = adapter(&[]);
    std::fs::write(
        dir.path().join("run"),
        "#!/bin/sh\necho 'no agent here' >&2\nexit 5\n",
    )
    .unwrap();
    let adapter = Adapter::load(dir.path()).unwrap();
    let error = agent::prepare(&adapter, &env_with_model(), &evals_bin(), "small")
        .await
        .unwrap_err();
    assert!(error.contains("`fake`"), "{error}");
    assert!(error.contains("no agent here"), "{error}");
}

#[tokio::test]
async fn the_probe_names_bwraps_error() {
    let (_bwrap, path) = failing_bwrap();
    let mut env = env_with_model();
    env.insert("PATH".into(), path.display().to_string());
    let adapter = Adapter::load(&fake_adapter()).unwrap();
    let error = agent::prepare(&adapter, &env, &evals_bin(), "small")
        .await
        .unwrap_err();
    assert!(error.contains("`fake`"), "{error}");
    assert!(error.contains("Permission denied"), "{error}");
}

#[tokio::test]
async fn a_jail_that_fails_in_an_attempt_is_a_harness_error() {
    let server = server().await;
    let (_bwrap, path) = failing_bwrap();
    let mut env = env_with_model();
    env.insert("PATH".into(), path.display().to_string());
    let run = run(
        "touch /work/ran\n",
        &server,
        Setup {
            env,
            ..Setup::default()
        },
    )
    .await;
    let record = run.record();
    assert!(record.is_harness_error(), "{record:?}");
    assert!(record.reason.contains("`fake`"), "{record:?}");
    assert!(record.reason.contains("Permission denied"), "{record:?}");
    assert!(!run.kept().join("work/ran").exists());
}

// ---- Through `lakeija-evals run` (vertical 3) ----

/// What the built program printed and exited with.
struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// The built program with an empty environment plus the model at `server`
/// (the key `KEY`) and the test's own `PATH`, or `path` when given.
async fn lakeija_evals(args: &[String], server: Option<&ModelServer>, path: Option<&str>) -> Ran {
    let own_path = std::env::var("PATH").unwrap();
    let base_url = server.map_or_else(
        || "http://fake-endpoint.invalid/v1".to_owned(),
        ModelServer::base_url,
    );
    let output = tokio::process::Command::new(evals_bin())
        .args(args)
        .env_clear()
        .env("PATH", path.unwrap_or(&own_path))
        .env("LAKEIJA_BASE_URL", base_url)
        .env("LAKEIJA_MODEL", "small")
        .env("LAKEIJA_API_KEY", KEY)
        .output()
        .await
        .unwrap();
    Ran {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// `run` of the arm `fake` of `adapter` on `a-task` of `tasks`, into `out`.
fn run_args(tasks: &Path, adapter: &Path, out: &Path, repeat: &str, extra: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "--tasks",
        tasks.to_str().unwrap(),
        "--task",
        "a-task",
        "--agent",
        adapter.to_str().unwrap(),
        "--arm",
        "fake",
        "--repeat",
        repeat,
        "--out",
        out.to_str().unwrap(),
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    args.extend(extra.iter().map(|word| (*word).to_owned()));
    args
}

fn results(out: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(out.join("results.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

const COUNTING_USAGE: &str = "cat > /dev/null\n\
    echo '{\"outcome\":\"done\",\"reason\":\"ok\",\"turns\":2,\"input_tokens\":900,\
    \"output_tokens\":120}'\n";

#[tokio::test]
async fn an_adapter_runs_through_the_program_and_the_summary_names_it() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let adapter = adapter(&[
        ("scenario.sh", "post > /dev/null\npost > /dev/null\n"),
        ("usage.sh", COUNTING_USAGE),
    ]);
    let out = root.path().join("out");
    let ran = lakeija_evals(
        &run_args(&tasks, adapter.path(), &out, "1", &[]),
        Some(&server),
        None,
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let records = results(&out);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["arm"], "fake");
    assert_eq!(records[0]["agent_requests"], 2);
    assert_eq!(records[0]["agent_version"], "fake-agent 0.1.0");
    assert_eq!(server.got().len(), 2);
    assert!(ran.stderr.contains("a-task fake #1"), "{}", ran.stderr);

    // 3.4: the summary names the arm with the probe's version, and the row
    // shows turns and tokens, and `-` for the patch numbers.
    let summary = std::fs::read_to_string(out.join("summary.md")).unwrap();
    assert!(ran.stdout.contains(&summary), "the summary is printed");
    let made = summary
        .lines()
        .find(|line| line.contains("`fake`"))
        .unwrap_or_else(|| panic!("{summary}"));
    assert!(made.contains("fake-agent 0.1.0"), "{made}");
    let row = summary
        .lines()
        .find(|line| line.starts_with("| small | fake |"))
        .unwrap_or_else(|| panic!("{summary}"));
    let cells: Vec<&str> = row.trim_matches('|').split('|').map(str::trim).collect();
    assert_eq!(cells[3], "2.0", "mean turns: {row}");
    assert_eq!(cells[4], "1020", "mean tokens: {row}");
    assert_eq!(cells[6..11], ["-"; 5], "patch numbers: {row}");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("summary.json")).unwrap()).unwrap();
    assert_eq!(json["made_with"]["agents"][0]["arm"], "fake");
    assert_eq!(
        json["made_with"]["agents"][0]["version"],
        "fake-agent 0.1.0"
    );
    // Neither the key nor the server's address is anywhere in the output.
    let address = server.addr.to_string();
    for (path, text) in files_under(&out) {
        assert!(!text.contains(KEY), "{}", path.display());
        assert!(!text.contains(&address), "{}", path.display());
    }
}

/// Each of these ends the run with exit 2 before a task is set up.
async fn assert_stops_before_any_task(
    adapter: &Path,
    path: Option<&str>,
    problem: &[&str],
) -> String {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let out = root.path().join("out");
    let ran = lakeija_evals(
        &run_args(&tasks, adapter, &out, "1", &[]),
        Some(&server),
        path,
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("`fake`"), "{}", ran.stderr);
    for word in problem {
        assert!(ran.stderr.contains(word), "{word}: {}", ran.stderr);
    }
    assert!(!out.exists(), "no task may have been set up");
    assert!(server.got().is_empty());
    ran.stderr
}

#[tokio::test]
async fn a_bwrap_that_cannot_set_up_a_jail_exits_2_naming_the_arm() {
    let (_bwrap, path) = failing_bwrap();
    let adapter = adapter(&[]);
    assert_stops_before_any_task(
        adapter.path(),
        path.to_str(),
        &["bwrap: setting up uid map: Permission denied"],
    )
    .await;
}

#[tokio::test]
async fn a_jail_without_pytest_exits_2_naming_pytest() {
    use std::os::unix::fs::PermissionsExt;
    let tools = tempfile::tempdir().unwrap();
    let python = tools.path().join("python3");
    std::fs::write(
        &python,
        "#!/bin/sh\necho \"No module named 'pytest'\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dir = tools.path().display().to_string();
    let adapter = adapter(&[(
        "locate.sh",
        &format!("echo '{{\"binds\":[\"{dir}\"],\"path\":[\"{dir}\"]}}'\n"),
    )]);
    assert_stops_before_any_task(adapter.path(), None, &["pytest"]).await;
}

#[tokio::test]
async fn a_failing_probe_exits_2_naming_the_arm_and_its_stderr() {
    let adapter = adapter(&[]);
    std::fs::write(
        adapter.path().join("run"),
        "#!/bin/sh\necho 'no agent here' >&2\nexit 5\n",
    )
    .unwrap();
    assert_stops_before_any_task(adapter.path(), None, &["no agent here"]).await;
}

#[tokio::test]
async fn a_failing_locate_exits_2_naming_the_arm_and_its_stderr() {
    let adapter = adapter(&[(
        "locate.sh",
        "echo 'fake-agent is not on the PATH' >&2\nexit 1\n",
    )]);
    assert_stops_before_any_task(adapter.path(), None, &["fake-agent is not on the PATH"]).await;
}

#[tokio::test]
async fn resume_skips_recorded_agent_attempts_and_reruns_harness_errors() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    // The first `usage` of the adapter's life is broken; the later ones work.
    let usage = format!(
        "if [ -f seen ]; then\n{COUNTING_USAGE}else\ntouch seen\ncat > /dev/null\necho 'not json'\nfi\n"
    );
    let adapter = adapter(&[("scenario.sh", "post > /dev/null\n"), ("usage.sh", &usage)]);
    let out = root.path().join("out");
    let first = lakeija_evals(
        &run_args(&tasks, adapter.path(), &out, "2", &[]),
        Some(&server),
        None,
    )
    .await;
    assert_eq!(first.code, Some(1), "{}", first.stderr);
    let outcomes: Vec<String> = results(&out)
        .iter()
        .map(|r| format!("{}:{}", r["attempt"], r["outcome"].as_str().unwrap()))
        .collect();
    assert_eq!(outcomes, ["1:harness_error", "2:done"]);

    let again = lakeija_evals(
        &run_args(&tasks, adapter.path(), &out, "2", &["--resume"]),
        Some(&server),
        None,
    )
    .await;
    assert_eq!(again.code, Some(0), "{}", again.stderr);
    let outcomes: Vec<String> = results(&out)
        .iter()
        .map(|r| format!("{}:{}", r["attempt"], r["outcome"].as_str().unwrap()))
        .collect();
    assert_eq!(outcomes, ["1:harness_error", "2:done", "1:done"]);
    // Attempt 2 was not run again: one model request per attempt that ran.
    assert_eq!(server.got().len(), 3);
    assert!(
        again
            .stdout
            .starts_with("1 of 1 attempts passed, 0 harness errors"),
        "{}",
        again.stdout
    );
    // The summary counts the last record of each attempt.
    assert!(
        again.stdout.contains("| a-task | 2/2 |"),
        "{}",
        again.stdout
    );
}

#[tokio::test]
async fn report_merges_a_run_with_agent_arms_and_one_without() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let adapter = adapter(&[
        ("scenario.sh", "post > /dev/null\n"),
        ("usage.sh", COUNTING_USAGE),
    ]);
    let agent_out = root.path().join("agent");
    let ran = lakeija_evals(
        &run_args(&tasks, adapter.path(), &agent_out, "1", &[]),
        Some(&server),
        None,
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);

    // A run of the lakeija arm only, with a scripted model, in process.
    let plain_out = root.path().join("plain");
    let scripts = common::Scripts::new("small", |_, _, _| vec![common::bash("finish done ok")]);
    let args: Vec<String> = [
        "run",
        "--tasks",
        tasks.to_str().unwrap(),
        "--arm",
        "lakeija",
        "--repeat",
        "1",
        "--out",
        plain_out.to_str().unwrap(),
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    let models = scripts.clone();
    let build = move |_: &lakeija_config::ModelSettings| Ok(models.clone() as Arc<dyn ModelSource>);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let code =
        lakeija_evals::cli::run_cli(&args, &env_with_model(), &build, &mut stdout, &mut stderr)
            .await;
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));

    let merged = lakeija_evals(
        &[
            "report".to_owned(),
            agent_out.display().to_string(),
            plain_out.display().to_string(),
        ],
        None,
        None,
    )
    .await;
    assert_eq!(merged.code, Some(0), "{}", merged.stderr);
    assert!(
        merged.stdout.contains("| small | fake |"),
        "{}",
        merged.stdout
    );
    assert!(
        merged.stdout.contains("| small | lakeija |"),
        "{}",
        merged.stdout
    );
    assert!(
        merged.stdout.contains("fake-agent 0.1.0"),
        "{}",
        merged.stdout
    );
}

// ---- ADAPTERS.md (3.6, 3.7) ----

/// The files `ADAPTERS.md` shows, by the name in the comment before each
/// block (`<!-- file: dir/name -->`).
fn documented_files() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("ADAPTERS.md"))
        .expect("ADAPTERS.md");
    let mut files = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(name) = line
            .strip_prefix("<!-- file: ")
            .and_then(|rest| rest.strip_suffix(" -->"))
        else {
            continue;
        };
        let fence = lines.next().unwrap_or("");
        assert!(fence.starts_with("```"), "{name}: no code block follows");
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|l| !l.starts_with("```"))
            .collect();
        files.push((name.to_owned(), format!("{}\n", body.join("\n"))));
    }
    files
}

/// The documented adapter `dir`, written out with its executables marked.
fn documented_adapter(dir: &str) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let out = tempfile::tempdir().unwrap();
    let mut found = 0;
    for (name, text) in documented_files() {
        let Some(file) = name.strip_prefix(&format!("{dir}/")) else {
            continue;
        };
        let path = out.path().join(file);
        std::fs::write(&path, text).unwrap();
        let script =
            !file.ends_with(".json") && !file.ends_with(".py") && !file.ends_with(".jsonl");
        let mode = if script { 0o755 } else { 0o644 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        found += 1;
    }
    assert!(found > 0, "ADAPTERS.md shows no {dir}/ adapter");
    out
}

#[tokio::test]
async fn the_minimal_adapter_of_adapters_md_runs_an_attempt() {
    let server = loop {
        let server = ModelServer::start(|_| {
            Answer::json(r#"{"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#)
        })
        .await;
        if server.addr.port() != RELAY_PORT {
            break server;
        }
    };
    let adapter = documented_adapter("minimal");
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let run = run_on(&tasks, "a-task", adapter.path(), &server, Setup::default()).await;
    let record = run.record();
    assert_eq!(record.arm, Arm::Agent("minimal".into()));
    assert_eq!(record.outcome, "done", "{record:?}");
    assert_eq!(record.reason, "the agent finished");
    assert_eq!(
        (record.turns, record.input_tokens, record.output_tokens),
        (1, 7, 3),
        "{record:?}"
    );
    assert_eq!(record.agent_requests, 1);
    assert_eq!(record.agent_version, "minimal-agent 1.0");
    assert!(record.pass, "{record:?}");
    // The model got the prompt, through the relay, with the real key.
    let got = server.got();
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0].header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert!(got[0].body.contains("test-python"), "{}", got[0].body);
    assert!(got[0].body.contains("Write the answer."), "{}", got[0].body);
}

#[tokio::test]
async fn the_virtualenv_example_of_adapters_md_locates_a_virtualenv() {
    let adapter = documented_adapter("venv");
    let venv = tempfile::tempdir().unwrap();
    std::fs::create_dir(venv.path().join("bin")).unwrap();
    std::fs::write(venv.path().join("bin/myagent"), "#!/bin/sh\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            venv.path().join("bin/myagent"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let python3 = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("python3"))
        .find(|candidate| candidate.is_file())
        .expect("python3 on the PATH")
        .canonicalize()
        .unwrap();
    std::os::unix::fs::symlink(&python3, venv.path().join("bin/python")).unwrap();

    let loaded = Adapter::load(adapter.path()).unwrap();
    assert_eq!(loaded.name, "myagent");
    let mut env = env_with_model();
    env.insert("MYAGENT_VENV".into(), venv.path().display().to_string());
    let located = agent::locate(&loaded, &env).await.unwrap();
    assert_eq!(located.binds[0], venv.path());
    assert_eq!(located.path, [venv.path().join("bin")]);
    assert_eq!(
        located.env.get("MYAGENT_CONFIG_DIR").map(String::as_str),
        Some("/home/agent/.myagent")
    );
    // The interpreter's own installation is bound only outside the system
    // directories.
    let in_system = [
        "/usr/",
        "/nix/store/",
        "/bin/",
        "/lib/",
        "/run/current-system/",
    ]
    .iter()
    .any(|prefix| python3.starts_with(prefix));
    assert_eq!(located.binds.len(), if in_system { 1 } else { 2 });

    // Without the agent, locate says what to do.
    env.insert("MYAGENT_VENV".into(), "/no/such/venv".into());
    let error = agent::locate(&loaded, &env).await.unwrap_err();
    assert!(error.contains("`myagent`"), "{error}");
    assert!(error.contains("MYAGENT_VENV"), "{error}");

    // Its `usage` reads the made-up events of the sample, cached tokens
    // included in the input.
    let sample = std::fs::read_to_string(adapter.path().join("sample.jsonl")).unwrap();
    let usage = agent::usage(&loaded, &env, sample.as_bytes(), 0)
        .await
        .unwrap();
    assert_eq!(
        (
            usage.outcome.as_str(),
            usage.turns,
            usage.input_tokens,
            usage.output_tokens
        ),
        ("done", 2, 340, 30)
    );
    assert_eq!((usage.commands, usage.failed_commands), (2, 1));
    let killed = agent::usage(&loaded, &env, sample.as_bytes(), 1)
        .await
        .unwrap();
    assert_eq!(killed.outcome, "failed");
    let cut = agent::usage(&loaded, &env, b"{\"type\":\"reply\"}\n", 0)
        .await
        .unwrap();
    assert_eq!(cut.outcome, "failed");
}

#[test]
fn every_script_shown_in_adapters_md_parses() {
    let files = documented_files();
    assert!(
        files.len() >= 10,
        "{:?}",
        files.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
    let scratch = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let file = scratch.path().join(name.replace('/', "_"));
        std::fs::write(&file, &text).unwrap();
        let first = text.lines().next().unwrap_or("");
        let status = if name.ends_with(".json") {
            serde_json::from_str::<serde_json::Value>(&text).unwrap();
            continue;
        } else if name.ends_with(".jsonl") {
            for line in text.lines() {
                serde_json::from_str::<serde_json::Value>(line).unwrap();
            }
            continue;
        } else if first.contains("python") || name.ends_with(".py") {
            Command::new("python3")
                .args([
                    "-I",
                    "-c",
                    "import ast, sys; ast.parse(open(sys.argv[1]).read())",
                ])
                .arg(&file)
                .status()
        } else {
            Command::new("sh").arg("-n").arg(&file).status()
        };
        assert!(status.unwrap().success(), "{name} does not parse");
    }
}

#[test]
fn adapters_md_names_what_the_harness_gives_and_asks() {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("ADAPTERS.md")).unwrap();
    for word in [
        // The jail's variables and places.
        "AGENT_MODE",
        "AGENT_MODEL",
        "AGENT_BASE_URL",
        "AGENT_API_KEY",
        "AGENT_PROMPT_FILE",
        "AGENT_EXIT_CODE",
        "PYTHONDONTWRITEBYTECODE",
        "TMPDIR",
        "LANG",
        "/work",
        "/home/agent",
        "/eval/adapter",
        "/eval/prompt.md",
        "/eval/bin",
        "/eval/lakeija-evals",
        "/eval/model.sock",
        "test-python",
        "127.0.0.1:8080",
        // The contract's names.
        "agent.json",
        "contract",
        "locate",
        "usage",
        "binds",
        "path",
        "env",
        "LAKEIJA_",
        "`lakeija`",
        "`baseline`",
        "`parent`",
        "`parent-alone`",
        // The usage line.
        "outcome",
        "reason",
        "turns",
        "input_tokens",
        "output_tokens",
        "commands",
        "failed_commands",
        "`done`",
        "`failed`",
        "budget_exhausted",
        // The relay.
        "403",
        "429",
        "502",
        "Authorization",
        "x-api-key",
        "agent_requests",
        "agent_version",
        // Exit codes and caps.
        "Exit 2",
        "8 MiB",
        "180-second",
        "--agent",
        "--arm",
    ] {
        assert!(text.contains(word), "ADAPTERS.md does not mention {word}");
    }
    // The jail's variables are the ones the harness sets, and no others.
    assert!(
        text.contains(&format!("http://127.0.0.1:{RELAY_PORT}")),
        "the relay's port"
    );
    assert!(text.contains(agent::PLACEHOLDER_KEY) || text.contains("placeholder"));
}
