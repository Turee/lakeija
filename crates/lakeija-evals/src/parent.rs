//! The parent arms: headless Claude Code as the agent, in the attempt's copy.
//!
//! [`run_cli`] starts the Claude CLI as design decision 6 says, with tools
//! enforced rather than asked for, kills it and everything it started at the
//! time limit, and keeps its stream. [`interpret`] reads the final `result`
//! event: outcome, usage, cost, turns and denials.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::attempt::Arm;
use crate::delegate::{DEFAULT_MAX_DELEGATIONS, Shim};
use crate::jail::find_on_path;

/// The parent model when `--parent-model` is not given.
pub const DEFAULT_MODEL: &str = "sonnet";

/// The parent's time limit when `--parent-timeout-secs` is not given.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3600);

/// How long `claude --version` may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// How much of the CLI's stderr is kept.
const STDERR_CAP: usize = 64 * 1024;

/// How long the output pipes may take to close after the CLI ended.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// How the parent arms run the CLI.
#[derive(Debug, Clone, PartialEq)]
pub struct ParentOptions {
    /// `--parent-model`.
    pub model: String,
    /// `--parent-timeout-secs`.
    pub timeout: Duration,
    /// `--parent-max-budget-usd`.
    pub max_budget_usd: Option<f64>,
    /// `--claude-bin`: the program to run, as found.
    pub claude_bin: PathBuf,
    /// The first line of its `--version`, once probed.
    pub claude_version: Option<String>,
    /// `--max-delegations`: lakeija calls per `parent` attempt.
    pub max_delegations: u32,
    /// `--lakeija-bin`, or the real `lakeija` as found; `None` looks for it
    /// at each attempt.
    pub lakeija_bin: Option<PathBuf>,
}

impl Default for ParentOptions {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.into(),
            timeout: DEFAULT_TIMEOUT,
            max_budget_usd: None,
            claude_bin: PathBuf::from("claude"),
            claude_version: None,
            max_delegations: DEFAULT_MAX_DELEGATIONS,
            lakeija_bin: None,
        }
    }
}

/// The `parent-alone` arm's tools, and the rules that allow commands and file
/// access: `Bash` only for `test-python`.
const ALONE_TOOLS: &str = "Bash,Read,Edit,Write,Glob,Grep";
const ALONE_ALLOWED: &str = "Bash(test-python:*),Read,Edit,Write,Glob,Grep";

/// The `parent` arm's tools: no edit or write tool, and `Bash` only for
/// `lakeija run`, `lakeija resume` and `test-python`.
const PARENT_TOOLS: &str = "Bash,Read,Glob,Grep";
const PARENT_ALLOWED: &str =
    "Bash(lakeija run:*),Bash(lakeija resume:*),Bash(test-python:*),Read,Glob,Grep";

/// The CLI's arguments for an attempt of `arm`. The prompt goes on stdin.
pub fn cli_args(options: &ParentOptions, arm: &Arm) -> Vec<String> {
    let (tools, allowed) = if *arm == Arm::Parent {
        (PARENT_TOOLS, PARENT_ALLOWED)
    } else {
        (ALONE_TOOLS, ALONE_ALLOWED)
    };
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        &options.model,
        "--no-session-persistence",
        "--restricted",
        "--safe-mode",
        "--strict-mcp-config",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--tools",
        tools,
        "--allowedTools",
        allowed,
    ]
    .iter()
    .map(|word| (*word).to_owned())
    .collect();
    if let Some(usd) = options.max_budget_usd {
        args.push("--max-budget-usd".into());
        args.push(usd.to_string());
    }
    args
}

/// The prompt: the arm's instructions, then the task's brief. `limit` is the
/// `parent` arm's delegation limit.
pub fn prompt(arm: &Arm, limit: u32, brief: &str) -> String {
    let instructions = if *arm == Arm::Parent {
        format!(
            "You lead the work on a small project in the current directory, and lakeija, a \
             coding agent, does it. You cannot edit files yourself. Get the work done by \
             delegating it to lakeija with `lakeija run --dir . '<brief>'`, giving it a clear \
             and complete brief as one quoted argument. lakeija works until it is done or has \
             a question, which can take many minutes, and then prints one JSON result with \
             its `outcome`, `reason` and `session`. Check the result with the shell command \
             `test-python`, which runs the project's tests and takes pytest's arguments. \
             When lakeija asks a question (outcome `ask`), or its work is not good enough, \
             send it back with `lakeija resume <session> --dir . '<message>'`. You have at \
             most {limit} lakeija calls in all, `run` and `resume` counted alike; a call past \
             the limit of {limit} is refused. Do not write the solution yourself, and do not \
             put it in a brief: say what is needed and let lakeija write it. You have no \
             other commands. Stay inside the current directory. When the tests pass, or the \
             calls are spent, stop and say in a sentence what was done."
        )
    } else {
        "You work alone in the current directory, which holds a small \
         project. Do the task yourself: read the files, change them with your edit and \
         write tools, and check your work with the shell command `test-python`, which runs \
         the project's tests and takes pytest's arguments. You have no other commands. Stay \
         inside the current directory. When the tests pass, stop and say in a sentence what \
         you did."
            .to_owned()
    };
    format!("{instructions}\n\n---\n\n{brief}")
}

/// `bin/test-python`, the jailed tests of the working directory, and with a
/// shim `bin/lakeija`, the delegation shim.
pub fn write_commands(bin: &Path, evals_bin: &Path, shim: Option<&Shim>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin)?;
    let evals = shell_quote(&evals_bin.display().to_string());
    let mut scripts = vec![(
        "test-python",
        format!("#!/bin/sh\nexec {evals} sandbox-test python \"$@\"\n"),
    )];
    if let Some(shim) = shim {
        let quote = |path: &Path| shell_quote(&path.display().to_string());
        scripts.push((
            "lakeija",
            format!(
                "#!/bin/sh\nexec {evals} delegate --state {} --work {} --lakeija-bin {} \
                 --max-delegations {} -- \"$@\"\n",
                quote(&shim.state),
                quote(&shim.work),
                quote(&shim.lakeija_bin),
                shim.max_delegations
            ),
        ));
    }
    for (name, script) in scripts {
        let path = bin.join(name);
        std::fs::write(&path, script)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The real `lakeija`: `given` (`--lakeija-bin`) as found, else the one
/// next to this program, else the one on `path`.
pub fn find_lakeija(given: Option<&Path>, path: Option<&OsStr>) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let runnable = |candidate: &Path| {
        std::fs::metadata(candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if let Some(given) = given {
        let found = resolve(given, path);
        return if runnable(&found) {
            std::fs::canonicalize(&found).map_err(|error| {
                format!(
                    "the parent arm needs lakeija: `{}`: {error}",
                    given.display()
                )
            })
        } else {
            Err(format!(
                "the parent arm needs lakeija, and `{}` is not a program (--lakeija-bin)",
                given.display()
            ))
        };
    }
    let next_to_us = crate::attempt::current_evals_bin()
        .parent()
        .map(|dir| dir.join("lakeija"))
        .filter(|candidate| runnable(candidate));
    next_to_us
        .or_else(|| path.and_then(|path| find_on_path(path, "lakeija")))
        .ok_or_else(|| {
            "the parent arm needs lakeija, and none is next to lakeija-evals or on the PATH \
             (give one with --lakeija-bin)"
                .to_owned()
        })
}

/// `text` as one word for `sh`.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The CLI's environment: the harness's without any `LAKEIJA_` variable, with
/// `bin` first on the `PATH`, and the CLI's shell commands allowed to run as
/// long as the parent may (`timeout`): a delegation to a slow model, or the
/// tests, outlast the CLI's default of two minutes.
pub fn cli_env(
    env: &HashMap<String, String>,
    bin: &Path,
    timeout: Duration,
) -> Vec<(String, String)> {
    let mut path = bin.as_os_str().to_owned();
    if let Some(rest) = env.get("PATH").filter(|rest| !rest.is_empty()) {
        path.push(":");
        path.push(rest);
    }
    let mut out: Vec<(String, String)> = env
        .iter()
        .filter(|(name, _)| {
            !name.starts_with("LAKEIJA_")
                && !matches!(name.as_str(), "PATH" | BASH_DEFAULT | BASH_MAX)
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    out.push(("PATH".into(), path.to_string_lossy().into_owned()));
    let millis = timeout.as_millis().to_string();
    out.push((BASH_DEFAULT.into(), millis.clone()));
    out.push((BASH_MAX.into(), millis));
    out.sort();
    out
}

/// The Claude CLI's variables for the default and the longest time of a
/// shell command, in milliseconds.
const BASH_DEFAULT: &str = "BASH_DEFAULT_TIMEOUT_MS";
const BASH_MAX: &str = "BASH_MAX_TIMEOUT_MS";

/// The program `claude_bin` names: as given when it has a directory part,
/// else looked up on `path`.
fn resolve(claude_bin: &Path, path: Option<&OsStr>) -> PathBuf {
    if claude_bin.components().count() > 1 {
        return claude_bin.to_owned();
    }
    claude_bin
        .to_str()
        .zip(path)
        .and_then(|(name, path)| find_on_path(path, name))
        .unwrap_or_else(|| claude_bin.to_owned())
}

/// Run `claude --version`: its first line, or what is wrong with the CLI.
pub async fn probe(options: &ParentOptions, path: Option<&OsStr>) -> Result<String, String> {
    let bin = resolve(&options.claude_bin, path);
    let run = tokio::process::Command::new(&bin)
        .arg("--version")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(PROBE_TIMEOUT, run).await {
        Ok(Ok(output)) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            Ok(text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("unknown")
                .to_owned())
        }
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first = stderr.lines().map(str::trim).find(|line| !line.is_empty());
            Err(format!(
                "the Claude CLI `{}` fails on --version ({}){}",
                bin.display(),
                output
                    .status
                    .code()
                    .map_or("killed".to_owned(), |code| format!("exit {code}")),
                first.map_or(String::new(), |line| format!(": {line}"))
            ))
        }
        Ok(Err(error)) => Err(format!(
            "cannot run the Claude CLI `{}`: {error}",
            bin.display()
        )),
        Err(_) => Err(format!(
            "the Claude CLI `{}` did not answer --version within {}s",
            bin.display(),
            PROBE_TIMEOUT.as_secs()
        )),
    }
}

/// What the CLI printed, and how it ended.
#[derive(Debug)]
pub struct CliRun {
    /// The `assistant`, `user` and `result` events, one line each.
    pub kept: Vec<String>,
    /// The last `result` event.
    pub result: Option<Value>,
    /// The harness killed the CLI at the time limit.
    pub killed: bool,
    /// The CLI's exit code, `None` when killed or ended by a signal.
    pub exit_code: Option<i32>,
    /// The start of the CLI's stdout, for a message when it has no result.
    pub stdout_head: String,
    /// The end of the CLI's stderr.
    pub stderr_tail: String,
    pub wall: Duration,
}

/// Start the CLI in `work` with `prompt` on stdin, and wait for it or kill it
/// at `options.timeout`. An error means the CLI could not be started.
pub async fn run_cli(
    options: &ParentOptions,
    arm: &Arm,
    work: &Path,
    env: &[(String, String)],
    prompt: &str,
) -> Result<CliRun, String> {
    let path = env
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| OsStr::new(value.as_str()));
    // The lookup skips the attempt's own `bin/`, first on the PATH: it holds
    // no `claude`.
    let bin = resolve(&options.claude_bin, path);
    let mut command = tokio::process::Command::new(&bin);
    command
        .args(cli_args(options, arm))
        .current_dir(work)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let started = Instant::now();
    let mut child = command.spawn().map_err(|error| {
        format!(
            "cannot start the Claude CLI `{}`: {error}",
            options.claude_bin.display()
        )
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.to_owned();
        tokio::spawn(async move {
            // A CLI that ends early closes the pipe: nothing to do about it.
            let _ = stdin.write_all(prompt.as_bytes()).await;
        });
    }
    let stdout = child
        .stdout
        .take()
        .map(|pipe| Capture::start(pipe, usize::MAX));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| Capture::start(pipe, STDERR_CAP));

    let (exit_code, killed) = match tokio::time::timeout(options.timeout, child.wait()).await {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(error)) => return Err(format!("cannot wait for the Claude CLI: {error}")),
        Err(_) => {
            // The CLI leads its own process group; the commands it started
            // are in it.
            if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
                // SAFETY: kill(2) on the group this child leads.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = child.start_kill();
            let _ = child.wait().await;
            (None, true)
        }
    };
    let wall = started.elapsed();
    let stdout = match stdout {
        Some(capture) => capture.finish().await,
        None => Vec::new(),
    };
    let stderr = match stderr {
        Some(capture) => capture.finish().await,
        None => Vec::new(),
    };

    let text = String::from_utf8_lossy(&stdout);
    let mut kept = Vec::new();
    let mut result = None;
    for line in text.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("result") => {
                result = Some(event);
                kept.push(line.to_owned());
            }
            Some("assistant" | "user") => kept.push(line.to_owned()),
            _ => {}
        }
    }
    Ok(CliRun {
        kept,
        result,
        killed,
        exit_code,
        stdout_head: head(&text, 200),
        stderr_tail: tail(&String::from_utf8_lossy(&stderr), 300),
        wall,
    })
}

/// A pipe read in the background into a buffer that can be taken at any time.
struct Capture {
    buffer: Arc<Mutex<Vec<u8>>>,
    reader: tokio::task::JoinHandle<()>,
}

impl Capture {
    fn start(mut pipe: impl tokio::io::AsyncRead + Unpin + Send + 'static, cap: usize) -> Self {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let shared = buffer.clone();
        let reader = tokio::spawn(async move {
            let mut chunk = [0u8; 8192];
            while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
                let mut kept = shared.lock().unwrap_or_else(|e| e.into_inner());
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        });
        Self { buffer, reader }
    }

    /// What was read, once the pipe closed or [`DRAIN_TIMEOUT`] passed.
    async fn finish(self) -> Vec<u8> {
        let _ = tokio::time::timeout(DRAIN_TIMEOUT, self.reader).await;
        let mut kept = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *kept)
    }
}

/// What the final `result` event says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParentResult {
    /// `done`, `budget_exhausted` or `failed`.
    pub outcome: &'static str,
    pub reason: String,
    pub models: Vec<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cost_usd: f64,
    pub turns: u32,
    pub permission_denials: u32,
}

/// Read a `result` event: the outcome and the parent's side of the numbers.
///
/// Tokens are summed over `modelUsage`; without it, `usage` stands in.
pub fn interpret(event: &Value) -> ParentResult {
    let subtype = event.get("subtype").and_then(Value::as_str).unwrap_or("");
    let is_error = event
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = event.get("result").and_then(Value::as_str).unwrap_or("");
    let (outcome, reason) = if subtype == "success" && !is_error {
        ("done", head(text.trim(), 200))
    } else if subtype.contains("budget") {
        (
            "budget_exhausted",
            format!("the parent reached its money budget ({subtype})"),
        )
    } else {
        let kind = if subtype.is_empty() { "error" } else { subtype };
        let reason = if is_error && !text.trim().is_empty() {
            format!("{kind}: {}", head(text.trim(), 200))
        } else {
            kind.to_owned()
        };
        ("failed", reason)
    };

    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    let mut parsed = ParentResult {
        outcome,
        reason,
        cost_usd: event
            .get("total_cost_usd")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        turns: event
            .get("num_turns")
            .and_then(Value::as_u64)
            .and_then(|turns| u32::try_from(turns).ok())
            .unwrap_or(0),
        permission_denials: event
            .get("permission_denials")
            .and_then(Value::as_array)
            .map_or(0, |denials| {
                u32::try_from(denials.len()).unwrap_or(u32::MAX)
            }),
        ..ParentResult::default()
    };
    match event.get("modelUsage").and_then(Value::as_object) {
        Some(models) => {
            for (name, usage) in models {
                parsed.models.push(name.clone());
                parsed.input_tokens += number(usage, "inputTokens");
                parsed.output_tokens += number(usage, "outputTokens");
                parsed.cache_read_tokens += number(usage, "cacheReadInputTokens");
                parsed.cache_creation_tokens += number(usage, "cacheCreationInputTokens");
            }
        }
        None => {
            if let Some(usage) = event.get("usage") {
                parsed.input_tokens = number(usage, "input_tokens");
                parsed.output_tokens = number(usage, "output_tokens");
                parsed.cache_read_tokens = number(usage, "cache_read_input_tokens");
                parsed.cache_creation_tokens = number(usage, "cache_creation_input_tokens");
            }
        }
    }
    parsed.models.sort();
    parsed
}

/// The first `max` bytes of `text`, on a character boundary, with its
/// newlines made spaces.
fn head(text: &str, max: usize) -> String {
    let flat = text.replace(['\n', '\r'], " ");
    let mut end = flat.len().min(max);
    while !flat.is_char_boundary(end) {
        end -= 1;
    }
    flat[..end].to_owned()
}

/// The last `max` bytes of `text`, on a character boundary.
fn tail(text: &str, max: usize) -> String {
    let flat = text.trim().replace(['\n', '\r'], " ");
    let mut start = flat.len().saturating_sub(max);
    while !flat.is_char_boundary(start) {
        start += 1;
    }
    flat[start..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_success_is_done_with_the_start_of_the_text() {
        let parsed = interpret(&json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": "Done.\nAll tests pass.", "num_turns": 4, "total_cost_usd": 0.1
        }));
        assert_eq!(parsed.outcome, "done");
        assert_eq!(parsed.reason, "Done. All tests pass.");
        assert_eq!(parsed.turns, 4);
    }

    #[test]
    fn the_money_budget_is_budget_exhausted_and_other_errors_fail() {
        let budget = interpret(&json!({"subtype": "error_max_budget_usd", "is_error": true}));
        assert_eq!(budget.outcome, "budget_exhausted");
        let other = interpret(&json!({"subtype": "error_max_turns", "is_error": true}));
        assert_eq!(
            (other.outcome, other.reason.as_str()),
            ("failed", "error_max_turns")
        );
    }

    #[test]
    fn tokens_are_summed_over_models_and_usage_stands_in_without_them() {
        let two = interpret(&json!({"subtype": "success", "modelUsage": {
            "a": {"inputTokens": 1, "outputTokens": 2, "cacheReadInputTokens": 3, "cacheCreationInputTokens": 4},
            "b": {"inputTokens": 10, "outputTokens": 20, "cacheReadInputTokens": 30, "cacheCreationInputTokens": 40}
        }}));
        assert_eq!(
            (
                two.input_tokens,
                two.output_tokens,
                two.cache_read_tokens,
                two.cache_creation_tokens
            ),
            (11, 22, 33, 44)
        );
        assert_eq!(two.models, ["a", "b"]);
        let plain = interpret(&json!({"subtype": "success", "usage": {
            "input_tokens": 7, "output_tokens": 8, "cache_read_input_tokens": 9, "cache_creation_input_tokens": 1
        }}));
        assert_eq!((plain.input_tokens, plain.cache_creation_tokens), (7, 1));
        assert!(plain.models.is_empty());
    }

    #[test]
    fn the_environment_has_no_lakeija_variable_and_bin_first() {
        let env: HashMap<String, String> = [
            ("LAKEIJA_API_KEY", "sk"),
            ("PATH", "/usr/bin"),
            ("HOME", "/h"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let out = cli_env(&env, Path::new("/attempt/bin"), Duration::from_secs(60));
        assert!(out.iter().all(|(name, _)| !name.starts_with("LAKEIJA_")));
        assert!(out.contains(&("PATH".into(), "/attempt/bin:/usr/bin".into())));
        assert!(out.contains(&("HOME".into(), "/h".into())));
        assert!(out.contains(&("BASH_MAX_TIMEOUT_MS".into(), "60000".into())));
    }
}
