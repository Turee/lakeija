//! The `evals` specs of the baseline arm, through the `Shell` port: the jail,
//! the persistent bash, restarts and the command bridge. They need bwrap and
//! user namespaces, and are never skipped: a host without them fails them.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lakeija_agent::ApplyPatch;
use lakeija_agent::model::Message;
use lakeija_agent::model::fake::ScriptedModel;
use lakeija_agent::shell::{
    CommandResult, HostCommand, HostCommandOutput, HostContext, Shell, ShellFactory, ShellSettings,
    ShellSetupError, TaskFile, cut_to_budget,
};
use lakeija_agent::{Outcome, RunSettings, run};
use lakeija_evals::BaselineFactory;

fn factory() -> BaselineFactory {
    BaselineFactory::from_path(std::env::var_os("PATH").as_deref())
}

/// A project with `src/a.txt`, `.git/config` and `lakeija.json`.
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join("src/a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
    std::fs::write(dir.path().join("lakeija.json"), "{}\n").unwrap();
    dir
}

fn settings(dir: &Path) -> ShellSettings {
    let mut settings = ShellSettings::new(dir, "The brief.\n");
    settings.timeout = Duration::from_secs(20);
    settings
}

async fn shell_with(settings: ShellSettings) -> Box<dyn Shell> {
    match factory().create(settings).await {
        Ok(shell) => shell,
        Err(error) => panic!("the baseline jail cannot be set up on this host: {error}"),
    }
}

async fn shell(dir: &Path) -> Box<dyn Shell> {
    shell_with(settings(dir)).await
}

/// One call of a fake host command: arguments, working directory, stdin.
type Call = (Vec<String>, String, Option<String>);

/// A host command that answers with fixed output and remembers its calls.
struct Fake {
    name: &'static str,
    answer: CommandResult,
    end: bool,
    calls: Arc<Mutex<Vec<Call>>>,
}

impl Fake {
    fn new(name: &'static str, stdout: &str, code: i32) -> Self {
        Self {
            name,
            answer: CommandResult {
                stdout: stdout.into(),
                stderr: String::new(),
                exit_code: code,
            },
            end: false,
            calls: Arc::default(),
        }
    }
}

#[async_trait]
impl HostCommand for Fake {
    fn name(&self) -> &str {
        self.name
    }
    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        unreachable!("the bridge calls run_in")
    }
    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        stdin: Option<&str>,
    ) -> HostCommandOutput {
        self.calls.lock().unwrap().push((
            args.to_vec(),
            ctx.cwd().to_owned(),
            stdin.map(str::to_owned),
        ));
        let output = HostCommandOutput::from(self.answer.clone());
        if self.end {
            output.and_end_script()
        } else {
            output
        }
    }
}

// What the baseline may do.

#[tokio::test]
async fn writes_reach_the_copy() {
    let dir = project();
    let mut shell = shell(dir.path()).await;
    let result = shell.run("cd src && printf 'a\\n' > new.txt").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("src/new.txt")).unwrap(),
        "a\n"
    );
}

#[tokio::test]
async fn the_brief_is_there_and_the_budget_is_rewritten_before_each_command() {
    let dir = project();
    let mut settings = settings(dir.path());
    let reads = Arc::new(AtomicU32::new(0));
    let counter = reads.clone();
    settings.task_files = vec![TaskFile::new("budget", move || {
        format!("turn {}\n", counter.fetch_add(1, Ordering::SeqCst))
    })];
    let mut shell = shell_with(settings).await;
    let brief = shell.run("cat /task/brief.md").await;
    assert_eq!(brief.stdout, "The brief.\n");
    let first = shell.run("cat /task/budget").await.stdout;
    let second = shell.run("cat /task/budget").await.stdout;
    assert!(
        first.starts_with("turn ") && first != second,
        "{first} {second}"
    );
    let refused = shell.run("echo x > /task/brief.md").await;
    assert_ne!(refused.exit_code, 0);
}

#[tokio::test]
async fn real_programs_run_and_tmp_is_private_and_writable() {
    let dir = project();
    let marker = format!("lakeija-baseline-test-{}", std::process::id());
    std::fs::write(std::env::temp_dir().join(&marker), "host").unwrap();
    let mut shell = shell(dir.path()).await;
    let result = shell
        .run(&format!(
            "sort -r src/a.txt | head -1; echo t > /tmp/t && cat /tmp/t; test ! -e /tmp/{marker}"
        ))
        .await;
    let _ = std::fs::remove_file(std::env::temp_dir().join(&marker));
    assert_eq!(result.stdout, "two\nt\n", "{result:?}");
    assert_eq!(result.exit_code, 0, "{result:?}");
}

// What the baseline may not do.

#[tokio::test]
async fn no_network_no_home() {
    let dir = project();
    let home = std::env::var("HOME").unwrap();
    assert!(Path::new(&home).is_dir(), "the test needs a home: {home}");
    let mut shell = shell(dir.path()).await;
    let ls = shell.run(&format!("ls '{home}'")).await;
    assert_ne!(ls.exit_code, 0, "{ls:?}");
    let net = shell.run("bash -c 'exec 3<>/dev/tcp/1.1.1.1/80'").await;
    assert_ne!(net.exit_code, 0, "{net:?}");
}

#[tokio::test]
async fn git_and_the_project_config_stay_read_only() {
    let dir = project();
    let mut shell = shell(dir.path()).await;
    for command in [
        "echo x >> .git/config",
        "rm -rf .git",
        "echo x > lakeija.json",
        "echo x > .git/new",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".git/config")).unwrap(),
        "[core]\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("lakeija.json")).unwrap(),
        "{}\n"
    );
}

#[tokio::test]
async fn the_environment_holds_only_its_own_variables() {
    let dir = project();
    let mut shell = shell(dir.path()).await;
    let env = shell.run("env").await;
    assert_eq!(env.exit_code, 0);
    let names: Vec<&str> = env
        .stdout
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .collect();
    for name in &names {
        assert!(
            [
                "PATH", "HOME", "LANG", "TERM", "PWD", "OLDPWD", "SHLVL", "_"
            ]
            .contains(name),
            "unexpected variable {name} in {names:?}"
        );
    }
    assert!(!env.stdout.contains("LAKEIJA_"));
    assert!(env.stdout.contains("HOME=/tmp\n") && env.stdout.contains("TERM=dumb\n"));
    assert!(env.stdout.contains("PATH=/run/lakeija/bin:"));
}

#[tokio::test]
async fn host_processes_are_not_seen() {
    let dir = project();
    let mut shell = shell(dir.path()).await;
    let ps = shell
        .run("ls /proc | grep -c '^[0-9]'; cat /proc/1/comm")
        .await;
    let mut lines = ps.stdout.lines();
    let count: u32 = lines.next().unwrap().parse().unwrap();
    assert!(count < 10, "{ps:?}");
    assert_eq!(lines.next(), Some("bash"));
}

// Baseline state persists.

#[tokio::test]
async fn state_persists() {
    let dir = project();
    let mut shell = shell(dir.path()).await;
    shell.run("cd src; X=1; f() { echo \"f $1\"; }").await;
    let result = shell.run("echo \"$PWD $X\"; f ok").await;
    assert_eq!(result.stdout, "/work/src 1\nf ok\n");
}

#[tokio::test]
async fn stdin_is_empty_and_the_streams_are_apart() {
    let dir = project();
    let mut shell = shell(dir.path()).await;
    let result = shell.run("cat; echo out; echo err >&2; false").await;
    assert_eq!(
        (
            result.stdout.as_str(),
            result.stderr.as_str(),
            result.exit_code
        ),
        ("out\n", "err\n", 1)
    );
    // A redirection of the shell's own streams does not break the next command.
    shell.run("exec >/tmp/elsewhere 2>&1").await;
    assert_eq!(shell.run("echo still").await.stdout, "still\n");
}

#[tokio::test]
async fn output_is_cut_to_the_budget_like_the_lakeija_arm() {
    let dir = project();
    let mut settings = settings(dir.path());
    settings.output_budget = 30_000;
    let mut shell = shell_with(settings).await;
    let result = shell.run("head -c 1000000 /dev/zero | tr '\\0' a").await;
    let expected = cut_to_budget(CommandResult::ok("a".repeat(1_000_000)), 30_000);
    assert_eq!(result, expected);
    assert!(result.stdout.contains("bytes cut"));
}

// A lost baseline shell restarts.

/// The host pids of `pid` and everything under it.
fn tree(pid: u32) -> Vec<u32> {
    let mut found = vec![pid];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            let Ok(child) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{child}/stat")) else {
                continue;
            };
            // The fields after the command name, which may hold spaces.
            let rest = &stat[stat.rfind(')').unwrap() + 2..];
            let ppid: u32 = rest.split(' ').nth(1).unwrap().parse().unwrap();
            if ppid == parent && !found.contains(&child) {
                found.push(child);
            }
        }
        at += 1;
    }
    found
}

/// Whether the process `pid` is gone (or a zombie about to be).
fn gone(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat[stat.rfind(')').unwrap() + 2..].starts_with('Z'),
    }
}

async fn all_gone(pids: &[u32]) {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if pids.iter().all(|&pid| gone(pid)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let left: Vec<u32> = pids.iter().copied().filter(|&pid| !gone(pid)).collect();
    panic!("processes of the old jail are left: {left:?}");
}

#[tokio::test]
async fn a_timeout_restarts_the_shell_and_leaves_nothing_behind() {
    let dir = project();
    let mut settings = settings(dir.path());
    settings.timeout = Duration::from_secs(1);
    let mut shell = factory().create_shell(settings).await.unwrap();
    shell.run("(sleep 1000 &) ; sleep 1000 & disown").await;
    let pids = tree(shell.jail_pid().unwrap());
    assert!(pids.len() >= 4, "bwrap, bash and two sleeps: {pids:?}");

    let started = Instant::now();
    let first = shell.run("echo before; X=1; sleep 30").await;
    assert!(started.elapsed() < Duration::from_secs(5), "{first:?}");
    assert_eq!(first.exit_code, 124, "{first:?}");
    assert_eq!(first.stdout, "before\n");
    assert!(first.stderr.contains("restarted in /work"), "{first:?}");
    all_gone(&pids).await;

    let second = shell.run("echo \"${X:-unset} $PWD\"").await;
    assert_eq!(second.stdout, "unset /work\n", "{second:?}");
}

#[tokio::test]
async fn exit_restarts_the_shell_and_leaves_nothing_behind() {
    let dir = project();
    let mut shell = factory().create_shell(settings(dir.path())).await.unwrap();
    shell.run("cd src; sleep 1000 & disown").await;
    let pids = tree(shell.jail_pid().unwrap());
    assert!(pids.len() >= 3, "{pids:?}");

    let first = shell.run("echo bye; exit 3").await;
    assert_eq!(first.exit_code, 3, "{first:?}");
    assert_eq!(first.stdout, "bye\n");
    assert!(first.stderr.contains("restarted in /work"), "{first:?}");
    all_gone(&pids).await;

    assert_eq!(shell.run("pwd").await.stdout, "/work\n");
}

#[tokio::test]
async fn the_deadline_stops_a_command() {
    let dir = project();
    let mut settings = settings(dir.path());
    settings.deadline = Some(Instant::now() + Duration::from_secs(2));
    let mut shell = shell_with(settings).await;
    let started = Instant::now();
    let result = shell.run("sleep 30").await;
    assert!(started.elapsed() < Duration::from_secs(6));
    assert_eq!(result.exit_code, 124);
    let after = shell.run("true").await;
    assert_eq!(after.exit_code, 124, "no command runs after the deadline");
}

// The command bridge.

#[tokio::test]
async fn apply_patch_through_the_bridge() {
    let dir = project();
    let mut settings = settings(dir.path());
    settings.host_commands = vec![Arc::new(ApplyPatch::new("apply-patch"))];
    let mut shell = shell_with(settings).await;
    let result = shell
        .run(
            "cd src && apply-patch <<'EOF'\n*** Begin Patch\n*** Update File: a.txt\n@@\n one\n-two\n+TWO\n three\n*** End Patch\nEOF",
        )
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("src/a.txt")).unwrap(),
        "one\nTWO\nthree\n"
    );
    // The bridge's files keep .git read-only too.
    let refused = shell
        .run("apply-patch <<'EOF'\n*** Begin Patch\n*** Add File: .git/x\n+x\n*** End Patch\nEOF")
        .await;
    assert_ne!(refused.exit_code, 0, "{refused:?}");
    assert!(!dir.path().join(".git/x").exists());
}

#[tokio::test]
async fn a_registered_command_in_a_pipe() {
    let dir = project();
    let mut settings = settings(dir.path());
    settings.host_commands = vec![Arc::new(Fake::new("tests", "2 passed\n", 0))];
    let mut shell = shell_with(settings).await;
    let result = shell.run("tests | grep -c passed").await;
    assert_eq!(result.stdout, "1\n", "{result:?}");
}

#[tokio::test]
async fn the_bridge_passes_arguments_directory_stdin_and_code() {
    let dir = project();
    let mut settings = settings(dir.path());
    let mut fake = Fake::new("rec", "said\n", 5);
    fake.answer.stderr = "warned\n".into();
    let calls = fake.calls.clone();
    settings.host_commands = vec![Arc::new(fake)];
    let mut shell = shell_with(settings).await;
    let result = shell.run("cd src && rec a '' 'b c'").await;
    assert_eq!(
        (
            result.stdout.as_str(),
            result.stderr.as_str(),
            result.exit_code
        ),
        ("said\n", "warned\n", 5)
    );
    shell.run("echo piped | rec").await;
    shell.run("rec < a.txt").await;
    // Where shell functions would not reach: xargs, env, find -exec, bash -c.
    shell
        .run("echo x | xargs rec; env rec; find a.txt -exec rec {} \\; ; bash -c rec")
        .await;
    let calls = calls.lock().unwrap().clone();
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        calls[0],
        (strings(&["a", "", "b c"]), "/work/src".to_owned(), None)
    );
    assert_eq!(calls[1].2.as_deref(), Some("piped\n"));
    assert_eq!(calls[2].2.as_deref(), Some("one\ntwo\nthree\n"));
    assert_eq!(calls.len(), 7, "{calls:?}");
    assert_eq!(calls[3].0, strings(&["x"]));
    assert_eq!(calls[5].0, strings(&["a.txt"]));
}

// finish through the bridge, in a run.

fn bash(command: &str) -> lakeija_agent::model::ModelReply {
    common::bash(command)
}

#[tokio::test]
async fn finish_stops_the_script() {
    let dir = project();
    let model = ScriptedModel::new([bash(
        "echo before; finish done ok; echo after > after.txt; echo after",
    )]);
    let mut settings = RunSettings::new(dir.path());
    settings.shell.shell = Some(Arc::new(factory()));
    let result = run("The brief.", &model, settings, |_| {}).await;
    assert_eq!(
        (result.outcome, result.reason.as_str()),
        (Outcome::Done, "ok")
    );
    let Some(Message::Tool { content, .. }) = result.transcript.last() else {
        panic!("{:?}", result.transcript);
    };
    assert!(content.contains("before"), "{content}");
    assert!(!content.contains("after"), "{content}");
    assert!(!dir.path().join("after.txt").exists());
    let Message::System(prompt) = &result.transcript[0] else {
        panic!()
    };
    assert!(
        prompt.contains("You work through one tool, `bash`: a real bash in a sandbox, with no network. The project is at /work."),
        "{prompt}"
    );
}

// The baseline never runs unjailed.

#[tokio::test]
async fn a_jail_that_cannot_be_set_up_fails_with_bwraps_message() {
    let (_bin, path) = common::failing_bwrap();
    let factory = BaselineFactory::from_path(Some(path.as_os_str()));
    let probe = factory.probe().await.unwrap_err();
    assert_eq!(probe, "bwrap: setting up uid map: Permission denied");
    let dir = project();
    let Err(error) = factory.create(settings(dir.path())).await else {
        panic!("a jail came up");
    };
    assert!(
        matches!(&error, ShellSetupError::Other(m) if m.contains("uid map")),
        "{error}"
    );
    assert!(factory.failure().unwrap().contains("uid map"));

    let missing = BaselineFactory::from_path(Some(std::ffi::OsStr::new("/nonexistent")));
    assert!(missing.probe().await.unwrap_err().contains("bwrap"));
}

#[tokio::test]
async fn the_jail_of_this_host_comes_up() {
    factory().probe().await.unwrap();
}
