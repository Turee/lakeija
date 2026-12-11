//! The summary of a run, or of several: tables over `results.jsonl` records.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::attempt::{Arm, Record};
use crate::measure::FormatStats;

/// How many failures per (model, arm) the summary lists.
const TOP_FAILURES: usize = 10;

/// The host's tools, as the summary says what it was made with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTools {
    /// The first line of `bash --version`.
    pub bash: String,
    /// `python3` is on the jail's `PATH`.
    pub python3: bool,
    /// `perl` is on the jail's `PATH`.
    pub perl: bool,
    /// The first line of `bwrap --version`, or `not found`.
    pub bwrap: String,
}

fn first_line_of(program: &str) -> Option<String> {
    let out = std::process::Command::new(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&out.stderr).into_owned();
    }
    text.lines().next().map(|line| line.trim().to_owned())
}

impl HostTools {
    /// Look at this host.
    pub fn detect() -> Self {
        // The jail sees these host directories at the same paths; its
        // bridge directory holds only lakeija's own commands.
        let path = crate::jail::system_path();
        let on_path = |name: &str| path.iter().any(|dir| dir.join(name).exists());
        Self {
            bash: first_line_of("bash").unwrap_or_else(|| "not found".into()),
            python3: on_path("python3"),
            perl: on_path("perl"),
            bwrap: first_line_of("bwrap").unwrap_or_else(|| "not found".into()),
        }
    }
}

/// One column of the tables: a model on an arm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub model: String,
    pub arm: Arm,
}

impl Column {
    fn label(&self) -> String {
        format!("{} / {}", self.model, self.arm)
    }
}

/// What the summary was made with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MadeWith {
    pub arms: Vec<Arm>,
    pub models: Vec<String>,
    /// Attempts per task: the most any (model, arm) made of it.
    pub repeats: BTreeMap<String, u32>,
    /// The host tools of each run directory the summary covers.
    pub hosts: Vec<HostEntry>,
    /// The version each agent arm's probe printed, from the records.
    #[serde(default)]
    pub agents: Vec<AgentVersion>,
}

/// An agent arm and the version its probe printed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentVersion {
    pub arm: String,
    pub version: String,
}

/// The host tools one run recorded, or `None` when it recorded none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEntry {
    /// Where they came from: `this run`, or a directory given to `report`.
    pub source: String,
    pub tools: Option<HostTools>,
    /// The parent the run used, when an arm had one.
    #[serde(default)]
    pub parent: Option<ParentRun>,
}

/// What a run says about its parent: the model, the Claude CLI's version and
/// the budget overrides given. Never a URL or a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentRun {
    pub model: String,
    /// The first line of the CLI's `--version`.
    pub claude_version: String,
    /// The budget overrides, as `name value`; empty when none was given.
    pub budgets: Vec<String>,
    /// The delegation limit, when the `parent` arm ran.
    #[serde(default)]
    pub max_delegations: Option<u32>,
}

/// What a run was made with, written to `run.json` when it starts. Never a
/// URL or a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInfo {
    pub host: HostTools,
    pub arms: Vec<Arm>,
    pub model: String,
    pub repeat: u32,
    /// The parent, when an arm had one.
    #[serde(default)]
    pub parent: Option<ParentRun>,
}

impl RunInfo {
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        std::fs::write(dir.join("run.json"), text)
    }

    /// The `run.json` of `dir`; `None` when missing or unreadable.
    pub fn read(dir: &Path) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).ok()?).ok()
    }
}

/// Passes over attempts of one task in one column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    pub passes: u32,
    pub attempts: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    pub task: String,
    /// One cell per column, `None` where that column never ran the task.
    pub cells: Vec<Option<Cell>>,
}

/// The totals of one column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Total {
    pub model: String,
    pub arm: Arm,
    pub attempts: u32,
    pub passes: u32,
    pub harness_errors: u32,
    pub pass_rate: f64,
    /// Means over the attempts that were not harness errors.
    pub mean_turns: f64,
    pub mean_tokens: f64,
    pub mean_wall_time_secs: f64,
    pub patch_calls: u32,
    pub patch_failures: u32,
    pub patch_recoveries: u32,
    pub patch_fuzzy: u32,
    /// The same, per patch format name.
    pub patch_formats: BTreeMap<String, FormatTotal>,
    /// Failures over calls, `None` without calls.
    pub patch_failure_rate: Option<f64>,
    /// Recoveries over failures, `None` without failures.
    pub patch_recovery_rate: Option<f64>,
    pub not_found_per_attempt: f64,
    /// The parent's side, in the arms with a parent.
    #[serde(default)]
    pub parent: Option<ParentTotal>,
}

/// The parent's numbers of one column, over the attempts that ran: totals
/// and means per attempt, and the two sides' tokens per passed attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParentTotal {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cost_usd: f64,
    pub mean_input_tokens: f64,
    pub mean_output_tokens: f64,
    pub mean_cache_read_tokens: f64,
    pub mean_cache_creation_tokens: f64,
    pub mean_cost_usd: f64,
    pub mean_turns: f64,
    pub mean_wall_time_secs: f64,
    /// The permission denials over all attempts.
    pub permission_denials: u32,
    /// lakeija calls per attempt.
    #[serde(default)]
    pub mean_lakeija_invocations: f64,
    /// In the `parent` arm: the passed attempts with no successful
    /// delegation, and the attempts where the parent changed the copy itself.
    #[serde(default)]
    pub passed_without_delegation: Option<u32>,
    #[serde(default)]
    pub parent_changed: Option<u32>,
    /// The tokens of each side.
    pub parent_tokens: SideTokens,
    pub lakeija_tokens: SideTokens,
}

/// One side's input and output tokens: in total, per attempt, and per passed
/// attempt (the total over the passes, `None` without one).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SideTokens {
    pub input_total: u64,
    pub input_per_attempt: f64,
    pub input_per_passed: Option<f64>,
    pub output_total: u64,
    pub output_per_attempt: f64,
    pub output_per_passed: Option<f64>,
}

impl SideTokens {
    fn of(input: u64, output: u64, attempts: usize, passed: usize) -> Self {
        let per_passed = |total: u64| (passed > 0).then(|| total as f64 / passed as f64);
        Self {
            input_total: input,
            input_per_attempt: mean(input as f64, attempts),
            input_per_passed: per_passed(input),
            output_total: output,
            output_per_attempt: mean(output as f64, attempts),
            output_per_passed: per_passed(output),
        }
    }
}

/// The patch numbers of one format in one column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormatTotal {
    pub calls: u32,
    pub failures: u32,
    pub recoveries: u32,
    pub fuzzy: u32,
    pub failure_rate: Option<f64>,
    pub recovery_rate: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureCount {
    pub command: String,
    pub stderr: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureTable {
    pub model: String,
    pub arm: Arm,
    pub top: Vec<FailureCount>,
}

/// The summary, `summary.json` as it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub made_with: MadeWith,
    pub columns: Vec<Column>,
    pub tasks: Vec<TaskRow>,
    pub totals: Vec<Total>,
    pub failures: Vec<FailureTable>,
    /// Lines of `results.jsonl` that could not be read, and were skipped.
    #[serde(default)]
    pub skipped_lines: usize,
}

fn arm_rank(arm: &Arm) -> u8 {
    match arm {
        Arm::Lakeija => 0,
        Arm::Baseline => 1,
        Arm::Parent => 2,
        Arm::ParentAlone => 3,
        Arm::Agent(_) => 4,
    }
}

fn mean(sum: f64, count: usize) -> f64 {
    if count == 0 { 0.0 } else { sum / count as f64 }
}

impl Summary {
    /// Summarise `records`; `hosts` says where each run's tools came from.
    pub fn build(records: &[Record], hosts: Vec<HostEntry>) -> Self {
        let mut columns: Vec<Column> = Vec::new();
        for record in records {
            let column = Column {
                model: record.model.clone(),
                arm: record.arm.clone(),
            };
            if !columns.contains(&column) {
                columns.push(column);
            }
        }
        columns.sort_by(|a, b| {
            (a.model.as_str(), arm_rank(&a.arm), a.arm.as_str()).cmp(&(
                b.model.as_str(),
                arm_rank(&b.arm),
                b.arm.as_str(),
            ))
        });

        let mut models: Vec<String> = columns.iter().map(|c| c.model.clone()).collect();
        models.dedup();
        let mut arms: Vec<Arm> = columns.iter().map(|c| c.arm.clone()).collect();
        arms.sort_by(|a, b| (arm_rank(a), a.as_str()).cmp(&(arm_rank(b), b.as_str())));
        arms.dedup();

        let in_column = |column: &Column| -> Vec<&Record> {
            records
                .iter()
                .filter(|r| r.model == column.model && r.arm == column.arm)
                .collect()
        };

        let mut task_names: Vec<String> = records.iter().map(|r| r.task.clone()).collect();
        task_names.sort();
        task_names.dedup();
        let mut repeats = BTreeMap::new();
        let tasks = task_names
            .iter()
            .map(|task| {
                let mut most = 0;
                let cells = columns
                    .iter()
                    .map(|column| {
                        let mine: Vec<_> = in_column(column)
                            .into_iter()
                            .filter(|r| &r.task == task)
                            .collect();
                        most = most.max(mine.len() as u32);
                        (!mine.is_empty()).then(|| Cell {
                            passes: mine.iter().filter(|r| r.pass).count() as u32,
                            attempts: mine.len() as u32,
                        })
                    })
                    .collect();
                repeats.insert(task.clone(), most);
                TaskRow {
                    task: task.clone(),
                    cells,
                }
            })
            .collect();

        let mut totals = Vec::new();
        let mut failures = Vec::new();
        for column in &columns {
            let mine = in_column(column);
            let ran: Vec<&&Record> = mine.iter().filter(|r| !r.is_harness_error()).collect();
            let sum = |f: &dyn Fn(&Record) -> f64| ran.iter().map(|r| f(r)).sum::<f64>();
            let patch_calls: u32 = mine.iter().map(|r| r.patch_calls).sum();
            let patch_failures: u32 = mine.iter().map(|r| r.patch_failures).sum();
            let patch_recoveries: u32 = mine.iter().map(|r| r.patch_recoveries).sum();
            let patch_fuzzy: u32 = mine.iter().map(|r| r.patch_fuzzy).sum();
            let mut sums: BTreeMap<String, FormatStats> = BTreeMap::new();
            for (name, one) in mine.iter().flat_map(|r| &r.patch_formats) {
                let sum = sums.entry(name.clone()).or_default();
                sum.calls += one.calls;
                sum.failures += one.failures;
                sum.recoveries += one.recoveries;
                sum.fuzzy += one.fuzzy;
            }
            let patch_formats = sums
                .into_iter()
                .map(|(name, f)| {
                    let total = FormatTotal {
                        calls: f.calls,
                        failures: f.failures,
                        recoveries: f.recoveries,
                        fuzzy: f.fuzzy,
                        failure_rate: (f.calls > 0)
                            .then(|| f64::from(f.failures) / f64::from(f.calls)),
                        recovery_rate: (f.failures > 0)
                            .then(|| f64::from(f.recoveries) / f64::from(f.failures)),
                    };
                    (name, total)
                })
                .collect();
            let passes = mine.iter().filter(|r| r.pass).count() as u32;
            totals.push(Total {
                model: column.model.clone(),
                arm: column.arm.clone(),
                attempts: mine.len() as u32,
                passes,
                harness_errors: mine.iter().filter(|r| r.is_harness_error()).count() as u32,
                pass_rate: mean(f64::from(passes), mine.len()),
                mean_turns: mean(sum(&|r| f64::from(r.turns)), ran.len()),
                mean_tokens: mean(
                    sum(&|r| (r.input_tokens + r.output_tokens) as f64),
                    ran.len(),
                ),
                mean_wall_time_secs: mean(sum(&|r| r.wall_time_secs), ran.len()),
                patch_calls,
                patch_failures,
                patch_recoveries,
                patch_fuzzy,
                patch_formats,
                patch_failure_rate: (patch_calls > 0)
                    .then(|| f64::from(patch_failures) / f64::from(patch_calls)),
                patch_recovery_rate: (patch_failures > 0)
                    .then(|| f64::from(patch_recoveries) / f64::from(patch_failures)),
                not_found_per_attempt: mean(sum(&|r| f64::from(r.not_found)), ran.len()),
                parent: column.arm.has_parent().then(|| {
                    let total = |f: &dyn Fn(&Record) -> u64| ran.iter().map(|r| f(r)).sum::<u64>();
                    let attempts = ran.len();
                    let passed = ran.iter().filter(|r| r.pass).count();
                    let (input, output) = (
                        total(&|r| r.parent_input_tokens),
                        total(&|r| r.parent_output_tokens),
                    );
                    let (cache_read, cache_creation) = (
                        total(&|r| r.parent_cache_read_tokens),
                        total(&|r| r.parent_cache_creation_tokens),
                    );
                    let cost = sum(&|r| r.parent_cost_usd);
                    ParentTotal {
                        input_tokens: input,
                        output_tokens: output,
                        cache_read_tokens: cache_read,
                        cache_creation_tokens: cache_creation,
                        cost_usd: cost,
                        mean_input_tokens: mean(input as f64, attempts),
                        mean_output_tokens: mean(output as f64, attempts),
                        mean_cache_read_tokens: mean(cache_read as f64, attempts),
                        mean_cache_creation_tokens: mean(cache_creation as f64, attempts),
                        mean_cost_usd: mean(cost, attempts),
                        mean_turns: mean(sum(&|r| f64::from(r.parent_turns)), attempts),
                        mean_wall_time_secs: mean(sum(&|r| r.parent_wall_time_secs), attempts),
                        permission_denials: ran.iter().map(|r| r.parent_permission_denials).sum(),
                        mean_lakeija_invocations: mean(
                            sum(&|r| f64::from(r.lakeija_invocations)),
                            attempts,
                        ),
                        passed_without_delegation: (column.arm == Arm::Parent).then(|| {
                            ran.iter()
                                .filter(|r| r.pass && r.lakeija_successful == 0)
                                .count() as u32
                        }),
                        parent_changed: (column.arm == Arm::Parent)
                            .then(|| ran.iter().filter(|r| r.parent_changed_files).count() as u32),
                        parent_tokens: SideTokens::of(input, output, attempts, passed),
                        lakeija_tokens: SideTokens::of(
                            total(&|r| r.input_tokens),
                            total(&|r| r.output_tokens),
                            attempts,
                            passed,
                        ),
                    }
                }),
            });

            let mut counts: BTreeMap<(String, String), u32> = BTreeMap::new();
            for failure in mine.iter().flat_map(|r| &r.failures) {
                *counts
                    .entry((failure.command.clone(), failure.stderr.clone()))
                    .or_default() += 1;
            }
            let mut top: Vec<FailureCount> = counts
                .into_iter()
                .map(|((command, stderr), count)| FailureCount {
                    command,
                    stderr,
                    count,
                })
                .collect();
            // BTreeMap order is the tie-break: command, then line.
            top.sort_by_key(|f| std::cmp::Reverse(f.count));
            top.truncate(TOP_FAILURES);
            failures.push(FailureTable {
                model: column.model.clone(),
                arm: column.arm.clone(),
                top,
            });
        }

        // An attempt that failed before its probe's version was known holds
        // none.
        let mut agents: Vec<AgentVersion> = records
            .iter()
            .filter(|r| r.arm.is_agent() && !r.agent_version.is_empty())
            .map(|r| AgentVersion {
                arm: r.arm.to_string(),
                version: r.agent_version.clone(),
            })
            .collect();
        agents.sort();
        agents.dedup();

        Self {
            made_with: MadeWith {
                arms,
                models,
                repeats,
                hosts,
                agents,
            },
            columns,
            tasks,
            totals,
            failures,
            skipped_lines: 0,
        }
    }

    /// `summary.json`.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    /// `summary.md`: what it was made with, then three tables.
    pub fn to_markdown(&self) -> String {
        let made = &self.made_with;
        let mut md = String::from("# Eval summary\n\n## Made with\n\n");
        let arms: Vec<String> = made.arms.iter().map(ToString::to_string).collect();
        let _ = writeln!(md, "- Arms: {}", arms.join(", "));
        let _ = writeln!(md, "- Models: {}", made.models.join(", "));
        let repeats: Vec<String> = made
            .repeats
            .iter()
            .map(|(task, n)| format!("{task} {n}"))
            .collect();
        let _ = writeln!(md, "- Repeats per task: {}", repeats.join(", "));
        for entry in &made.hosts {
            match &entry.tools {
                Some(host) => {
                    let _ = writeln!(
                        md,
                        "- Host tools ({}): {}; python3 on the jail's PATH: {}; perl: {}; bwrap: {}",
                        entry.source,
                        host.bash,
                        yes_no(host.python3),
                        yes_no(host.perl),
                        host.bwrap
                    );
                }
                None => {
                    let _ = writeln!(md, "- Host tools ({}): unknown", entry.source);
                }
            }
            if let Some(parent) = &entry.parent {
                let budgets = if parent.budgets.is_empty() {
                    "none".to_owned()
                } else {
                    parent.budgets.join(", ")
                };
                let limit = parent
                    .max_delegations
                    .map_or(String::new(), |n| format!("; delegation limit: {n}"));
                let _ = writeln!(
                    md,
                    "- Parent model: {} ({}); Claude CLI: {}; budget overrides: {}{limit}",
                    parent.model, entry.source, parent.claude_version, budgets
                );
            }
        }
        for agent in &made.agents {
            let _ = writeln!(md, "- Agent arm `{}`: {}", agent.arm, cell(&agent.version));
        }
        if self.skipped_lines > 0 {
            let _ = writeln!(
                md,
                "- Skipped {} unreadable line{} of results.jsonl",
                self.skipped_lines,
                if self.skipped_lines == 1 { "" } else { "s" }
            );
        }

        md.push_str("\n## Passes per task\n\n| task |");
        for column in &self.columns {
            let _ = write!(md, " {} |", cell(&column.label()));
        }
        md.push_str("\n|---|");
        md.push_str(&"---|".repeat(self.columns.len()));
        md.push('\n');
        for row in &self.tasks {
            let _ = write!(md, "| {} |", cell(&row.task));
            for item in &row.cells {
                match item {
                    Some(c) => {
                        let _ = write!(md, " {}/{} |", c.passes, c.attempts);
                    }
                    None => md.push_str(" - |"),
                }
            }
            md.push('\n');
        }

        md.push_str(
            "\n## Totals\n\n\
             | model | arm | pass rate | mean turns | mean tokens | mean wall time | \
             patch calls | patch failures | patch recoveries | fuzzy hunks | not found per attempt | \
             harness errors |\n|---|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        for t in &self.totals {
            // Under a parent only the calls and their failures are seen, and
            // an outside agent has no patch numbers at all.
            let (calls, failures, recoveries, fuzzy, not_found) = if t.arm.is_agent() {
                let dash = || "-".to_owned();
                (dash(), dash(), dash(), dash(), dash())
            } else if t.arm == Arm::Parent {
                (
                    t.patch_calls.to_string(),
                    rate_of(t.patch_failures, t.patch_failure_rate),
                    "-".to_owned(),
                    "-".to_owned(),
                    format!("{:.2}", t.not_found_per_attempt),
                )
            } else {
                (
                    t.patch_calls.to_string(),
                    rate_of(t.patch_failures, t.patch_failure_rate),
                    rate_of(t.patch_recoveries, t.patch_recovery_rate),
                    t.patch_fuzzy.to_string(),
                    format!("{:.2}", t.not_found_per_attempt),
                )
            };
            let _ = writeln!(
                md,
                "| {} | {} | {} ({}/{}) | {:.1} | {:.0} | {:.1}s | {calls} | {failures} | {recoveries} | {fuzzy} | {not_found} | {} |",
                cell(&t.model),
                t.arm,
                percent(Some(t.pass_rate)),
                t.passes,
                t.attempts,
                t.mean_turns,
                t.mean_tokens,
                t.mean_wall_time_secs,
                t.harness_errors,
            );
        }

        if self.totals.iter().any(|t| !t.patch_formats.is_empty()) {
            md.push_str(
                "\n## Patch calls per format\n\n\
                 | model | arm | format | calls | failures | recoveries | fuzzy hunks |\n\
                 |---|---|---|---|---|---|---|\n",
            );
            for t in &self.totals {
                for (name, f) in &t.patch_formats {
                    let _ = writeln!(
                        md,
                        "| {} | {} | {} | {} | {} | {} | {} |",
                        cell(&t.model),
                        t.arm,
                        cell(name),
                        f.calls,
                        rate_of(f.failures, f.failure_rate),
                        rate_of(f.recoveries, f.recovery_rate),
                        f.fuzzy,
                    );
                }
            }
        }

        self.parent_tables(&mut md);

        md.push_str("\n## Most frequent failures\n");
        for table in &self.failures {
            let _ = write!(md, "\n### {} / {}\n\n", cell(&table.model), table.arm);
            if table.arm.is_agent() {
                md.push_str("Not measured for an agent arm.\n");
                continue;
            }
            if table.top.is_empty() {
                md.push_str("No failed commands.\n");
                continue;
            }
            md.push_str("| count | command | stderr |\n|---|---|---|\n");
            for f in &table.top {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} |",
                    f.count,
                    cell(&f.command),
                    cell(&f.stderr)
                );
            }
        }
        md
    }
}

impl Summary {
    /// The "Parent" and "Tokens" tables, when a column has a parent.
    fn parent_tables(&self, md: &mut String) {
        let with_parent: Vec<(&Total, &ParentTotal)> = self
            .totals
            .iter()
            .filter_map(|t| t.parent.as_ref().map(|p| (t, p)))
            .collect();
        if with_parent.is_empty() {
            return;
        }
        md.push_str(
            "\n## Parent\n\n\
             Tokens as `total (mean per attempt)`, cost in USD, over the attempts that ran. \
             \"Passed without lakeija\" counts the passed attempts with no lakeija call that \
             ended `done`; \"parent changed files\" the attempts where the copy changed outside \
             every lakeija call. Both are `-` without delegation.\n\n\
             | model | arm | input tokens | output tokens | cache-read tokens | \
             cache-creation tokens | cost | mean turns | mean wall time | permission denials | \
             mean lakeija calls | passed without lakeija | parent changed files |\n\
             |---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
        );
        for (t, p) in &with_parent {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} | {} | {:.4} ({:.4}) | {:.1} | {:.1}s | {} | {:.1} | {} | {} |",
                cell(&t.model),
                t.arm,
                total_and_mean(p.input_tokens, p.mean_input_tokens),
                total_and_mean(p.output_tokens, p.mean_output_tokens),
                total_and_mean(p.cache_read_tokens, p.mean_cache_read_tokens),
                total_and_mean(p.cache_creation_tokens, p.mean_cache_creation_tokens),
                p.cost_usd,
                p.mean_cost_usd,
                p.mean_turns,
                p.mean_wall_time_secs,
                p.permission_denials,
                p.mean_lakeija_invocations,
                p.passed_without_delegation
                    .map_or("-".into(), |n| n.to_string()),
                p.parent_changed.map_or("-".into(), |n| n.to_string()),
            );
        }
        md.push_str(
            "\n## Tokens\n\n\
             Each side's input and output tokens: in total, per attempt, and per passed \
             attempt (the total over the passes).\n\n\
             | model | arm | side | input total | input per attempt | input per passed | \
             output total | output per attempt | output per passed |\n\
             |---|---|---|---|---|---|---|---|---|\n",
        );
        for (t, p) in &with_parent {
            for (side, tokens) in [("parent", &p.parent_tokens), ("lakeija", &p.lakeija_tokens)] {
                let _ = writeln!(
                    md,
                    "| {} | {} | {} | {} | {:.0} | {} | {} | {:.0} | {} |",
                    cell(&t.model),
                    t.arm,
                    side,
                    tokens.input_total,
                    tokens.input_per_attempt,
                    tokens
                        .input_per_passed
                        .map_or("-".into(), |x| format!("{x:.0}")),
                    tokens.output_total,
                    tokens.output_per_attempt,
                    tokens
                        .output_per_passed
                        .map_or("-".into(), |x| format!("{x:.0}")),
                );
            }
        }
    }
}

fn total_and_mean(total: u64, mean: f64) -> String {
    format!("{total} ({mean:.0})")
}

fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

fn percent(rate: Option<f64>) -> String {
    rate.map_or("-".into(), |r| format!("{:.0}%", r * 100.0))
}

fn rate_of(count: u32, rate: Option<f64>) -> String {
    match rate {
        Some(_) => format!("{count} ({})", percent(rate)),
        None => count.to_string(),
    }
}

/// Text safe inside a Markdown table cell.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// The records of a `results.jsonl`, and the number of lines skipped because
/// they could not be read (a torn last line, say).
pub fn read_results(path: &Path) -> std::io::Result<(Vec<Record>, usize)> {
    let text = std::fs::read_to_string(path)?;
    let mut records = Vec::new();
    let mut skipped = 0;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<Record>(line) {
            Ok(record) => records.push(record),
            Err(_) => skipped += 1,
        }
    }
    Ok((records, skipped))
}

/// The last record of each attempt (model, task, arm, attempt number), in the
/// order of those last records: a resumed run appends a new record for an
/// attempt that ended in a harness error, and only the new one counts.
pub fn last_per_attempt(records: &[Record]) -> Vec<Record> {
    let mut last: Vec<Record> = Vec::new();
    for record in records {
        last.retain(|r| {
            !(r.task == record.task
                && r.arm == record.arm
                && r.attempt == record.attempt
                && r.model == record.model)
        });
        last.push(record.clone());
    }
    last
}

/// Write `summary.json` and `summary.md` into `dir`.
pub fn write_summary(dir: &Path, summary: &Summary) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("summary.json"), summary.to_json())?;
    std::fs::write(dir.join("summary.md"), summary.to_markdown())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attempt::Record;
    use crate::measure::CommandFailure;
    use crate::task::Expect;

    #[test]
    fn the_last_record_of_an_attempt_counts() {
        let mut first = record("t", "m", Arm::Lakeija, 1, false);
        first.outcome = "harness_error".into();
        let again = record("t", "m", Arm::Lakeija, 1, true);
        let other = record("t", "m", Arm::Lakeija, 2, true);
        let summary = Summary::build(&last_per_attempt(&[first, other, again]), Vec::new());
        assert_eq!(summary.totals[0].attempts, 2);
        assert_eq!(summary.totals[0].passes, 2);
        assert_eq!(summary.totals[0].harness_errors, 0);
    }

    fn record(task: &str, model: &str, arm: Arm, n: u32, pass: bool) -> Record {
        Record {
            task: task.into(),
            arm,
            attempt: n,
            model: model.into(),
            outcome: "done".into(),
            reason: String::new(),
            expect: Expect::Done,
            pass,
            check_output: String::new(),
            turns: 2,
            input_tokens: 10,
            output_tokens: 5,
            wall_time_secs: 1.0,
            commands: 0,
            failed_commands: 0,
            not_found: 0,
            failures: Vec::new(),
            patch_calls: 0,
            patch_failures: 0,
            patch_recoveries: 0,
            patch_failure_lines: Vec::new(),
            patch_fuzzy: 0,
            patch_formats: BTreeMap::new(),
            patches: Vec::new(),
            parent_models: Vec::new(),
            parent_input_tokens: 0,
            parent_output_tokens: 0,
            parent_cache_read_tokens: 0,
            parent_cache_creation_tokens: 0,
            parent_cost_usd: 0.0,
            parent_turns: 0,
            parent_wall_time_secs: 0.0,
            parent_permission_denials: 0,
            lakeija_invocations: 0,
            lakeija_refused: 0,
            lakeija_successful: 0,
            lakeija_last_outcome: String::new(),
            parent_changed_files: false,
            agent_requests: 0,
            agent_version: String::new(),
            kept: None,
        }
    }

    fn host() -> Vec<HostEntry> {
        vec![HostEntry {
            source: "this run".into(),
            tools: Some(HostTools {
                bash: "GNU bash, version 5.2".into(),
                python3: true,
                perl: false,
                bwrap: "bubblewrap 0.9".into(),
            }),
            parent: None,
        }]
    }

    #[test]
    fn totals_per_arm() {
        let records = vec![
            record("t", "small", Arm::Lakeija, 1, true),
            record("t", "small", Arm::Lakeija, 2, false),
            record("t", "small", Arm::Baseline, 1, true),
            record("t", "small", Arm::Baseline, 2, true),
        ];
        let summary = Summary::build(&records, host());
        let rate = |arm| {
            summary
                .totals
                .iter()
                .find(|t| t.arm == arm)
                .unwrap()
                .pass_rate
        };
        assert_eq!(rate(Arm::Lakeija), 0.5);
        assert_eq!(rate(Arm::Baseline), 1.0);
        let md = summary.to_markdown();
        assert!(
            md.contains("50% (1/2)") && md.contains("100% (2/2)"),
            "{md}"
        );
    }

    #[test]
    fn the_top_ten_failures_are_counted_and_cut() {
        let mut r = record("t", "m", Arm::Lakeija, 1, false);
        for i in 0..12 {
            for _ in 0..=i {
                r.failures.push(CommandFailure {
                    command: format!("c{i:02}"),
                    stderr: "boom | bang".into(),
                });
            }
        }
        let summary = Summary::build(&[r], host());
        let top = &summary.failures[0].top;
        assert_eq!(top.len(), 10);
        assert_eq!((top[0].command.as_str(), top[0].count), ("c11", 12));
        assert_eq!(top[9].command, "c02");
        assert!(summary.to_markdown().contains("boom \\| bang"));
    }

    #[test]
    fn patch_numbers_are_split_per_format() {
        let mut r = record("t", "m", Arm::Lakeija, 1, true);
        let stats = |calls, failures, recoveries, fuzzy| FormatStats {
            calls,
            failures,
            recoveries,
            fuzzy,
        };
        r.patch_calls = 5;
        r.patch_fuzzy = 1;
        r.patch_formats.insert("git-diff".into(), stats(3, 1, 0, 1));
        r.patch_formats.insert("envelope".into(), stats(2, 2, 1, 0));
        let summary = Summary::build(&[r], host());
        let formats = &summary.totals[0].patch_formats;
        assert_eq!(
            formats["git-diff"]
                .failure_rate
                .map(|x| (x * 100.0).round()),
            Some(33.0)
        );
        assert_eq!(formats["envelope"].failure_rate, Some(1.0));
        assert_eq!(formats["envelope"].recovery_rate, Some(0.5));
        let md = summary.to_markdown();
        assert!(
            md.contains("| m | lakeija | git-diff | 3 | 1 (33%) | 0 (0%) | 1 |"),
            "{md}"
        );
        assert!(
            md.contains("| m | lakeija | envelope | 2 | 2 (100%) | 1 (50%) | 0 |"),
            "{md}"
        );
    }

    #[test]
    fn rates_have_no_division_by_zero() {
        let summary = Summary::build(&[record("t", "m", Arm::Lakeija, 1, true)], host());
        let total = &summary.totals[0];
        assert_eq!(
            (total.patch_failure_rate, total.patch_recovery_rate),
            (None, None)
        );
        assert!(summary.to_markdown().contains("| 0 | 0 | 0 | 0 |"));
    }

    #[test]
    fn a_torn_last_line_is_skipped_and_said() {
        let dir = tempfile::tempdir().unwrap();
        let good = serde_json::to_string(&record("t", "m", Arm::Lakeija, 1, true)).unwrap();
        let path = dir.path().join("results.jsonl");
        std::fs::write(&path, format!("{good}\n{good}\n{{\"task\":\"t\",\"ar")).unwrap();
        let (records, skipped) = read_results(&path).unwrap();
        assert_eq!((records.len(), skipped), (2, 1));
        let mut summary = Summary::build(&records, host());
        summary.skipped_lines = skipped;
        assert!(
            summary
                .to_markdown()
                .contains("Skipped 1 unreadable line of results.jsonl")
        );
    }

    fn parent_record(n: u32, pass: bool, parent_in: u64, lakeija_in: u64, cost: f64) -> Record {
        let mut r = record("t", "sonnet", Arm::ParentAlone, n, pass);
        r.parent_input_tokens = parent_in;
        r.parent_output_tokens = parent_in / 10;
        r.parent_cost_usd = cost;
        r.parent_turns = 4;
        r.parent_wall_time_secs = 10.0;
        r.parent_permission_denials = 1;
        r.input_tokens = lakeija_in;
        r.output_tokens = 0;
        r
    }

    #[test]
    fn both_sides_tokens_are_totalled_per_attempt_and_per_passed_attempt() {
        let records = vec![
            parent_record(1, true, 1000, 500, 0.10),
            parent_record(2, false, 3000, 700, 0.30),
        ];
        let summary = Summary::build(&records, host());
        let p = summary.totals[0].parent.as_ref().unwrap();
        assert_eq!(p.input_tokens, 4000);
        assert_eq!(p.mean_input_tokens, 2000.0);
        assert_eq!(p.parent_tokens.input_total, 4000);
        assert_eq!(p.parent_tokens.input_per_attempt, 2000.0);
        assert_eq!(p.parent_tokens.input_per_passed, Some(4000.0));
        assert_eq!(p.lakeija_tokens.input_total, 1200);
        assert_eq!(p.lakeija_tokens.input_per_attempt, 600.0);
        assert_eq!(p.lakeija_tokens.input_per_passed, Some(1200.0));
        assert!((p.cost_usd - 0.40).abs() < 1e-9);
        assert_eq!((p.mean_turns, p.permission_denials), (4.0, 2));
        let md = summary.to_markdown();
        assert!(
            md.contains("| sonnet | parent-alone | parent | 4000 | 2000 | 4000 |"),
            "{md}"
        );
        assert!(
            md.contains("| sonnet | parent-alone | lakeija | 1200 | 600 | 1200 |"),
            "{md}"
        );
        assert!(md.contains("0.4000 (0.2000)"), "{md}");
    }

    #[test]
    fn no_passed_attempt_means_no_per_passed_number() {
        let summary = Summary::build(&[parent_record(1, false, 100, 0, 0.1)], host());
        let tokens = &summary.totals[0].parent.as_ref().unwrap().parent_tokens;
        assert_eq!(tokens.input_per_passed, None);
        assert!(summary.to_markdown().contains("| parent | 100 | 100 | - |"));
    }

    #[test]
    fn arms_without_a_parent_get_no_parent_tables() {
        let summary = Summary::build(&[record("t", "m", Arm::Lakeija, 1, true)], host());
        assert!(summary.totals[0].parent.is_none());
        let md = summary.to_markdown();
        assert!(
            !md.contains("## Parent") && !md.contains("## Tokens"),
            "{md}"
        );
    }

    #[test]
    fn a_parent_run_is_named_in_what_the_summary_was_made_with() {
        let hosts = vec![HostEntry {
            source: "this run".into(),
            tools: None,
            parent: Some(ParentRun {
                model: "sonnet".into(),
                claude_version: "9.9.9 (Claude Code)".into(),
                budgets: vec!["max-turns 2".into()],
                max_delegations: None,
            }),
        }];
        let summary = Summary::build(&[parent_record(1, true, 10, 0, 0.1)], hosts);
        let md = summary.to_markdown();
        assert!(
            md.contains("Parent model: sonnet (this run); Claude CLI: 9.9.9 (Claude Code); budget overrides: max-turns 2"),
            "{md}"
        );
    }

    fn delegating(n: u32, pass: bool, calls: u32, successful: u32, changed: bool) -> Record {
        let mut r = record("t", "small", Arm::Parent, n, pass);
        r.lakeija_invocations = calls;
        r.lakeija_successful = successful;
        r.parent_changed_files = changed;
        r
    }

    #[test]
    fn the_parent_arm_counts_delegations_and_the_parents_own_changes() {
        let records = vec![
            delegating(1, true, 2, 1, false),
            delegating(2, true, 1, 0, true),
            delegating(3, false, 3, 0, false),
            delegating(4, true, 0, 0, true),
        ];
        let summary = Summary::build(&records, host());
        let p = summary.totals[0].parent.as_ref().unwrap();
        assert_eq!(p.mean_lakeija_invocations, 1.5);
        assert_eq!(p.passed_without_delegation, Some(2));
        assert_eq!(p.parent_changed, Some(2));
        let md = summary.to_markdown();
        assert!(md.contains("| 1.5 | 2 | 2 |"), "{md}");
    }

    #[test]
    fn parent_alone_has_no_delegation_counts() {
        let summary = Summary::build(&[parent_record(1, true, 10, 0, 0.1)], host());
        let p = summary.totals[0].parent.as_ref().unwrap();
        assert_eq!(
            (p.passed_without_delegation, p.parent_changed),
            (None, None)
        );
        assert!(summary.to_markdown().contains("| 0.0 | - | - |"));
    }

    #[test]
    fn the_parent_arm_shows_no_recoveries_or_fuzzy_hunks() {
        let mut r = delegating(1, true, 1, 1, false);
        r.patch_calls = 2;
        r.patch_failures = 1;
        let md = Summary::build(&[r], host()).to_markdown();
        assert!(md.contains("| 2 | 1 (50%) | - | - |"), "{md}");
    }

    #[test]
    fn the_parent_arm_sorts_before_parent_alone_and_names_the_limit() {
        let hosts = vec![HostEntry {
            source: "this run".into(),
            tools: None,
            parent: Some(ParentRun {
                model: "sonnet".into(),
                claude_version: "9.9.9 (Claude Code)".into(),
                budgets: Vec::new(),
                max_delegations: Some(3),
            }),
        }];
        let mut alone = parent_record(1, true, 10, 0, 0.1);
        alone.model = "small".into();
        let summary = Summary::build(&[alone, delegating(1, true, 1, 1, false)], hosts);
        assert_eq!(
            summary
                .columns
                .iter()
                .map(|c| c.arm.clone())
                .collect::<Vec<_>>(),
            [Arm::Parent, Arm::ParentAlone]
        );
        assert!(summary.to_markdown().contains("delegation limit: 3"));
    }

    #[test]
    fn an_old_record_line_reads_with_zero_parent_numbers() {
        let old = r#"{"task":"t","arm":"lakeija","attempt":1,"model":"m","outcome":"done","reason":"","expect":"done","pass":true,"check_output":"","turns":1,"input_tokens":2,"output_tokens":3,"wall_time_secs":0.5}"#;
        let r: Record = serde_json::from_str(old).unwrap();
        assert_eq!(
            (
                r.parent_input_tokens,
                r.parent_turns,
                r.parent_permission_denials
            ),
            (0, 0, 0)
        );
        assert!(r.parent_models.is_empty() && r.parent_cost_usd == 0.0);
    }

    fn agent_record(name: &str, n: u32, version: &str) -> Record {
        let mut r = record("t", "small", Arm::Agent(name.into()), n, true);
        r.agent_version = version.into();
        r.agent_requests = 2;
        r
    }

    #[test]
    fn an_agent_row_shows_dashes_for_the_patch_numbers_and_numbers_for_the_rest() {
        let records = vec![
            record("t", "small", Arm::Lakeija, 1, true),
            agent_record("fake", 1, "fake-agent 0.1.0"),
        ];
        let md = Summary::build(&records, host()).to_markdown();
        let row = md
            .lines()
            .find(|line| line.starts_with("| small | fake |"))
            .unwrap_or_else(|| panic!("{md}"));
        assert_eq!(
            row,
            "| small | fake | 100% (1/1) | 2.0 | 15 | 1.0s | - | - | - | - | - | 0 |"
        );
        // The lakeija row keeps its numbers.
        let lakeija = md
            .lines()
            .find(|line| line.starts_with("| small | lakeija |"))
            .unwrap();
        assert!(
            lakeija.contains("| 0 | 0 | 0 | 0 | 0.00 | 0 |"),
            "{lakeija}"
        );
    }

    #[test]
    fn what_it_was_made_with_names_each_agents_version() {
        let records = vec![
            record("t", "small", Arm::Lakeija, 1, true),
            agent_record("fake", 1, "fake-agent 0.1.0"),
            agent_record("fake", 2, "fake-agent 0.1.0"),
            agent_record("other", 1, "other 2.0"),
            // A harness error before the probe's version was known.
            agent_record("third", 1, ""),
        ];
        let summary = Summary::build(&records, host());
        let named: Vec<(&str, &str)> = summary
            .made_with
            .agents
            .iter()
            .map(|agent| (agent.arm.as_str(), agent.version.as_str()))
            .collect();
        assert_eq!(
            named,
            [("fake", "fake-agent 0.1.0"), ("other", "other 2.0")]
        );
        let md = summary.to_markdown();
        assert!(md.contains("- Agent arm `fake`: fake-agent 0.1.0"), "{md}");
        assert!(md.contains("- Agent arm `other`: other 2.0"), "{md}");
        assert!(!md.contains("`third`: "), "{md}");
    }

    #[test]
    fn a_run_without_an_agent_arm_says_nothing_of_agents() {
        let md =
            Summary::build(&[record("t", "small", Arm::Lakeija, 1, true)], host()).to_markdown();
        assert!(!md.contains("Agent arm"), "{md}");
    }

    #[test]
    fn a_summary_json_without_agents_still_reads() {
        let summary = Summary::build(&[record("t", "small", Arm::Lakeija, 1, true)], host());
        let mut json: serde_json::Value = serde_json::from_str(&summary.to_json()).unwrap();
        json["made_with"].as_object_mut().unwrap().remove("agents");
        let read: Summary = serde_json::from_value(json).unwrap();
        assert!(read.made_with.agents.is_empty());
    }
}
