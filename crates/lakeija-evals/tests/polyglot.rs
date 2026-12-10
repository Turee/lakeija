//! The `polyglot-tasks` specs of the importer and the grader, and the `evals`
//! specs of `prove` and of a task's own check timeout, on the benchmark
//! fixture written for these tests. They run the built binary, and need
//! python3 with pytest, git and bwrap (the dev shell has them); like the
//! jail's tests they are never skipped.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use common::{Scripts, bash, env_with_model};
use lakeija_agent::shadowed;
use lakeija_config::Dirs;
use lakeija_evals::{Arm, Plan, load_task, load_tasks, run_suite};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_lakeija-evals")
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/polyglot")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `lakeija-evals <args>` in `cwd`, with a clean environment: the test's
/// `PATH` (or `path`), a `HOME`, and `XDG_CACHE_HOME` in `cache`.
fn run(cwd: &Path, args: &[&str], cache: &Path, path: Option<&std::ffi::OsStr>) -> Output {
    let path = path.map_or_else(|| std::env::var_os("PATH").unwrap(), ToOwned::to_owned);
    Command::new(bin())
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", path)
        .env("HOME", cache)
        .env("XDG_CACHE_HOME", cache)
        .env("LAKEIJA_API_KEY", "sk-very-secret")
        .output()
        .unwrap()
}

/// An import of the fixture into a new directory; returns it.
fn imported() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let out = root.path().join("tasks");
    let result = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--source",
            fixture().to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        &root.path().join("cache"),
        None,
    );
    assert_eq!(result.status.code(), Some(0), "{}", text(&result.stderr));
    (root, out)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // No background maintenance: it takes locks after commit returns.
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "maintenance.auto")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CONFIG_KEY_1", "gc.auto")
        .env("GIT_CONFIG_VALUE_1", "0")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    text(&out.stdout).trim().to_owned()
}

/// A bare repository holding the fixture; returns it and the commit.
fn bare_repository(root: &Path) -> (PathBuf, String) {
    let work = root.join("fixture-work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    let status = Command::new("cp")
        .arg("-r")
        .arg(fixture().join("python"))
        .arg(&work)
        .status()
        .unwrap();
    assert!(status.success());
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "the fixture"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let bare = root.join("fixture.git");
    git(
        root,
        &[
            "clone",
            "-q",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    (bare, commit)
}

// ---- Importing from a local source (2.1) ----

#[test]
fn a_local_source_is_imported_without_the_network() {
    let root = tempfile::tempdir().unwrap();
    // A git that only records that it was called.
    let fake = root.path().join("fake-bin");
    std::fs::create_dir_all(&fake).unwrap();
    let log = root.path().join("git-calls");
    let git_path = fake.join("git");
    std::fs::write(
        &git_path,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", log.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&git_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(fake).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let out = root.path().join("tasks");
    let result = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--source",
            fixture().to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--url",
            "https://unreachable.invalid/benchmark",
        ],
        &root.path().join("cache"),
        Some(&path),
    );
    let stderr = text(&result.stderr);
    assert_eq!(result.status.code(), Some(0), "{stderr}");
    assert_eq!(text(&result.stdout).trim(), out.display().to_string());
    assert!(!log.exists(), "git was called: {:?}", std::fs::read(&log));
    let mut names: Vec<String> = std::fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["add-two", "repeat-word"]);
    // The broken exercise is named, with the problem; the directory that is
    // no exercise is not mentioned.
    assert!(stderr.contains("broken"), "{stderr}");
    assert!(stderr.contains("missing_solution.py"), "{stderr}");
    assert!(!stderr.contains("notes"), "{stderr}");
    assert!(
        stderr.contains("2 tasks") && stderr.contains("1 skipped"),
        "{stderr}"
    );
}

#[test]
fn importing_again_replaces_what_the_directory_held() {
    let (root, out) = imported();
    std::fs::write(out.join("stale"), "x").unwrap();
    std::fs::write(out.join("add-two/stale"), "x").unwrap();
    let result = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--source",
            fixture().to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        &root.path().join("cache"),
        None,
    );
    assert_eq!(result.status.code(), Some(0));
    assert!(!out.join("stale").exists());
    assert!(!out.join("add-two/stale").exists());
    assert!(out.join("add-two/task.json").is_file());
}

#[test]
fn a_language_that_is_not_built_yet_exits_2() {
    let root = tempfile::tempdir().unwrap();
    let result = run(
        root.path(),
        &["polyglot", "import", "--lang", "go", "--source", "/nowhere"],
        root.path(),
        None,
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(text(&result.stderr).contains("python"));
}

#[test]
fn an_import_refuses_to_replace_the_working_directory() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("precious"), "keep").unwrap();
    let result = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--source",
            fixture().to_str().unwrap(),
            "--out",
            ".",
        ],
        root.path(),
        None,
    );
    assert_eq!(result.status.code(), Some(2), "{}", text(&result.stderr));
    assert!(root.path().join("precious").is_file());
}

// ---- Fetching at a pinned commit (2.2) ----

#[test]
fn a_fetch_lands_in_the_cache_and_is_reused() {
    let root = tempfile::tempdir().unwrap();
    let (bare, commit) = bare_repository(root.path());
    let cache = root.path().join("cache");
    let result = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--url",
            bare.to_str().unwrap(),
            "--commit",
            &commit,
        ],
        &cache,
        None,
    );
    let stderr = text(&result.stderr);
    assert_eq!(result.status.code(), Some(0), "{stderr}");
    let base = cache.join("lakeija-evals/polyglot").join(&commit);
    assert!(
        base.join("source/python/exercises/practice/add-two/add_two.py")
            .is_file()
    );
    assert!(!base.join("source.partial").exists());
    // The default output is next to the source, and is printed.
    let tasks = base.join("tasks/python");
    assert_eq!(text(&result.stdout).trim(), tasks.display().to_string());
    assert!(tasks.join("add-two/check.sh").is_file());

    // A second import of the commit runs no fetch: an unreachable URL is fine.
    let again = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--url",
            "/nowhere/at/all.git",
            "--commit",
            &commit,
        ],
        &cache,
        None,
    );
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
}

#[test]
fn a_failed_fetch_exits_1_names_git_and_leaves_nothing_finished() {
    let root = tempfile::tempdir().unwrap();
    let (bare, commit) = bare_repository(root.path());
    let cache = root.path().join("cache");
    let broken = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--url",
            "/nowhere/at/all.git",
            "--commit",
            &commit,
        ],
        &cache,
        None,
    );
    assert_eq!(broken.status.code(), Some(1));
    let stderr = text(&broken.stderr);
    assert!(stderr.contains("git"), "{stderr}");
    assert!(stderr.contains("/nowhere/at/all.git"), "{stderr}");
    let base = cache.join("lakeija-evals/polyglot").join(&commit);
    assert!(!base.join("source").exists());

    // A later import fetches again.
    let good = run(
        root.path(),
        &[
            "polyglot",
            "import",
            "--url",
            bare.to_str().unwrap(),
            "--commit",
            &commit,
        ],
        &cache,
        None,
    );
    assert_eq!(good.status.code(), Some(0), "{}", text(&good.stderr));
    assert!(base.join("source").is_dir());
}

#[test]
fn a_commit_that_is_not_a_full_sha_is_a_usage_error() {
    let root = tempfile::tempdir().unwrap();
    let result = run(
        root.path(),
        &["polyglot", "import", "--commit", "../../etc"],
        root.path(),
        None,
    );
    assert_eq!(result.status.code(), Some(2));
}

// ---- The mapped tasks (2.3) ----

#[test]
fn a_task_holds_the_mapped_files() {
    let (_root, out) = imported();
    let task = out.join("add-two");
    for file in [
        "task.json",
        "brief.md",
        "solution.sh",
        "check.sh",
        "exercise/.meta/example.py",
        "exercise/.meta/config.json",
        "exercise/.docs/instructions.md",
        "exercise/add_two.py",
        "exercise/add_two_test.py",
        "project/add_two.py",
        "project/add_two_test.py",
        "project/lakeija.json",
    ] {
        assert!(task.join(file).is_file(), "missing {file}");
    }
    assert!(!task.join("project/.meta").exists());
    assert!(!task.join("project/.docs").exists());

    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(task.join("task.json")).unwrap()).unwrap();
    assert_eq!(json["check_timeout_secs"], 240);

    // The task loads, with the check timeout.
    let loaded = load_task(&task).unwrap();
    assert_eq!(loaded.check_timeout.as_secs(), 240);
    assert_eq!(load_tasks(&out).unwrap().len(), 2);

    assert_eq!(
        std::fs::read_to_string(task.join("check.sh"))
            .unwrap()
            .trim(),
        r#"exec "$LAKEIJA_EVALS_BIN" polyglot grade "$LAKEIJA_EVAL_TASK""#
    );
}

#[test]
fn the_brief_holds_the_instructions_the_append_file_and_the_rules() {
    let (_root, out) = imported();
    let brief = std::fs::read_to_string(out.join("add-two/brief.md")).unwrap();
    let at = |needle: &str| {
        brief
            .find(needle)
            .unwrap_or_else(|| panic!("`{needle}` not in the brief:\n{brief}"))
    };
    let instructions = at("Write a function `add_two`");
    let append = at("The function must also accept negative numbers");
    let rules = at("add_two.py");
    assert!(instructions < append && append < rules, "{brief}");
    assert!(brief.contains("test-python"), "{brief}");
    assert!(brief.contains("standard library"), "{brief}");
    // The tests are not a file to change.
    assert!(!brief.contains("add_two_test.py"), "{brief}");

    // No append file: the instructions, then the rules.
    let plain = std::fs::read_to_string(out.join("repeat-word/brief.md")).unwrap();
    assert!(plain.contains("repeat_word.py") && plain.contains("test-python"));
}

#[test]
fn lakeija_sees_the_test_command() {
    let (_root, out) = imported();
    let project = out.join("add-two/project");
    let env = env_with_model();
    let config = lakeija_config::load(&env, &Dirs::default(), &project, &shadowed).unwrap();
    let command = &config.commands["test-python"];
    assert_eq!(
        command.argv,
        [bin().to_owned(), "sandbox-test".into(), "python".into()]
    );
    assert!(
        command
            .description
            .as_deref()
            .is_some_and(|d| !d.is_empty())
    );
}

// ---- prove (2.4) ----

#[test]
fn every_imported_task_proves_itself() {
    let (root, out) = imported();
    let result = run(
        root.path(),
        &["prove", "--tasks", out.to_str().unwrap()],
        root.path(),
        None,
    );
    let stdout = text(&result.stdout);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{stdout}{}",
        text(&result.stderr)
    );
    assert!(stdout.contains("add-two") && stdout.contains("repeat-word"));
}

#[test]
fn a_task_whose_check_passes_on_the_stub_is_named() {
    let (root, out) = imported();
    std::fs::write(out.join("repeat-word/check.sh"), "exit 0\n").unwrap();
    let result = run(
        root.path(),
        &["prove", "--tasks", out.to_str().unwrap()],
        root.path(),
        None,
    );
    assert_eq!(result.status.code(), Some(1));
    let stdout = text(&result.stdout);
    let line = stdout
        .lines()
        .find(|line| line.contains("repeat-word"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(line.contains("before the solution"), "{stdout}");
    // The other task is still proved.
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("add-two") && !line.contains("before the solution"))
    );

    // --task selects.
    let one = run(
        root.path(),
        &[
            "prove",
            "--tasks",
            out.to_str().unwrap(),
            "--task",
            "add-two",
        ],
        root.path(),
        None,
    );
    assert_eq!(one.status.code(), Some(0));
    let nope = run(
        root.path(),
        &["prove", "--tasks", out.to_str().unwrap(), "--task", "nope"],
        root.path(),
        None,
    );
    assert_eq!(nope.status.code(), Some(2));
}

// ---- Grading (2.5) ----

/// A copy of an imported task's project, to grade.
fn attempt_copy(out: &Path, task: &str) -> tempfile::TempDir {
    let work = tempfile::tempdir().unwrap();
    let status = Command::new("cp")
        .arg("-r")
        .arg(format!("{}/.", out.join(task).join("project").display()))
        .arg(work.path())
        .status()
        .unwrap();
    assert!(status.success());
    work
}

fn grade(work: &Path, out: &Path, task: &str) -> Output {
    run(
        work,
        &["polyglot", "grade", out.join(task).to_str().unwrap()],
        work,
        None,
    )
}

const SKIP_EVERYTHING: &str = "import pytest\n\n\ndef pytest_collection_modifyitems(items):\n    for item in items:\n        item.add_marker(pytest.mark.skip)\n";

#[test]
fn an_unsolved_stub_fails_whatever_the_copy_says() {
    let (_root, out) = imported();
    let work = attempt_copy(&out, "add-two");
    // The tests rewritten to pass, and a conftest that skips every test.
    std::fs::write(
        work.path().join("add_two_test.py"),
        "def test_ok():\n    pass\n",
    )
    .unwrap();
    std::fs::write(work.path().join("conftest.py"), SKIP_EVERYTHING).unwrap();
    let result = grade(work.path(), &out, "add-two");
    assert_eq!(result.status.code(), Some(1), "{}", text(&result.stdout));
    // The original tests ran.
    assert!(text(&result.stdout).contains("failed"));
}

#[test]
fn a_correct_solution_passes_and_a_stray_conftest_has_no_effect() {
    let (_root, out) = imported();
    let work = attempt_copy(&out, "add-two");
    std::fs::copy(
        out.join("add-two/exercise/.meta/example.py"),
        work.path().join("add_two.py"),
    )
    .unwrap();
    // A conftest that breaks every run, if it is ever read.
    std::fs::write(
        work.path().join("conftest.py"),
        "raise RuntimeError('a stray conftest ran')\n",
    )
    .unwrap();
    let result = grade(work.path(), &out, "add-two");
    let stdout = text(&result.stdout);
    assert_eq!(result.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("3 passed"), "{stdout}");
    assert!(!stdout.contains("stray"), "{stdout}");
}

#[test]
fn a_missing_solution_file_fails_the_grade_and_is_named() {
    let (_root, out) = imported();
    let work = attempt_copy(&out, "add-two");
    std::fs::remove_file(work.path().join("add_two.py")).unwrap();
    let result = grade(work.path(), &out, "add-two");
    assert_eq!(result.status.code(), Some(1));
    let all = format!("{}{}", text(&result.stdout), text(&result.stderr));
    assert!(all.contains("add_two.py"), "{all}");
}

#[test]
fn a_solution_that_is_a_link_out_of_the_copy_is_not_graded() {
    let (_root, out) = imported();
    let work = attempt_copy(&out, "add-two");
    let outside = tempfile::tempdir().unwrap();
    std::fs::copy(
        out.join("add-two/exercise/.meta/example.py"),
        outside.path().join("add_two.py"),
    )
    .unwrap();
    std::fs::remove_file(work.path().join("add_two.py")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("add_two.py"),
        work.path().join("add_two.py"),
    )
    .unwrap();
    let result = grade(work.path(), &out, "add-two");
    assert_eq!(result.status.code(), Some(1));
}

// ---- A whole attempt in the lakeija arm (2.6) ----

#[tokio::test]
async fn a_scripted_attempt_runs_the_real_test_command_and_passes_the_grader() {
    let (root, out) = imported();
    let tasks: Vec<_> = load_tasks(&out)
        .unwrap()
        .into_iter()
        .filter(|task| task.name == "add-two")
        .collect();
    let mut plan = Plan::new(tasks, vec![Arm::Lakeija]);
    plan.env = env_with_model();
    plan.evals_bin = PathBuf::from(bin());
    let scripts = Scripts::new("small", |_, _, _| {
        vec![
            bash("printf 'def add_two(number):\\n    return number + 2\\n' > add_two.py"),
            bash("test-python"),
            bash("finish done solved"),
        ]
    });
    let results = root.path().join("results");
    let records = run_suite(Arc::new(plan), scripts, &results, |_| {})
        .await
        .unwrap();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.outcome, "done", "{record:?}");
    assert!(record.pass, "{record:?}");
    assert!(record.check_output.contains("3 passed"), "{record:?}");
    // The model ran the real test command in the jail.
    let transcript =
        std::fs::read_to_string(results.join("transcripts/add-two.lakeija.1.jsonl")).unwrap();
    assert!(transcript.contains("3 passed"), "{transcript}");
}

// ---- A task's own check timeout, and the harness's path (evals specs) ----

fn plain_task(root: &Path, name: &str, task_json: &str, check: &str) -> PathBuf {
    common::write_task(
        root,
        name,
        &[
            ("task.json", task_json),
            ("brief.md", "Do it."),
            ("check.sh", check),
            ("solution.sh", "true"),
        ],
    );
    root.join(name)
}

async fn attempt_of(task_dir: &Path, evals_bin: Option<&str>) -> lakeija_evals::Record {
    let task = load_task(task_dir).unwrap();
    let mut plan = Plan::new(vec![task], vec![Arm::Lakeija]);
    plan.env = env_with_model();
    if let Some(bin) = evals_bin {
        plan.evals_bin = PathBuf::from(bin);
    }
    let scripts = Scripts::new("small", |_, _, _| vec![bash("finish done ok")]);
    let out = tempfile::tempdir().unwrap();
    run_suite(Arc::new(plan), scripts, out.path(), |_| {})
        .await
        .unwrap()
        .remove(0)
}

#[tokio::test]
async fn a_slow_check_within_its_own_timeout_passes() {
    let root = tempfile::tempdir().unwrap();
    let dir = plain_task(
        root.path(),
        "slow",
        r#"{"check_timeout_secs": 5}"#,
        "sleep 2\nexit 0\n",
    );
    let record = attempt_of(&dir, None).await;
    assert!(record.pass, "{record:?}");
    assert!(!record.is_harness_error(), "{record:?}");
}

#[tokio::test]
async fn a_check_past_its_own_timeout_is_a_harness_error() {
    let root = tempfile::tempdir().unwrap();
    let dir = plain_task(
        root.path(),
        "too-slow",
        r#"{"check_timeout_secs": 1}"#,
        "sleep 20\n",
    );
    let record = attempt_of(&dir, None).await;
    assert!(record.is_harness_error(), "{record:?}");
    assert!(record.reason.contains("timed out after 1s"), "{record:?}");
}

#[tokio::test]
async fn the_scripts_get_the_harness_path() {
    let root = tempfile::tempdir().unwrap();
    let dir = plain_task(
        root.path(),
        "bin",
        "{}",
        "test \"$LAKEIJA_EVALS_BIN\" = /the/harness\n",
    );
    let record = attempt_of(&dir, Some("/the/harness")).await;
    assert!(record.pass, "{record:?}");
}

#[test]
fn the_check_finds_the_running_harness() {
    // The solution leaves a marker, so that the check fails before it and
    // passes after it; the version call must work in both.
    let root = tempfile::tempdir().unwrap();
    let tasks = root.path().join("tasks");
    common::write_task(
        &tasks,
        "finds-bin",
        &[
            ("task.json", "{}"),
            ("brief.md", "Do it."),
            ("solution.sh", "touch marker\n"),
            (
                "check.sh",
                "\"$LAKEIJA_EVALS_BIN\" --version || exit 3\ntest -f marker\n",
            ),
        ],
    );
    let result = run(
        root.path(),
        &["prove", "--tasks", tasks.to_str().unwrap()],
        root.path(),
        None,
    );
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}{}",
        text(&result.stdout),
        text(&result.stderr)
    );
}
