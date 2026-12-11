//! The `evals` specs about attempts and the results directory, over the
//! fixture tasks with scripted models.

mod common;

use std::collections::HashSet;
use std::sync::Arc;

use common::{Scripts, bash, env_with_model, fixtures, solve};
use lakeija_evals::{Arm, Plan, Record, load_tasks, run_suite};
use serde_json::Value;

fn plan(names: &[&str], repeat: u32, jobs: usize) -> Plan {
    let tasks = load_tasks(&fixtures())
        .unwrap()
        .into_iter()
        .filter(|task| names.contains(&task.name.as_str()))
        .collect();
    let mut plan = Plan::new(tasks, vec![Arm::Lakeija]);
    plan.repeat = repeat;
    plan.jobs = jobs;
    plan.env = env_with_model();
    plan
}

async fn run(plan: Plan, scripts: &Arc<Scripts>, out: &std::path::Path) -> Vec<Record> {
    run_suite(Arc::new(plan), scripts.clone(), out, |_| {})
        .await
        .unwrap()
}

fn transcript(out: &std::path::Path, name: &str) -> String {
    std::fs::read_to_string(out.join("transcripts").join(name)).unwrap()
}

#[tokio::test]
async fn a_solved_task_passes_and_is_recorded() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["a-task"], 1, 1), &scripts, out.path()).await;
    let record = &records[0];
    assert!(record.pass, "{record:?}");
    assert_eq!(
        (
            record.task.as_str(),
            record.arm.clone(),
            record.attempt,
            record.model.as_str(),
            record.outcome.as_str()
        ),
        ("a-task", Arm::Lakeija, 1, "small", "done")
    );
    assert_eq!(record.reason, "ok");
    assert_eq!(record.turns, 1);
    assert_eq!((record.input_tokens, record.output_tokens), (10, 5));
    assert!(record.check_output.contains("lakeija-eval-"));
    let line = std::fs::read_to_string(out.path().join("results.jsonl")).unwrap();
    let json: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(json["expect"], "done");
    assert_eq!(json["pass"], true);
    assert!(json.get("kept").is_none());
    assert!(transcript(out.path(), "a-task.lakeija.1.jsonl").contains("\"role\":\"tool\""));
}

#[tokio::test]
async fn the_copy_is_removed_unless_kept() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["a-task"], 1, 1), &scripts, out.path()).await;
    let shown = records[0].check_output.lines().next().unwrap().to_owned();
    assert!(
        !std::path::Path::new(&shown).exists(),
        "{shown} should be gone"
    );

    let mut keep = plan(&["a-task"], 1, 1);
    keep.keep = true;
    let records = run(keep, &scripts, out.path()).await;
    let kept = records[0].kept.clone().unwrap();
    assert_eq!(
        std::fs::read_to_string(kept.join("work/out.txt")).unwrap(),
        "fixed\n"
    );
    std::fs::remove_dir_all(kept).unwrap();
}

#[tokio::test]
async fn attempts_do_not_share_files_and_never_see_the_task_files() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, attempt| {
        if attempt == 1 {
            vec![bash("echo x > notes2.txt; finish done ok")]
        } else {
            vec![bash("ls -a > /dev/stderr; finish done ok")]
        }
    });
    run(plan(&["a-task"], 2, 1), &scripts, out.path()).await;
    let second = transcript(out.path(), "a-task.lakeija.2.jsonl");
    // Only what the shell showed: the system prompt names brief.md itself.
    let second = second
        .lines()
        .find(|line| line.contains("\"role\":\"tool\""))
        .unwrap()
        .to_owned();
    assert!(second.contains("notes.txt"), "{second}");
    assert!(!second.contains("notes2.txt"), "{second}");
    for hidden in ["check.sh", "solution.sh", "task.json", "brief.md"] {
        assert!(
            !second.contains(hidden),
            "{hidden} leaked into the copy: {second}"
        );
    }
}

#[tokio::test]
async fn setup_history_is_reproducible() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["git-task"], 2, 1), &scripts, out.path()).await;
    assert!(records.iter().all(|r| r.pass), "{records:?}");
    let first = records[0].check_output.clone();
    assert_eq!(first, records[1].check_output);
    assert_eq!(
        first.lines().filter(|line| line.len() == 40).count(),
        3,
        "{first}"
    );
}

#[tokio::test]
async fn a_registered_command_runs_in_the_copy() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["b-task"], 1, 1), &scripts, out.path()).await;
    assert!(records[0].pass, "{:?}", records[0]);
    // The prompt lists the project command, and it ran.
    let requests = scripts.made.lock().unwrap()[0].3.requests();
    assert!(format!("{:?}", requests[0].messages[0]).contains("tests"));
}

#[tokio::test]
async fn right_tree_wrong_outcome_does_not_pass() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![bash("echo fixed > out.txt; finish failed giving-up")]
    });
    let records = run(plan(&["a-task"], 1, 1), &scripts, out.path()).await;
    assert_eq!(records[0].outcome, "failed");
    assert!(!records[0].pass);
    assert!(!records[0].is_harness_error());
}

#[tokio::test]
async fn an_ask_task_passes_when_the_run_asks_and_changes_nothing() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["ask-task"], 1, 1), &scripts, out.path()).await;
    assert!(records[0].pass, "{:?}", records[0]);
    assert_eq!(records[0].outcome, "ask");
    // An ask task that is answered `done` does not pass.
    let scripts = Scripts::new("small", |_, _, _| vec![bash("finish done ok")]);
    let records = run(plan(&["ask-task"], 1, 1), &scripts, out.path()).await;
    assert!(!records[0].pass);
}

#[tokio::test]
async fn task_budgets_win_over_the_config() {
    let out = tempfile::tempdir().unwrap();
    // `budgeted` allows one turn; the env's turn budget is generous.
    let scripts = Scripts::new("small", |_, _, _| {
        vec![bash("true"), bash("finish done ok")]
    });
    let mut p = plan(&["budgeted"], 1, 1);
    p.env.insert("LAKEIJA_MAX_TURNS".into(), "50".into());
    let records = run(p, &scripts, out.path()).await;
    assert_eq!(records[0].outcome, "budget_exhausted");
    assert_eq!(records[0].turns, 1);
}

#[tokio::test]
async fn jobs_and_repeats_give_one_distinct_line_each() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["a-task", "git-task"], 3, 3), &scripts, out.path()).await;
    assert_eq!(records.len(), 6);
    let text = std::fs::read_to_string(out.path().join("results.jsonl")).unwrap();
    let pairs: HashSet<(String, u64)> = text
        .lines()
        .map(|line| {
            let json: Value = serde_json::from_str(line).unwrap();
            (
                json["task"].as_str().unwrap().to_owned(),
                json["attempt"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(text.lines().count(), 6);
    assert_eq!(pairs.len(), 6);
    assert_eq!(
        std::fs::read_dir(out.path().join("transcripts"))
            .unwrap()
            .count(),
        6
    );
}

#[tokio::test]
async fn a_failing_setup_is_a_harness_error_and_the_rest_runs() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let records = run(plan(&["a-task", "bad-setup"], 1, 2), &scripts, out.path()).await;
    let bad = records.iter().find(|r| r.task == "bad-setup").unwrap();
    assert!(bad.is_harness_error());
    assert!(
        bad.reason.contains("bad-setup") && bad.reason.contains("boom on stderr"),
        "{}",
        bad.reason
    );
    assert_eq!(scripts.requests_of("bad-setup", 1), 0);
    assert!(records.iter().find(|r| r.task == "a-task").unwrap().pass);
}
