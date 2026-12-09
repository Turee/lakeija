//! The `shell` spec, scenario by scenario, against the real bashkit adapter
//! over temporary project directories.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lakeija_agent::shell::{
    BashkitShell, CommandResult, FileError, FileErrorKind, FileKind, HostCommand,
    HostCommandOutput, HostContext, Shell, ShellSettings,
};
use tempfile::TempDir;

/// A temporary directory holding `project/` and, next to it, `outside.txt`.
struct Fixture {
    _root: TempDir,
    project: PathBuf,
    outside: PathBuf,
}

const OUTSIDE_CONTENT: &str = "secret next to the project";

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("README.md"), "# demo project\n").unwrap();
    let outside = root.path().join("outside.txt");
    fs::write(&outside, OUTSIDE_CONTENT).unwrap();
    Fixture {
        _root: root,
        project,
        outside,
    }
}

async fn shell_with(settings: ShellSettings) -> BashkitShell {
    BashkitShell::new(settings).await.unwrap()
}

async fn shell(project: &Path) -> BashkitShell {
    shell_with(ShellSettings::new(project, "the brief")).await
}

fn assert_read_only_error(result: &CommandResult) {
    assert_ne!(result.exit_code, 0, "{result:?}");
    assert!(
        result.stderr.contains("read-only"),
        "stderr should say read-only: {result:?}"
    );
}

// Requirement: A shell port

/// The loop's view: a `dyn Shell` that hands back lakeija's own result.
async fn run_through_port(shell: &mut dyn Shell, command: &str) -> CommandResult {
    shell.run(command).await
}

#[tokio::test]
async fn the_loop_does_not_see_bashkit() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = run_through_port(&mut shell, "echo out; echo err >&2; false").await;
    assert_eq!(
        result,
        CommandResult {
            stdout: "out\n".into(),
            stderr: "err\n".into(),
            exit_code: 1,
        }
    );
}

#[test]
fn no_bashkit_name_outside_the_adapter() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let adapter = src.join("shell").join("bashkit_shell.rs");
    let mut files = vec![src.clone()];
    let mut offenders = Vec::new();
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else if path != adapter {
            let text = fs::read_to_string(&path).unwrap();
            if text.contains("bashkit::") || text.contains("use bashkit") {
                offenders.push(path);
            }
        }
    }
    assert!(offenders.is_empty(), "bashkit named in {offenders:?}");
}

#[test]
fn bashkit_git_is_off() {
    let manifest = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("Cargo.toml"),
    )
    .unwrap();
    let bashkit_line = manifest.lines().find(|l| l.starts_with("bashkit")).unwrap();
    assert!(!bashkit_line.contains("git"), "{bashkit_line}");
}

#[tokio::test]
async fn git_is_not_a_working_command() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("git init").await;
    assert_ne!(result.exit_code, 0, "{result:?}");
    assert!(!fx.project.join(".git").exists());
}

// Requirement: Project mounted at /work

#[tokio::test]
async fn reads_and_writes_reach_the_project() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("echo hi > note.txt && cat README.md").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(
        fs::read_to_string(fx.project.join("note.txt")).unwrap(),
        "hi\n"
    );
    assert_eq!(result.stdout, "# demo project\n");
}

#[tokio::test]
async fn the_run_starts_in_work() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    assert_eq!(shell.run("pwd").await.stdout, "/work\n");
}

#[tokio::test]
async fn escapes_stay_inside() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    for command in [
        "cat ../outside.txt",
        "cat /work/../outside.txt",
        "cd .. && cat outside.txt",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
        assert!(!result.stdout.contains(OUTSIDE_CONTENT), "{command}");
        assert!(!result.stderr.contains(OUTSIDE_CONTENT), "{command}");
    }
}

#[tokio::test]
async fn symlinks_out_of_the_project_stay_inside() {
    let fx = fixture();
    std::os::unix::fs::symlink(&fx.outside, fx.project.join("absolute")).unwrap();
    std::os::unix::fs::symlink("../outside.txt", fx.project.join("relative")).unwrap();
    let mut shell = shell(&fx.project).await;
    for command in ["cat absolute", "cat relative"] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
        assert!(!result.stdout.contains(OUTSIDE_CONTENT), "{command}");
    }
    // A link's target is a path in the virtual file system: writing through
    // `relative` may create `/outside.txt` there, but never touches the host.
    for command in ["echo x > absolute", "echo x >> relative", "cat relative"] {
        let result = shell.run(command).await;
        assert!(!result.stdout.contains(OUTSIDE_CONTENT), "{command}");
    }
    assert_eq!(fs::read_to_string(&fx.outside).unwrap(), OUTSIDE_CONTENT);
    let next_to_project = fs::read_dir(fx.project.parent().unwrap()).unwrap().count();
    assert_eq!(next_to_project, 2);
}

// Requirement: .git is read-only

const GIT_CONFIG: &str = "[core]\n\tbare = false\n";

fn with_git_dir(project: &Path) {
    fs::create_dir_all(project.join(".git").join("hooks")).unwrap();
    fs::write(project.join(".git").join("config"), GIT_CONFIG).unwrap();
}

#[tokio::test]
async fn writing_git_config_fails() {
    let fx = fixture();
    with_git_dir(&fx.project);
    let mut shell = shell(&fx.project).await;
    let result = shell.run("echo x >> .git/config").await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert_read_only_error(&result);
    assert_eq!(
        fs::read_to_string(fx.project.join(".git").join("config")).unwrap(),
        GIT_CONFIG
    );
}

#[tokio::test]
async fn the_git_dir_cannot_be_changed_in_any_way() {
    let fx = fixture();
    with_git_dir(&fx.project);
    let mut shell = shell(&fx.project).await;
    shell.run("echo payload > payload.sh").await;
    for command in [
        "echo x > .git/hooks/pre-commit",
        "cp payload.sh .git/hooks/pre-commit",
        "mv payload.sh .git/hooks/post-checkout",
        "mkdir .git/info",
        "touch .git/new",
        "chmod 777 .git/config",
        "rm .git/config",
        "mv .git elsewhere",
        "ln -s payload.sh .git/hooks/pre-push",
        "ln -s .git g && echo x >> g/config",
        "cd .git && echo x > config",
        "echo x | tee .git/config",
        "sed -i s/bare/xx/ .git/config",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    // `rm -f` exits 0 on a read-only file (bashkit issue #6); what counts is
    // that nothing on disk changes.
    shell.run("rm -rf .git; rm -f .git/config").await;
    assert_eq!(
        fs::read_to_string(fx.project.join(".git").join("config")).unwrap(),
        GIT_CONFIG
    );
    let entries: Vec<_> = fs::read_dir(fx.project.join(".git"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(
        fs::read_dir(fx.project.join(".git").join("hooks"))
            .unwrap()
            .next()
            .is_none()
    );
    // Reading is still fine.
    let read = shell.run("cat /work/.git/config").await;
    assert_eq!(read.stdout, GIT_CONFIG);
}

#[tokio::test]
async fn links_into_git_do_not_open_it() {
    let fx = fixture();
    with_git_dir(&fx.project);
    std::os::unix::fs::symlink(".git", fx.project.join("gitlink")).unwrap();
    std::os::unix::fs::symlink(".", fx.project.join("self")).unwrap();
    std::os::unix::fs::symlink(".git/config", fx.project.join("configlink")).unwrap();
    let mut shell = shell(&fx.project).await;
    for command in [
        "echo x >> gitlink/config",
        "echo x > gitlink/hooks/pre-commit",
        "echo x >> self/.git/config",
        "echo x >> self/self/gitlink/config",
        "echo x >> configlink",
        "mv gitlink/config moved",
        "ln -s . d && echo x >> d/.git/config",
        "mkdir -p deep && ln -s ../.git deep/g && echo x >> deep/g/config",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    shell.run("rm -f gitlink/config self/.git/config").await;
    assert_eq!(
        fs::read_to_string(fx.project.join(".git").join("config")).unwrap(),
        GIT_CONFIG
    );
    assert!(
        fs::read_dir(fx.project.join(".git").join("hooks"))
            .unwrap()
            .next()
            .is_none()
    );
    // The links themselves are the project's to change.
    let result = shell
        .run("rm gitlink && echo x > gitlink && cat gitlink")
        .await;
    assert_eq!(result.stdout, "x\n", "{result:?}");
}

const GIT_FILE: &str = "gitdir: /somewhere/.git/worktrees/project\n";

#[tokio::test]
async fn a_git_file_is_protected_too() {
    let fx = fixture();
    fs::write(fx.project.join(".git"), GIT_FILE).unwrap();
    std::os::unix::fs::symlink(".git", fx.project.join("gitlink")).unwrap();
    let mut shell = shell(&fx.project).await;
    for command in [
        "echo gitdir: /tmp/x > .git",
        "echo gitdir: /tmp/x > gitlink",
        "echo x >> ./sub/../.git",
        "echo x >> .git",
        "rm .git",
        "mv .git elsewhere",
        "mv README.md .git",
        "cp README.md .git",
        "chmod 777 .git",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    assert_eq!(
        fs::read_to_string(fx.project.join(".git")).unwrap(),
        GIT_FILE
    );
    assert_eq!(shell.run("cat .git").await.stdout, GIT_FILE);
}

#[tokio::test]
async fn a_missing_git_entry_cannot_be_created() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    for command in ["mkdir .git", "echo gitdir: /tmp/x > .git"] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    assert!(!fx.project.join(".git").exists());
}

#[tokio::test]
async fn other_dot_git_names_are_writable() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("echo x > .gitignore && mkdir -p sub/.github && echo y > sub/.github/ci.yml")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(fx.project.join(".gitignore").exists());
}

// Requirement: lakeija.json is read-only

const PROJECT_CONFIG: &str = "{\"commands\": {}}\n";

fn with_project_config(project: &Path) {
    fs::write(project.join("lakeija.json"), PROJECT_CONFIG).unwrap();
}

fn assert_project_config_unchanged(project: &Path) {
    assert_eq!(
        fs::read_to_string(project.join("lakeija.json")).unwrap(),
        PROJECT_CONFIG
    );
}

#[tokio::test]
async fn writing_lakeija_json_fails() {
    let fx = fixture();
    with_project_config(&fx.project);
    let mut shell = shell(&fx.project).await;
    for command in [
        "echo '{}' > lakeija.json",
        "rm lakeija.json",
        "mv lakeija.json x",
    ] {
        let result = shell.run(command).await;
        assert_read_only_error(&result);
    }
    assert_project_config_unchanged(&fx.project);
}

#[tokio::test]
async fn lakeija_json_cannot_be_changed_in_any_way() {
    let fx = fixture();
    with_project_config(&fx.project);
    std::os::unix::fs::symlink("lakeija.json", fx.project.join("configlink")).unwrap();
    let before = fs::metadata(fx.project.join("lakeija.json"))
        .unwrap()
        .permissions();
    let mut shell = shell(&fx.project).await;
    shell.run("echo '{}' > n && mkdir -p src").await;
    for command in [
        "echo x >> lakeija.json",
        "echo x | tee lakeija.json",
        "sed -i s/commands/x/ lakeija.json",
        "cp n lakeija.json",
        "mv n lakeija.json",
        "chmod 777 lakeija.json",
        "touch lakeija.json",
        "cd src && echo x > ../lakeija.json",
        "cd /work && echo x >> ./src/../lakeija.json",
        "echo x > LAKEIJA.JSON",
        "ln -s lakeija.json l && echo x >> l",
        "echo x >> configlink",
        "echo x > configlink",
        "cp n configlink",
        "chmod 777 configlink",
        "ln -s . d && echo x >> d/lakeija.json",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    shell.run("rm -f lakeija.json; rm -rf lakeija.json").await;
    assert_project_config_unchanged(&fx.project);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions();
    assert_eq!(mode(&fx.project.join("lakeija.json")), before);
}

#[tokio::test]
async fn creating_lakeija_json_fails() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    for command in [
        "echo '{}' > lakeija.json",
        "mkdir lakeija.json",
        "echo '{}' > n && mv n lakeija.json",
        "cp README.md lakeija.json",
    ] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    assert!(!fx.project.join("lakeija.json").exists());
}

#[tokio::test]
async fn reading_lakeija_json_works() {
    let fx = fixture();
    with_project_config(&fx.project);
    let mut shell = shell(&fx.project).await;
    let result = shell.run("cat lakeija.json").await;
    assert_eq!(result.stdout, PROJECT_CONFIG, "{result:?}");
}

#[tokio::test]
async fn lakeija_json_below_the_root_is_writable() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("mkdir -p sub && echo x > sub/lakeija.json && echo y > lakeija.json.bak")
        .await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(fx.project.join("sub").join("lakeija.json").exists());
}

// Requirement: The brief at /task/brief.md

#[tokio::test]
async fn reading_the_brief() {
    let fx = fixture();
    let mut shell = shell_with(ShellSettings::new(&fx.project, "fix the typo")).await;
    let result = shell.run("cat /task/brief.md").await;
    assert_eq!(result.stdout, "fix the typo");
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn writing_the_brief() {
    let fx = fixture();
    let mut shell = shell_with(ShellSettings::new(&fx.project, "fix the typo")).await;
    assert_read_only_error(&shell.run("echo x > /task/brief.md").await);
    assert_read_only_error(&shell.run("echo x | tee /task/brief.md").await);
    assert_eq!(shell.run("cat /task/brief.md").await.stdout, "fix the typo");
}

// Requirement: State persists between commands

#[tokio::test]
async fn cd_and_variables_carry_over() {
    let fx = fixture();
    fs::create_dir(fx.project.join("src")).unwrap();
    let mut shell = shell(&fx.project).await;
    shell.run("cd src && export FOO=1").await;
    let result = shell.run("pwd; echo $FOO").await;
    assert_eq!(result.stdout, "/work/src\n1\n");
}

#[tokio::test]
async fn functions_and_aliases_carry_over() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    shell
        .run("greet() { echo \"hello $1\"; }; shopt -s expand_aliases; alias hi='echo hi'")
        .await;
    let result = shell.run("greet you; hi").await;
    assert_eq!(result.stdout, "hello you\nhi\n", "{result:?}");
}

// Requirement: Failures become shell errors

#[tokio::test]
async fn parse_error() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("if then fi").await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.starts_with("bash: "), "{result:?}");
    assert_eq!(shell.run("echo ok").await.stdout, "ok\n");
}

#[tokio::test]
async fn timeout() {
    let fx = fixture();
    let mut settings = ShellSettings::new(&fx.project, "brief");
    settings.timeout = Duration::from_secs(1);
    let mut shell = shell_with(settings).await;
    let result = shell.run("sleep 5").await;
    assert_eq!(result.exit_code, 124, "{result:?}");
    assert!(result.stderr.starts_with("bash: "), "{result:?}");
    assert!(result.stderr.contains("timeout"), "{result:?}");
    assert_eq!(shell.run("echo ok").await.stdout, "ok\n");
}

#[tokio::test]
async fn timeout_of_a_busy_loop() {
    let fx = fixture();
    let mut settings = ShellSettings::new(&fx.project, "brief");
    settings.timeout = Duration::from_secs(1);
    let mut shell = shell_with(settings).await;
    let start = std::time::Instant::now();
    let result = shell
        .run("while true; do while true; do :; done; done")
        .await;
    let took = start.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(result.exit_code, 124, "{result:?}");
    assert!(result.stderr.contains("timeout"), "{result:?}");
    assert_eq!(shell.run("echo ok").await.stdout, "ok\n");
}

#[test]
fn the_default_timeout_is_ten_minutes() {
    let settings = ShellSettings::new("/nowhere", "brief");
    assert_eq!(settings.timeout, Duration::from_secs(600));
    assert_eq!(settings.output_budget, 30_000);
}

// Requirement: Limits sized for an agent

#[tokio::test]
async fn many_commands_in_one_run() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    for i in 0..1500 {
        let result = shell.run(&format!("echo {i}")).await;
        assert_eq!(result.stdout, format!("{i}\n"), "call {i}: {result:?}");
    }
}

#[tokio::test]
async fn a_long_loop() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("for i in $(seq 1 20000); do :; done; echo end")
        .await;
    assert_eq!(result.stdout, "end\n", "{result:?}");
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn many_commands_in_one_call() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("n=0; while [ $n -lt 200000 ]; do n=$((n+1)); done; echo $n")
        .await;
    assert_eq!(result.stdout, "200000\n", "{result:?}");
}

// Requirement: No network and no host processes

#[tokio::test]
async fn network_is_refused() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("curl https://example.com").await;
    assert_ne!(result.exit_code, 0, "{result:?}");
}

#[tokio::test]
async fn host_programs_do_not_run() {
    let fx = fixture();
    let marker = fx.project.join("ran");
    let mut shell = shell(&fx.project).await;
    let script = format!("/bin/sh -c 'touch {}'", marker.display());
    let result = shell.run(&script).await;
    assert_ne!(result.exit_code, 0, "{result:?}");
    assert!(!marker.exists());
}

/// With no registered commands nothing reaches the host. `exec /bin/ls`
/// exits 0, but runs the shell's own `ls` on the virtual file system.
#[tokio::test]
async fn no_other_way_to_the_host() {
    let fx = fixture();
    let marker = fx.project.join("ran");
    let mut shell = shell(&fx.project).await;
    let result = shell.run("bash -c 'cargo --version'").await;
    assert_ne!(result.exit_code, 0, "{result:?}");
    for command in [
        format!("bash -c 'touch {}'", marker.display()),
        format!("exec /usr/bin/touch {}", marker.display()),
        format!("exec /usr/bin/env touch {}", marker.display()),
    ] {
        shell.run(&command).await;
    }
    assert!(!marker.exists());
}

// Requirement: Output cut to a budget

#[tokio::test]
async fn long_output() {
    let fx = fixture();
    let mut shell = shell(&fx.project).await;
    let result = shell.run("seq 1 100000").await;
    assert_eq!(result.exit_code, 0);
    let total = result.stdout.len() + result.stderr.len();
    assert!(total <= 30_100, "{total} bytes");
    assert!(result.stdout.starts_with("1\n"));
    assert!(result.stdout.trim_end().ends_with("\n100000"));
    let full: usize = (1..=100000).map(|i: u32| i.to_string().len() + 1).sum();
    let cut = full - 30_000;
    assert!(
        result
            .stdout
            .contains(&format!("[... {cut} bytes cut ...]")),
        "no marker for {cut} bytes"
    );
}

#[tokio::test]
async fn a_smaller_budget_is_honoured_and_the_exit_code_kept() {
    let fx = fixture();
    let mut settings = ShellSettings::new(&fx.project, "brief");
    settings.output_budget = 100;
    let mut shell = shell_with(settings).await;
    let result = shell.run("seq 1 1000; exit 7").await;
    assert_eq!(result.exit_code, 7);
    assert!(result.stdout.len() < 150, "{result:?}");
    assert!(result.stdout.contains("bytes cut"));
}

// Host commands registered through the port

/// Echoes its arguments and stdin; `fail` exits 3; `stop` ends the script.
struct Probe {
    name: &'static str,
}

#[async_trait]
impl HostCommand for Probe {
    fn name(&self) -> &str {
        self.name
    }

    async fn run(&self, args: &[String], stdin: Option<&str>) -> HostCommandOutput {
        match self.name {
            "fail" => CommandResult::error("fail: it went wrong\n", 3).into(),
            "stop" => HostCommandOutput::from(CommandResult::ok("stopping\n")).and_end_script(),
            _ => CommandResult::ok(format!(
                "args={} stdin={}\n",
                args.join(","),
                stdin.unwrap_or("<none>").trim_end()
            ))
            .into(),
        }
    }
}

async fn shell_with_probes(project: &Path) -> BashkitShell {
    let mut settings = ShellSettings::new(project, "brief");
    settings.host_commands = ["probe", "fail", "stop"]
        .into_iter()
        .map(|name| Arc::new(Probe { name }) as Arc<dyn HostCommand>)
        .collect();
    shell_with(settings).await
}

#[tokio::test]
async fn a_host_command_runs_in_pipes_and_and_lists() {
    let fx = fixture();
    let mut shell = shell_with_probes(&fx.project).await;
    let result = shell.run("echo hello | probe a b | tr a-z A-Z").await;
    assert_eq!(result.stdout, "ARGS=A,B STDIN=HELLO\n", "{result:?}");
    let result = shell.run("probe x && echo after").await;
    assert_eq!(result.stdout, "args=x stdin=<none>\nafter\n", "{result:?}");
    let result = shell.run("echo $(probe y)").await;
    assert_eq!(result.stdout, "args=y stdin=<none>\n", "{result:?}");
}

#[tokio::test]
async fn a_failing_host_command_gives_an_exit_code() {
    let fx = fixture();
    let mut shell = shell_with_probes(&fx.project).await;
    let result = shell.run("fail").await;
    assert_eq!(result.exit_code, 3, "{result:?}");
    assert_eq!(result.stderr, "fail: it went wrong\n");
    let result = shell
        .run("fail && echo yes || echo no; fail; echo $?")
        .await;
    assert_eq!(result.stdout, "no\n3\n", "{result:?}");
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn a_host_command_can_end_the_script() {
    let fx = fixture();
    let mut shell = shell_with_probes(&fx.project).await;
    let result = shell.run("echo before; stop; echo after").await;
    assert_eq!(result.stdout, "before\nstopping\n", "{result:?}");
    assert_eq!(shell.run("echo next").await.stdout, "next\n");
}

// Requirement: Host commands know the working directory

/// Reports the shell's working directory it was called in.
struct Where;

#[async_trait]
impl HostCommand for Where {
    fn name(&self) -> &str {
        "where"
    }

    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        CommandResult::ok("no context\n").into()
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        _: &[String],
        _: Option<&str>,
    ) -> HostCommandOutput {
        CommandResult::ok(format!("{}\n", ctx.cwd())).into()
    }
}

#[tokio::test]
async fn a_host_command_after_cd() {
    let fx = fixture();
    fs::create_dir(fx.project.join("src")).unwrap();
    let mut settings = ShellSettings::new(&fx.project, "brief");
    settings.host_commands = vec![Arc::new(Where)];
    let mut shell = shell_with(settings).await;
    assert_eq!(shell.run("where").await.stdout, "/work\n");
    assert_eq!(shell.run("cd src && where").await.stdout, "/work/src\n");
    assert_eq!(shell.run("where").await.stdout, "/work/src\n");
}

#[tokio::test]
async fn existing_host_commands_need_no_context() {
    // `Probe` implements only `run`: the default `run_in` calls it.
    let fx = fixture();
    let mut shell = shell_with_probes(&fx.project).await;
    let result = shell.run("cd /tmp && probe a").await;
    assert_eq!(result.stdout, "args=a stdin=<none>\n", "{result:?}");
}

// Requirement: Host commands see the working directory and files

/// A host command that does file work through `ctx.files()`, by the first
/// argument: `read P`, `write P TEXT`, `remove P`, `mkdir P`, `kind P`.
/// Relative paths are resolved against the working directory.
struct Files;

#[async_trait]
impl HostCommand for Files {
    fn name(&self) -> &str {
        "files"
    }

    async fn run(&self, _: &[String], _: Option<&str>) -> HostCommandOutput {
        CommandResult::error("needs context\n", 2).into()
    }

    async fn run_in(
        &self,
        ctx: HostContext<'_>,
        args: &[String],
        _: Option<&str>,
    ) -> HostCommandOutput {
        let path = if args[1].starts_with('/') {
            args[1].clone()
        } else {
            format!("{}/{}", ctx.cwd(), args[1])
        };
        let files = ctx.files();
        let outcome: Result<String, FileError> = match args[0].as_str() {
            "read" => files
                .read(&path)
                .await
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
            "write" => files
                .write(&path, args[2].as_bytes())
                .await
                .map(|()| String::new()),
            "remove" => files.remove(&path).await.map(|()| String::new()),
            "mkdir" => files.create_dir_all(&path).await.map(|()| String::new()),
            "kind" => Ok(match files.kind(&path).await {
                Some(FileKind::File) => "file\n".to_owned(),
                Some(FileKind::Dir) => "dir\n".to_owned(),
                None => "none\n".to_owned(),
            }),
            other => panic!("unknown operation {other}"),
        };
        match outcome {
            Ok(out) => CommandResult::ok(out).into(),
            Err(error) => {
                CommandResult::error(format!("{:?}: {}\n", error.kind(), error.message()), 1).into()
            }
        }
    }
}

async fn shell_with_files(project: &Path) -> BashkitShell {
    let mut settings = ShellSettings::new(project, "brief");
    settings.host_commands = vec![Arc::new(Files)];
    shell_with(settings).await
}

#[tokio::test]
async fn a_host_command_reads_relative_to_the_working_directory() {
    let fx = fixture();
    fs::create_dir(fx.project.join("src")).unwrap();
    fs::write(fx.project.join("src").join("a.txt"), "inside src\n").unwrap();
    let mut shell = shell_with_files(&fx.project).await;
    let result = shell.run("cd src && files read a.txt").await;
    assert_eq!(result.stdout, "inside src\n", "{result:?}");
    assert_eq!(shell.run("files kind a.txt").await.stdout, "file\n");
    assert_eq!(shell.run("files kind /work/src").await.stdout, "dir\n");
    assert_eq!(shell.run("files kind nothing").await.stdout, "none\n");
    let missing = shell.run("files read nothing").await;
    assert!(missing.stderr.starts_with("NotFound"), "{missing:?}");
}

#[tokio::test]
async fn a_host_command_cannot_write_git() {
    let fx = fixture();
    with_git_dir(&fx.project);
    let mut shell = shell_with_files(&fx.project).await;
    let result = shell.run("files write /work/.git/config changed").await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert!(result.stderr.starts_with("ReadOnly"), "{result:?}");
    assert_eq!(
        FileError::new(FileErrorKind::ReadOnly, "x").kind(),
        FileErrorKind::ReadOnly
    );
    assert_eq!(
        fs::read_to_string(fx.project.join(".git").join("config")).unwrap(),
        GIT_CONFIG
    );
    let removal = shell.run("files remove /work/.git/config").await;
    assert!(removal.stderr.starts_with("ReadOnly"), "{removal:?}");
    assert!(fx.project.join(".git").join("config").exists());
}

#[tokio::test]
async fn a_host_command_changes_the_project_on_disk() {
    let fx = fixture();
    let mut shell = shell_with_files(&fx.project).await;
    let result = shell.run("files mkdir /work/a/b/c").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(fx.project.join("a/b/c").is_dir());
    let result = shell.run("files write /work/a/b/c/new.txt hello").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert_eq!(
        fs::read_to_string(fx.project.join("a/b/c/new.txt")).unwrap(),
        "hello"
    );
    assert_eq!(shell.run("cat a/b/c/new.txt").await.stdout, "hello");
    let result = shell.run("files remove /work/README.md").await;
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(!fx.project.join("README.md").exists());
}

#[tokio::test]
async fn files_do_not_leave_the_project_through_a_host_command() {
    let fx = fixture();
    let mut shell = shell_with_files(&fx.project).await;
    let result = shell.run("files read /work/../outside.txt").await;
    assert!(!result.stdout.contains(OUTSIDE_CONTENT), "{result:?}");
}

// Setup errors

#[tokio::test]
async fn a_missing_project_directory_is_a_setup_error() {
    let fx = fixture();
    let error = BashkitShell::new(ShellSettings::new(fx.project.join("nope"), "brief"))
        .await
        .err()
        .expect("setup should fail");
    assert!(error.to_string().contains("nope"), "{error}");
}

// Requirement: .git is read-only (at any depth)

const NESTED_HEAD: &str = "ref: refs/heads/main\n";

fn with_nested_git(project: &Path) {
    let git = project.join("vendor").join("foo").join(".git");
    fs::create_dir_all(&git).unwrap();
    fs::write(git.join("config"), GIT_CONFIG).unwrap();
    fs::write(git.join("HEAD"), NESTED_HEAD).unwrap();
}

#[tokio::test]
async fn writing_a_nested_git_config_fails() {
    let fx = fixture();
    with_nested_git(&fx.project);
    let mut shell = shell(&fx.project).await;
    let result = shell.run("echo x >> vendor/foo/.git/config").await;
    assert_eq!(result.exit_code, 1, "{result:?}");
    assert_read_only_error(&result);
    let config = fx.project.join("vendor/foo/.git/config");
    assert_eq!(fs::read_to_string(config).unwrap(), GIT_CONFIG);
}

#[tokio::test]
async fn a_link_into_a_nested_git_does_not_open_it() {
    let fx = fixture();
    with_nested_git(&fx.project);
    let mut shell = shell(&fx.project).await;
    let result = shell
        .run("ln -s vendor/foo/.git g && echo x >> g/config")
        .await;
    assert_ne!(result.exit_code, 0, "{result:?}");
    let config = fx.project.join("vendor/foo/.git/config");
    assert_eq!(fs::read_to_string(config).unwrap(), GIT_CONFIG);
}

#[tokio::test]
async fn creating_git_at_depth_fails() {
    let fx = fixture();
    fs::create_dir_all(fx.project.join("sub")).unwrap();
    let mut shell = shell(&fx.project).await;
    for command in ["mkdir -p sub/.git", "echo gitdir: /tmp/x > sub/.git"] {
        let result = shell.run(command).await;
        assert_ne!(result.exit_code, 0, "{command}: {result:?}");
    }
    assert!(!fx.project.join("sub").join(".git").exists());
}

#[tokio::test]
async fn nested_git_can_still_be_read() {
    let fx = fixture();
    with_nested_git(&fx.project);
    let mut shell = shell(&fx.project).await;
    let read = shell.run("cat vendor/foo/.git/HEAD").await;
    assert_eq!(read.stdout, NESTED_HEAD);
}
