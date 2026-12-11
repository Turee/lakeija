//! The `agent-arms` specs of the shipped pi adapter (vertical 4): a fake `pi`
//! install tree (`node_modules/.bin/pi` -> `pkg/dist/bundle/cli.js`, a bash
//! script) on the test's `PATH`, the fake model server, and canned event
//! files for the parsing cases. `lakeija-evals run --arm pi` runs through the
//! built program. The jail tests need bwrap and user namespaces and are never
//! skipped. No real pi, no real model, no network.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::model_server::{Answer, ModelServer};
use common::{failing_bwrap, write_executable, write_task};
use lakeija_evals::agent::RELAY_PORT;

/// The run's key: it must never reach the jail or a file.
const KEY: &str = "sk-test-123";

fn evals_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lakeija-evals"))
}

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn events(name: &str) -> String {
    std::fs::read_to_string(manifest().join("tests/fixtures/pi-events").join(name)).unwrap()
}

/// A fake model server whose port is not the relay's.
async fn server() -> ModelServer {
    loop {
        let server = ModelServer::start(|_| Answer::json(r#"{"choices":[],"usage":{}}"#)).await;
        if server.addr.port() != RELAY_PORT {
            return server;
        }
    }
}

/// What the fake `pi` does after it has saved its arguments, input and
/// environment: a script, the events it prints, and its exit code.
struct FakePi {
    scenario: String,
    events: String,
    exit_code: i32,
}

impl Default for FakePi {
    fn default() -> Self {
        Self {
            scenario: String::new(),
            events: events("finished.jsonl"),
            exit_code: 0,
        }
    }
}

/// The fake `pi` as pi's package installs: the symlink in `node_modules/.bin`
/// to the CLI script under the package. Returns the directory to put on the
/// `PATH`.
fn install_fake_pi(root: &Path, fake: &FakePi) -> PathBuf {
    let tree = root.join("pi-tree");
    let bundle = tree.join("node_modules/pkg/dist/bundle");
    let bin = tree.join("node_modules/.bin");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(
        bundle.join("cli.js"),
        "#!/usr/bin/env bash\n\
         here=$(dirname \"$0\")\n\
         if [ \"${1-}\" = --version ]; then echo 'pi 1.7.0-fake'; exit 0; fi\n\
         printf '%s\\n' \"$@\" > /work/pi.args\n\
         cat > /work/pi.stdin\n\
         env | sort > /work/pi.env\n\
         cp -r \"$HOME/.pi-agent\" /work/pi-agent\n\
         ls -A \"$HOME\" > /work/pi.home\n\
         ls /home > /work/pi.homes\n\
         pwd > /work/pi.pwd\n\
         . \"$here/scenario.sh\"\n\
         cat \"$here/events.jsonl\"\n\
         exit \"$(cat \"$here/exit-code\")\"\n",
    );
    std::fs::write(bundle.join("scenario.sh"), &fake.scenario).unwrap();
    std::fs::write(bundle.join("events.jsonl"), &fake.events).unwrap();
    std::fs::write(bundle.join("exit-code"), fake.exit_code.to_string()).unwrap();
    std::os::unix::fs::symlink("../pkg/dist/bundle/cli.js", bin.join("pi")).unwrap();
    bin
}

/// `dirs` in front of the test's own `PATH`.
fn path_with(dirs: &[&Path]) -> String {
    let own = std::env::var_os("PATH").unwrap();
    std::env::join_paths(
        dirs.iter()
            .map(|dir| dir.to_path_buf())
            .chain(std::env::split_paths(&own)),
    )
    .unwrap()
    .into_string()
    .unwrap()
}

/// The first `name` on the test's `PATH`.
fn which(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("no {name} on the PATH"))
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

struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// The built program with an empty environment plus the model at `server`
/// (the key `KEY`) and `path` as its `PATH`.
async fn lakeija_evals(args: &[String], server: &ModelServer, path: &str) -> Ran {
    let output = tokio::process::Command::new(evals_bin())
        .args(args)
        .env_clear()
        .env("PATH", path)
        .env("LAKEIJA_BASE_URL", server.base_url())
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

fn run_args(tasks: &Path, task: &str, out: &Path) -> Vec<String> {
    [
        "run",
        "--tasks",
        tasks.to_str().unwrap(),
        "--task",
        task,
        "--arm",
        "pi",
        "--repeat",
        "1",
        "--keep",
        "--out",
        out.to_str().unwrap(),
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect()
}

fn results(out: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(out.join("results.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// One attempt of `--arm pi` on `a-task` with the fake `pi`.
struct Attempt {
    ran: Ran,
    record: serde_json::Value,
    /// The attempt's kept directory, which the progress line names.
    kept: PathBuf,
    out: PathBuf,
    server: ModelServer,
    /// Keeps the directories alive.
    _root: tempfile::TempDir,
}

impl Attempt {
    fn kept(&self) -> PathBuf {
        self.kept.clone()
    }

    /// A file the fake `pi` saved into `/work`.
    fn saved(&self, name: &str) -> String {
        std::fs::read_to_string(self.kept().join("work").join(name))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn saved_lines(&self, name: &str) -> Vec<String> {
        self.saved(name).lines().map(str::to_owned).collect()
    }
}

async fn attempt(fake: &FakePi) -> Attempt {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let bin = install_fake_pi(root.path(), fake);
    let out = root.path().join("out");
    let ran = lakeija_evals(
        &run_args(&tasks, "a-task", &out),
        &server,
        &path_with(&[&bin]),
    )
    .await;
    let records = results(&out);
    assert_eq!(records.len(), 1, "{}\n{}", ran.stdout, ran.stderr);
    let kept = kept_dir(&ran.stderr);
    Attempt {
        record: records[0].clone(),
        kept,
        ran,
        out,
        server,
        _root: root,
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.kept);
    }
}

/// The directory a progress line says it kept: `... (kept <dir>)`.
fn kept_dir(stderr: &str) -> PathBuf {
    let line = stderr
        .lines()
        .find(|line| line.contains("(kept "))
        .unwrap_or_else(|| panic!("no attempt was kept: {stderr}"));
    let dir = line.split_once("(kept ").unwrap().1;
    PathBuf::from(dir.strip_suffix(')').unwrap_or(dir))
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

// ---- 4.1 pi's arguments, models.json and settings.json ----

#[tokio::test]
async fn pi_is_started_in_json_mode_with_every_flag_of_the_spec() {
    let attempt = attempt(&FakePi::default()).await;
    assert_eq!(attempt.ran.code, Some(0), "{}", attempt.ran.stderr);
    assert_eq!(attempt.record["arm"], "pi");
    assert_eq!(attempt.record["outcome"], "done", "{}", attempt.record);

    let args = attempt.saved_lines("pi.args");
    for flag in [
        "--mode",
        "json",
        "--no-session",
        "--agent-dir",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-themes",
        "--no-context-files",
        "--no-mcp",
        "--no-approve",
        "--offline",
        "--tools",
        "read,bash,edit,write",
        "--model",
        "lakeija-evals/small",
    ] {
        assert!(args.iter().any(|arg| arg == flag), "{flag}: {args:?}");
    }
    let value_of = |flag: &str| {
        let at = args.iter().position(|arg| arg == flag).unwrap();
        args[at + 1].clone()
    };
    assert_eq!(value_of("--mode"), "json");
    assert!(
        value_of("--agent-dir").starts_with("/home/agent/"),
        "{args:?}"
    );
    assert_eq!(value_of("--tools"), "read,bash,edit,write");
    assert_eq!(value_of("--model"), "lakeija-evals/small");
    // The key is on no command line.
    assert!(!args.iter().any(|arg| arg.contains(KEY)), "{args:?}");

    // The prompt is on stdin and ends with the brief.
    let stdin = attempt.saved("pi.stdin");
    assert!(stdin.trim_end().ends_with("Write the answer."), "{stdin}");
    assert!(stdin.contains("test-python"), "{stdin}");
    assert_eq!(attempt.saved("pi.pwd").trim(), "/work");
}

#[tokio::test]
async fn pi_gets_a_models_json_at_the_relay_and_the_jails_bash() {
    let attempt = attempt(&FakePi::default()).await;
    let dir = attempt.saved_lines("pi.args");
    let agent_dir = dir[dir.iter().position(|arg| arg == "--agent-dir").unwrap() + 1].clone();
    let saved = attempt.kept().join("work/pi-agent");
    assert!(saved.is_dir(), "the fake pi saves its agent directory");

    let models: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(saved.join("models.json")).unwrap()).unwrap();
    let provider = &models["providers"]["lakeija-evals"];
    let base_url = provider["baseUrl"].as_str().unwrap();
    let path = attempt
        .server
        .base_url()
        .split_once("//")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map(|(_, path)| format!("/{path}"))
        .unwrap_or_default();
    assert_eq!(base_url, format!("http://127.0.0.1:{RELAY_PORT}{path}"));
    assert_eq!(provider["api"], "openai-completions");
    assert_eq!(provider["apiKey"], "$AGENT_API_KEY");
    assert_eq!(provider["models"][0]["id"], "small");

    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(saved.join("settings.json")).unwrap())
            .unwrap();
    let shell = which("bash");
    assert_eq!(
        settings["shellPath"].as_str().unwrap(),
        shell.to_str().unwrap()
    );

    // pi runs offline, with its directory named in its environment.
    let env = attempt.saved("pi.env");
    assert!(env.lines().any(|line| line == "PI_OFFLINE=1"), "{env}");
    assert!(
        env.lines()
            .any(|line| line == format!("PI_CODING_AGENT_DIR={agent_dir}")),
        "{env}"
    );
}

// ---- 4.2 the probe's version ----

#[tokio::test]
async fn the_probe_prints_pis_version_and_the_summary_shows_it() {
    let attempt = attempt(&FakePi::default()).await;
    assert_eq!(attempt.record["agent_version"], "pi 1.7.0-fake");
    let summary = std::fs::read_to_string(attempt.out.join("summary.md")).unwrap();
    let made = summary
        .lines()
        .find(|line| line.contains("`pi`"))
        .unwrap_or_else(|| panic!("{summary}"));
    assert!(made.contains("pi 1.7.0-fake"), "{made}");
}

// ---- 4.3 no pi ----

#[tokio::test]
async fn without_pi_on_the_path_the_run_exits_2_naming_pi_before_any_task() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    // A PATH with a bash and nothing else: no pi on it.
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(which("bash"), bin.join("bash")).unwrap();
    let out = root.path().join("out");
    let ran = lakeija_evals(
        &run_args(&tasks, "a-task", &out),
        &server,
        bin.to_str().unwrap(),
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("`pi`"), "{}", ran.stderr);
    assert!(ran.stderr.contains("PATH"), "{}", ran.stderr);
    assert!(!out.exists(), "no task may have been set up");
    assert!(server.got().is_empty());
}

#[tokio::test]
async fn an_unknown_arm_lists_pi_among_the_known_ones() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let out = root.path().join("out");
    let mut args = run_args(&tasks, "a-task", &out);
    args.retain(|arg| arg != "--keep");
    let at = args.iter().position(|arg| arg == "pi").unwrap();
    args[at] = "nope".into();
    let ran = lakeija_evals(&args, &server, &path_with(&[&bin])).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("unknown arm `nope`"), "{}", ran.stderr);
    assert!(ran.stderr.contains("pi"), "the known arms: {}", ran.stderr);
}

#[tokio::test]
async fn an_adapter_loaded_with_the_name_pi_clashes_with_the_shipped_one() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let dir = common::adapter_copy(&[("agent.json", r#"{"contract": 1, "name": "pi"}"#)]);
    let out = root.path().join("out");
    let mut args = run_args(&tasks, "a-task", &out);
    args.push("--agent".into());
    args.push(dir.path().to_str().unwrap().into());
    let ran = lakeija_evals(&args, &server, &path_with(&[])).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(
        ran.stderr.contains(&dir.path().display().to_string()),
        "{}",
        ran.stderr
    );
    assert!(ran.stderr.contains("`pi`"), "{}", ran.stderr);
    assert!(!out.exists());
}

#[tokio::test]
async fn a_bwrap_that_cannot_set_up_a_jail_exits_2_naming_pi() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = plain_task(root.path());
    let bin = install_fake_pi(root.path(), &FakePi::default());
    let (_dir, failing) = failing_bwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(failing.as_os_str())),
    )
    .unwrap();
    let out = root.path().join("out");
    let ran = lakeija_evals(
        &run_args(&tasks, "a-task", &out),
        &server,
        path.to_str().unwrap(),
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("`pi`"), "{}", ran.stderr);
    assert!(!out.exists(), "no task may have been set up");
}

// ---- locate ----

/// `locate` of the shipped adapter, with `bin` first on the `PATH` and `home`
/// as `HOME`: what it printed.
fn locate(bin: &Path, home: &Path) -> serde_json::Value {
    let output = Command::new("bash")
        .arg(manifest().join("agents/pi/locate"))
        .env_clear()
        .env("PATH", path_with(&[bin]))
        .env("HOME", home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn locate_binds_the_install_root_above_the_outermost_node_modules() {
    let root = tempfile::tempdir().unwrap();
    let bin = install_fake_pi(root.path(), &FakePi::default());
    let found = locate(&bin, Path::new("/nonexistent-home"));
    let tree = root.path().join("pi-tree");
    let cli = tree.join("node_modules/pkg/dist/bundle/cli.js");
    let binds: Vec<&str> = found["binds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bind| bind.as_str().unwrap())
        .collect();
    assert!(binds.contains(&tree.to_str().unwrap()), "{found}");
    assert_eq!(found["env"]["PI_CLI"], cli.to_str().unwrap());
    assert_eq!(found["env"]["PI_BASH"], which("bash").to_str().unwrap());
}

#[test]
fn locate_never_binds_a_home_directory_for_a_node_modules_in_it() {
    let home = tempfile::tempdir().unwrap();
    let bin = install_fake_pi(home.path(), &FakePi::default());
    // The install tree lies in HOME itself: bind its node_modules, not HOME.
    let found = locate(&bin, home.path());
    let tree = home.path().join("pi-tree");
    let binds: Vec<&str> = found["binds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bind| bind.as_str().unwrap())
        .collect();
    assert!(binds.contains(&tree.to_str().unwrap()), "{found}");
    assert!(!binds.contains(&home.path().to_str().unwrap()), "{found}");
    // Now with the node_modules directly under HOME.
    let direct = home.path().join("node_modules/pkg/dist");
    std::fs::create_dir_all(&direct).unwrap();
    write_executable(direct.join("cli.js"), "#!/bin/sh\n");
    std::fs::create_dir_all(home.path().join("node_modules/.bin")).unwrap();
    std::os::unix::fs::symlink(
        "../pkg/dist/cli.js",
        home.path().join("node_modules/.bin/pi"),
    )
    .unwrap();
    let found = locate(&home.path().join("node_modules/.bin"), home.path());
    let binds: Vec<&str> = found["binds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bind| bind.as_str().unwrap())
        .collect();
    assert_eq!(
        binds,
        [home.path().join("node_modules").to_str().unwrap()],
        "{found}"
    );
}

// ---- 4.4 pi's numbers and outcomes ----

/// `usage` of the shipped adapter, on `events` with pi's exit code `code`.
fn usage(events: &str, code: i32) -> serde_json::Value {
    let mut child = Command::new("python3")
        .arg(manifest().join("agents/pi/usage"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("AGENT_EXIT_CODE", code.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(events.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}

#[test]
fn two_turns_with_cache_tokens_give_the_specs_numbers() {
    let line = usage(&events("two-turns.jsonl"), 0);
    assert_eq!(line["outcome"], "done", "{line}");
    assert_eq!(line["turns"], 2);
    assert_eq!(line["input_tokens"], 350);
    assert_eq!(line["output_tokens"], 30);
    assert_eq!(line["commands"], 3);
    assert_eq!(line["failed_commands"], 1);
}

#[test]
fn cache_reads_and_writes_count_as_input() {
    let line = usage(&events("cache-tokens.jsonl"), 0);
    assert_eq!(line["input_tokens"], 35, "{line}");
    assert_eq!(line["output_tokens"], 3);
    assert_eq!(line["commands"], 0);
}

#[test]
fn a_final_error_fails_with_pis_message() {
    let line = usage(&events("model-error.jsonl"), 0);
    assert_eq!(line["outcome"], "failed", "{line}");
    let reason = line["reason"].as_str().unwrap();
    assert!(reason.contains("connection refused"), "{reason}");
    assert_eq!(line["turns"], 2);
    assert_eq!(line["commands"], 1);
}

#[test]
fn a_final_length_fails_naming_the_stop_reason() {
    let line = usage(&events("length.jsonl"), 0);
    assert_eq!(line["outcome"], "failed", "{line}");
    let reason = line["reason"].as_str().unwrap();
    assert!(reason.contains("length"), "{reason}");
    assert_eq!(line["output_tokens"], 4096);
}

#[test]
fn no_assistant_message_fails_with_no_turns() {
    let line = usage(&events("no-assistant.jsonl"), 0);
    assert_eq!(line["outcome"], "failed", "{line}");
    assert_eq!(line["turns"], 0);
    assert_eq!(line["input_tokens"], 0);
    let reason = line["reason"].as_str().unwrap();
    assert!(reason.contains("no assistant message"), "{reason}");
    assert_eq!(usage("", 0)["outcome"], "failed");
}

#[test]
fn a_non_zero_exit_fails_naming_the_code_even_after_a_stop() {
    let line = usage(&events("finished.jsonl"), 3);
    assert_eq!(line["outcome"], "failed", "{line}");
    let reason = line["reason"].as_str().unwrap();
    assert!(reason.contains("code 3"), "{reason}");
    assert_eq!(line["turns"], 1);
    let none = usage("", 7);
    assert!(
        none["reason"].as_str().unwrap().contains("code 7"),
        "{none}"
    );
}

#[tokio::test]
async fn the_numbers_reach_the_record_and_a_model_error_is_the_agents_failure() {
    let ok = attempt(&FakePi {
        events: events("two-turns.jsonl"),
        ..FakePi::default()
    })
    .await;
    assert_eq!(ok.record["outcome"], "done", "{}", ok.record);
    assert_eq!(ok.record["turns"], 2);
    assert_eq!(ok.record["input_tokens"], 350);
    assert_eq!(ok.record["output_tokens"], 30);
    assert_eq!(ok.record["commands"], 3);
    assert_eq!(ok.record["failed_commands"], 1);

    let failed = attempt(&FakePi {
        events: events("model-error.jsonl"),
        ..FakePi::default()
    })
    .await;
    assert_eq!(failed.ran.code, Some(0), "not a harness error");
    assert_eq!(failed.record["outcome"], "failed", "{}", failed.record);
    assert!(
        failed.record["reason"]
            .as_str()
            .unwrap()
            .contains("connection refused"),
        "{}",
        failed.record
    );

    let crashed = attempt(&FakePi {
        exit_code: 9,
        ..FakePi::default()
    })
    .await;
    assert_eq!(crashed.record["outcome"], "failed", "{}", crashed.record);
    assert!(
        crashed.record["reason"]
            .as_str()
            .unwrap()
            .contains("code 9"),
        "{}",
        crashed.record
    );
}

// ---- 4.5 pi can solve a task in the jail ----

#[tokio::test]
async fn a_pi_that_edits_the_solution_and_runs_test_python_passes_the_grade() {
    let server = server().await;
    let root = tempfile::tempdir().unwrap();
    let tasks = root.path().join("tasks");
    let imported = Command::new(evals_bin())
        .args(["polyglot", "import", "--source"])
        .arg(manifest().join("tests/fixtures/polyglot"))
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
    let bin = install_fake_pi(
        root.path(),
        &FakePi {
            scenario: "test-python > /work/first.log 2>&1; echo $? > /work/first.code\n\
                       sed -i 's/^    pass$/    return number + 2/' add_two.py\n\
                       test-python > /work/second.log 2>&1; echo $? > /work/second.code\n"
                .into(),
            ..FakePi::default()
        },
    );
    let out = root.path().join("out");
    let ran = lakeija_evals(
        &run_args(&tasks, "add-two", &out),
        &server,
        &path_with(&[&bin]),
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let record = results(&out).remove(0);
    let kept = kept_dir(&ran.stderr);
    let saved = |name: &str| std::fs::read_to_string(kept.join("work").join(name)).unwrap();
    assert_ne!(saved("first.code"), "0\n", "{}", saved("first.log"));
    assert_eq!(saved("second.code"), "0\n", "{}", saved("second.log"));
    assert_eq!(record["outcome"], "done", "{record}");
    assert_eq!(record["pass"], true, "{record}");
    let _ = std::fs::remove_dir_all(kept);
}

// ---- 4.6 nothing leaks, and the operator's ~/.pi is not there ----

#[tokio::test]
async fn nothing_saved_or_written_holds_the_key_or_the_servers_address_or_the_operators_home() {
    let attempt = attempt(&FakePi {
        scenario: "ls -A /home/agent/.pi-agent > /work/pi.agent-dir\n".into(),
        ..FakePi::default()
    })
    .await;
    assert_eq!(attempt.ran.code, Some(0), "{}", attempt.ran.stderr);

    // HOME holds only the attempt's own files; the host's /home is not there.
    assert_eq!(attempt.saved_lines("pi.home"), [".pi-agent"]);
    assert_eq!(attempt.saved_lines("pi.homes"), ["agent"]);
    let mut agent_dir = attempt.saved_lines("pi.agent-dir");
    agent_dir.sort();
    assert_eq!(agent_dir, ["models.json", "settings.json"]);

    let env = attempt.saved("pi.env");
    assert!(env.lines().any(|line| line == "HOME=/home/agent"), "{env}");
    assert!(
        env.lines().any(|line| line.starts_with("AGENT_API_KEY=")),
        "pi gets a placeholder key: {env}"
    );

    let address = attempt.server.addr.to_string();
    for dir in [&attempt.out, &attempt.kept()] {
        for (path, text) in files_under(dir) {
            assert!(!text.contains(KEY), "{}", path.display());
            assert!(!text.contains(&address), "{}", path.display());
        }
    }
}
