//! The `evals` specs "A task is a directory" and "Loading the task set".

mod common;

use common::{minimal, write_task};
use lakeija_evals::{Expect, TaskBudgets, load_task, load_tasks};

#[test]
fn a_minimal_task() {
    let root = tempfile::tempdir().unwrap();
    write_task(root.path(), "a-task", &minimal());
    let task = load_task(&root.path().join("a-task")).unwrap();
    assert_eq!(task.name, "a-task");
    assert_eq!(task.expect, Expect::Done);
    assert_eq!(task.budgets, TaskBudgets::default());
}

#[test]
fn budgets_and_ask_load() {
    let root = tempfile::tempdir().unwrap();
    write_task(
        root.path(),
        "t",
        &[
            (
                "task.json",
                r#"{"expect":"ask","budgets":{"max_turns":7,"command_timeout_secs":3}}"#,
            ),
            ("brief.md", "x"),
            ("check.sh", "true"),
        ],
    );
    let task = load_task(&root.path().join("t")).unwrap();
    assert_eq!(task.expect, Expect::Ask);
    assert_eq!(task.budgets.max_turns, Some(7));
    assert_eq!(task.budgets.command_timeout_secs, Some(3));
}

#[test]
fn tasks_load_in_name_order() {
    let root = tempfile::tempdir().unwrap();
    write_task(root.path(), "b-task", &minimal());
    write_task(root.path(), "a-task", &minimal());
    std::fs::write(root.path().join("README.md"), "not a task").unwrap();
    let names: Vec<String> = load_tasks(root.path())
        .unwrap()
        .into_iter()
        .map(|task| task.name)
        .collect();
    assert_eq!(names, ["a-task", "b-task"]);
}

#[test]
fn a_malformed_task_is_named() {
    let root = tempfile::tempdir().unwrap();
    write_task(root.path(), "ok", &minimal());
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a str);
    let cases: [Case; 5] = [
        (
            "unknown-key",
            vec![
                ("task.json", r#"{"expected":"done"}"#),
                ("brief.md", "x"),
                ("check.sh", "t"),
                ("solution.sh", "t"),
            ],
            "expected",
        ),
        (
            "bad-budget-key",
            vec![
                ("task.json", r#"{"budgets":{"turns":1}}"#),
                ("brief.md", "x"),
                ("check.sh", "t"),
                ("solution.sh", "t"),
            ],
            "turns",
        ),
        (
            "unparsable",
            vec![
                ("task.json", "{"),
                ("brief.md", "x"),
                ("check.sh", "t"),
                ("solution.sh", "t"),
            ],
            "task.json",
        ),
        (
            "no-brief",
            vec![("task.json", "{}"), ("check.sh", "t"), ("solution.sh", "t")],
            "brief.md",
        ),
        (
            "no-solution",
            vec![("task.json", "{}"), ("brief.md", "x"), ("check.sh", "t")],
            "solution.sh",
        ),
    ];
    for (name, files, problem) in cases {
        write_task(root.path(), name, &files);
        let error = load_tasks(root.path()).unwrap_err().to_string();
        assert!(error.contains(&format!("`{name}`")), "{error}");
        assert!(error.contains(problem), "{error}");
        std::fs::remove_dir_all(root.path().join(name)).unwrap();
    }
    assert!(load_tasks(root.path()).is_ok());
}

#[test]
fn a_missing_project_directory_is_malformed() {
    let root = tempfile::tempdir().unwrap();
    write_task(root.path(), "t", &minimal());
    std::fs::remove_dir(root.path().join("t/project")).unwrap();
    assert!(
        load_task(&root.path().join("t"))
            .unwrap_err()
            .to_string()
            .contains("project/")
    );
}

#[test]
fn the_check_timeout_is_60_seconds_unless_the_task_says() {
    let root = tempfile::tempdir().unwrap();
    write_task(root.path(), "a-task", &minimal());
    assert_eq!(
        load_task(&root.path().join("a-task"))
            .unwrap()
            .check_timeout,
        std::time::Duration::from_secs(60)
    );
}

#[test]
fn a_task_with_its_own_check_timeout_and_files_loads() {
    let root = tempfile::tempdir().unwrap();
    let mut files = minimal();
    files.retain(|(name, _)| *name != "task.json");
    files.push(("task.json", r#"{"check_timeout_secs": 240}"#));
    files.push(("exercise/notes.txt", "the task's own file"));
    write_task(root.path(), "t", &files);
    let task = load_task(&root.path().join("t")).unwrap();
    assert_eq!(task.check_timeout, std::time::Duration::from_secs(240));
    assert!(task.dir.join("exercise/notes.txt").is_file());
}

#[test]
fn a_check_timeout_must_be_a_positive_integer() {
    let root = tempfile::tempdir().unwrap();
    for bad in ["0", "-3", "1.5", "\"60\""] {
        let mut files = minimal();
        files.retain(|(name, _)| *name != "task.json");
        let json = format!("{{\"check_timeout_secs\": {bad}}}");
        files.push(("task.json", &json));
        write_task(root.path(), "t", &files);
        let error = load_task(&root.path().join("t")).unwrap_err().to_string();
        assert!(error.contains("task.json"), "{bad}: {error}");
    }
}
