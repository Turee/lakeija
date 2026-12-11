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
use common::{env_with_model, failing_bwrap, write_task};
use lakeija_agent::model::ModelClient;
use lakeija_evals::agent::{self, Adapter, AgentArm, RELAY_PORT};
use lakeija_evals::relay::Upstream;
use lakeija_evals::{Arm, BudgetOverrides, ModelSource, Plan, Record, load_tasks, run_suite};

/// The run's key: it must never reach the jail or a file.
const KEY: &str = "sk-test-123";

fn evals_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lakeija-evals"))
}

fn fake_adapter() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agents/fake")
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

/// A copy of the fake adapter, with the test's files (`scenario.sh`,
/// `locate.sh`, `usage.sh`).
fn adapter(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for entry in std::fs::read_dir(fake_adapter()).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), dir.path().join(entry.file_name())).unwrap();
    }
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    dir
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
    let mut plan = Plan::new(tasks, vec![Arm::Agent("fake".into())]);
    plan.env = setup.env;
    plan.evals_bin = evals_bin();
    plan.keep = setup.keep;
    plan.overrides = setup.overrides;
    plan.agents = vec![prepare(adapter).await];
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
