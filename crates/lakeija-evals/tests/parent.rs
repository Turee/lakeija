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

// ---------------------------------------------------------------------------
// The `parent` arm: the delegation shim, with a fake `lakeija`.
// ---------------------------------------------------------------------------

/// A fake `lakeija`: each call `n` records its arguments and environment,
/// makes its session under `$XDG_STATE_HOME` with `messages.<n>` as its
/// `messages.jsonl`, sources `body.<n>` in the caller's directory, prints
/// `result.<n>` with `SESSION` replaced by the session's id, and exits with
/// `code.<n>` (0 without one). `run` makes session `s<n>`; `resume` reuses
/// the id it is given.
struct FakeLakeija {
    dir: tempfile::TempDir,
}

impl FakeLakeija {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            r#"#!/bin/sh
D='{d}'
n=$(( $(cat "$D/count" 2>/dev/null || echo 0) + 1 ))
echo $n > "$D/count"
printf '%s\n' "$@" > "$D/argv.$n"
env > "$D/env.$n"
case "$1" in
  resume) id="$2" ;;
  *) id="s$n" ;;
esac
dir="$XDG_STATE_HOME/lakeija/sessions/$id"
mkdir -p "$dir"
if [ -f "$D/messages.$n" ]; then cp "$D/messages.$n" "$dir/messages.jsonl"; fi
if [ -f "$D/body.$n" ]; then . "$D/body.$n"; fi
if [ -f "$D/result.$n" ]; then sed "s/SESSION/$id/" "$D/result.$n"; fi
exit $(cat "$D/code.$n" 2>/dev/null || echo 0)
"#,
            d = dir.path().display()
        );
        let path = dir.path().join("lakeija");
        std::fs::write(&path, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn bin(&self) -> PathBuf {
        self.dir.path().join("lakeija")
    }

    /// What call `n` does: its result, its session's final transcript, and
    /// shell lines run in the caller's directory.
    fn call(&self, n: u32, result: &str, messages: &str, body: &str) {
        std::fs::write(self.dir.path().join(format!("result.{n}")), result).unwrap();
        std::fs::write(self.dir.path().join(format!("messages.{n}")), messages).unwrap();
        std::fs::write(self.dir.path().join(format!("body.{n}")), body).unwrap();
        let code = match serde_json::from_str::<Value>(result.trim()).unwrap()["outcome"]
            .as_str()
            .unwrap()
        {
            "done" => 0,
            "failed" => 1,
            "ask" => 4,
            "budget_exhausted" => 5,
            _ => 3,
        };
        std::fs::write(self.dir.path().join(format!("code.{n}")), code.to_string()).unwrap();
    }

    fn calls(&self) -> u32 {
        std::fs::read_to_string(self.dir.path().join("count"))
            .map_or(0, |text| text.trim().parse().unwrap())
    }

    fn rec(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name))
            .unwrap_or_else(|_| panic!("the fake lakeija did not write {name}"))
    }
}

/// lakeija's result line, as `lakeija run` prints it.
fn lakeija_result(outcome: &str, turns: u32, input: u64, output: u64) -> String {
    format!(
        r#"{{"outcome":"{outcome}","reason":"fake {outcome}","turns":{turns},"usage":{{"input_tokens":{input},"output_tokens":{output}}},"session":"SESSION"}}
"#
    )
}

/// A session transcript in lakeija's own JSON: one `bash` call per
/// (command, exit code).
fn messages(calls: &[(&str, i32)]) -> String {
    let mut text = String::from("{\"role\":\"user\",\"content\":\"the brief\"}\n");
    for (i, (command, code)) in calls.iter().enumerate() {
        let call = serde_json::json!({"role": "assistant", "tool_calls": [
            {"id": format!("c{i}"), "name": "bash", "arguments": {"command": command}}
        ]});
        let stderr = if *code == 0 {
            ""
        } else {
            "[stderr]\nit failed\n"
        };
        let result = serde_json::json!({"role": "tool", "call_id": format!("c{i}"),
            "content": format!("out\n{stderr}[exit {code}]")});
        text.push_str(&format!("{call}\n{result}\n"));
    }
    text
}

/// Shell lines for the fake `claude`: run `lakeija <args>` and keep its
/// stdout, stderr and exit code as `<name>.out`, `<name>.err`, `<name>.code`.
fn delegate(name: &str, args: &str) -> String {
    format!(
        "lakeija {args} > \"$REC/{name}.out\" 2> \"$REC/{name}.err\"\necho $? > \"$REC/{name}.code\"\n"
    )
}

/// The session id in the fake's kept stdout of `name`.
const SESSION_OF_FIRST: &str =
    "id=$(sed -n 's/.*\"session\":\"\\([^\"]*\\)\".*/\\1/p' \"$REC/first.out\")\n";

/// One attempt of the `parent` arm with both fakes, keeping its root.
async fn parent_attempt(
    fake: &Fake,
    lakeija: &FakeLakeija,
    edit: impl FnOnce(&mut Plan),
) -> (Record, tempfile::TempDir) {
    let tasks = tempfile::tempdir().unwrap();
    task_dir(tasks.path(), "a-task");
    let out = tempfile::tempdir().unwrap();
    let mut plan = plan_for(tasks.path(), "a-task", fake);
    plan.arms = vec![Arm::Parent];
    plan.keep = true;
    plan.parent.lakeija_bin = Some(lakeija.bin());
    edit(&mut plan);
    // lakeija's model, as the harness would have loaded it.
    let record = run_suite(
        Arc::new(plan),
        Scripts::new("small", |_, _, _| Vec::new()),
        out.path(),
        |_| {},
    )
    .await
    .unwrap()
    .remove(0);
    (record, out)
}

fn kept_root(record: &Record) -> PathBuf {
    record.kept.clone().expect("the attempt was kept")
}

#[tokio::test]
async fn the_parent_arm_gets_only_delegation_tools_and_instructions_naming_the_limit() {
    let fake = Fake::new("", SUCCESS);
    let lakeija = FakeLakeija::new();
    let (record, _out) = parent_attempt(&fake, &lakeija, |plan| {
        plan.parent.max_delegations = 3;
    })
    .await;
    assert!(!record.is_harness_error(), "{record:?}");
    assert_eq!(record.arm, Arm::Parent);
    // lakeija's model names the record in the arms that run lakeija.
    assert_eq!(record.model, "small");
    let argv = fake.argv();
    assert_eq!(after(&argv, "--tools"), "Bash,Read,Glob,Grep");
    assert_eq!(
        after(&argv, "--allowedTools"),
        "Bash(lakeija run:*),Bash(lakeija resume:*),Bash(test-python:*),Read,Glob,Grep"
    );
    for flag in ["--restricted", "--safe-mode", "--no-session-persistence"] {
        assert!(argv.contains(&flag.to_owned()), "{flag} missing: {argv:?}");
    }
    let stdin = fake.rec("stdin");
    let (instructions, _) = stdin
        .split_once("Make the tests pass, please.")
        .expect("the brief is on stdin");
    for word in ["lakeija run --dir .", "lakeija resume", "test-python", "3"] {
        assert!(
            instructions.contains(word),
            "{word} missing: {instructions}"
        );
    }
    assert!(stdin.trim_end().ends_with("Make the tests pass, please."));
}

#[tokio::test]
async fn run_then_resume_through_the_shim_with_the_harness_settings() {
    let mut body = delegate("first", "run --dir . write x.txt");
    body.push_str(SESSION_OF_FIRST);
    body.push_str(&delegate("second", "resume \"$id\" again"));
    let fake = Fake::new(&body, SUCCESS);
    let lakeija = FakeLakeija::new();
    lakeija.call(
        1,
        &lakeija_result("ask", 2, 100, 20),
        &messages(&[("ls", 0)]),
        "",
    );
    lakeija.call(
        2,
        &lakeija_result("done", 1, 150, 10),
        &messages(&[("ls", 0), ("cat nope", 1), ("echo x > x.txt", 0)]),
        "",
    );
    let (record, out) = parent_attempt(&fake, &lakeija, |plan| {
        plan.env.insert("LAKEIJA_API_KEY".into(), "sk-test".into());
        plan.overrides.max_turns = Some(7);
        plan.overrides.max_tokens = Some(9000);
        plan.overrides.max_wall_time_secs = Some(600);
        plan.overrides.command_timeout_secs = Some(200);
    })
    .await;
    assert!(!record.is_harness_error(), "{record:?}");
    let root = kept_root(&record);

    // The fake lakeija ran twice, `run` then `resume`, with the settings.
    assert_eq!(lakeija.calls(), 2);
    assert_eq!(lakeija.rec("argv.1").lines().next(), Some("run"));
    let resume = lakeija.rec("argv.2");
    assert_eq!(
        resume.lines().collect::<Vec<_>>(),
        ["resume", "s1", "again"]
    );
    assert_eq!(fake.rec("first.code").trim(), "4");
    assert_eq!(fake.rec("second.code").trim(), "0");
    assert!(fake.rec("second.out").contains("\"session\":\"s1\""));
    let state = std::fs::canonicalize(root.join("state")).unwrap();
    for n in [1, 2] {
        let env = lakeija.rec(&format!("env.{n}"));
        for wanted in [
            "LAKEIJA_MODEL=small",
            "LAKEIJA_API_KEY=sk-test",
            "LAKEIJA_MAX_TURNS=7",
            "LAKEIJA_MAX_TOKENS=9000",
            "LAKEIJA_MAX_WALL_TIME_SECS=600",
            "LAKEIJA_COMMAND_TIMEOUT_SECS=200",
        ] {
            assert!(
                env.lines().any(|line| line == wanted),
                "{wanted} missing: {env}"
            );
        }
        let xdg = env
            .lines()
            .find_map(|line| line.strip_prefix("XDG_STATE_HOME="))
            .unwrap();
        assert!(
            std::fs::canonicalize(xdg).unwrap().starts_with(&state),
            "{xdg} is not under {}",
            state.display()
        );
    }

    // The key and the base URL never reach the parent or the output.
    let env = fake.rec("env");
    assert!(!env.contains("LAKEIJA_"), "{env}");
    assert!(
        !env.contains("sk-test") && !env.contains("fake-endpoint"),
        "{env}"
    );
    for entry in walk(out.path()) {
        let text = std::fs::read_to_string(&entry).unwrap_or_default();
        assert!(
            !text.contains("sk-test") && !text.contains("fake-endpoint"),
            "{} holds a secret",
            entry.display()
        );
    }
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&root.join("state")), 0o700);
    assert_eq!(mode(&root.join("state/delegate.env")), 0o600);

    // The delegation log: one line per call.
    let log = std::fs::read_to_string(root.join("state/delegations.jsonl")).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{log}");
    assert_eq!(lines[0]["kind"], "run");
    assert_eq!(lines[1]["kind"], "resume");
    assert_eq!(lines[0]["exit_code"], 4);
    assert_eq!(lines[1]["exit_code"], 0);
    assert!(lines[0]["wall_secs"].as_f64().unwrap() >= 0.0);
    assert_eq!(lines[0]["result"]["outcome"], "ask");
    assert_eq!(lines[1]["result"]["usage"]["input_tokens"], 150);

    // lakeija's side, summed; commands from the final transcript.
    assert_eq!(record.lakeija_invocations, 2);
    assert_eq!(record.lakeija_refused, 0);
    assert_eq!(record.lakeija_successful, 1);
    assert_eq!(record.lakeija_last_outcome, "done");
    assert_eq!(record.turns, 3);
    assert_eq!((record.input_tokens, record.output_tokens), (250, 30));
    assert!(record.wall_time_secs > 0.0);
    assert_eq!((record.commands, record.failed_commands), (3, 1));
    assert!(!record.parent_changed_files, "{record:?}");
    let kept = std::fs::read_to_string(
        out.path()
            .join("transcripts/a-task.parent.1.lakeija.1.jsonl"),
    )
    .unwrap();
    assert_eq!(
        kept,
        messages(&[("ls", 0), ("cat nope", 1), ("echo x > x.txt", 0)])
    );
    assert!(
        !out.path()
            .join("transcripts/a-task.parent.1.lakeija.2.jsonl")
            .exists()
    );
    assert!(
        out.path()
            .join("transcripts/a-task.parent.1.parent.jsonl")
            .exists()
    );
}

/// Every file under `dir`.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[tokio::test]
async fn a_call_over_the_limit_exits_5_and_does_not_start_lakeija() {
    let body = format!(
        "{}{}",
        delegate("first", "run --dir . one"),
        delegate("second", "run --dir . two")
    );
    let fake = Fake::new(&body, SUCCESS);
    let lakeija = FakeLakeija::new();
    lakeija.call(1, &lakeija_result("done", 1, 10, 1), &messages(&[]), "");
    lakeija.call(2, &lakeija_result("done", 1, 10, 1), &messages(&[]), "");
    let (record, _out) = parent_attempt(&fake, &lakeija, |plan| {
        plan.parent.max_delegations = 1;
    })
    .await;
    assert_eq!(lakeija.calls(), 1);
    assert_eq!(fake.rec("first.code").trim(), "0");
    assert_eq!(fake.rec("second.code").trim(), "5");
    let refusal: Value = serde_json::from_str(fake.rec("second.out").trim()).unwrap();
    assert_eq!(refusal["outcome"], "budget_exhausted");
    let reason = refusal["reason"].as_str().unwrap();
    assert!(reason.contains("limit") && reason.contains('1'), "{reason}");
    assert_eq!(record.lakeija_invocations, 1);
    assert_eq!(record.lakeija_refused, 1);
    assert_eq!((record.input_tokens, record.turns), (10, 1));
}

#[tokio::test]
async fn other_subcommands_and_paths_outside_the_copy_exit_2() {
    let body = [
        delegate("list", "sessions list"),
        delegate("bare", ""),
        delegate("root", "run --dir / hi"),
        delegate("up", "run --dir=.. hi"),
        delegate("brief", "run --dir . --brief ../state/delegate.env"),
        delegate("message", "resume s1 --message /etc/passwd"),
        "(cd .. && lakeija run hi > /dev/null 2>&1; echo $? > \"$REC/cwd.code\")\n".to_owned(),
    ]
    .concat();
    let fake = Fake::new(&body, SUCCESS);
    let lakeija = FakeLakeija::new();
    let (record, _out) = parent_attempt(&fake, &lakeija, |_| {}).await;
    for name in ["list", "bare", "root", "up", "brief", "message", "cwd"] {
        assert_eq!(fake.rec(&format!("{name}.code")).trim(), "2", "{name}");
    }
    assert!(
        fake.rec("list.err").contains("run"),
        "{}",
        fake.rec("list.err")
    );
    assert!(
        fake.rec("root.err").contains("--dir"),
        "{}",
        fake.rec("root.err")
    );
    assert_eq!(lakeija.calls(), 0);
    assert_eq!(record.lakeija_invocations, 0);
}

#[tokio::test]
async fn patch_calls_are_counted_from_the_transcripts() {
    let fake = Fake::new(&delegate("first", "run --dir . fix it"), SUCCESS);
    let lakeija = FakeLakeija::new();
    lakeija.call(
        1,
        &lakeija_result("done", 3, 10, 1),
        &messages(&[
            ("apply-patch <<'EOF'\nnonsense\nEOF", 1),
            ("git apply fix.diff", 0),
            ("echo apply-patch", 0),
        ]),
        "",
    );
    let (record, out) = parent_attempt(&fake, &lakeija, |_| {}).await;
    assert_eq!((record.patch_calls, record.patch_failures), (2, 1));
    assert_eq!((record.patch_recoveries, record.patch_fuzzy), (0, 0));
    assert!(record.patch_formats.is_empty() && record.patches.is_empty());
    let md = std::fs::read_to_string(out.path().join("summary.md")).unwrap();
    let row = md
        .lines()
        .find(|line| line.starts_with("| small | parent |"))
        .unwrap_or_else(|| panic!("no totals row: {md}"));
    // patch calls, failures, recoveries, fuzzy hunks
    assert!(row.contains("| 2 | 1 (50%) | - | - |"), "{row}");
}

#[tokio::test]
async fn a_parent_that_writes_the_solution_itself_is_marked() {
    let body = format!(
        "{}echo solved > solution.py\n",
        delegate("first", "run --dir . do it")
    );
    let canned = SUCCESS.to_owned();
    let fake = Fake::new(&body, &canned);
    let lakeija = FakeLakeija::new();
    lakeija.call(1, &lakeija_result("failed", 1, 10, 1), &messages(&[]), "");
    let (record, _out) = parent_attempt(&fake, &lakeija, |_| {}).await;
    assert_eq!(record.lakeija_invocations, 1);
    assert_eq!(record.lakeija_successful, 0);
    assert!(record.parent_changed_files, "{record:?}");
    assert_eq!(record.parent_permission_denials, 1);
}

#[tokio::test]
async fn a_change_made_only_by_lakeija_is_not_the_parents() {
    let fake = Fake::new(&delegate("first", "run --dir . do it"), SUCCESS);
    let lakeija = FakeLakeija::new();
    lakeija.call(
        1,
        &lakeija_result("done", 1, 10, 1),
        &messages(&[]),
        "echo solved > solution.py\n",
    );
    let (record, _out) = parent_attempt(&fake, &lakeija, |_| {}).await;
    let root = kept_root(&record);
    assert_eq!(
        std::fs::read_to_string(root.join("work/solution.py")).unwrap(),
        "solved\n"
    );
    assert_eq!(record.lakeija_successful, 1);
    assert!(!record.parent_changed_files, "{record:?}");
}

#[tokio::test]
async fn without_a_delegation_a_change_is_the_parents() {
    let fake = Fake::new("echo solved > solution.py\n", SUCCESS);
    let lakeija = FakeLakeija::new();
    let (record, _out) = parent_attempt(&fake, &lakeija, |_| {}).await;
    assert_eq!(record.lakeija_invocations, 0);
    assert!(record.parent_changed_files, "{record:?}");
    assert_eq!(record.lakeija_last_outcome, "");
}

#[tokio::test]
async fn a_missing_lakeija_exits_2_before_any_setup() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    let trace = tasks.path().join("trace");
    std::fs::write(
        tasks.path().join("a-task/setup.sh"),
        format!("touch '{}'\n", trace.display()),
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let results = out.path().join("run");
    let fake = Fake::new("", SUCCESS);
    let (code, _, err) = cli(
        &[
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "parent",
            "--claude-bin",
            fake.bin().to_str().unwrap(),
            "--lakeija-bin",
            "/no/such/lakeija",
            "--out",
            results.to_str().unwrap(),
        ],
        env_with_model(),
    )
    .await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("/no/such/lakeija"), "{err}");
    assert!(!trace.exists(), "a task was set up");
    assert!(!fake.ran());
    assert!(!results.join("results.jsonl").exists());
}

/// The real program, so that `bin/lakeija` and `bin/test-python` run it and
/// not this test binary.
#[test]
fn a_parent_run_names_the_parent_model_the_cli_and_the_limit() {
    let tasks = tempfile::tempdir().unwrap();
    tasks_with_one(tasks.path());
    let out = tempfile::tempdir().unwrap();
    let fake = Fake::new(&delegate("first", "run --dir . do it"), SUCCESS);
    let lakeija = FakeLakeija::new();
    lakeija.call(1, &lakeija_result("done", 2, 500, 50), &messages(&[]), "");
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_lakeija-evals"))
        .args([
            "run",
            "--tasks",
            tasks.path().to_str().unwrap(),
            "--arm",
            "parent",
            "--repeat",
            "1",
            "--parent-model",
            "sonnet",
            "--max-delegations",
            "3",
            "--claude-bin",
            fake.bin().to_str().unwrap(),
            "--lakeija-bin",
            lakeija.bin().to_str().unwrap(),
            "--out",
            out.path().to_str().unwrap(),
        ])
        .env_clear()
        .envs(env_with_model())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{err}");
    assert_eq!(lakeija.calls(), 1, "{err}");
    let md = std::fs::read_to_string(out.path().join("summary.md")).unwrap();
    assert!(md.contains("Parent model: sonnet"), "{md}");
    assert!(md.contains("9.9.9 (Claude Code)"), "{md}");
    assert!(md.contains("delegation limit: 3"), "{md}");
    assert!(md.contains("small | parent"), "{md}");
    assert!(md.contains("| lakeija | 500 | 500 | 500 |"), "{md}");
    for name in ["summary.md", "summary.json", "results.jsonl", "run.json"] {
        let text = std::fs::read_to_string(out.path().join(name)).unwrap();
        assert!(
            !text.contains("sk-test") && !text.contains("fake-endpoint"),
            "{name}"
        );
    }
}

#[tokio::test]
async fn the_shim_passes_stdin_and_stderr_through() {
    let body = "echo 'the brief from stdin' | lakeija run --dir . --brief - > \"$REC/first.out\" 2> \"$REC/first.err\"\n";
    let fake = Fake::new(body, SUCCESS);
    let lakeija = FakeLakeija::new();
    lakeija.call(
        1,
        &lakeija_result("done", 1, 1, 1),
        &messages(&[]),
        "cat > \"$D/stdin.1\"\necho 'progress on stderr' >&2\n",
    );
    let (record, _out) = parent_attempt(&fake, &lakeija, |_| {}).await;
    assert_eq!(record.lakeija_invocations, 1, "{record:?}");
    assert_eq!(lakeija.rec("stdin.1"), "the brief from stdin\n");
    assert!(fake.rec("first.err").contains("progress on stderr"));
    assert!(fake.rec("first.out").contains("\"outcome\":\"done\""));
}
