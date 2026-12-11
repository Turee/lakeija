//! The `evals` specs of the baseline arm in whole attempts: `run_suite` in
//! both arms with scripted models, and the jail failing in one attempt.

mod common;

use std::sync::Arc;

use common::{Scripts, bash, env_with_model, fixtures, solve, write_task};
use lakeija_agent::model::Message;
use lakeija_evals::{Arm, Plan, Record, load_tasks, run_suite};

fn plan(tasks_dir: &std::path::Path, names: &[&str], arms: Vec<Arm>) -> Plan {
    let tasks = load_tasks(tasks_dir)
        .unwrap()
        .into_iter()
        .filter(|task| names.contains(&task.name.as_str()))
        .collect();
    let mut plan = Plan::new(tasks, arms);
    plan.env = env_with_model();
    plan
}

async fn run(plan: Plan, scripts: &Arc<Scripts>, out: &std::path::Path) -> Vec<Record> {
    run_suite(Arc::new(plan), scripts.clone(), out, |_| {})
        .await
        .unwrap()
}

fn transcript(out: &std::path::Path, name: &str) -> Vec<Message> {
    std::fs::read_to_string(out.join("transcripts").join(name))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// `text` with every `lakeija-eval-XXXXXX` directory name made the same.
fn without_temp_names(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("lakeija-eval-") {
        out.push_str(&rest[..at]);
        out.push_str("lakeija-eval-*");
        rest = &rest[at + "lakeija-eval-".len()..];
        rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    }
    out.push_str(rest);
    out
}

#[tokio::test]
async fn both_arms_pass_and_differ_only_in_arm_timings_and_the_description() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let names = ["a-task", "b-task", "ask-task", "git-task"];
    let records = run(
        plan(&fixtures(), &names, vec![Arm::Lakeija, Arm::Baseline]),
        &scripts,
        out.path(),
    )
    .await;
    assert_eq!(records.len(), 8);
    for pair in records.chunks(2) {
        let (lakeija, baseline) = (&pair[0], &pair[1]);
        assert!(lakeija.pass && baseline.pass, "{lakeija:?}\n{baseline:?}");
        assert_eq!(
            (lakeija.arm.clone(), baseline.arm.clone()),
            (Arm::Lakeija, Arm::Baseline)
        );
        let mut same = baseline.clone();
        same.arm = Arm::Lakeija;
        same.wall_time_secs = lakeija.wall_time_secs;
        same.check_output = without_temp_names(&same.check_output);
        let mut expected = lakeija.clone();
        expected.check_output = without_temp_names(&expected.check_output);
        assert_eq!(same, expected);

        let name = |arm: &str| format!("{}.{arm}.1.jsonl", lakeija.task);
        let (mut one, two) = (
            transcript(out.path(), &name("lakeija")),
            transcript(out.path(), &name("baseline")),
        );
        let (Message::System(virtual_prompt), Message::System(real_prompt)) = (&one[0], &two[0])
        else {
            panic!("no system prompts");
        };
        assert!(virtual_prompt.contains("a virtual bash"));
        assert!(real_prompt.contains("a real bash in a sandbox, with no network"));
        one[0] = two[0].clone();
        assert_eq!(one, two, "{}", lakeija.task);
    }
}

#[tokio::test]
async fn same_commands_in_both_arms() {
    let root = tempfile::tempdir().unwrap();
    write_task(
        root.path(),
        "add-file",
        &[
            ("task.json", "{}"),
            ("brief.md", "Add hello.txt."),
            ("check.sh", "test \"$(cat docs/hello.txt)\" = hello"),
            ("solution.sh", "mkdir -p docs; echo hello > docs/hello.txt"),
        ],
    );
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![
            bash(
                "apply-patch <<'EOF'\n*** Begin Patch\n*** Add File: docs/hello.txt\n+hello\n*** End Patch\nEOF",
            ),
            bash("finish done added"),
        ]
    });
    let mut plan = plan(
        root.path(),
        &["add-file"],
        vec![Arm::Lakeija, Arm::Baseline],
    );
    plan.keep = true;
    let records = run(plan, &scripts, out.path()).await;
    for record in &records {
        assert!(record.pass, "{record:?}");
        assert_eq!((record.patch_calls, record.patch_failures), (1, 0));
        let kept = record.kept.clone().unwrap();
        assert_eq!(
            std::fs::read_to_string(kept.join("work/docs/hello.txt")).unwrap(),
            "hello\n"
        );
        std::fs::remove_dir_all(kept).unwrap();
    }
}

#[tokio::test]
async fn git_log_through_the_bridge_prints_the_setups_commits() {
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |_, _, _| {
        vec![
            bash("git log --oneline"),
            bash("echo x > out.txt; finish done ok"),
        ]
    });
    let records = run(
        plan(&fixtures(), &["git-task"], vec![Arm::Baseline]),
        &scripts,
        out.path(),
    )
    .await;
    assert!(records[0].pass, "{:?}", records[0]);
    let messages = transcript(out.path(), "git-task.baseline.1.jsonl");
    let Some(Message::Tool { content, .. }) = messages.get(3) else {
        panic!("{messages:?}");
    };
    let subjects: Vec<&str> = content
        .lines()
        .filter(|line| !line.starts_with("[exit"))
        .filter_map(|line| line.split_once(' ').map(|(_, subject)| subject))
        .collect();
    assert_eq!(subjects, ["three", "two", "one"], "{content}");
}

#[tokio::test]
async fn a_jail_that_fails_in_one_attempt_is_a_harness_error() {
    let (_bin, path) = common::failing_bwrap();
    let out = tempfile::tempdir().unwrap();
    let scripts = Scripts::new("small", |task, _, _| solve(task));
    let mut plan = plan(&fixtures(), &["a-task"], vec![Arm::Lakeija, Arm::Baseline]);
    plan.env
        .insert("PATH".into(), path.to_string_lossy().into_owned());
    let records = run(plan, &scripts, out.path()).await;
    assert!(
        records[0].pass,
        "the lakeija arm needs no jail: {:?}",
        records[0]
    );
    let baseline = &records[1];
    assert!(baseline.is_harness_error(), "{baseline:?}");
    assert!(baseline.reason.contains("uid map"), "{}", baseline.reason);
    assert_eq!(
        scripts.requests_of("a-task", 1),
        1,
        "only the lakeija arm asked"
    );
}
