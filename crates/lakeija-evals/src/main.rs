//! The `lakeija-evals` program.

#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::Arc;

use lakeija_agent::model::openai::OpenAiChat;
use lakeija_config::ModelSettings;
use lakeija_evals::relay::Upstream;
use lakeija_evals::{FixedModel, ModelSource, cli::run_cli};

fn openai(settings: &ModelSettings) -> Result<Arc<dyn ModelSource>, String> {
    let client = OpenAiChat::new(
        &settings.base_url,
        settings.model.clone(),
        settings.api_key.clone(),
    )
    .map_err(|error| error.to_string())?;
    // The agent arms' relay forwards to the same endpoint. A base URL it
    // cannot take leaves them without one, and their attempts say so.
    let endpoint = Upstream::new(&settings.base_url, settings.api_key.as_deref()).ok();
    Ok(Arc::new(FixedModel {
        name: settings.model.clone(),
        client: Arc::new(client),
        endpoint,
    }))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Variables that are not Unicode are none of lakeija's.
    let env: HashMap<String, String> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let code = run_cli(
        &args,
        &env,
        &openai,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
    .await;
    ExitCode::from(code)
}
