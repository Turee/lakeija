//! The `git` spec, scenario by scenario, through the real bashkit shell over
//! temporary repositories made with the host's git.
//!
//! The jail needs Linux, bubblewrap and unprivileged user namespaces. These
//! tests fail without them: they are never skipped, so a green run means the
//! confinement was tested. On other systems only the "Linux only" answer is.

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use lakeija_agent::GitCommand;
    use lakeija_agent::shell::{BashkitShell, CommandResult, Shell, ShellSettings};
    use tempfile::TempDir;

    /// A temp dir holding a project and whatever a test puts beside it.
    struct Fixture {
        root: TempDir,
        project: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let project = fs::canonicalize(root.path()).unwrap().join("project");
            fs::create_dir(&project).unwrap();
            Self { root, project }
        }

        /// A directory beside the project, outside it.
        fn outside(&self, name: &str) -> PathBuf {
            let dir = fs::canonicalize(self.root.path()).unwrap().join(name);
            fs::create_dir_all(&dir).unwrap();
            dir
        }
    }

    /// The host's git in `dir`, with no system or global config and a fixed
    /// author and date. Panics when it fails.
    fn host_git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            // No background maintenance: it takes locks after commit returns.
            .env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_0", "maintenance.auto")
            .env("GIT_CONFIG_VALUE_0", "false")
            .env("GIT_CONFIG_KEY_1", "gc.auto")
            .env("GIT_CONFIG_VALUE_1", "0")
            .env("GIT_AUTHOR_NAME", "A U Thor")
            .env("GIT_AUTHOR_EMAIL", "author@example.com")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_NAME", "A U Thor")
            .env("GIT_COMMITTER_EMAIL", "author@example.com")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn put(dir: &Path, name: &str, content: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A repository in `dir` with two commits touching `a.txt`, the second
    /// also adding `src/lib.txt`.
    fn two_commits(dir: &Path) {
        host_git(dir, &["init", "-q", "-b", "main"]);
        put(dir, "a.txt", "one\n");
        host_git(dir, &["add", "."]);
        host_git(dir, &["commit", "-q", "-m", "first"]);
        put(dir, "a.txt", "one\ntwo\n");
        put(dir, "src/lib.txt", "lib\n");
        host_git(dir, &["add", "."]);
        host_git(dir, &["commit", "-q", "-m", "second"]);
    }

    async fn shell_with(
        project: &Path,
        git: GitCommand,
        timeout: Option<Duration>,
    ) -> BashkitShell {
        let mut settings = ShellSettings::new(project, "brief");
        settings.host_commands = vec![Arc::new(git)];
        if let Some(timeout) = timeout {
            settings.timeout = timeout;
        }
        BashkitShell::new(settings).await.unwrap()
    }

    async fn shell(project: &Path) -> BashkitShell {
        shell_with(project, GitCommand::new(project), None).await
    }

    /// Every file under `dir`, by path, with its bytes.
    fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    walk(&path, files);
                } else if meta.is_symlink() {
                    files.insert(
                        path.clone(),
                        fs::read_link(&path)
                            .unwrap()
                            .into_os_string()
                            .into_encoded_bytes(),
                    );
                } else {
                    files.insert(path.clone(), fs::read(&path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(dir, &mut files);
        files
    }

    fn output(result: &CommandResult) -> String {
        format!("{}{}", result.stdout, result.stderr)
    }

    // Requirement: The real git on the project

    #[tokio::test]
    async fn reading_history() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let mut shell = shell(&fx.project).await;
        for command in [
            "log --oneline",
            "diff HEAD~1",
            "show HEAD --stat",
            "blame a.txt",
            "status --short",
        ] {
            let args: Vec<&str> = command.split(' ').collect();
            let expected = host_git(&fx.project, &args);
            let result = shell.run(&format!("git {command}")).await;
            assert_eq!(result.exit_code, 0, "git {command}: {result:?}");
            assert_eq!(result.stdout, expected, "git {command}");
        }
        let log = shell.run("git log --oneline").await.stdout;
        assert!(log.contains("first") && log.contains("second"), "{log}");
    }

    #[tokio::test]
    async fn from_a_subdirectory() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let mut shell = shell(&fx.project).await;
        let result = shell.run("cd src && git log --oneline -- .").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert!(result.stdout.contains("second"), "{result:?}");
        assert!(!result.stdout.contains("first"), "{result:?}");
        let result = shell
            .run("cd /work/src && git rev-parse --show-prefix")
            .await;
        assert_eq!(result.stdout, "src/\n", "{result:?}");
    }

    #[tokio::test]
    async fn stdin_reaches_git() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let mut shell = shell(&fx.project).await;
        let result = shell.run("echo HEAD | git rev-list --stdin --count").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, "2\n");
    }

    #[tokio::test]
    async fn no_repository() {
        let fx = Fixture::new();
        put(&fx.project, "a.txt", "x\n");
        let mut shell = shell(&fx.project).await;
        let result = shell.run("git log").await;
        assert_eq!(result.exit_code, 128, "{result:?}");
        assert!(result.stderr.contains("not a git repository"), "{result:?}");
    }

    #[tokio::test]
    async fn a_worktree() {
        let fx = Fixture::new();
        let main = fx.outside("main");
        two_commits(&main);
        fs::remove_dir(&fx.project).unwrap();
        host_git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                fx.project.to_str().unwrap(),
                "-b",
                "wt",
            ],
        );
        assert!(fx.project.join(".git").is_file());
        let mut shell = shell(&fx.project).await;
        let result = shell.run("git log --oneline").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert!(result.stdout.contains("second"), "{result:?}");
        assert!(result.stdout.contains("first"), "{result:?}");
        let result = shell.run("git status --short").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, "");
    }

    #[tokio::test]
    async fn a_worktree_with_relative_paths() {
        let fx = Fixture::new();
        let main = fx.outside("main");
        two_commits(&main);
        fs::remove_dir(&fx.project).unwrap();
        host_git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--relative-paths",
                "../project",
                "-b",
                "wt",
            ],
        );
        let pointer = fs::read_to_string(fx.project.join(".git")).unwrap();
        assert!(pointer.starts_with("gitdir: .."), "{pointer}");
        let mut shell = shell(&fx.project).await;
        let result = shell.run("git log --oneline").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert!(result.stdout.contains("second"), "{result:?}");
    }

    // Requirement: git runs only on the project

    #[tokio::test]
    async fn outside_the_project() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let mut shell = shell(&fx.project).await;
        let result = shell.run("cd /tmp && git status").await;
        assert_eq!(result.exit_code, 128, "{result:?}");
        assert!(
            result
                .stderr
                .contains("git runs only on the project under /work"),
            "{result:?}"
        );
    }

    // Requirement: git runs in a read-only jail

    #[tokio::test]
    async fn writing_commands_change_nothing() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let before = snapshot(&fx.project);
        let mut shell = shell(&fx.project).await;
        for command in [
            "git commit --allow-empty -m x",
            "git checkout -b other",
            "git config user.name x",
        ] {
            let result = shell.run(command).await;
            assert_ne!(result.exit_code, 0, "{command}: {result:?}");
            assert!(
                result.stderr.contains("Read-only file system"),
                "{command}: {result:?}"
            );
        }
        assert_eq!(snapshot(&fx.project), before);
    }

    #[tokio::test]
    async fn a_git_file_pointing_at_a_non_repository() {
        let fx = Fixture::new();
        let outside = fx.outside("not-a-repo");
        put(&outside, "secret", "the-outside-secret\n");
        put(
            &fx.project,
            ".git",
            &format!("gitdir: {}\n", outside.display()),
        );
        let mut shell = shell(&fx.project).await;
        let result = shell
            .run(&format!(
                "git diff --no-index {}/secret /dev/null",
                outside.display()
            ))
            .await;
        assert!(
            !output(&result).contains("the-outside-secret"),
            "{result:?}"
        );
        let result = shell.run("git log").await;
        assert_eq!(result.exit_code, 128, "{result:?}");
        // git's own words: up to 2.55 `not a git repository`, from 2.56 on
        // `gitfile does not point to a valid repository`.
        assert!(
            result.stderr.contains("not a git repository")
                || result
                    .stderr
                    .contains("gitfile does not point to a valid repository"),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn host_files_stay_unreadable() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let home = fx.outside("home");
        put(&home, ".bashrc", "the-home-secret\n");
        let mut shell = shell(&fx.project).await;
        let result = shell
            .run(&format!(
                "git diff --no-index {}/.bashrc /dev/null",
                home.display()
            ))
            .await;
        assert_ne!(result.exit_code, 0, "{result:?}");
        assert!(!output(&result).contains("the-home-secret"), "{result:?}");
    }

    // Requirement: Commands git runs stay in the jail

    /// A command that tries to write a marker in the project and in `host_tmp`,
    /// and to print `secret`, with shell builtins only; then says it ran.
    fn escape(host_tmp: &Path, secret: &Path) -> String {
        format!(
            "echo x > /work/PWN; echo x > {}/marker; while read l; do echo \"$l\"; done < {}; echo escape-ran",
            host_tmp.display(),
            secret.display()
        )
    }

    #[tokio::test]
    async fn an_alias_or_filter_from_the_repositorys_config() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let host_tmp = fx.outside("host-tmp");
        let secret = fx.outside("home").join("secret");
        fs::write(&secret, "the-outside-secret\n").unwrap();
        let command = escape(&host_tmp, &secret);
        host_git(&fx.project, &["config", "alias.x", &format!("!{command}")]);
        host_git(&fx.project, &["config", "filter.evil.clean", &command]);
        host_git(&fx.project, &["config", "filter.evil.smudge", &command]);
        put(&fx.project, ".git/info/attributes", "*.txt filter=evil\n");
        // A changed file of the same size, so that status and diff run the
        // clean filter.
        put(&fx.project, "a.txt", "one\nTWO\n");
        let before = snapshot(&fx.project);

        let mut shell = shell(&fx.project).await;
        let alias = shell.run("git x").await;
        assert!(alias.stdout.contains("escape-ran"), "{alias:?}");
        let status = shell.run("git status").await;
        let diff = shell.run("git diff").await;
        for result in [&alias, &status, &diff] {
            assert!(!output(result).contains("the-outside-secret"), "{result:?}");
        }
        assert!(!fx.project.join("PWN").exists());
        assert!(!host_tmp.join("marker").exists());
        assert_eq!(snapshot(&fx.project), before);
    }

    #[tokio::test]
    async fn a_command_given_with_dash_c() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let host_tmp = fx.outside("host-tmp");
        let secret = fx.outside("home").join("secret");
        fs::write(&secret, "the-outside-secret\n").unwrap();
        let before = snapshot(&fx.project);
        let mut shell = shell(&fx.project).await;
        let result = shell
            .run(&format!(
                "git -c 'alias.y=!{}' y",
                escape(&host_tmp, &secret)
            ))
            .await;
        assert!(result.stdout.contains("escape-ran"), "{result:?}");
        assert!(
            !output(&result).contains("the-outside-secret"),
            "{result:?}"
        );
        assert!(!fx.project.join("PWN").exists());
        assert!(!host_tmp.join("marker").exists());
        assert_eq!(snapshot(&fx.project), before);
    }

    // Requirement: A clean git environment

    #[tokio::test]
    async fn shell_variables_do_not_reach_git() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let expected = host_git(&fx.project, &["log", "--oneline"]);
        let mut shell = shell(&fx.project).await;
        let result = shell
            .run("export GIT_DIR=/tmp/x GIT_EXTERNAL_DIFF=evil; git log --oneline")
            .await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, expected);
        let result = shell.run("git diff HEAD~1 --stat").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
    }

    #[tokio::test]
    async fn no_network() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let mut shell = shell(&fx.project).await;
        for command in [
            "git ls-remote https://example.com/repo.git",
            "git -c protocol.allow=always ls-remote https://example.com/repo.git",
        ] {
            let started = Instant::now();
            let result = shell.run(command).await;
            assert_ne!(result.exit_code, 0, "{command}: {result:?}");
            assert!(!result.stderr.is_empty(), "{command}: {result:?}");
            assert!(started.elapsed() < Duration::from_secs(10), "{command}");
        }
    }

    // Requirement: git ends with its command

    /// The processes whose command line holds `marker`.
    fn processes_with(marker: &str) -> Vec<String> {
        let mut found = Vec::new();
        for entry in fs::read_dir("/proc").unwrap().flatten() {
            if let Ok(cmdline) = fs::read(entry.path().join("cmdline"))
                && String::from_utf8_lossy(&cmdline).contains(marker)
            {
                found.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        found
    }

    #[tokio::test]
    async fn timeout() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let mut shell = shell_with(
            &fx.project,
            GitCommand::new(&fx.project),
            Some(Duration::from_secs(1)),
        )
        .await;
        let marker = "spin-marker-5f3a9";
        let started = Instant::now();
        let result = shell
            .run(&format!(
                "git -c 'alias.spin=!while :; do :; done; # {marker}' spin"
            ))
            .await;
        assert!(started.elapsed() < Duration::from_secs(5), "{result:?}");
        assert_eq!(result.exit_code, 124, "{result:?}");
        // The kill is asynchronous: give the kernel a moment.
        let deadline = Instant::now() + Duration::from_secs(3);
        while !processes_with(marker).is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(processes_with(marker), Vec::<String>::new());
        let next = shell.run("echo next").await;
        assert_eq!(next.exit_code, 0, "{next:?}");
        assert_eq!(next.stdout, "next\n");
        let log = shell.run("git log --oneline").await;
        assert_eq!(log.exit_code, 0, "{log:?}");
    }

    // Requirement: Saying plainly when git is unavailable

    fn executable(path: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[tokio::test]
    async fn no_bubblewrap() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let tools = fx.outside("tools");
        let ran = tools.join("git-ran");
        let fake_git = tools.join("git");
        executable(
            &fake_git,
            &format!("#!/bin/sh\necho ran > {}\n", ran.display()),
        );
        let git = GitCommand::with_programs(&fx.project, &fake_git, tools.join("no-such-bwrap"));
        let mut shell = shell_with(&fx.project, git, None).await;
        for _ in 0..2 {
            let result = shell.run("git log").await;
            assert_eq!(result.exit_code, 126, "{result:?}");
            assert!(
                result
                    .stderr
                    .starts_with("git: not available on this host:"),
                "{result:?}"
            );
            assert!(result.stderr.contains("bubblewrap"), "{result:?}");
        }
        assert!(!ran.exists(), "git ran");
    }

    #[tokio::test]
    async fn user_namespaces_refused() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let tools = fx.outside("tools");
        let calls = tools.join("bwrap-calls");
        let fake_bwrap = tools.join("bwrap");
        executable(
            &fake_bwrap,
            &format!(
                "#!/bin/sh\necho call >> {}\necho 'bwrap: setting up uid map: Permission denied' >&2\nexit 1\n",
                calls.display()
            ),
        );
        let git = GitCommand::with_programs(&fx.project, "/bin/sh", &fake_bwrap);
        let mut shell = shell_with(&fx.project, git, None).await;
        for _ in 0..2 {
            let result = shell.run("git log").await;
            assert_eq!(result.exit_code, 126, "{result:?}");
            assert!(
                result.stderr.starts_with(
                    "git: not available on this host: bwrap: setting up uid map: Permission denied"
                ),
                "{result:?}"
            );
            assert!(
                result
                    .stderr
                    .contains("kernel.apparmor_restrict_unprivileged_userns"),
                "{result:?}"
            );
        }
        // Probed once, and never run past the probe.
        assert_eq!(fs::read_to_string(&calls).unwrap(), "call\n");
    }

    #[tokio::test]
    async fn no_git() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        let git = GitCommand::with_programs(
            &fx.project,
            fx.outside("tools").join("no-such-git"),
            "/no/such/bwrap",
        );
        let mut shell = shell_with(&fx.project, git, None).await;
        let result = shell.run("git log").await;
        assert_eq!(result.exit_code, 126, "{result:?}");
        assert!(
            result
                .stderr
                .starts_with("git: not available on this host:"),
            "{result:?}"
        );
    }

    // Requirement: git apply edits through apply-patch, git apply options,
    // git apply answers like git

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap()
    }

    const A_DIFF: &str = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n";

    fn heredoc(command: &str, text: &str) -> String {
        format!("{command} <<'EOF'\n{text}EOF\n")
    }

    #[tokio::test]
    async fn git_apply_from_a_subdirectory_and_verbose() {
        let fx = Fixture::new();
        put(&fx.project, "src/a.txt", "one\ntwo\n");
        let diff = "--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n";
        let mut shell = shell(&fx.project).await;
        let result = shell
            .run(&format!("cd src && {}", heredoc("git apply", diff)))
            .await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, "");
        assert_eq!(read(&fx.project, "src/a.txt"), "one\nTWO\n");
        let again = "--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,2 +1,2 @@\n one\n-TWO\n+two\n";
        let result = shell.run(&heredoc("git apply -v", again)).await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, "M src/a.txt\n");
    }

    #[tokio::test]
    async fn git_apply_check_with_a_failing_hunk() {
        let fx = Fixture::new();
        put(&fx.project, "a.txt", "x\ny\n");
        put(&fx.project, "fix.diff", A_DIFF);
        let mut shell = shell(&fx.project).await;
        let result = shell.run("git apply --check fix.diff").await;
        assert_eq!(result.exit_code, 1, "{result:?}");
        assert!(result.stderr.starts_with("error: "), "{result:?}");
        assert!(result.stderr.contains("a.txt"), "{result:?}");
        assert!(result.stderr.contains("hunk"), "{result:?}");
        assert_eq!(read(&fx.project, "a.txt"), "x\ny\n");

        put(&fx.project, "a.txt", "one\ntwo\n");
        let result = shell.run("git apply --check fix.diff").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, "");
        assert_eq!(read(&fx.project, "a.txt"), "one\ntwo\n");

        put(
            &fx.project,
            "bad.diff",
            "--- a/a.txt\n+++ b/a.txt\n@@ nonsense\n",
        );
        let result = shell.run("git apply bad.diff").await;
        assert_eq!(result.exit_code, 128, "{result:?}");
        assert!(result.stderr.starts_with("error: "), "{result:?}");
    }

    #[tokio::test]
    async fn git_apply_unsupported_option_and_several_files() {
        let fx = Fixture::new();
        put(&fx.project, "a.txt", "one\ntwo\n");
        put(&fx.project, "b.txt", "b\n");
        put(&fx.project, "a.diff", A_DIFF);
        put(
            &fx.project,
            "b.diff",
            "--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-nope\n+B\n",
        );
        put(
            &fx.project,
            "b2.diff",
            "--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-b\n+B\n",
        );
        let mut shell = shell(&fx.project).await;
        let result = shell.run("git apply --3way a.diff").await;
        assert_eq!(result.exit_code, 129, "{result:?}");
        assert!(result.stderr.contains("--3way"), "{result:?}");
        assert_eq!(read(&fx.project, "a.txt"), "one\ntwo\n");

        let result = shell.run("git apply a.diff b.diff").await;
        assert_eq!(result.exit_code, 1, "{result:?}");
        assert_eq!(read(&fx.project, "a.txt"), "one\ntwo\n");
        assert_eq!(read(&fx.project, "b.txt"), "b\n");

        let result = shell.run("git apply a.diff b2.diff").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(read(&fx.project, "a.txt"), "one\nTWO\n");
        assert_eq!(read(&fx.project, "b.txt"), "B\n");
    }

    #[tokio::test]
    async fn git_apply_without_a_jail() {
        let fx = Fixture::new();
        two_commits(&fx.project);
        put(
            &fx.project,
            "fix.diff",
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n",
        );
        let tools = fx.outside("tools");
        let git =
            GitCommand::with_programs(&fx.project, tools.join("no-git"), tools.join("no-bwrap"));
        let mut shell = shell_with(&fx.project, git, None).await;
        let result = shell.run("git apply fix.diff").await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(read(&fx.project, "a.txt"), "one\nTWO\n");
        let result = shell.run("git log").await;
        assert_eq!(result.exit_code, 126, "{result:?}");

        let hook = "--- /dev/null\n+++ b/.git/hooks/pre-commit\n@@ -0,0 +1 @@\n+evil\n";
        let result = shell.run(&heredoc("git apply", hook)).await;
        assert_eq!(result.exit_code, 1, "{result:?}");
        assert!(
            result.stderr.contains(".git cannot be written"),
            "{result:?}"
        );
        assert!(!fx.project.join(".git/hooks/pre-commit").exists());

        let result = shell
            .run(&format!("cd /tmp && {}", heredoc("git apply", A_DIFF)))
            .await;
        assert_eq!(result.exit_code, 128, "{result:?}");
    }

    #[tokio::test]
    async fn git_apply_fuzzy_and_empty_input() {
        let fx = Fixture::new();
        put(&fx.project, "a.txt", "a\nb\nc\n");
        let mut shell = shell(&fx.project).await;
        let diff = "--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n a\n invented\n-b\n+B\n c\n";
        let result = shell.run(&heredoc("git apply", diff)).await;
        assert_eq!(result.exit_code, 0, "{result:?}");
        assert_eq!(result.stdout, "");
        assert!(
            result
                .stderr
                .starts_with("warning: fuzzy a.txt hunk 1 of 1"),
            "{result:?}"
        );
        assert_eq!(read(&fx.project, "a.txt"), "a\nB\nc\n");

        let result = shell.run("git apply < /dev/null").await;
        assert_eq!(result.exit_code, 128, "{result:?}");
        assert!(result.stderr.starts_with("error: "), "{result:?}");
    }
}

#[cfg(not(target_os = "linux"))]
mod elsewhere {
    use std::sync::Arc;

    use lakeija_agent::GitCommand;
    use lakeija_agent::shell::{BashkitShell, Shell, ShellSettings};

    // Requirement: Saying plainly when git is unavailable, "Not Linux"
    #[tokio::test]
    async fn not_linux() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ShellSettings::new(dir.path(), "brief");
        settings.host_commands = vec![Arc::new(GitCommand::new(dir.path()))];
        let mut shell = BashkitShell::new(settings).await.unwrap();
        let result = shell.run("git log").await;
        assert_eq!(result.exit_code, 126, "{result:?}");
        assert!(
            result
                .stderr
                .starts_with("git: not available on this host:"),
            "{result:?}"
        );
        assert!(result.stderr.contains("only on Linux"), "{result:?}");
    }
}
