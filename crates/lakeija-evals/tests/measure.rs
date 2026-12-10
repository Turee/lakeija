//! The `evals` specs about what an attempt measures, the summary files of a
//! run, and `lakeija-evals report`.

mod common;

use std::sync::Arc;

use common::{Scripts, bash, env_with_model, fixtures, solve};
use lakeija_evals::cli::run_cli;
use lakeija_evals::summary::{HostEntry, HostTools, RunInfo, Summary};
use lakeija_evals::{Arm, ModelSource, Plan, Record, load_tasks, run_suite};
use serde_json::Value;

fn plan(names: &[&str], repeat: u32) -> Plan {
    let tasks = load_tasks(&fixtures())
        .unwrap()
        .into_iter()
        .filter(|task| names.contains(&task.name.as_str()))
        .collect();
    let mut plan = Plan::new(tasks, vec![Arm::Lakeija]);
    plan.repeat = repeat;
    plan.env = env_with_model();
    plan
}

async fn run(plan: Plan, scripts: &Arc<Scripts>, out: &std::path::Path) -> Vec<Record> {
    run_suite(Arc::new(plan), scripts.clone(), out, |_| {})
        .await
        .unwrap()
}

#[tokio::test]
async fn not_found_commands_are_counted() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![bash("nosuchcmd x"), bash("true"), bash("finish done ok")]
    });
    let records = run(plan(&["a-task"], 1), &scripts, out.path()).await;
    let record = &records[0];
    assert_eq!(
        (record.commands, record.failed_commands, record.not_found),
        (3, 1, 1),
        "{record:?}"
    );
    assert_eq!(record.failures.len(), 1);
    assert_eq!(record.failures[0].command, "nosuchcmd");
    assert!(
        record.failures[0].stderr.contains("not found"),
        "{:?}",
        record.failures
    );
    // The measures are in the results line too.
    let line = std::fs::read_to_string(out.path().join("results.jsonl")).unwrap();
    let json: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(json["not_found"], 1);
    assert_eq!(json["failures"][0]["command"], "nosuchcmd");
}

const BAD: &str = "apply-patch <<'EOF'\n*** Begin Patch\n*** Update File: notes.txt\n@@\n-not in the file\n+x\n*** End Patch\nEOF";
const GOOD: &str = "apply-patch <<'EOF'\n*** Begin Patch\n*** Update File: notes.txt\n@@\n-todo\n+done\n*** End Patch\nEOF";

#[tokio::test]
async fn a_failed_patch_then_a_good_one_is_recovered() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![bash(BAD), bash(GOOD), bash("finish done ok")]
    });
    let records = run(plan(&["a-task"], 1), &scripts, out.path()).await;
    let record = &records[0];
    assert_eq!(
        (
            record.patch_calls,
            record.patch_failures,
            record.patch_recoveries
        ),
        (2, 1, 1),
        "{record:?}"
    );
    assert_eq!(record.patch_failure_lines.len(), 1);
    assert!(!record.patch_failure_lines[0].is_empty());
}

#[tokio::test]
async fn a_patch_through_the_other_name_is_recorded_too() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![
            bash(&GOOD.replace("apply-patch", "apply_patch")),
            bash("finish done ok"),
        ]
    });
    let records = run(plan(&["a-task"], 1), &scripts, out.path()).await;
    assert_eq!(
        (records[0].patch_calls, records[0].patch_failures),
        (1, 0),
        "{:?}",
        records[0]
    );
}

const DIFF: &str =
    "git apply <<'EOF'\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-todo\n+done\n\nEOF";

fn via(record: &Record) -> Vec<(&str, &str, i32)> {
    record
        .patches
        .iter()
        .map(|p| (p.format.as_str(), p.via.as_str(), p.exit_code))
        .collect()
}

#[tokio::test]
async fn formats_and_names_are_told_apart() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![bash(BAD), bash(DIFF), bash("finish done ok")]
    });
    let records = run(plan(&["a-task"], 1), &scripts, out.path()).await;
    let record = &records[0];
    assert_eq!(
        (
            record.patch_calls,
            record.patch_failures,
            record.patch_recoveries
        ),
        (2, 1, 1),
        "{record:?}"
    );
    assert_eq!(
        via(record),
        [("envelope", "apply-patch", 1), ("git-diff", "git apply", 0)]
    );
    let envelope = &record.patch_formats["envelope"];
    assert_eq!((envelope.calls, envelope.failures), (1, 1));
    let git = &record.patch_formats["git-diff"];
    assert_eq!((git.calls, git.failures), (1, 0));
    let line = std::fs::read_to_string(out.path().join("results.jsonl")).unwrap();
    let json: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(json["patch_formats"]["envelope"]["failures"], 1);
}

#[tokio::test]
async fn git_apply_in_the_baseline_arm_is_recorded_through_the_bridge() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| vec![bash(DIFF), bash("finish done ok")]);
    let mut plan = plan(&["a-task"], 1);
    plan.arms = vec![Arm::Baseline];
    let records = run(plan, &scripts, out.path()).await;
    let record = &records[0];
    assert_eq!(record.patch_calls, 1, "{record:?}");
    assert_eq!(via(record), [("git-diff", "git apply", 0)]);
}

/// A diff against `f.txt` with one context line that is not in the file.
const OFF: &str = "--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@\n a\n invented\n-b\n+B\n c\n";

#[tokio::test]
async fn fuzzy_hunks_are_counted_for_both_commands() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![
            bash("printf 'a\\nb\\nc\\n' > f.txt"),
            bash(&format!("apply-patch <<'EOF'\n{OFF}EOF")),
            bash("printf 'a\\nb\\nc\\n' > f.txt"),
            bash(&format!("git apply <<'EOF'\n{OFF}EOF")),
            bash("finish done ok"),
        ]
    });
    let records = run(plan(&["a-task"], 1), &scripts, out.path()).await;
    let record = &records[0];
    assert_eq!(record.patch_calls, 2, "{record:?}");
    assert_eq!(record.patch_failures, 0, "{record:?}");
    assert_eq!(record.patch_fuzzy, 2, "{record:?}");
    assert_eq!(
        record
            .patches
            .iter()
            .map(|p| (p.via.as_str(), p.fuzzy))
            .collect::<Vec<_>>(),
        [("apply-patch", 1), ("git apply", 1)]
    );
    assert_eq!(record.patch_formats["git-diff"].fuzzy, 2);
}

#[tokio::test]
async fn the_run_writes_its_summary_without_the_key_or_the_endpoint() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    run(plan(&["a-task", "b-task"], 2), &scripts, out.path()).await;
    let json = std::fs::read_to_string(out.path().join("summary.json")).unwrap();
    let md = std::fs::read_to_string(out.path().join("summary.md")).unwrap();
    let parsed: Summary = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.made_with.models, vec!["small".to_owned()]);
    assert_eq!(parsed.made_with.repeats["a-task"], 2);
    assert!(
        md.contains("Models: small") && md.contains("Host tools (this run): "),
        "{md}"
    );
    for file in [&json, &md] {
        assert!(!file.contains("sk-test-123"), "{file}");
        assert!(!file.contains("fake-endpoint.invalid"), "{file}");
    }
}

async fn report(args: &[&str]) -> (u8, String, String) {
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let build = |_: &lakeija_config::ModelSettings| -> Result<Arc<dyn ModelSource>, String> {
        Err("no model in report".into())
    };
    let code = run_cli(&args, &Default::default(), &build, &mut out, &mut err).await;
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn results_dir(lines: &[Record], extra: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut text: String = lines
        .iter()
        .map(|r| serde_json::to_string(r).unwrap() + "\n")
        .collect();
    text.push_str(extra);
    std::fs::write(dir.path().join("results.jsonl"), text).unwrap();
    dir
}

async fn one(model: &str, arm: Arm, pass: bool) -> Record {
    // A real record from a run, then relabelled: hand-writing every field
    // would break with each new one.
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new(model, |task, _, _| solve(task));
    let mut record = run(plan(&["a-task"], 1), &scripts, out.path())
        .await
        .remove(0);
    record.arm = arm;
    record.pass = pass;
    record
}

#[tokio::test]
async fn two_models_land_in_one_table() {
    let small = results_dir(&[one("small", Arm::Lakeija, true).await], "");
    let large = results_dir(
        &[
            one("large", Arm::Lakeija, true).await,
            one("large", Arm::Baseline, false).await,
        ],
        "",
    );
    let into = tempfile::tempdir().unwrap();
    let (code, stdout, err) = report(&[
        "report",
        small.path().to_str().unwrap(),
        large.path().to_str().unwrap(),
        "--out",
        into.path().join("merged").to_str().unwrap(),
    ])
    .await;
    assert_eq!(code, 0, "{err}");
    for column in ["small / lakeija", "large / lakeija", "large / baseline"] {
        assert!(stdout.contains(column), "{column} missing in\n{stdout}");
    }
    let written = std::fs::read_to_string(into.path().join("merged/summary.md")).unwrap();
    assert_eq!(written, stdout);
    assert!(into.path().join("merged/summary.json").exists());
}

#[tokio::test]
async fn report_lists_each_directorys_host_tools() {
    let fake = results_dir(&[one("small", Arm::Lakeija, true).await], "");
    RunInfo {
        host: HostTools {
            bash: "GNU bash, version 0.0.1-fake".into(),
            python3: false,
            perl: true,
            bwrap: "bubblewrap 9.9".into(),
        },
        arms: vec![Arm::Lakeija],
        model: "small".into(),
        repeat: 1,
        parent: None,
    }
    .write(fake.path())
    .unwrap();
    let old = results_dir(&[one("large", Arm::Lakeija, true).await], "");
    let (code, stdout, err) = report(&[
        "report",
        fake.path().to_str().unwrap(),
        old.path().to_str().unwrap(),
    ])
    .await;
    assert_eq!(code, 0, "{err}");
    assert!(stdout.contains("GNU bash, version 0.0.1-fake"), "{stdout}");
    assert!(stdout.contains("bubblewrap 9.9"), "{stdout}");
    assert!(
        stdout.contains(&format!("Host tools ({}): unknown", old.path().display())),
        "{stdout}"
    );
}

#[tokio::test]
async fn a_run_records_what_it_was_made_with() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    run(plan(&["a-task"], 2), &scripts, out.path()).await;
    let info = RunInfo::read(out.path()).unwrap();
    assert_eq!((info.model.as_str(), info.repeat), ("small", 2));
    assert_eq!(info.arms, vec![Arm::Lakeija]);
    let text = std::fs::read_to_string(out.path().join("run.json")).unwrap();
    assert!(!text.contains("sk-test-123") && !text.contains("fake-endpoint"));
}

#[tokio::test]
async fn a_torn_last_line_is_skipped_and_said() {
    let first = one("small", Arm::Lakeija, true).await;
    let mut second = one("small", Arm::Lakeija, false).await;
    second.attempt = 2;
    let dir = results_dir(&[first, second], "{\"task\":\"a-task\",\"ar");
    let (code, stdout, err) = report(&["report", dir.path().to_str().unwrap()]).await;
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("skipped 1 unreadable line"), "{err}");
    assert!(stdout.contains("Skipped 1 unreadable line"), "{stdout}");
    assert!(stdout.contains("50% (1/2)"), "{stdout}");
}

#[tokio::test]
async fn report_counts_the_last_record_of_an_attempt() {
    let mut broken = one("small", Arm::Lakeija, false).await;
    broken.outcome = "harness_error".into();
    let again = one("small", Arm::Lakeija, true).await;
    let dir = results_dir(&[broken, again], "");
    let (code, stdout, err) = report(&["report", dir.path().to_str().unwrap()]).await;
    assert_eq!(code, 0, "{err}");
    assert!(stdout.contains("100% (1/1)"), "{stdout}");
    assert!(stdout.contains("| 0 |\n"), "{stdout}");
}

#[tokio::test]
async fn report_without_results_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let (code, _, err) = report(&["report", dir.path().to_str().unwrap()]).await;
    assert_eq!(code, 2);
    assert!(err.contains("results.jsonl"), "{err}");
}

/// A record by hand, for the snapshot: two tasks, one model, one arm.
fn handmade(task: &str, n: u32, pass: bool, patch: (u32, u32, u32), not_found: u32) -> Record {
    let json = serde_json::json!({
        "task": task, "arm": "lakeija", "attempt": n, "model": "small",
        "outcome": "done", "reason": "ok", "expect": "done", "pass": pass,
        "check_output": "", "turns": 4, "input_tokens": 1000, "output_tokens": 200,
        "wall_time_secs": 2.5, "commands": 5, "failed_commands": 1, "not_found": not_found,
        "failures": [{"command": "rev", "stderr": "rev: command not found"}],
        "patch_calls": patch.0, "patch_failures": patch.1, "patch_recoveries": patch.2,
        "patch_failure_lines": []
    });
    serde_json::from_value(json).unwrap()
}

#[test]
fn summary_md_is_pinned() {
    let records = vec![
        handmade("fix-it", 1, true, (2, 1, 1), 1),
        handmade("fix-it", 2, false, (1, 0, 0), 0),
        handmade("write-it", 1, true, (0, 0, 0), 0),
        handmade("write-it", 2, true, (0, 0, 0), 1),
    ];
    let host = vec![HostEntry {
        source: "this run".into(),
        tools: Some(HostTools {
            bash: "GNU bash, version 5.2.37(1)-release".into(),
            python3: true,
            perl: false,
            bwrap: "bubblewrap 0.11.0".into(),
        }),
        parent: None,
    }];
    let md = Summary::build(&records, host).to_markdown();
    let expected = include_str!("snapshots/summary.md");
    assert_eq!(md, expected, "--- got ---\n{md}");
}
