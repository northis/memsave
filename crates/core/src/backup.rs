//! Incremental zip backups of the database and image folders.

use crate::config::Config;
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const STATE_NAME: &str = "backup_state.json";

fn state_path(config: &Config) -> PathBuf {
    config.backups_dir.join(STATE_NAME)
}

fn read_state(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_state(path: &Path, data: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_file_name(format!(
        "{}.part",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("state")
    ));
    std::fs::write(
        &temp,
        serde_json::to_string_pretty(data).unwrap_or_default(),
    )?;
    std::fs::rename(&temp, path)
}

/// Whole seconds: the state time is a watermark with a little slack.
fn iso_now() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

fn mtime(path: &Path) -> Option<f64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs_f64())
}

fn files_since(directory: &Path, last_ts: f64, full: bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .filter(|path| {
            !path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("")
                .ends_with(".part")
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter(|path| full || mtime(path).unwrap_or(0.0) > last_ts)
        .collect()
}

fn db_changed_since(config: &Config, last_ts: f64) -> bool {
    let wal = config.db_path.with_file_name(format!(
        "{}-wal",
        config
            .db_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("memsave.db")
    ));
    [&config.db_path, &wal]
        .iter()
        .any(|path| mtime(path).unwrap_or(0.0) > last_ts)
}

fn backup_name(config: &Config, full: bool) -> String {
    let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let prefix = if full {
        "memsave_full"
    } else {
        "memsave_backup"
    };
    let mut candidate = format!("{prefix}_{stamp}.zip");
    let mut index = 2;
    while config.backups_dir.join(&candidate).exists() {
        candidate = format!("{prefix}_{stamp}-{index}.zip");
        index += 1;
    }
    candidate
}

/// Snapshot the live SQLite file with the online backup API.
fn snapshot_db(source: &Path, destination: &Path) -> rusqlite::Result<()> {
    let source = rusqlite::Connection::open(source)?;
    let mut destination = rusqlite::Connection::open(destination)?;
    let backup = rusqlite::backup::Backup::new(&source, &mut destination)?;
    backup.run_to_completion(5, std::time::Duration::from_millis(50), None)
}

#[derive(Debug, Clone)]
pub struct BackupResult {
    pub path: Option<PathBuf>,
    pub name: Option<String>,
    pub full: bool,
    pub images: usize,
    pub thumbs: usize,
    pub previous_backup_utc: Option<String>,
    pub backup_utc: Option<String>,
    pub size_bytes: u64,
    pub skipped: bool,
}

/// Create an incremental backup zip. Returns `skipped` when nothing changed.
pub fn run_backup(config: &Config, full: bool) -> anyhow::Result<BackupResult> {
    config.ensure_dirs()?;
    let started = iso_now();
    let state = read_state(&state_path(config));
    let last_backup_utc = state
        .get("last_backup_utc")
        .and_then(|value| value.as_str())
        .map(|value| value.to_string());
    let last_ts = match (&last_backup_utc, full) {
        (Some(value), false) => DateTime::parse_from_rfc3339(value)
            .map(|parsed| parsed.timestamp() as f64)
            .unwrap_or(0.0),
        _ => 0.0,
    };

    let name = backup_name(config, full);
    let target = config.backups_dir.join(&name);
    let part = target.with_file_name(format!("{name}.part"));
    let images = files_since(&config.images_dir, last_ts, full);
    let thumbs = files_since(&config.thumbs_dir, last_ts, full);
    if !full && images.is_empty() && thumbs.is_empty() && !db_changed_since(config, last_ts) {
        return Ok(BackupResult {
            path: None,
            name: None,
            full: false,
            images: 0,
            thumbs: 0,
            previous_backup_utc: last_backup_utc.clone(),
            backup_utc: last_backup_utc,
            size_bytes: 0,
            skipped: true,
        });
    }

    let snapshot = config
        .backups_dir
        .join(format!("memsave_db_{}.sqlite", std::process::id()));
    let result = (|| -> anyhow::Result<()> {
        snapshot_db(&config.db_path, &snapshot)?;
        let file = std::fs::File::create(&part)?;
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("memsave.db", options)?;
        std::io::copy(&mut std::fs::File::open(&snapshot)?, &mut zip)?;
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for path in &images {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            zip.start_file(format!("images/{name}"), stored)?;
            std::io::copy(&mut std::fs::File::open(path)?, &mut zip)?;
        }
        for path in &thumbs {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            zip.start_file(format!("thumbs/{name}"), stored)?;
            std::io::copy(&mut std::fs::File::open(path)?, &mut zip)?;
        }
        zip.finish()?;
        std::fs::rename(&part, &target)?;
        Ok(())
    })();

    let _ = std::fs::remove_file(&snapshot);
    if let Err(error) = result {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }

    write_state(
        &state_path(config),
        &json!({
            "last_backup_utc": started,
            "last_backup_zip": name,
            "last_full": full,
        }),
    )?;

    Ok(BackupResult {
        path: Some(target.clone()),
        name: Some(name),
        full,
        images: images.len(),
        thumbs: thumbs.len(),
        previous_backup_utc: last_backup_utc,
        backup_utc: Some(started),
        size_bytes: std::fs::metadata(&target)
            .map(|meta| meta.len())
            .unwrap_or(0),
        skipped: false,
    })
}

/// Existing backups, newest first.
pub fn list_backups(config: &Config) -> Vec<Value> {
    config.ensure_dirs().ok();
    let mut entries: Vec<(f64, Value)> = std::fs::read_dir(&config.backups_dir)
        .map(|dir| {
            dir.filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.is_file())
                .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("zip"))
                .filter_map(|path| {
                    let modified = mtime(&path)?;
                    let size = std::fs::metadata(&path).ok()?.len();
                    let when = DateTime::<Utc>::from_timestamp(modified as i64, 0)
                        .unwrap_or_default()
                        .format("%Y-%m-%dT%H:%M:%S+00:00")
                        .to_string();
                    Some((
                        modified,
                        json!({
                            "name": path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string(),
                            "size_bytes": size,
                            "mtime": when,
                        }),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    entries.into_iter().map(|(_, value)| value).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::with_data_dir;

    fn setup() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = with_data_dir(dir.path());
        crate::db::init_db(&config).unwrap();
        (dir, config)
    }

    fn zip_names(path: &Path) -> Vec<String> {
        let file = std::fs::File::open(path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect()
    }

    #[test]
    fn backup_contains_db_images_and_thumbs() {
        let (_dir, config) = setup();
        let conn = crate::db::connect(&config.db_path).unwrap();
        crate::db::insert_image(
            &conn,
            &crate::db::NewImage {
                sha256: &"e".repeat(64),
                display_name: "e.jpg",
                original_name: None,
                mime: "image/jpeg",
                extension: "jpg",
                width: 10,
                height: 10,
                size_bytes: 3,
                source: "upload",
                source_url: None,
                image_url: None,
                title: None,
                saved_at: None,
            },
        )
        .unwrap();
        std::fs::write(config.images_dir.join("e.jpg"), b"jpg").unwrap();
        std::fs::write(config.thumbs_dir.join("e.webp"), b"webp").unwrap();

        let first = run_backup(&config, false).unwrap();
        assert!(!first.skipped);
        assert!(first
            .name
            .as_deref()
            .unwrap()
            .starts_with("memsave_backup_"));
        let names = zip_names(first.path.as_ref().unwrap());
        assert!(names.contains(&"memsave.db".to_string()));
        assert!(names.contains(&"images/e.jpg".to_string()));
        assert!(names.contains(&"thumbs/e.webp".to_string()));

        std::fs::write(config.images_dir.join("new.jpg"), b"new").unwrap();
        let second = run_backup(&config, false).unwrap();
        let names = zip_names(second.path.as_ref().unwrap());
        assert!(names.contains(&"images/new.jpg".to_string()));
        assert_eq!(
            list_backups(&config)[0]["name"].as_str().unwrap(),
            second.name.as_deref().unwrap()
        );

        let full = run_backup(&config, true).unwrap();
        let names = zip_names(full.path.as_ref().unwrap());
        assert!(names.contains(&"images/e.jpg".to_string()));
    }

    #[test]
    fn backup_skips_when_nothing_changed() {
        let (_dir, config) = setup();
        let image = config.images_dir.join("e.jpg");
        std::fs::write(&image, b"jpg").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for path in [&image, &config.db_path] {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(old).unwrap();
        }

        let first = run_backup(&config, false).unwrap();
        let state = state_path(&config);
        let saved_state = std::fs::read_to_string(&state).unwrap();

        let second = run_backup(&config, false).unwrap();
        assert!(!first.skipped);
        assert!(second.skipped);
        assert!(second.path.is_none());
        let zips: Vec<_> = std::fs::read_dir(&config.backups_dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("zip"))
            .collect();
        assert_eq!(zips.len(), 1);
        assert_eq!(std::fs::read_to_string(&state).unwrap(), saved_state);
    }
}
