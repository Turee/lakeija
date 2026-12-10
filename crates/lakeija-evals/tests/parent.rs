//! The `parent-arms` specs of the `parent-alone` arm, and the `evals` specs
//! about its records and summary, with a fake `claude`: a shell script that
//! records its arguments, working directory, stdin and environment, runs a
//! few commands, and prints canned stream-json.
//!
//! Tests that run `test-python` need python3 with pytest and bwrap (the dev
//! shell has them); like the jail's tests they are never skipped.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Scripts, env_with_model, write_task};
use lakeija_evals::cli::run_cli;
use lakeija_evals::{Arm, ModelSource, Plan, Record, load_tasks, run_suite};
use serde_json::Value;

/// The stream a successful parent prints: a `system` event with host
/// details, an `assistant` and a `user` event, and the result with two
/// models' usage, a cost and one denied `Write`.
const SUCCESS: &str = r#"{"type":"system","subtype":"init","cwd":"/host/secret/dir"}
{"type":"assistant","message":{"content":[{"type":"text","text":"on it"}]}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}
{"type":"result","subtype":"success","is_error":false,"num_turns":3,"result":"All done, the tests pass.","total_cost_usd":0.25,"usage":{"input_tokens":999,"output_tokens":999},"modelUsage":{"claude-sonnet":{"inputTokens":10,"outputTokens":3,"cacheReadInputTokens":60,"cacheCreationInputTokens":30,"costUSD":0.2},"claude-haiku":{"inputTokens":5,"outputTokens":2,"cacheReadInputTokens":40,"cacheCreationInputTokens":20,"costUSD":0.05}},"permission_denials":[{"tool_name":"Write","tool_input":{}}]}
"#;

fn result_line(subtype: &str, is_error: bool, text: &str) -> String {
    format!(
        r#"{{"type":"result","subtype":"{subtype}","is_error":{is_error},"num_turns":1,"result":"{text}","total_cost_usd":0.5,"modelUsage":{{"claude-sonnet":{{"inputTokens":1,"outputTokens":1,"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"costUSD":0.5}}}},"permission_denials":[]}}
"#
    )
}

/// A fake `claude` and the directory its records go to.
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    /// `body` runs after the recording and before the canned output is
    /// printed. `canned` is what it prints.
    fn new(body: &str, canned: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let rec = dir.path().join("rec");
        std::fs::create_dir_all(&rec).unwrap();
        std::fs::write(dir.path().join("canned"), canned).unwrap();
        let script = format!(
            r#"#!/bin/sh
REC='{rec}'
case "$1" in --version) echo "9.9.9 (Claude Code)"; exit 0;; esac
echo run >> "$REC/runs"
printf '%s\n' "$@" > "$REC/argv"
pwd > "$REC/cwd"
cat > "$REC/stdin"
env > "$REC/env"
{body}
cat '{canned}'
"#,
            rec = rec.display(),
            canned = dir.path().join("canned").display(),
        );
        let path = dir.path().join("claude");
        std::fs::write(&path, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn bin(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    fn rec(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join("rec").join(name))
            .unwrap_or_else(|_| panic!("the fake did not write {name}"))
    }

    fn ran(&self) -> bool {
        self.dir.path().join("rec/runs").exists()
    }

    fn argv(&self) -> Vec<String> {
        self.rec("argv").lines().map(str::to_owned).collect()
    }
}

/// The value after `flag` in `argv`.
fn after<'a>(argv: &'a [String], flag: &str) -> &'a str {
    let at = argv
        .iter()
        .position(|word| word == flag)
        .unwrap_or_else(|| panic!("no {flag} in {argv:?}"));
    &argv[at + 1]
}

/// A task whose project holds a passing pytest, so that `test-python` works,
/// and whose check says it ran.
fn task_dir(root: &Path, name: &str) {
    write_task(
        root,
        name,
        &[
            ("task.json", "{}"),
            ("brief.md", "Make the tests pass, please."),
            (
                "project/test_it.py",
                "def test_it():\n    assert 1 + 1 == 2\n",
            ),
            ("check.sh", "echo checked\n"),
            ("solution.sh", "true\n"),
        ],
    );
}

fn plan_for(root: &Path, name: &str, fake: &Fake) -> Plan {
    let tasks = load_tasks(root)
        .unwrap()
        .into_iter()
        .filter(|task| task.name == name)
        .collect();
    let mut plan = Plan::new(tasks, vec![Arm::ParentAlone]);
    plan.env = env_with_model();
    plan.parent.claude_bin = fake.bin();
    // `test-python` runs the harness: the built program, not this test.
    plan.evals_bin = PathBuf::from(env!("CARGO_BIN_EXE_lakeija-evals"));
    plan
}

/// The lakeija model is not used by the parent-alone arm.
fn no_model() -> Arc<Scripts> {
    Scripts::new("unused", |_, _, _| Vec::new())
}

async fn run(plan: Plan, out: &Path) -> Vec<Record> {
    run_suite(Arc::new(plan), no_model(), out, |_| {})
        .await
        .unwrap()
}

/// One attempt of `parent-alone` with the fake, keeping its copy.
async fn attempt(fake: &Fake, edit: impl FnOnce(&mut Plan)) -> (Record, tempfile::TempDir) {
    let tasks = tempfile::tempdir().unwrap();
    task_dir(tasks.path(), "a-task");
    let out = tempfile::tempdir().unwrap();
    let mut plan = plan_for(tasks.path(), "a-task", fake);
    plan.keep = true;
    edit(&mut plan);
    let record = run(plan, out.path()).await.remove(0);
    (record, out)
}

#[tokio::test]
async fn the_cli_gets_print_mode_clean_settings_and_the_brief() {
    let fake = Fake::new("", SUCCESS);
    let (record, _out) = attempt(&fake, |plan| {
        plan.parent.max_budget_usd = Some(0.5);
        plan.env.insert("HOME".into(), "/home/someone".into());
    })
    .await;
    assert!(record.pass, "{record:?}");
    let argv = fake.argv();
    assert!(argv.contains(&"-p".to_owned()), "{argv:?}");
    assert_eq!(after(&argv, "--output-format"), "stream-json");
    assert_eq!(after(&argv, "--model"), "sonnet");
    for flag in [
        "--no-session-persistence",
        "--restricted",
        "--safe-mode",
        "--strict-mcp-config",
    ] {
        assert!(argv.contains(&flag.to_owned()), "{flag} missing: {argv:?}");
    }
    assert_eq!(after(&argv, "--permission-mode"), "dontAsk");
    assert_eq!(after(&argv, "--permission-prompts"), "none");
    assert_eq!(after(&argv, "--max-budget-usd"), "0.5");
    assert_eq!(after(&argv, "--tools"), "Bash,Read,Edit,Write,Glob,Grep");
    assert_eq!(
        after(&argv, "--allowedTools"),
        "Bash(test-python:*),Read,Edit,Write,Glob,Grep"
    );

    let work = record.kept.as_ref().unwrap().join("work");
    assert_eq!(
        std::fs::canonicalize(fake.rec("cwd").trim()).unwrap(),
        std::fs::canonicalize(&work).unwrap()
    );
    let stdin = fake.rec("stdin");
    assert!(
        stdin.trim_end().ends_with("Make the tests pass, please."),
        "{stdin}"
    );
    assert!(stdin.contains("test-python"), "{stdin}");

    let env = fake.rec("env");
    assert!(!env.contains("LAKEIJA_"), "{env}");
    assert!(!env.contains("sk-test-123"), "{env}");
    assert!(env.contains("HOME=/home/someone"), "{env}");
    let path = env
        .lines()
        .find_map(|line| line.strip_prefix("PATH="))
        .unwrap();
    assert_eq!(
        path.split(':').next().unwrap(),
        record.kept.as_ref().unwrap().join("bin").to_str().unwrap()
    );
}

#[tokio::test]
async fn no_money_budget_flag_without_a_budget_and_another_model_on_request() {
    let fake = Fake::new("", SUCCESS);
    let (record, _out) = attempt(&fake, |plan| plan.parent.model = "opus".into()).await;
    let argv = fake.argv();
    assert!(!argv.contains(&"--max-budget-usd".to_owned()), "{argv:?}");
    assert_eq!(after(&argv, "--model"), "opus");
    assert_eq!(record.model, "opus");
}

#[tokio::test]
async fn test_python_works_and_lakeija_is_not_found() {
    let body = r#"
test-python > "$REC/tp.out" 2>&1
echo $? > "$REC/tp.code"
lakeija run --dir . hi > /dev/null 2> "$REC/lakeija.err"
echo $? > "$REC/lakeija.code"
"#;
    let fake = Fake::new(body, SUCCESS);
    let (record, _out) = attempt(&fake, |_| {}).await;
    assert!(record.pass, "{record:?}");
    assert_eq!(fake.rec("tp.code").trim(), "0", "{}", fake.rec("tp.out"));
    assert!(
        fake.rec("tp.out").contains("1 passed"),
        "{}",
        fake.rec("tp.out")
    );
    assert_eq!(fake.rec("lakeija.code").trim(), "127");
}

#[tokio::test]
async fn outcomes_follow_the_result_event() {
    let cases: [(&str, String, &str, bool); 4] = [
        (
            "success",
            result_line("success", false, "Finished it."),
            "done",
            true,
        ),
        (
            "money budget",
            result_line("error_max_budget_usd", true, ""),
            "budget_exhausted",
            false,
        ),
        (
            "other error",
            result_line("error_during_execution", true, "it broke"),
            "failed",
            false,
        ),
        (
            "an error that says success",
            result_line("success", true, "Invalid API key"),
            "failed",
            false,
        ),
    ];
    for (what, canned, outcome, pass) in cases {
        let fake = Fake::new("", &canned);
        let (record, _out) = attempt(&fake, |_| {}).await;
        assert_eq!(record.outcome, outcome, "{what}: {record:?}");
        assert_eq!(record.pass, pass, "{what}: {record:?}");
        assert!(!record.is_harness_error(), "{what}: {record:?}");
    }
}

#[tokio::test]
async fn the_reason_is_the_start_of_the_final_text_or_the_error_kind() {
    let fake = Fake::new("", SUCCESS);
    let (record, _out) = attempt(&fake, |_| {}).await;
    assert_eq!(record.reason, "All done, the tests pass.");
    let fake = Fake::new("", &result_line("error_during_execution", true, "it broke"));
    let (record, _out) = attempt(&fake, |_| {}).await;
    assert!(
        record.reason.contains("error_during_execution"),
        "{record:?}"
    );
    assert!(record.reason.contains("it broke"), "{record:?}");
}

#[tokio::test]
async fn a_hanging_parent_is_killed_with_everything_it_started() {
    let body = r#"
echo $$ > "$REC/sh.pid"
sleep 300 &
echo $! > "$REC/sleep.pid"
wait
"#;
    let fake = Fake::new(body, "");
    let started = Instant::now();
    let (record, _out) = attempt(&fake, |plan| plan.parent.timeout = Duration::from_secs(1)).await;
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(record.outcome, "budget_exhausted", "{record:?}");
    assert!(record.reason.contains("time limit"), "{record:?}");
    assert!(!record.is_harness_error(), "{record:?}");
    // The check still ran.
    assert!(record.check_output.contains("checked"), "{record:?}");
    for pid_file in ["sh.pid", "sleep.pid"] {
        let pid = fake.rec(pid_file).trim().to_owned();
        let gone = (0..40).any(|_| {
            let gone = !Path::new("/proc").join(&pid).exists();
            if !gone {
                std::thread::sleep(Duration::from_millis(50));
            }
            gone
        });
        assert!(gone, "{pid_file}: process {pid} is still there");
    }
}

#[tokio::test]
async fn garbage_output_is_a_harness_error_naming_the_output() {
    let fake = Fake::new("", "not json\n");
    let (record, _out) = attempt(&fake, |_| {}).await;
    assert!(record.is_harness_error(), "{record:?}");
    assert!(!record.pass);
    assert!(record.reason.contains("result"), "{record:?}");
    assert!(record.reason.contains("not json"), "{record:?}");
}

#[tokio::test]
async fn a_cli_that_cannot_start_is_a_harness_error() {
    let fake = Fake::new("", SUCCESS);
    let (record, _out) = attempt(&fake, |plan| {
        plan.parent.claude_bin = PathBuf::from("/no/such/claude");
    })
    .await;
    assert!(record.is_harness_error(), "{record:?}");
    assert!(record.reason.contains("/no/such/claude"), "{record:?}");
}

#[tokio::test]
async fn the_record_holds_the_parents_side() {
    let fake = Fake::new("", SUCCESS);
    let (record, out) = attempt(&fake, |_| {}).await;
    assert_eq!(record.model, "sonnet");
    let mut models = record.parent_models.clone();
    models.sort();
    assert_eq!(models, ["claude-haiku", "claude-sonnet"]);
    assert_eq!(record.parent_input_tokens, 15);
    assert_eq!(record.parent_output_tokens, 5);
    assert_eq!(record.parent_cache_read_tokens, 100);
    assert_eq!(record.parent_cache_creation_tokens, 50);
    assert!((record.parent_cost_usd - 0.25).abs() < 1e-9);
    assert_eq!(record.parent_turns, 3);
    assert_eq!(record.parent_permission_denials, 1);
    assert!(record.parent_wall_time_secs > 0.0);
    // lakeija's side is zero.
    assert_eq!(
        (record.turns, record.input_tokens, record.output_tokens),
        (0, 0, 0)
    );
    assert_eq!(record.wall_time_secs, 0.0);

    let line = std::fs::read_to_string(out.path().join("results.jsonl")).unwrap();
    let json: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(json["arm"], "parent-alone");
    assert_eq!(json["parent_input_tokens"], 15);
}

#[tokio::test]
async fn the_transcript_keeps_only_assistant_user_and_result_events() {
    let fake = Fake::new("", SUCCESS);
    let (_, out) = attempt(&fake, |_| {}).await;
    let path = out
        .path()
        .join("transcripts/a-task.parent-alone.1.parent.jsonl");
    let text = std::fs::read_to_string(path).unwrap();
    let types: Vec<String> = text
        .lines()
        .map(|line| {
            let event: Value = serde_json::from_str(line).unwrap();
            event["type"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(types, ["assistant", "user", "result"]);
    assert!(!text.contains("/host/secret/dir"));
}

fn tasks_with_one(root: &Path) -> PathBuf {
    task_dir(root, "a-task");
    root.to_path_buf()
}

async fn cli(args: &[&str], env: HashMap<String, String>) -> (u8, String, String) {
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let build = |_: &lakeija_config::ModelSettings| -> Result<Arc<dyn ModelSource>, String> {
        Ok(common_scripts())
    };
    let code = run_cli(&args, &env, &build, &mut out, &mut err).await;
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn common_scripts() -> Arc<dyn ModelSource> {
    Scripts::new("small", |_, _, _| vec![common::bash("finish done ok")])
}

#[tokio::test]
async fn the_parent_arm_runs_only_when_asked_for() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    let out = tempfile::tempdir().unwrap();
    let fake = Fake::new("", SUCCESS);
    let (code, _, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "lakeija",
            "--repeat",
            "1",
            "--claude-bin",
            fake.bin().to_str().unwrap(),
            "--out",
            out.path().to_str().unwrap(),
        ],
        env_with_model(),
    )
    .await;
    assert_eq!(code, 0, "{err}");
    assert!(!fake.ran(), "the CLI was started");

    // The default arms never start it either.
    let out = tempfile::tempdir().unwrap();
    let (_, _, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--repeat",
            "1",
            "--claude-bin",
            fake.bin().to_str().unwrap(),
            "--out",
            out.path().to_str().unwrap(),
        ],
        env_with_model(),
    )
    .await;
    assert!(!fake.ran(), "the CLI was started: {err}");
}

#[tokio::test]
async fn parent_alone_needs_no_lakeija_model() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    let out = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let fake = Fake::new("", SUCCESS);
    let env: HashMap<String, String> = [
        ("PATH", std::env::var("PATH").unwrap()),
        ("HOME", home.path().display().to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let (code, stdout, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "parent-alone",
            "--repeat",
            "1",
            "--claude-bin",
            fake.bin().to_str().unwrap(),
            "--out",
            out.path().to_str().unwrap(),
        ],
        env,
    )
    .await;
    assert_eq!(code, 0, "{err}");
    assert!(stdout.contains("1 of 1 attempts passed"), "{stdout}");
    assert!(fake.ran());
}

#[tokio::test]
async fn a_missing_cli_exits_2_before_any_setup() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    // A setup that would leave a trace.
    let trace = tasks.path().join("trace");
    std::fs::write(
        tasks.path().join("a-task/setup.sh"),
        format!("touch '{}'\n", trace.display()),
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let results = out.path().join("run");
    let (code, _, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "parent-alone",
            "--claude-bin",
            "/no/such/claude",
            "--out",
            results.to_str().unwrap(),
        ],
        env_with_model(),
    )
    .await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("/no/such/claude"), "{err}");
    assert!(!trace.exists(), "a task was set up");
    assert!(!results.join("results.jsonl").exists());
}

#[tokio::test]
async fn a_broken_cli_version_exits_2_naming_the_problem() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("claude");
    std::fs::write(
        &bad,
        "#!/bin/sh\necho 'cannot start: broken install' >&2\nexit 3\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, _, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "parent-alone",
            "--claude-bin",
            bad.to_str().unwrap(),
            "--out",
            dir.path().join("run").to_str().unwrap(),
        ],
        env_with_model(),
    )
    .await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("broken install"), "{err}");
}

#[tokio::test]
async fn the_summary_shows_the_parent_and_both_sides_tokens() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    let out = tempfile::tempdir().unwrap();
    let fake = Fake::new("", SUCCESS);
    let (code, stdout, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "parent-alone",
            "--repeat",
            "1",
            "--claude-bin",
            fake.bin().to_str().unwrap(),
            "--out",
            out.path().to_str().unwrap(),
        ],
        env_with_model(),
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let md = std::fs::read_to_string(out.path().join("summary.md")).unwrap();
    assert_eq!(md, stdout.split_once("\n\n").unwrap().1);
    assert!(md.contains("Parent model: sonnet"), "{md}");
    assert!(md.contains("9.9.9 (Claude Code)"), "{md}");
    assert!(md.contains("## Parent"), "{md}");
    assert!(md.contains("## Tokens"), "{md}");
    assert!(md.contains("sonnet | parent-alone"), "{md}");
    // The parent's 15 input tokens, in total and per attempt and per passed.
    assert!(md.contains("| parent | 15 | 15 | 15 |"), "{md}");
    assert!(md.contains("| lakeija | 0 | 0 | 0 |"), "{md}");
    let json = std::fs::read_to_string(out.path().join("summary.json")).unwrap();
    assert!(!json.contains("fake-endpoint") && !json.contains("sk-test"));
    // run.json names the parent too.
    let info = std::fs::read_to_string(out.path().join("run.json")).unwrap();
    assert!(info.contains("9.9.9 (Claude Code)"), "{info}");
}

#[test]
fn an_older_results_line_reads_with_zero_parent_numbers() {
    let old = r#"{"task":"t","arm":"lakeija","attempt":1,"model":"small","outcome":"done","reason":"ok","expect":"done","pass":true,"check_output":"","turns":2,"input_tokens":10,"output_tokens":5,"wall_time_secs":1.0}"#;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("results.jsonl"), format!("{old}\n")).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lakeija-evals"))
        .args(["report", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let md = String::from_utf8_lossy(&out.stdout);
    assert!(md.contains("small / lakeija"), "{md}");
    assert!(md.contains("100% (1/1)"), "{md}");
    assert!(!md.contains("## Parent"), "{md}");
}
