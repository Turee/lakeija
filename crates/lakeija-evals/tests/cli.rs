//! The `evals` specs about `lakeija-evals run`: in-process with a scripted
//! model, and the built binary with a clean environment.

mod common;

use std::process::Command;
use std::sync::Arc;

use common::{Scripts, bash, env_with_model, fixtures, solve};
use lakeija_evals::ModelSource;
use lakeija_evals::cli::run_cli;
use serde_json::Value;

struct Ran {
    code: u8,
    stdout: String,
    stderr: String,
}

async fn cli(args: &[&str], scripts: &Arc<Scripts>) -> Ran {
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let scripts = scripts.clone();
    let build =
        move |_: &lakeija_config::ModelSettings| Ok(scripts.clone() as Arc<dyn ModelSource>);
    let code = run_cli(&args, &env_with_model(), &build, &mut out, &mut err).await;
    Ran {
        code,
        stdout: String::from_utf8(out).unwrap(),
        stderr: String::from_utf8(err).unwrap(),
    }
}

fn lines(out: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(out.join("results.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn one_task_one_arm() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let tasks = fixtures();
    let ran = cli(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--task",
            "a-task",
            "--arm",
            "lakeija",
            "--repeat",
            "2",
            "--out",
            out.path().to_str().unwrap(),
        ],
        &scripts,
    )
    .await;
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    let results = lines(out.path());
    assert_eq!(results.len(), 2);
    assert!(
        results
            .iter()
            .all(|r| r["arm"] == "lakeija" && r["task"] == "a-task")
    );
    assert_eq!(ran.stderr.lines().count(), 2, "{}", ran.stderr);
    assert!(
        ran.stdout.contains("2 of 2 attempts passed"),
        "{}",
        ran.stdout
    );
}

#[tokio::test]
async fn a_harness_error_makes_the_exit_code_1() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let tasks = fixtures();
    let ran = cli(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--task",
            "bad-setup",
            "--task",
            "a-task",
            "--repeat",
            "1",
            "--out",
            out.path().to_str().unwrap(),
        ],
        &scripts,
    )
    .await;
    assert_eq!(ran.code, 1);
    assert!(ran.stderr.contains("boom on stderr"), "{}", ran.stderr);
    // Two tasks in both arms, the default.
    assert_eq!(lines(out.path()).len(), 4);
}

#[tokio::test]
async fn failing_attempts_still_exit_0() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| vec![bash("finish failed no")]);
    let tasks = fixtures();
    let ran = cli(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--task",
            "a-task",
            "--repeat",
            "1",
            "--out",
            out.path().to_str().unwrap(),
        ],
        &scripts,
    )
    .await;
    assert_eq!(ran.code, 0);
    // One task in both arms, the default.
    assert!(ran.stdout.contains("0 of 2"), "{}", ran.stdout);
}

#[tokio::test]
async fn the_model_flag_replaces_only_the_name() {
    let out = tempfile::tempdir().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let tasks = fixtures();
    let args: Vec<String> = [
        "run",
        "--tasks",
        tasks.to_str().unwrap(),
        "--task",
        "a-task",
        "--repeat",
        "1",
        "--model",
        "large",
        "--out",
        out.path().to_str().unwrap(),
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let recorded = seen.clone();
    let build = move |settings: &lakeija_config::ModelSettings| {
        *recorded.lock().unwrap() = Some(settings.clone());
        Ok(scripts.clone() as Arc<dyn ModelSource>)
    };
    let code = run_cli(
        &args,
        &env_with_model(),
        &build,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .await;
    assert_eq!(code, 0);
    let settings = seen.lock().unwrap().clone().unwrap();
    assert_eq!(settings.model, "large");
    assert_eq!(settings.base_url, "http://fake-endpoint.invalid/v1");
    assert_eq!(settings.api_key.as_deref(), Some("sk-test-123"));
}

#[tokio::test]
async fn the_key_and_the_endpoint_stay_out() {
    let out = tempfile::tempdir().unwrap();
    // The model even echoes nothing of them; the harness must not add them.
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let tasks = fixtures();
    let ran = cli(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--repeat",
            "1",
            "--task",
            "a-task",
            "--task",
            "git-task",
            "--task",
            "ask-task",
            "--task",
            "bad-setup",
            "--out",
            out.path().to_str().unwrap(),
        ],
        &scripts,
    )
    .await;
    assert!(!ran.stdout.contains("sk-test-123") && !ran.stderr.contains("sk-test-123"));
    assert!(!ran.stdout.contains("fake-endpoint") && !ran.stderr.contains("fake-endpoint"));
    let mut seen = 0;
    for entry in walk(out.path()) {
        let text = std::fs::read_to_string(&entry).unwrap();
        assert!(!text.contains("sk-test-123"), "{}", entry.display());
        assert!(
            !text.contains("fake-endpoint.invalid"),
            "{}",
            entry.display()
        );
        seen += 1;
    }
    assert!(seen >= 5, "walked {seen} files");
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

/// The binary with an empty environment plus `env`.
fn binary(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lakeija-evals"))
        .args(args)
        .env_clear()
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

const FAKE_MODEL: [(&str, &str); 2] = [
    ("LAKEIJA_BASE_URL", "http://fake-endpoint.invalid/v1"),
    ("LAKEIJA_MODEL", "small"),
];

#[test]
fn no_model_configured() {
    let tasks = fixtures();
    let out = tempfile::tempdir().unwrap();
    let output = binary(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--out",
            out.path().join("o").to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("LAKEIJA_BASE_URL") && stderr.contains("LAKEIJA_MODEL"),
        "{stderr}"
    );
    assert!(
        !out.path().join("o").exists(),
        "no attempt may have started"
    );
}

#[test]
fn an_unknown_task_exits_2_naming_it() {
    let tasks = fixtures();
    let out = tempfile::tempdir().unwrap();
    let output = binary(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--task",
            "no-such-task",
            "--out",
            out.path().join("o").to_str().unwrap(),
        ],
        &FAKE_MODEL,
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no-such-task"));
    assert!(!out.path().join("o").exists());
}

#[test]
fn a_malformed_task_stops_the_run() {
    let root = tempfile::tempdir().unwrap();
    common::write_task(
        root.path(),
        "t",
        &[
            ("task.json", r#"{"expected":"done"}"#),
            ("brief.md", "x"),
            ("check.sh", "true"),
            ("solution.sh", "true"),
        ],
    );
    let output = binary(
        &[
            "run",
            "--tasks",
            root.path().to_str().unwrap(),
            "--out",
            root.path().join("o").to_str().unwrap(),
        ],
        &FAKE_MODEL,
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("`t`") && stderr.contains("expected"),
        "{stderr}"
    );
}

#[test]
fn no_jail_on_this_host() {
    let (_bin, path) = common::failing_bwrap();
    let tasks = fixtures();
    let out = tempfile::tempdir().unwrap();
    let out_dir = out.path().join("o");
    let path = path.to_str().unwrap();
    let mut env = FAKE_MODEL.to_vec();
    env.push(("PATH", path));
    for arms in [&["--arm", "baseline"][..], &[]] {
        let mut args = vec![
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--task",
            "git-task",
            "--out",
            out_dir.to_str().unwrap(),
        ];
        args.extend_from_slice(arms);
        let output = binary(&args, &env);
        assert_eq!(output.status.code(), Some(2), "{arms:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("bwrap: setting up uid map: Permission denied"),
            "{stderr}"
        );
        assert!(!out_dir.exists(), "no attempt may have started");
    }
}

#[tokio::test]
async fn the_lakeija_arm_alone_needs_no_jail() {
    let (_bin, path) = common::failing_bwrap();
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let tasks = fixtures();
    let args: Vec<String> = [
        "run",
        "--tasks",
        tasks.to_str().unwrap(),
        "--task",
        "a-task",
        "--arm",
        "lakeija",
        "--repeat",
        "1",
        "--out",
        out.path().to_str().unwrap(),
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let mut env = env_with_model();
    env.insert("PATH".into(), path.to_string_lossy().into_owned());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let models = scripts.clone();
    let build = move |_: &lakeija_config::ModelSettings| Ok(models.clone() as Arc<dyn ModelSource>);
    let code = run_cli(&args, &env, &build, &mut stdout, &mut stderr).await;
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));
    let lines = lines(out.path());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["pass"], true);
}

#[tokio::test]
async fn both_arms_run_by_default() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let tasks = fixtures();
    let ran = cli(
        &[
            "run",
            "--tasks",
            tasks.to_str().unwrap(),
            "--task",
            "a-task",
            "--repeat",
            "1",
            "--out",
            out.path().to_str().unwrap(),
        ],
        &scripts,
    )
    .await;
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    let arms: Vec<String> = lines(out.path())
        .iter()
        .map(|line| line["arm"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(arms, ["lakeija", "baseline"]);
    assert!(ran.stdout.contains("baseline"), "{}", ran.stdout);
}

#[test]
fn a_bad_option_exits_2() {
    let output = binary(&["run", "--repeat", "0"], &FAKE_MODEL);
    assert_eq!(output.status.code(), Some(2));
}
