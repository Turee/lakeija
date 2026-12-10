//! The Aider polyglot benchmark as tasks: `polyglot import` turns each
//! exercise into an ordinary task directory, and `polyglot grade` is what
//! such a task's `check.sh` runs.
//!
//! The benchmark is laid out as its repository is: `<language>/exercises/
//! practice/<exercise>/` with `.docs/instructions.md`, `.meta/config.json`
//! (whose `files.solution`, `files.test` and `files.example` name the stub,
//! the tests and the reference solution), the stub and the tests. Nothing of
//! it is kept in this repository: [`import`] reads a local checkout, or
//! fetches a pinned commit with the host's `git` into a cache.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::json;

use crate::attempt::copy_dir;
use crate::jail::find_program;
use crate::language::Language;
use crate::sandbox::{self, DEFAULT_TIMEOUT, TestRun};

/// Where the benchmark lives.
pub const REPOSITORY_URL: &str = "https://github.com/Aider-AI/polyglot-benchmark";

/// The commit imports use unless `--commit` says otherwise.
pub const PINNED_COMMIT: &str = "7e0611e77b54e2dea774cdc0aa00cf9f7ed6144f";

/// The check timeout of an imported task: the test limit plus room for the
/// copies.
pub const CHECK_TIMEOUT_SECS: u64 = 240;

/// Why an import did not happen.
#[derive(Debug)]
pub enum ImportError {
    /// Something to change in the command line: exit 2.
    Usage(String),
    /// The import itself failed: exit 1.
    Failed(String),
}

impl ImportError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Failed(_) => 1,
        }
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

/// What an import is asked to do.
pub struct ImportOptions<'a> {
    pub language: &'static Language,
    /// A local checkout of the benchmark, instead of a fetch.
    pub source: Option<PathBuf>,
    pub url: String,
    pub commit: String,
    /// Where the tasks go; by default in the cache.
    pub out: Option<PathBuf>,
    /// The process environment: `PATH` for git, `HOME` and `XDG_CACHE_HOME`.
    pub env: &'a HashMap<String, String>,
    /// The program that tasks register as their test command.
    pub evals_bin: PathBuf,
}

/// What an import wrote.
#[derive(Debug)]
pub struct Imported {
    pub out: PathBuf,
    pub written: usize,
    pub skipped: usize,
}

/// `$XDG_CACHE_HOME/lakeija-evals`, or `~/.cache/lakeija-evals`.
pub fn cache_root(env: &HashMap<String, String>) -> Option<PathBuf> {
    let set = |name: &str| env.get(name).filter(|value| !value.is_empty());
    let base = set("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| set("HOME").map(|home| Path::new(home).join(".cache")))?;
    Some(base.join("lakeija-evals"))
}

/// Import the benchmark's exercises of `options.language` as tasks. A skipped
/// exercise is named to `warn`.
pub fn import(
    options: &ImportOptions<'_>,
    warn: &mut dyn FnMut(&str),
) -> Result<Imported, ImportError> {
    let language = options.language;
    let commit = &options.commit;
    if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ImportError::Usage(format!(
            "--commit must be a full 40-character commit hash, not `{commit}`"
        )));
    }
    let cache = cache_root(options.env).map(|root| root.join("polyglot"));
    let (source, tasks_base) = match &options.source {
        Some(source) => {
            if !source.is_dir() {
                return Err(ImportError::Usage(format!(
                    "--source {} is not a directory",
                    source.display()
                )));
            }
            (
                source.clone(),
                cache.as_ref().map(|cache| cache.join("local")),
            )
        }
        None => {
            let cache = cache.as_ref().ok_or_else(|| {
                ImportError::Usage(
                    "no cache directory: set XDG_CACHE_HOME or HOME, or give --source".into(),
                )
            })?;
            let base = cache.join(commit);
            (fetch(options, &base)?, Some(base))
        }
    };
    let out = match (&options.out, tasks_base) {
        (Some(out), _) => out.clone(),
        (None, Some(base)) => base.join("tasks").join(language.name),
        (None, None) => {
            return Err(ImportError::Usage(
                "no cache directory: set XDG_CACHE_HOME or HOME, or give --out".into(),
            ));
        }
    };

    let practice = source
        .join(language.benchmark_dir)
        .join("exercises")
        .join("practice");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&practice)
        .map_err(|error| {
            ImportError::Failed(format!(
                "no exercises to import: cannot read {}: {error}",
                practice.display()
            ))
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && !file_name(path).starts_with('.')
                && path.join(".meta").join("config.json").is_file()
        })
        .collect();
    dirs.sort();

    replace_dir(&out, &source)?;
    let (mut written, mut skipped) = (0, 0);
    for dir in dirs {
        let name = file_name(&dir);
        let result = read_exercise(&dir).and_then(|exercise| {
            write_task(&out.join(&name), &exercise, language, &options.evals_bin)
        });
        match result {
            Ok(()) => written += 1,
            Err(problem) => {
                skipped += 1;
                // Nothing half-written stays.
                let _ = std::fs::remove_dir_all(out.join(&name));
                warn(&format!("skipped exercise `{name}`: {problem}"));
            }
        }
    }
    if written == 0 {
        return Err(ImportError::Failed(format!(
            "no task written from {} ({skipped} skipped)",
            practice.display()
        )));
    }
    Ok(Imported {
        out,
        written,
        skipped,
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Empty `out` for the tasks, unless that would take more than a previous
/// import: the root, the home directory, the working directory or a parent of
/// it, or the source.
fn replace_dir(out: &Path, source: &Path) -> Result<(), ImportError> {
    if out.exists() {
        let canonical = std::fs::canonicalize(out)
            .map_err(|error| ImportError::Failed(format!("{}: {error}", out.display())))?;
        let canon = |path: &Path| std::fs::canonicalize(path).ok();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let holds = |inside: Option<PathBuf>| inside.is_some_and(|dir| dir.starts_with(&canonical));
        if !canonical.is_dir()
            || canonical.parent().is_none()
            || home.as_deref().and_then(canon).as_ref() == Some(&canonical)
            || holds(std::env::current_dir().ok().as_deref().and_then(canon))
            || holds(canon(source))
        {
            return Err(ImportError::Usage(format!(
                "refusing to replace {}: it is not a directory of tasks, or it holds the \
                 working directory, the home directory or the source; give another --out",
                out.display()
            )));
        }
        std::fs::remove_dir_all(&canonical)
            .map_err(|error| ImportError::Failed(format!("{}: {error}", out.display())))?;
    }
    std::fs::create_dir_all(out)
        .map_err(|error| ImportError::Failed(format!("{}: {error}", out.display())))
}

/// The benchmark at the commit, fetched with git into `base/source`; reused
/// when it is there. The fetch goes to `source.partial` and is renamed only
/// when it worked, so an interrupted one never looks finished.
fn fetch(options: &ImportOptions<'_>, base: &Path) -> Result<PathBuf, ImportError> {
    let source = base.join("source");
    if source.is_dir() {
        return Ok(source);
    }
    if options.url.starts_with('-') {
        return Err(ImportError::Usage(format!(
            "--url must not start with `-`: {}",
            options.url
        )));
    }
    let path = options
        .env
        .get("PATH")
        .map(OsString::from)
        .unwrap_or_default();
    let git = find_program(&path, "git").ok_or_else(|| {
        ImportError::Failed("fetching needs git, and git is not on the PATH".into())
    })?;
    let partial = base.join("source.partial");
    let failed =
        |what: &str, error: &dyn fmt::Display| ImportError::Failed(format!("{what}: {error}"));
    if partial.exists() {
        std::fs::remove_dir_all(&partial)
            .map_err(|error| failed("cannot clear the cache", &error))?;
    }
    std::fs::create_dir_all(&partial).map_err(|error| failed("cannot make the cache", &error))?;
    let fetched = (|| {
        let run = |args: &[&str]| git_in(&git, options.env, &partial, args);
        run(&["init", "-q"])?;
        run(&["fetch", "-q", "--depth", "1", &options.url, &options.commit])?;
        run(&[
            "-c",
            "advice.detachedHead=false",
            "checkout",
            "-q",
            "FETCH_HEAD",
        ])
    })();
    match fetched {
        Ok(()) => std::fs::rename(&partial, &source)
            .map_err(|error| failed("cannot finish the fetch", &error))
            .map(|()| source),
        Err(message) => {
            let _ = std::fs::remove_dir_all(&partial);
            Err(ImportError::Failed(message))
        }
    }
}

/// `git <args>` in `dir`, with the process environment but no lakeija
/// setting, and no questions asked. The error holds git's own.
fn git_in(
    git: &Path,
    env: &HashMap<String, String>,
    dir: &Path,
    args: &[&str],
) -> Result<(), String> {
    // Auto maintenance off, after any config the process environment holds.
    let held: usize = env
        .get("GIT_CONFIG_COUNT")
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    let output = Command::new(git)
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_clear()
        .envs(env.iter().filter(|(name, _)| !name.starts_with("LAKEIJA_")))
        .env("GIT_CONFIG_COUNT", (held + 2).to_string())
        .env(format!("GIT_CONFIG_KEY_{held}"), "maintenance.auto")
        .env(format!("GIT_CONFIG_VALUE_{held}"), "false")
        .env(format!("GIT_CONFIG_KEY_{}", held + 1), "gc.auto")
        .env(format!("GIT_CONFIG_VALUE_{}", held + 1), "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let shown: Vec<&str> = args.iter().copied().filter(|arg| *arg != "-q").collect();
    Err(format!("git {} failed: {}", shown.join(" "), stderr.trim()))
}

// ---- Mapping an exercise ----

#[derive(Deserialize, Default)]
struct MetaConfig {
    #[serde(default)]
    files: MetaFiles,
}

#[derive(Deserialize, Default)]
struct MetaFiles {
    #[serde(default)]
    solution: Vec<String>,
    #[serde(default)]
    test: Vec<String>,
    #[serde(default)]
    example: Vec<String>,
}

struct Exercise {
    dir: PathBuf,
    files: MetaFiles,
    instructions: String,
    append: Option<String>,
}

fn read_files(config: &Path) -> Result<MetaFiles, String> {
    let text = std::fs::read_to_string(config)
        .map_err(|error| format!("cannot read .meta/config.json: {error}"))?;
    serde_json::from_str::<MetaConfig>(&text)
        .map(|config| config.files)
        .map_err(|error| format!(".meta/config.json: {error}"))
}

/// A path inside the exercise: relative, with no `..`.
fn is_inside(path: &str) -> bool {
    let path = Path::new(path);
    path.components().next().is_some()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn read_exercise(dir: &Path) -> Result<Exercise, String> {
    let files = read_files(&dir.join(".meta").join("config.json"))?;
    for (key, list) in [
        ("solution", &files.solution),
        ("test", &files.test),
        ("example", &files.example),
    ] {
        if list.is_empty() {
            return Err(format!(
                "`files.{key}` in .meta/config.json is empty or missing"
            ));
        }
        for name in list {
            if !is_inside(name) {
                return Err(format!(
                    "`files.{key}` names `{name}`, which is not inside the exercise"
                ));
            }
            if !dir.join(name).is_file() {
                return Err(format!("`files.{key}` names `{name}`, which is not there"));
            }
        }
    }
    if files.solution.len() != files.example.len() {
        return Err(format!(
            "{} solution files but {} example files",
            files.solution.len(),
            files.example.len()
        ));
    }
    let read = |name: &str| std::fs::read_to_string(dir.join(".docs").join(name));
    let instructions = read("instructions.md")
        .map_err(|error| format!("cannot read .docs/instructions.md: {error}"))?;
    let append = read("instructions.append.md").ok();
    Ok(Exercise {
        dir: dir.to_owned(),
        files,
        instructions,
        append,
    })
}

/// `text` as one word for `sh`.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn brief(exercise: &Exercise, language: &Language) -> String {
    let solution = exercise
        .files
        .solution
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut text = exercise.instructions.trim().to_owned();
    if let Some(append) = &exercise.append {
        text.push_str("\n\n");
        text.push_str(append.trim());
    }
    text.push_str("\n\n## Rules\n\n");
    for rule in language.rules {
        text.push_str("- ");
        text.push_str(
            &rule
                .replace("{solution}", &solution)
                .replace("{test}", language.test_command),
        );
        text.push('\n');
    }
    text
}

fn write_task(
    task: &Path,
    exercise: &Exercise,
    language: &Language,
    evals_bin: &Path,
) -> Result<(), String> {
    let io = |what: &str, error: std::io::Error| format!("{what}: {error}");
    let write = |name: &str, text: String| {
        std::fs::write(task.join(name), text).map_err(|error| io(name, error))
    };
    copy_dir(&exercise.dir, &task.join("exercise")).map_err(|error| io("exercise/", error))?;
    let project = task.join("project");
    copy_dir(&exercise.dir, &project).map_err(|error| io("project/", error))?;
    for hidden in [".meta", ".docs"] {
        std::fs::remove_dir_all(project.join(hidden)).map_err(|error| io(hidden, error))?;
    }
    let config = json!({
        "commands": {
            language.test_command: {
                "argv": [evals_bin.display().to_string(), "sandbox-test", language.name],
                "description": format!(
                    "Run the exercise's tests in a jail with no network. Takes {}'s own \
                     arguments, for example `-k name`.",
                    language.program
                ),
            }
        }
    });
    std::fs::write(
        project.join("lakeija.json"),
        serde_json::to_string_pretty(&config).unwrap_or_default() + "\n",
    )
    .map_err(|error| io("project/lakeija.json", error))?;
    write(
        "task.json",
        format!("{{\"check_timeout_secs\": {CHECK_TIMEOUT_SECS}}}\n"),
    )?;
    write("brief.md", brief(exercise, language))?;
    let mut solution = String::from("set -e\n");
    for (example, target) in exercise.files.example.iter().zip(&exercise.files.solution) {
        solution.push_str(&format!(
            "cp \"$LAKEIJA_EVAL_TASK\"/exercise/{} {}\n",
            shell_quote(example),
            shell_quote(target)
        ));
    }
    write("solution.sh", solution)?;
    write(
        "check.sh",
        "exec \"$LAKEIJA_EVALS_BIN\" polyglot grade \"$LAKEIJA_EVAL_TASK\"\n".into(),
    )
}

// ---- Grading ----

/// Grade the attempt in `work` for the task in `task_dir`: the tests run in
/// a new directory built from the task's `exercise/` and only the solution
/// files of the attempt. Changed tests, new files and a stray `conftest.py`
/// of the attempt never reach it.
pub async fn grade(
    language: &Language,
    task_dir: &Path,
    work: &Path,
    path: Option<&OsStr>,
) -> TestRun {
    let refused = |message: String| TestRun {
        exit_code: 1,
        stdout: Vec::new(),
        stderr: format!("lakeija-evals: grade: {message}\n").into_bytes(),
    };
    let exercise = task_dir.join("exercise");
    let files = match read_files(&exercise.join(".meta").join("config.json")) {
        Ok(files) => files,
        Err(message) => return refused(format!("{}: {message}", exercise.display())),
    };
    let temp = match tempfile::Builder::new().prefix("lakeija-grade-").tempdir() {
        Ok(temp) => temp,
        Err(error) => return refused(format!("cannot make a temporary directory: {error}")),
    };
    let graded = temp.path().join("graded");
    if let Err(error) = copy_dir(&exercise, &graded) {
        return refused(format!("cannot copy {}: {error}", exercise.display()));
    }
    for hidden in [".meta", ".docs"] {
        let _ = std::fs::remove_dir_all(graded.join(hidden));
    }
    let Ok(work) = std::fs::canonicalize(work) else {
        return refused(format!("cannot read {}", work.display()));
    };
    for name in &files.solution {
        // A link to a file outside the attempt's copy is no solution file.
        let real = std::fs::canonicalize(work.join(name))
            .ok()
            .filter(|real| real.starts_with(&work) && real.is_file());
        let Some(real) = real else {
            return refused(format!("missing solution file `{name}`"));
        };
        let target = graded.join(name);
        let copied = target
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                let _ = std::fs::remove_file(&target);
                std::fs::copy(&real, &target).map(|_| ())
            });
        if let Err(error) = copied {
            return refused(format!("cannot copy solution file `{name}`: {error}"));
        }
    }
    sandbox::run_tests(language, &graded, path, DEFAULT_TIMEOUT, &[]).await
}
