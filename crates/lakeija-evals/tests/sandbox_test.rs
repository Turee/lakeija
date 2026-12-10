//! The `polyglot-tasks` specs of `lakeija-evals sandbox-test`: the test jail,
//! the working directory left as it was, output and exit codes, the time
//! limit, and no tests without a jail. They run the built binary, and need
//! python3 with pytest and bwrap with user namespaces (the dev shell has
//! them); like the baseline's tests they are never skipped.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_lakeija-evals")
}

/// A directory holding these files.
fn dir_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

/// `lakeija-evals <args>` in `dir`, with a clean environment that has `PATH`
/// (`path`, or the test's), `HOME` and a lakeija key.
fn run_in(dir: &Path, args: &[&str], path: Option<&std::ffi::OsStr>) -> Output {
    let path = path.map_or_else(|| std::env::var_os("PATH").unwrap(), ToOwned::to_owned);
    Command::new(bin())
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home())
        .env("LAKEIJA_API_KEY", "sk-very-secret")
        .output()
        .unwrap()
}

fn sandbox(dir: &Path, args: &[&str]) -> Output {
    let mut all = vec!["sandbox-test", "python"];
    all.extend_from_slice(args);
    run_in(dir, &all, None)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/root"), PathBuf::from)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Every file under `dir`, with its content.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                files.push((
                    entry.path().strip_prefix(dir).unwrap().to_owned(),
                    std::fs::read(entry.path()).unwrap_or_default(),
                ));
            }
        }
    }
    files.sort();
    files
}

/// The pids of host processes whose command line holds `token`.
fn processes_with(token: &str) -> Vec<u32> {
    let own = std::process::id();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != own)
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|line| text(&line).contains(token))
        })
        .collect()
}

fn unique(stem: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{stem}_{}_{nanos}", std::process::id())
}

// Test output and exit code.

#[test]
fn passing_tests_exit_0_with_pytests_report_on_stdout() {
    let dir = dir_with(&[("test_ok.py", "def test_one():\n    assert 1 + 1 == 2\n")]);
    let out = sandbox(dir.path(), &[]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}{}", text(&out.stderr));
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[test]
fn a_failing_test_exits_1_with_pytests_report_on_stdout() {
    let dir = dir_with(&[(
        "test_bad.py",
        "def test_good():\n    pass\n\ndef test_wrong():\n    assert 1 + 1 == 3\n",
    )]);
    let out = sandbox(dir.path(), &[]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}{}", text(&out.stderr));
    assert!(stdout.contains("1 failed, 1 passed"), "{stdout}");
    assert!(stdout.contains("test_wrong"), "{stdout}");
}

#[test]
fn extra_arguments_go_to_pytest_after_its_own() {
    let dir = dir_with(&[(
        "test_some.py",
        "import sys\n\ndef test_alpha():\n    print(sys.argv)\n    assert False\n\n\
         def test_beta():\n    pass\n",
    )]);
    let out = sandbox(dir.path(), &["-k", "beta"]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}{}", text(&out.stderr));
    assert!(stdout.contains("1 passed, 1 deselected"), "{stdout}");

    // Everything after the language is pytest's, even what looks like ours.
    let out = sandbox(dir.path(), &["--timeout-secs", "9999"]);
    assert_eq!(out.status.code(), Some(4), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("--timeout-secs"));
    let out = sandbox(dir.path(), &["--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        text(&out.stdout).contains("pytest"),
        "{}",
        text(&out.stdout)
    );
}

#[test]
fn an_unknown_language_is_a_usage_error() {
    let dir = dir_with(&[]);
    let out = run_in(dir.path(), &["sandbox-test", "cobol"], None);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("unknown language `cobol`"));
    assert!(text(&out.stderr).contains("python"));
}

// The test jail.

#[test]
fn a_test_cannot_reach_the_network() {
    let dir = dir_with(&[(
        "test_net.py",
        "import socket\n\ndef test_connect():\n    \
         socket.create_connection(('1.1.1.1', 80), timeout=5).close()\n",
    )]);
    let out = sandbox(dir.path(), &[]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}{}", text(&out.stderr));
    assert!(stdout.contains("1 failed"), "{stdout}");
    assert!(stdout.contains("OSError"), "{stdout}");
}

#[test]
fn a_test_cannot_read_the_harnesss_home_or_the_working_directory() {
    let dir = dir_with(&[]);
    let home = home();
    let source = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::write(
        dir.path().join("test_home.py"),
        format!(
            "import os\n\nHOME = {home:?}\nSOURCE = {source:?}\n\n\
             def test_home():\n    os.listdir(HOME)\n\n\
             def test_source():\n    os.listdir(SOURCE)\n",
            home = home.display().to_string(),
            source = source.display().to_string(),
        ),
    )
    .unwrap();
    assert!(
        home.is_dir(),
        "the harness's home {} is no directory",
        home.display()
    );
    let out = sandbox(dir.path(), &[]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}{}", text(&out.stderr));
    assert!(stdout.contains("2 failed"), "{stdout}");
    assert!(stdout.contains("FileNotFoundError"), "{stdout}");
}

#[test]
fn the_jail_has_only_its_own_environment_and_sees_no_host_process() {
    let dir = dir_with(&[(
        "test_env.py",
        "import os\n\n\
         def test_env():\n    \
             # Set inside the jail: PWD by bwrap, PYTHONNOUSERSITE by a Nix\n    \
             # python's wrapper, PYTEST_* by pytest.\n    \
             inside = {'PWD', 'PYTHONNOUSERSITE', 'PYTEST_CURRENT_TEST', 'PYTEST_VERSION'}\n    \
             names = set(os.environ) - inside\n    \
             assert names == {'PATH', 'HOME', 'LANG', 'PYTHONDONTWRITEBYTECODE'}, names\n    \
             assert os.environ['HOME'] == '/tmp'\n    \
             assert os.environ['PYTHONDONTWRITEBYTECODE'] == '1'\n    \
             assert os.getcwd() == '/work'\n\n\
         def test_processes():\n    \
             pids = [p for p in os.listdir('/proc') if p.isdigit()]\n    \
             assert len(pids) <= 3, pids\n",
    )]);
    let out = sandbox(dir.path(), &[]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}{}", text(&out.stderr));
}

// The working directory stays as it was.

#[test]
fn a_tests_writes_never_reach_the_working_directory() {
    let dir = dir_with(&[
        (
            "test_write.py",
            "import os\n\n\
             def test_write():\n    \
                 open('out.txt', 'w').write('new')\n    \
                 open('data.txt', 'w').write('changed')\n    \
                 os.makedirs('made/deep')\n    \
                 os.remove('gone.txt')\n",
        ),
        ("data.txt", "original"),
        ("gone.txt", "still here"),
        ("pkg/helper.py", "VALUE = 1\n"),
    ]);
    let before = snapshot(dir.path());
    let out = sandbox(dir.path(), &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert_eq!(snapshot(dir.path()), before);
    assert!(!dir.path().join("out.txt").exists());
    assert!(!dir.path().join("__pycache__").exists());
    assert!(!dir.path().join(".pytest_cache").exists());
}

// Test time limit.

#[test]
fn a_slow_test_is_killed_at_the_limit_with_all_it_started() {
    let token = unique("lakeija_sleepy");
    let file = format!("test_{token}.py");
    let dir = dir_with(&[(
        file.as_str(),
        "import subprocess, sys, time\n\n\
         def test_sleep():\n    \
             subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)', __file__],\n                     \
                              start_new_session=True)\n    \
             time.sleep(30)\n",
    )]);
    let started = Instant::now();
    let out = run_in(
        dir.path(),
        &["sandbox-test", "--timeout-secs", "1", "python", &file],
        None,
    );
    let took = started.elapsed();
    let stderr = text(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(124),
        "{}{stderr}",
        text(&out.stdout)
    );
    assert!(took < Duration::from_secs(10), "took {took:?}");
    assert!(stderr.contains("1s limit"), "{stderr}");
    // The kernel ends the jail's PID namespace after bwrap: give it a moment.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = processes_with(&token);
        if left.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "processes left: {left:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

// No jail, no tests.

#[test]
fn without_a_jail_the_command_exits_126_with_bwraps_error_and_pytest_never_runs() {
    let fake = tempfile::tempdir().unwrap();
    let log = fake.path().join("calls");
    let bwrap = fake.path().join("bwrap");
    std::fs::write(
        &bwrap,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\n\
             echo 'bwrap: setting up uid map: Permission denied' >&2\nexit 1\n",
            log.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(fake.path().to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let dir = dir_with(&[("test_ok.py", "def test_one():\n    pass\n")]);
    let out = run_in(dir.path(), &["sandbox-test", "python"], Some(&path));
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(126), "{stderr}");
    assert!(
        stderr.contains("bwrap: setting up uid map: Permission denied"),
        "{stderr}"
    );
    assert!(text(&out.stdout).is_empty());
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(!calls.contains("pytest"), "{calls}");

    // A host with no bwrap at all: the same, naming it.
    let python_dir = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|dir| dir.join("python3").is_file())
        .unwrap();
    let out = run_in(
        dir.path(),
        &["sandbox-test", "python"],
        Some(python_dir.as_os_str()),
    );
    assert_eq!(out.status.code(), Some(126));
    assert!(text(&out.stderr).contains("bwrap"), "{}", text(&out.stderr));
}
