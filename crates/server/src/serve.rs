//! Start the HTTP server and the job workers.

use crate::web_app;
use memsave_core::config::Config;
use memsave_core::{db, jobs};

/// Serve until Ctrl-C. Returns an error if the port cannot be bound.
pub async fn run(
    config: Config,
    host: String,
    port: u16,
    jobs_enabled: bool,
) -> anyhow::Result<()> {
    if jobs_enabled {
        db::reset_processing(&config)?;
        jobs::start_workers(config.clone(), jobs::default_recognize_hook());
    }

    let state = web_app::state(config);
    let app = web_app::app_router(state);

    let bind = format!("{host}:{port}");
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    eprintln!("memsave: listening on http://{bind}");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            eprintln!("memsave: shutting down");
        })
        .await?;
    Ok(())
}
