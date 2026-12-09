//! Running a plan: attempts `--jobs` at a time, results appended as they end.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::attempt::{ModelSource, Plan, Record, attempt};
use crate::summary::{HostEntry, HostTools, RunInfo, Summary, write_summary};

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
        model: models.model_name(),
        repeat: plan.repeat,
    }
    .write(out)?;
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
        for &arm in &plan.arms {
            for number in 1..=plan.repeat {
                let (plan, models, results, permits) = (
                    plan.clone(),
                    models.clone(),
                    results.clone(),
                    permits.clone(),
                );
                let (task, out) = (task.clone(), out.to_path_buf());
                let at = index;
                index += 1;
                set.spawn(async move {
                    let _permit = permits.acquire_owned().await.ok();
                    let done = attempt(&plan, &*models, &task, arm, number).await;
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
                    let mut error = std::fs::write(out.join("transcripts").join(name), text).err();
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
    write_summary(
        out,
        &Summary::build(
            &records,
            vec![HostEntry {
                source: "this run".into(),
                tools: Some(host),
            }],
        ),
    )?;
    Ok(records)
}
