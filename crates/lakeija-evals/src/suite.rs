//! Running a plan: attempts `--jobs` at a time, results appended as they end.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::attempt::{Arm, ModelSource, Plan, Record, attempt};
use crate::summary::{
    HostEntry, HostTools, ParentRun, RunInfo, Summary, last_per_attempt, read_results,
    write_summary,
};

/// The model a run is started with: lakeija's, or the parent's when no arm
/// runs lakeija.
fn run_model(plan: &Plan, models: &dyn ModelSource) -> String {
    if plan.arms.iter().any(|arm| arm.uses_lakeija_model()) {
        models.model_name()
    } else {
        plan.parent.model.clone()
    }
}

/// What the summary says about the parent, when an arm has one.
fn parent_run(plan: &Plan) -> Option<ParentRun> {
    plan.arms
        .iter()
        .any(|arm| arm.has_parent())
        .then(|| ParentRun {
            model: plan.parent.model.clone(),
            claude_version: plan
                .parent
                .claude_version
                .clone()
                .unwrap_or_else(|| "unknown".into()),
            budgets: plan.overrides.describe(),
            max_delegations: plan
                .arms
                .contains(&Arm::Parent)
                .then_some(plan.parent.max_delegations),
        })
}

/// Run every task x arm x repeat of `plan`, at most `plan.jobs` at a time.
/// Each record is appended to `out/results.jsonl` and its transcript written
/// to `out/transcripts/` as the attempt ends; `on_done` sees it then. Returns
/// the records in plan order. At the end `summary.json` and `summary.md` are
/// written to `out`.
pub async fn run_suite(
    plan: Arc<Plan>,
    models: Arc<dyn ModelSource>,
    out: &Path,
    mut on_done: impl FnMut(&Record),
) -> std::io::Result<Vec<Record>> {
    std::fs::create_dir_all(out.join("transcripts"))?;
    let host = HostTools::detect();
    RunInfo {
        host: host.clone(),
        arms: plan.arms.clone(),
        model: run_model(&plan, models.as_ref()),
        repeat: plan.repeat,
        parent: parent_run(&plan),
    }
    .write(out)?;
    // On a resume, the attempts already recorded (harness errors excepted).
    let done_before: Vec<(String, Arm, u32)> = if plan.resume {
        last_per_attempt(&read_results(&out.join("results.jsonl"))?.0)
            .into_iter()
            .filter(|record| !record.is_harness_error())
            .map(|record| (record.task, record.arm, record.attempt))
            .collect()
    } else {
        Vec::new()
    };
    let results = Arc::new(Mutex::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(out.join("results.jsonl"))?,
    ));
    let permits = Arc::new(Semaphore::new(plan.jobs.max(1)));
    let mut set = JoinSet::new();
    let mut index = 0usize;
    for task in &plan.tasks {
        for arm in &plan.arms {
            for number in 1..=plan.repeat {
                if done_before.contains(&(task.name.clone(), arm.clone(), number)) {
                    continue;
                }
                let (plan, models, results, permits) = (
                    plan.clone(),
                    models.clone(),
                    results.clone(),
                    permits.clone(),
                );
                let (task, arm, out) = (task.clone(), arm.clone(), out.to_path_buf());
                let at = index;
                index += 1;
                set.spawn(async move {
                    let _permit = permits.acquire_owned().await.ok();
                    let done = attempt(&plan, &*models, &task, &arm, number).await;
                    let mut error = None;
                    // A parent arm or an agent arm has no lakeija
                    // transcript of its own.
                    if !arm.has_parent() && !arm.is_agent() {
                        let name = format!("{}.{}.{}.jsonl", task.name, arm, number);
                        let text: String = done
                            .transcript
                            .iter()
                            .map(|message| {
                                let mut line = serde_json::to_string(message).unwrap_or_default();
                                line.push('\n');
                                line
                            })
                            .collect();
                        error = std::fs::write(out.join("transcripts").join(name), text).err();
                    }
                    for (name, text) in &done.files {
                        if let Err(e) = std::fs::write(out.join("transcripts").join(name), text) {
                            error = Some(e);
                        }
                    }
                    let mut line = serde_json::to_string(&done.record).unwrap_or_default();
                    line.push('\n');
                    {
                        let mut file = results.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = file.write_all(line.as_bytes()).and_then(|()| file.flush())
                        {
                            error = Some(e);
                        }
                    }
                    (at, done.record, error)
                });
            }
        }
    }
    let mut records = Vec::new();
    let mut failure = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((at, record, error)) => {
                on_done(&record);
                if error.is_some() {
                    failure = error;
                }
                records.push((at, record));
            }
            Err(error) => failure = Some(std::io::Error::other(error.to_string())),
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    records.sort_by_key(|(at, _)| *at);
    let records: Vec<Record> = records.into_iter().map(|(_, record)| record).collect();
    // The summary covers the whole file, so that a resumed run counts the
    // attempts of earlier invocations too.
    let all = if plan.resume {
        last_per_attempt(&read_results(&out.join("results.jsonl"))?.0)
    } else {
        records.clone()
    };
    write_summary(
        out,
        &Summary::build(
            &all,
            vec![HostEntry {
                source: "this run".into(),
                tools: Some(host),
                parent: parent_run(&plan),
            }],
        ),
    )?;
    Ok(records)
}
