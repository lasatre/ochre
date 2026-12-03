//! Shared by the `ochre` (console: CLI, `serve`, `mcp`) and `ochre-app` (windowed, no
//! console on Windows) binaries.

pub mod owner;

use std::process::ExitCode;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Logs to stderr (`OCHRE_LOG`, default warn). An owner also writes T3's trace file under the
/// data dir; keep the returned guard alive, it flushes the file on drop.
pub fn init_tracing(owner: bool) -> Option<ochre_engine::trace::TraceGuard> {
    use ochre_engine::trace::{TraceConfig, TraceGuard, TraceLayer, TraceSink};
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(
            tracing_subscriber::EnvFilter::try_from_env("OCHRE_LOG")
                .unwrap_or_else(|_| "warn".into()),
        );
    let trace = owner.then(|| {
        let config = TraceConfig::from_env(&ochre_engine::paths::home());
        let sink = TraceSink::start(&config);
        let layer = TraceLayer::new(sink.clone(), &config).with_filter(config.max_level());
        (layer, TraceGuard::new(sink))
    });
    let (layer, guard) = match trace {
        Some((layer, guard)) => (Some(layer), Some(guard)),
        None => (None, None),
    };
    let _ = tracing_subscriber::registry()
        .with(stderr)
        .with(layer)
        .try_init();
    guard
}

/// Runs the desktop window as the engine owner until it closes.
#[cfg(feature = "ui")]
pub fn desktop(rt: &tokio::runtime::Runtime, ui_args: Vec<String>) -> anyhow::Result<ExitCode> {
    let (ochre, _lock) = rt.block_on(owner::become_owner(0))?;
    ochre_ui::run(ochre, rt.handle().clone(), ui_args)?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(feature = "ui"))]
pub fn desktop(_rt: &tokio::runtime::Runtime, _ui_args: Vec<String>) -> anyhow::Result<ExitCode> {
    anyhow::bail!(
        "this build has no desktop UI; rebuild with `--features ui`, or run `ochre serve`"
    )
}
