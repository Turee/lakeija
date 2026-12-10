//! git, "A clean git environment": in a test binary of its own, because it
//! sets a variable in the process environment.

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_jail_holds_only_its_own_variables() {
    use std::process::Command;
    use std::sync::Arc;

    use lakeija_agent::GitCommand;
    use lakeija_agent::shell::{BashkitShell, Shell, ShellSettings};

    // SAFETY: the only test of this binary, set before any other thread of
    // it reads the environment.
    unsafe {
        std::env::set_var("LAKEIJA_GIT_ENV_MARKER", "lakeija-marker-value");
    }
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "maintenance.auto")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CONFIG_KEY_1", "gc.auto")
        .env("GIT_CONFIG_VALUE_1", "0")
        .status()
        .unwrap();
    assert!(status.success());
    let mut settings = ShellSettings::new(dir.path(), "brief");
    settings.host_commands = vec![Arc::new(GitCommand::new(dir.path()))];
    let mut shell = BashkitShell::new(settings).await.unwrap();

    let result = shell
        .run("export SHELL_ENV_MARKER=shell-marker-value; git -c 'alias.e=!export -p' e")
        .await;

    assert_eq!(result.exit_code, 0, "{result:?}");
    // `export -p` quotes the values, as bash or dash does.
    let env = result.stdout.replace(['"', '\''], "");
    for absent in [
        "LAKEIJA_GIT_ENV_MARKER",
        "lakeija-marker-value",
        "SHELL_ENV_MARKER",
        "shell-marker-value",
        "CARGO",
        "XDG_",
        "SSH_",
        "LD_",
    ] {
        assert!(!env.contains(absent), "{absent} in {env}");
    }
    for present in [
        "HOME=/nonexistent",
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_CONFIG_GLOBAL=/dev/null",
        "GIT_OPTIONAL_LOCKS=0",
        "GIT_TERMINAL_PROMPT=0",
    ] {
        assert!(
            env.lines().any(|line| line.contains(present)),
            "{present} not in {env}"
        );
    }
}
