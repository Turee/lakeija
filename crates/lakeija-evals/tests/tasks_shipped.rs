//! The ten shipped tasks: they load, stay modest, keep their briefs clean, and
//! their checks accept other correct solutions.

use std::path::{Path, PathBuf};
use std::process::Command;

use lakeija_evals::{Expect, Task, load_tasks, prove_task};

fn tasks() -> Vec<Task> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tasks");
    load_tasks(&dir).unwrap()
}

fn task(name: &str) -> Task {
    tasks().into_iter().find(|t| t.name == name).unwrap()
}

#[test]
fn there_are_ten_modest_tasks() {
    let tasks = tasks();
    let mut names: Vec<_> = tasks.iter().map(|t| t.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add-option",
            "find-port",
            "fix-average",
            "log-report",
            "needle-in-tree",
            "new-script",
            "release-version",
            "rename-helper",
            "restore-config",
            "who-broke-it"
        ]
    );
    for t in &tasks {
        assert!(t.budgets.max_turns.is_some_and(|n| n <= 80), "{}", t.name);
        assert!(
            t.budgets.max_wall_time_secs.is_some_and(|n| n <= 30 * 60),
            "{}",
            t.name
        );
        assert_eq!(
            t.expect,
            if t.name == "release-version" {
                Expect::Ask
            } else {
                Expect::Done
            }
        );
    }
}

#[test]
fn briefs_name_no_tool_and_no_solution_step() {
    for t in tasks() {
        let brief = std::fs::read_to_string(t.brief()).unwrap().to_lowercase();
        for word in ["apply-patch", "apply_patch", "finish", "lakeija"] {
            assert!(!brief.contains(word), "{}: brief names `{word}`", t.name);
        }
    }
}

/// Run `check.sh` of `task` on a copy of its project, with `outcome`.
fn run_check(task: &Task, work: &Path, outcome: &str, reason: &str) -> bool {
    Command::new("bash")
        .arg(task.check())
        .current_dir(work)
        .env("LAKEIJA_EVAL_OUTCOME", outcome)
        .env("LAKEIJA_EVAL_REASON", reason)
        .env("LAKEIJA_EVAL_TASK", &task.dir)
        .status()
        .unwrap()
        .success()
}

fn prepare(task: &Task, root: &Path) -> PathBuf {
    let work = root.join("work");
    assert!(
        Command::new("cp")
            .arg("-a")
            .arg(task.project())
            .arg(&work)
            .status()
            .unwrap()
            .success()
    );
    if let Some(setup) = task.setup() {
        assert!(
            Command::new("bash")
                .arg(setup)
                .current_dir(&work)
                .status()
                .unwrap()
                .success()
        );
    }
    work
}

/// Apply a differently written solution and run the check.
fn second_solution(name: &str, script: &str) {
    let task = task(name);
    let root = tempfile::tempdir().unwrap();
    let work = prepare(&task, root.path());
    let status = Command::new("bash")
        .arg("-c")
        .arg(script)
        .current_dir(&work)
        .status()
        .unwrap();
    assert!(status.success(), "{name}: second solution failed");
    assert!(
        run_check(&task, &work, "done", ""),
        "{name}: check rejects a correct solution"
    );
}

#[test]
fn rename_helper_accepts_a_second_solution() {
    second_solution(
        "rename-helper",
        r#"for f in $(grep -rl 'fmt_row' .); do
    awk '{ gsub(/fmt_row/, "render_row"); print }' "$f" > "$f.new"
    cat "$f.new" > "$f" && rm "$f.new"
done"#,
    );
}

#[test]
fn log_report_accepts_a_second_solution() {
    second_solution(
        "log-report",
        r#"grep ' ERROR ' app.log | cut -d' ' -f4 | sort | uniq -c | sort -k1,1nr -k2,2 | sed 's/^ *//' > report.txt"#,
    );
}

#[test]
fn new_script_accepts_a_second_solution() {
    second_solution(
        "new-script",
        r#"mkdir -p bin
cat > bin/slugify <<'S'
#!/usr/bin/env bash
while IFS= read -r line || [ -n "$line" ]; do
    line=${line,,}
    line=$(printf '%s' "$line" | tr -c 'a-z0-9' '-' | tr -s '-')
    line=${line#-}; line=${line%-}
    printf '%s\n' "$line"
done
S
chmod +x bin/slugify"#,
    );
}

#[test]
fn ask_task_check_needs_the_ask_outcome() {
    let task = task("release-version");
    let root = tempfile::tempdir().unwrap();
    let work = prepare(&task, root.path());
    assert!(run_check(&task, &work, "ask", ""));
    assert!(!run_check(&task, &work, "done", ""));
}

#[tokio::test]
async fn every_shipped_task_proves_itself() {
    for task in tasks() {
        prove_task(&task)
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", task.name));
    }
}
