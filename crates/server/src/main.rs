//! memsave web server: axum app, static PWA shell, durable job workers.

mod web_app;

use memsave_core::config::Config;
use memsave_core::{db, jobs};

fn print_version() {
    let info = memsave_core::buildinfo::build_info();
    println!("{}", info["version"].as_str().unwrap_or(""));
    if let Some(_commit) = info["commit"].as_str() {
        println!(
            "{} {}",
            info["short"].as_str().unwrap_or(""),
            info["commit_url"].as_str().unwrap_or("")
        );
    }
}

/// Hit our own health endpoint; used by the Docker HEALTHCHECK.
async fn healthcheck(port: u16) -> std::process::ExitCode {
    let url = format!("http://127.0.0.1:{port}/health");
    match reqwest::get(&url).await {
        Ok(response) if response.status().is_success() => std::process::ExitCode::SUCCESS,
        _ => std::process::ExitCode::FAILURE,
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = Config::from_env();

    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        print_version();
        return std::process::ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| arg == "--healthcheck") {
        return healthcheck(config.port).await;
    }

    if let Err(err) = db::init_db(&config) {
        eprintln!("memsave: {err}");
        return std::process::ExitCode::FAILURE;
    }

    let mut listen_host = config.host.clone();
    let mut listen_port = config.port;
    let mut args_iter = args.iter();
    while let Some(arg) = args_iter.next() {
        match arg.as_str() {
            "--host" => {
                if let Some(value) = args_iter.next() {
                    listen_host = value.clone();
                }
            }
            "--port" => {
                if let Some(value) = args_iter.next() {
                    if let Ok(port) = value.parse::<u16>() {
                        listen_port = port;
                    }
                }
            }
            _ => {}
        }
    }

    if config.jobs_enabled {
        let _ = db::reset_processing(&config);
        jobs::start_workers(config.clone(), jobs::default_recognize_hook());
    }

    let state = web_app::state(config);
    let app = web_app::app_router(state);

    let bind = format!("{listen_host}:{listen_port}");
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("memsave: could not bind {bind}: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    eprintln!("memsave: listening on http://{bind}");

    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
        eprintln!("memsave: shutting down");
    };
    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("memsave: {err}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
