//! Command line entry points: init, serve, backup, reindex, retry, stats.

use clap::{Parser, Subcommand};
use memsave_core::config::Config;
use memsave_core::{backup, buildinfo, db, jobs, search};

#[derive(Parser)]
#[command(name = "memsave", about = "Personal image archive with AI tags")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Create the data directory and database
    Init,
    /// Run the web server
    Serve {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Create an incremental zip backup
    Backup {
        #[arg(long)]
        full: bool,
    },
    /// Rebuild semantic embeddings
    Reindex {
        #[arg(long)]
        full: bool,
    },
    /// Re-queue images whose AI step failed
    RetryFailed,
    /// Print archive statistics
    Stats,
    /// Print build metadata
    Version,
}

fn init(config: &Config) -> anyhow::Result<()> {
    db::init_db(config)?;
    println!("data: {}", config.data_dir.display());
    println!("database: {}", config.db_path.display());
    println!("images: {}", config.images_dir.display());
    println!("thumbs: {}", config.thumbs_dir.display());
    Ok(())
}

fn backup(config: &Config, full: bool) -> anyhow::Result<()> {
    let result = backup::run_backup(config, full)?;
    if result.skipped {
        println!(
            "nothing changed since {}; no backup",
            result.previous_backup_utc.as_deref().unwrap_or("never")
        );
        return Ok(());
    }
    println!(
        "backup: {}",
        result
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    );
    println!(
        "images: {}, thumbs: {}, size: {} bytes",
        result.images, result.thumbs, result.size_bytes
    );
    println!(
        "previous: {}",
        result.previous_backup_utc.as_deref().unwrap_or("never")
    );
    println!("now: {}", result.backup_utc.as_deref().unwrap_or("never"));
    Ok(())
}

fn reindex(config: &Config, full: bool) -> anyhow::Result<i32> {
    db::init_db(config)?;
    let conn = db::connect(&config.db_path)?;
    let result = search::reindex(&conn, config, full);
    println!(
        "reindex: {} updated, {} skipped, {} errors, {} ready",
        result.updated, result.skipped, result.errors, result.total
    );
    Ok(if result.errors == 0 { 0 } else { 1 })
}

fn retry_failed(config: &Config) -> anyhow::Result<()> {
    db::init_db(config)?;
    let count = jobs::retry_failed(config)?;
    println!("queued: {count}");
    Ok(())
}

fn stats(config: &Config) -> anyhow::Result<()> {
    db::init_db(config)?;
    let conn = db::connect(&config.db_path)?;
    let stats = db::stats(&conn)?;
    println!("images: {}", stats["images"]);
    println!("bytes: {}", stats["bytes"]);
    println!("tags: {}", stats["tags"]);
    println!("embeddings: {}", stats["embeddings"]);
    if let Some(by_status) = stats["by_status"].as_object() {
        let mut keys: Vec<&String> = by_status.keys().collect();
        keys.sort();
        for key in keys {
            println!("  {key}: {}", by_status[key]);
        }
    }
    Ok(())
}

fn version() {
    let info = buildinfo::build_info();
    println!("{}", info["version"].as_str().unwrap_or(""));
    if info["commit"].is_string() {
        println!(
            "{} {}",
            info["short"].as_str().unwrap_or(""),
            info["commit_url"].as_str().unwrap_or("")
        );
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let config = Config::from_env();
    let outcome: anyhow::Result<i32> = match cli.command {
        Some(Command::Init) => init(&config).map(|_| 0),
        Some(Command::Serve { host, port }) => {
            let host = host.unwrap_or_else(|| config.host.clone());
            let port = port.unwrap_or(config.port);
            let jobs_enabled = config.jobs_enabled;
            memsave_server::serve::run(config.clone(), host, port, jobs_enabled)
                .await
                .map(|_| 0)
        }
        Some(Command::Backup { full }) => backup(&config, full).map(|_| 0),
        Some(Command::Reindex { full }) => reindex(&config, full),
        Some(Command::RetryFailed) => retry_failed(&config).map(|_| 0),
        Some(Command::Stats) => stats(&config).map(|_| 0),
        Some(Command::Version) => {
            version();
            Ok(0)
        }
        None => {
            println!("memsave: run `memsave --help` for usage");
            Ok(0)
        }
    };
    match outcome {
        Ok(code) => std::process::ExitCode::from(code as u8),
        Err(err) => {
            eprintln!("memsave: {err}");
            std::process::ExitCode::from(1)
        }
    }
}
