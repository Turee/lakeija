//! The `evals` spec "Every task proves itself".

mod common;

use common::{fixtures, minimal, write_task};
use lakeija_evals::{load_task, load_tasks, prove_task};

#[tokio::test]
async fn a_solved_task_passes_and_an_unsolved_one_fails() {
    // prove_task needs both: the check fails after setup alone, passes after the solution.
    for name in ["a-task", "b-task", "git-task", "ask-task"] {
        let task = load_task(&fixtures().join(name)).unwrap();
        prove_task(&task)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}

#[tokio::test]
async fn a_check_that_passes_unsolved_is_caught() {
    let root = tempfile::tempdir().unwrap();
    write_task(root.path(), "lax", &minimal());
    let task = load_task(&root.path().join("lax")).unwrap();
    let error = prove_task(&task).await.unwrap_err();
    assert!(error.contains("before the solution"), "{error}");
}

#[tokio::test]
async fn a_solution_that_does_not_solve_is_caught() {
    let root = tempfile::tempdir().unwrap();
    let mut files = minimal();
    files.retain(|(name, _)| *name != "check.sh");
    files.push(("check.sh", "false"));
    write_task(root.path(), "wrong", &files);
    let task = load_task(&root.path().join("wrong")).unwrap();
    assert!(
        prove_task(&task)
            .await
            .unwrap_err()
            .contains("after the solution")
    );
}

/// The shipped tasks, once there are any.
#[tokio::test]
async fn the_shipped_tasks_prove_themselves() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tasks");
    if !dir.is_dir() {
        // The task set arrives with a later vertical.
        return;
    }
    for task in load_tasks(&dir).unwrap() {
        prove_task(&task)
            .await
            .unwrap_or_else(|error| panic!("{}: {error}", task.name));
    }
}
