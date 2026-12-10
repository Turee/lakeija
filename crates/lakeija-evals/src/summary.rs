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
}

/// The host tools one run recorded, or `None` when it recorded none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEntry {
    /// Where they came from: `this run`, or a directory given to `report`.
    pub source: String,
    pub tools: Option<HostTools>,
}

/// What a run was made with, written to `run.json` when it starts. Never a
/// URL or a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInfo {
    pub host: HostTools,
    pub arms: Vec<Arm>,
    pub model: String,
    pub repeat: u32,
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

fn arm_rank(arm: Arm) -> u8 {
    match arm {
        Arm::Lakeija => 0,
        Arm::Baseline => 1,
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
                arm: record.arm,
            };
            if !columns.contains(&column) {
                columns.push(column);
            }
        }
        columns.sort_by(|a, b| {
            (a.model.as_str(), arm_rank(a.arm)).cmp(&(b.model.as_str(), arm_rank(b.arm)))
        });

        let mut models: Vec<String> = columns.iter().map(|c| c.model.clone()).collect();
        models.dedup();
        let mut arms: Vec<Arm> = columns.iter().map(|c| c.arm).collect();
        arms.sort_by_key(|arm| arm_rank(*arm));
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
                arm: column.arm,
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
                arm: column.arm,
                top,
            });
        }

        Self {
            made_with: MadeWith {
                arms,
                models,
                repeats,
                hosts,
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
            let _ = writeln!(
                md,
                "| {} | {} | {} ({}/{}) | {:.1} | {:.0} | {:.1}s | {} | {} | {} | {} | {:.2} | {} |",
                cell(&t.model),
                t.arm,
                percent(Some(t.pass_rate)),
                t.passes,
                t.attempts,
                t.mean_turns,
                t.mean_tokens,
                t.mean_wall_time_secs,
                t.patch_calls,
                rate_of(t.patch_failures, t.patch_failure_rate),
                rate_of(t.patch_recoveries, t.patch_recovery_rate),
                t.patch_fuzzy,
                t.not_found_per_attempt,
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

        md.push_str("\n## Most frequent failures\n");
        for table in &self.failures {
            let _ = write!(md, "\n### {} / {}\n\n", cell(&table.model), table.arm);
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
}
