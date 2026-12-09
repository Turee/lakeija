//! The `registered-commands` spec, as far as the agent library goes: the
//! scripted model calls registered commands in the real shell, and they run
//! as real processes on temporary projects.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::model::{Message, ModelReply, ToolArguments, ToolCall};
use lakeija_agent::{Outcome, RegisteredCommand, RunResult, RunSettings, run, shadowed};
use serde_json::json;
use tempfile::TempDir;

fn bash(command: &str) -> ModelReply {
    ModelReply {
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: ToolArguments::Json(json!({ "command": command })),
        }],
        ..ModelReply::default()
    }
}

/// A temporary project with a `src` directory.
fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    dir
}

fn settings(dir: &Path, commands: Vec<RegisteredCommand>) -> RunSettings {
    let mut settings = RunSettings::new(dir);
    settings.shell.commands = commands;
    settings
}

async fn go(model: &ScriptedModel, settings: RunSettings) -> RunResult {
    run("the brief", model, settings, |_| {}).await
}

/// The tool results in the conversation, oldest first.
fn results(result: &RunResult) -> Vec<String> {
    result
        .transcript
        .iter()
        .filter_map(|message| match message {
            Message::Tool { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

/// The tool result of running `script` once with `commands` registered.
async fn call(dir: &Path, commands: Vec<RegisteredCommand>, script: &str) -> String {
    let model = ScriptedModel::new([bash(script), bash("finish done ok")]);
    let result = go(&model, settings(dir, commands)).await;
    assert_eq!(result.outcome, Outcome::Done, "{result:?}");
    results(&result).remove(0)
}

fn sh(name: &str, script: &str) -> RegisteredCommand {
    RegisteredCommand::new(name, ["sh", "-c", script])
}

/// Whether process `pid` is still running (a zombie counts as gone).
fn alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            let state = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start());
            !state.is_some_and(|rest| rest.starts_with('Z'))
        }
        Err(_) if Path::new("/proc/self").exists() => false,
        // Without /proc: ask `kill -0`.
        Err(_) => std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success()),
    }
}

/// The pids written to `file`, one per line.
fn pids(file: &Path) -> Vec<u32> {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| line.trim().parse().unwrap())
        .collect()
}

/// Waits a little for `pids` to be gone, then asserts they are.
fn assert_gone(pids: &[u32]) {
    assert!(!pids.is_empty());
    let until = Instant::now() + Duration::from_secs(3);
    while pids.iter().any(|&pid| alive(pid)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left: Vec<_> = pids.iter().filter(|&&pid| alive(pid)).collect();
    assert!(left.is_empty(), "still running: {left:?}");
}

/// A command that starts two `sleep 30` in its process group, one in the
/// background, and writes both pids to `pid_file`.
fn two_sleeps(name: &str, pid_file: &Path) -> RegisteredCommand {
    let file = pid_file.display();
    sh(
        name,
        &format!("sleep 30 & echo $! > {file}; echo $$ >> {file}; exec sleep 30"),
    )
}

// Requirement: No shadowing

#[test]
fn shadowed_names_the_list() {
    for (name, what) in [
        ("finish", "a lakeija command"),
        ("apply-patch", "a lakeija command"),
        ("git", "a lakeija command"),
        ("if", "a bash reserved word"),
        ("[[", "a bash reserved word"),
        ("cd", "a bash builtin"),
        ("test", "a bash builtin"),
        ("grep", "a command the shell provides"),
        ("make", "a command the shell provides"),
        ("ls", "a command the shell provides"),
    ] {
        assert_eq!(shadowed(name).as_deref(), Some(what), "{name}");
    }
    for name in ["tests", "cc", "lint"] {
        assert_eq!(shadowed(name), None, "{name}");
    }
}

#[tokio::test]
async fn a_library_host_skips_the_loader() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish done ok")]);
    let result = go(
        &model,
        settings(dir.path(), vec![RegisteredCommand::new("test", ["true"])]),
    )
    .await;
    assert_eq!(result.outcome, Outcome::Error);
    assert!(result.reason.contains("`test`"), "{}", result.reason);
    assert!(
        result.reason.contains("a bash builtin"),
        "{}",
        result.reason
    );
    assert!(model.requests().is_empty());
}

// Requirement: Calling a command by its name

#[tokio::test]
async fn the_model_calls_a_command() {
    let dir = project();
    let greet = sh("greet", "echo hello from the host; echo warn >&2; exit 3");
    let output = call(dir.path(), vec![greet], "greet").await;
    assert_eq!(output, "hello from the host\n[stderr]\nwarn\n[exit 3]");
}

#[tokio::test]
async fn extra_arguments_are_appended_never_interpreted() {
    let dir = project();
    let show = RegisteredCommand::new("show-args", ["printf", "%s\\n"]);
    let output = call(dir.path(), vec![show], "show-args 'a b' '$(id)' ';' x").await;
    assert_eq!(output, "a b\n$(id)\n;\nx\n[exit 0]");
}

#[tokio::test]
async fn piped_input() {
    let dir = project();
    let count = RegisteredCommand::new("count", ["wc", "-l"]);
    let output = call(dir.path(), vec![count], r"printf 'a\nb\n' | count").await;
    assert_eq!(output.split_whitespace().next(), Some("2"), "{output}");
}

#[tokio::test]
async fn no_input_is_empty_input() {
    let dir = project();
    let count = RegisteredCommand::new("count", ["wc", "-c"]);
    let output = call(dir.path(), vec![count], "count").await;
    assert_eq!(output.split_whitespace().next(), Some("0"), "{output}");
}

#[tokio::test]
async fn in_pipes_and_lists_and_substitutions() {
    let dir = project();
    let commands = vec![
        RegisteredCommand::new("upper", ["tr", "a-z", "A-Z"]),
        sh("fails", "exit 4"),
    ];
    let output = call(
        dir.path(),
        commands,
        "echo hi | upper | tr H J; fails || echo failed $?; echo \"<$(echo x | upper)>\"",
    )
    .await;
    assert_eq!(output, "JI\nfailed 4\n<X>\n[exit 0]");
}

#[tokio::test]
async fn a_program_that_does_not_exist() {
    let dir = project();
    let missing = RegisteredCommand::new("missing", ["lakeija-no-such-program"]);
    let model = ScriptedModel::new([
        bash("missing"),
        bash("echo still here"),
        bash("finish done ok"),
    ]);
    let result = go(&model, settings(dir.path(), vec![missing])).await;
    assert_eq!(result.outcome, Outcome::Done);
    let results = results(&result);
    assert!(results[0].ends_with("[exit 127]"), "{}", results[0]);
    assert!(
        results[0].contains("missing: cannot start lakeija-no-such-program"),
        "{}",
        results[0]
    );
    assert_eq!(results[1], "still here\n[exit 0]");
}

#[tokio::test]
async fn a_signal_gives_128_plus_its_number() {
    let dir = project();
    let killed = sh("killed", "kill -TERM $$");
    let output = call(dir.path(), vec![killed], "killed").await;
    assert!(output.ends_with("[exit 143]"), "{output}");
}

// Requirement: Where the process runs

#[tokio::test]
async fn the_project_directory_by_default() {
    let dir = project();
    let root = dir.path().canonicalize().unwrap();
    let wherecmd = RegisteredCommand::new("where", ["pwd", "-P"]);
    let output = call(dir.path(), vec![wherecmd], "where").await;
    assert_eq!(output, format!("{}\n[exit 0]", root.display()));
}

#[tokio::test]
async fn working_directory_follows_cd() {
    let dir = project();
    let src: PathBuf = dir.path().canonicalize().unwrap().join("src");
    let wherecmd = RegisteredCommand::new("where", ["pwd", "-P"]);
    let output = call(dir.path(), vec![wherecmd], "cd src && where").await;
    assert_eq!(output, format!("{}\n[exit 0]", src.display()));
}

#[tokio::test]
async fn outside_work_the_project_directory() {
    let dir = project();
    let root = dir.path().canonicalize().unwrap();
    let wherecmd = RegisteredCommand::new("where", ["pwd", "-P"]);
    let output = call(
        dir.path(),
        vec![wherecmd],
        "cd /tmp && where; mkdir -p /work/gone && cd /work/gone && rmdir /work/gone && where",
    )
    .await;
    let line = format!("{}\n", root.display());
    assert_eq!(output, format!("{line}{line}[exit 0]"));
}

#[tokio::test]
async fn variables_of_the_virtual_shell_do_not_reach_it() {
    let dir = project();
    let env = RegisteredCommand::new("show-env", ["env"]);
    let output = call(
        dir.path(),
        vec![env],
        "export LAKEIJA_VIRTUAL_MARK=1; VIRTUAL_MARK=2 show-env",
    )
    .await;
    assert!(!output.contains("VIRTUAL_MARK"), "{output}");
    assert!(output.contains("PATH="), "{output}");
}

// Requirement: Timeout and output of a command

#[tokio::test]
async fn timeout() {
    let dir = project();
    let pid_file = dir.path().join("pids");
    let slow = RegisteredCommand {
        timeout: Some(Duration::from_secs(1)),
        ..two_sleeps("slow", &pid_file)
    };
    let started = Instant::now();
    let output = call(dir.path(), vec![slow], "slow").await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "took {took:?}");
    assert!(output.ends_with("[exit 124]"), "{output}");
    assert!(output.contains("slow: timed out after 1 s"), "{output}");
    assert_gone(&pids(&pid_file));
}

#[tokio::test]
async fn the_command_timeout_budget_by_default() {
    let dir = project();
    let pid_file = dir.path().join("pids");
    let mut settings = settings(dir.path(), vec![two_sleeps("slow", &pid_file)]);
    settings.shell.timeout = Duration::from_secs(1);
    let model = ScriptedModel::new([bash("slow"), bash("finish done ok")]);
    let started = Instant::now();
    let result = go(&model, settings).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let output = &results(&result)[0];
    assert!(output.ends_with("[exit 124]"), "{output}");
    assert_gone(&pids(&pid_file));
}

#[tokio::test]
async fn output_budget() {
    let dir = project();
    let many = RegisteredCommand {
        output_budget: Some(1000),
        ..RegisteredCommand::new("many", ["seq", "1", "100000"])
    };
    let output = call(dir.path(), vec![many], "many").await;
    let stdout = output.strip_suffix("[exit 0]").unwrap();
    assert!(stdout.len() < 1100, "{} bytes", stdout.len());
    assert!(stdout.starts_with("1\n2\n"), "{stdout}");
    assert!(stdout.ends_with("\n100000\n"), "{stdout}");
    assert!(stdout.contains("bytes cut"), "{stdout}");
}

#[tokio::test]
async fn the_command_output_budget_by_default() {
    let dir = project();
    let mut settings = settings(
        dir.path(),
        vec![RegisteredCommand::new("many", ["seq", "1", "100000"])],
    );
    settings.shell.output_budget = 500;
    let model = ScriptedModel::new([bash("many"), bash("finish done ok")]);
    let output = &results(&go(&model, settings).await)[0];
    assert!(output.len() < 600, "{} bytes", output.len());
    assert!(output.contains("bytes cut"), "{output}");
}

// budgets: Running out ends the run, during a command

#[tokio::test]
async fn out_of_wall_time_during_a_command() {
    let dir = project();
    let pid_file = dir.path().join("pids");
    let mut settings = settings(dir.path(), vec![two_sleeps("slow", &pid_file)]);
    settings.max_wall_time = Duration::from_secs(1);
    let model = ScriptedModel::new([bash("slow"), bash("finish done ok")]);
    let started = Instant::now();
    let result = go(&model, settings).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(result.outcome, Outcome::BudgetExhausted);
    assert_eq!(result.reason, "the wall-time budget of 1 s ran out");
    assert_gone(&pids(&pid_file));
}

// Requirement: Commands listed for the model

fn system_prompt(model: &ScriptedModel) -> String {
    match &model.requests()[0].messages[0] {
        Message::System(prompt) => prompt.clone(),
        other => panic!("not a system prompt: {other:?}"),
    }
}

#[tokio::test]
async fn the_prompt_lists_the_commands() {
    let dir = project();
    let tests = RegisteredCommand {
        description: Some("Run the test suite".into()),
        ..RegisteredCommand::new("tests", ["cargo", "test"])
    };
    let lint = RegisteredCommand::new("lint", ["cargo", "clippy", "--", "-D warnings"]);
    let model = ScriptedModel::new([bash("finish done ok")]);
    go(&model, settings(dir.path(), vec![tests, lint])).await;

    let prompt = system_prompt(&model);
    let lint_line = "- lint [args...]: cargo clippy -- '-D warnings'";
    let tests_line = "- tests [args...]: Run the test suite";
    assert!(prompt.contains(lint_line), "{prompt}");
    assert!(prompt.contains(tests_line), "{prompt}");
    assert!(prompt.find(lint_line) < prompt.find(tests_line));
    assert!(prompt.contains("real process on the host"), "{prompt}");
    assert!(prompt.contains("project directory"), "{prompt}");
    assert!(prompt.contains("Extra arguments"), "{prompt}");
    assert!(
        prompt.contains("No host process runs, except `git` and the project commands below."),
        "{prompt}"
    );
}

#[tokio::test]
async fn no_registered_commands_no_listing() {
    let dir = project();
    let model = ScriptedModel::new([bash("finish done ok")]);
    go(&model, settings(dir.path(), Vec::new())).await;

    let prompt = system_prompt(&model);
    assert!(prompt.contains("no host process"), "{prompt}");
    assert!(!prompt.contains("Project commands"), "{prompt}");
    assert!(!prompt.contains("[args...]"), "{prompt}");
}

#[tokio::test]
async fn end_to_end_with_the_fake_model() {
    let dir = project();
    fs::write(dir.path().join("src").join("data.txt"), "one\ntwo\nthree\n").unwrap();
    let count = RegisteredCommand {
        description: Some("Count the lines of a file".into()),
        ..RegisteredCommand::new("count-lines", ["wc", "-l"])
    };
    let model = ScriptedModel::new([
        bash("cd src && count-lines data.txt"),
        bash("finish done ran it"),
    ]);
    let result = go(&model, settings(dir.path(), vec![count])).await;

    assert_eq!(result.outcome, Outcome::Done);
    assert_eq!(result.reason, "ran it");
    let requests = model.requests();
    let seen = match requests[1].messages.last().unwrap() {
        Message::Tool { content, .. } => content.clone(),
        other => panic!("not a tool result: {other:?}"),
    };
    assert_eq!(seen.split_whitespace().next(), Some("3"), "{seen}");
    assert!(seen.contains("data.txt"), "{seen}");
}

#[tokio::test]
async fn finish_still_works_next_to_registered_commands() {
    let dir = project();
    let model = ScriptedModel::new([bash("hello && finish done greeted")]);
    let result = go(&model, settings(dir.path(), vec![sh("hello", "echo hi")])).await;
    assert_eq!(result.outcome, Outcome::Done);
    assert_eq!(result.reason, "greeted");
}
