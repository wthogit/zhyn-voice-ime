use std::sync::Arc;

use ibus_engine::ibus::{IBus, get_ibus_addr};
use zhyn_voice_ime::diag::{engine_log_path, log_error, log_info};
use zhyn_voice_ime::runtime::AppRuntime;
use zhyn_voice_ime::{COMPONENT_NAME, VoiceEngineFactory};

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        log_error(format!("fatal: {error:?}"));
        eprintln!("zhyn-voice-ime-engine: fatal: {error:?}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = Arc::new(tokio::task::spawn_blocking(AppRuntime::load).await?);
    let args: Vec<String> = std::env::args().collect();
    log_info(format!(
        "engine {} starting; args={args:?}; log={:?}",
        env!("CARGO_PKG_VERSION"),
        engine_log_path()
    ));
    let address = get_ibus_addr()?;
    let ibus = IBus::new(
        address,
        VoiceEngineFactory::new(runtime),
        COMPONENT_NAME.to_string(),
    )
    .await?;
    log_info("registered with IBus; waiting for key events");
    ibus.conn().closed().await;
    log_info("IBus connection closed; exiting");

    Ok(())
}
