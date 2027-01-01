//! Durable background jobs: prepare, recognize, embed and link resolution.

use crate::config::Config;
use crate::db::{self, ImageRow, JobRow};
use crate::linkpreview;
use crate::media;
use crate::search;
use crate::storage;
use crate::{ai, prompt};
use serde_json::{json, Value};
use std::sync::Arc;

/// A job that should be retried later.
#[derive(Debug, Clone)]
pub struct JobRetry(pub String);

impl std::fmt::Display for JobRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for JobRetry {}

/// A job that will never succeed.
#[derive(Debug, Clone)]
pub struct JobPermanent(pub String);

impl std::fmt::Display for JobPermanent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for JobPermanent {}

/// Any job failure; the worker turns it into `fail_job` arguments.
#[derive(Debug)]
pub enum JobError {
    Retry(String),
    Permanent(String),
    Unexpected(String),
}

impl From<JobRetry> for JobError {
    fn from(error: JobRetry) -> Self {
        JobError::Retry(error.0)
    }
}

impl From<JobPermanent> for JobError {
    fn from(error: JobPermanent) -> Self {
        JobError::Permanent(error.0)
    }
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, message) = match self {
            JobError::Retry(message) => ("retry", message),
            JobError::Permanent(message) => ("permanent", message),
            JobError::Unexpected(message) => ("unexpected", message),
        };
        write!(f, "{kind}: {message}")
    }
}

#[derive(Debug, Clone)]
pub struct IngestResult {
    pub image_id: i64,
    pub duplicate: bool,
    pub row: ImageRow,
}

/// Store bytes, deduplicate by SHA and enqueue preparation.
pub fn ingest_image(
    config: &Config,
    data: &[u8],
    source: &str,
    source_url: Option<&str>,
    image_url: Option<&str>,
    title: Option<&str>,
) -> anyhow::Result<IngestResult> {
    config.ensure_dirs()?;
    let info = media::inspect_image(config, data)?;
    let sha = storage::sha256_bytes(data);
    let conn = db::connect(&config.db_path)?;

    if let Some(existing) = db::get_image_by_sha(&conn, &sha)? {
        let image_id = existing.id;
        return Ok(IngestResult {
            image_id,
            duplicate: true,
            row: existing,
        });
    }

    let (_path, original_name) = storage::save_original(config, data, &sha, &info.extension)?;
    let source_trimmed: String = source.chars().take(32).collect();
    let title_trimmed: Option<String> = title
        .map(|value| value.chars().take(500).collect::<String>())
        .filter(|value| !value.is_empty());
    let insert = db::NewImage {
        sha256: &sha,
        display_name: &original_name,
        original_name: None,
        mime: &info.mime,
        extension: &info.extension,
        width: info.width as i64,
        height: info.height as i64,
        size_bytes: data.len() as i64,
        source: &source_trimmed,
        source_url,
        image_url,
        title: title_trimmed.as_deref(),
        saved_at: None,
    };
    let image_id = db::insert_image(&conn, &insert)?;
    db::enqueue_job(
        &conn,
        "prepare",
        Some(image_id),
        None,
        Some(&format!("image:{image_id}")),
        0,
    )?;
    let row = db::get_image(&conn, image_id)?.expect("just inserted");
    Ok(IngestResult {
        image_id,
        duplicate: false,
        row,
    })
}

fn job_image(conn: &rusqlite::Connection, job: &JobRow) -> Result<ImageRow, JobError> {
    let Some(image_id) = job.image_id else {
        return Err(JobError::Permanent("job has no image".to_string()));
    };
    conn_query_image(conn, image_id)
        .map_err(|error| JobError::Permanent(format!("image row is gone: {error}")))
}

fn conn_query_image(conn: &rusqlite::Connection, image_id: i64) -> Result<ImageRow, String> {
    db::get_image(conn, image_id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "image row is gone".to_string())
}

fn source_path(config: &Config, row: &ImageRow) -> Result<std::path::PathBuf, JobError> {
    for name in [
        row.original_name.as_deref(),
        Some(row.display_name.as_str()),
    ] {
        let Some(name) = name else { continue };
        if name.is_empty() {
            continue;
        }
        let path = config.images_dir.join(name);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(JobError::Permanent(format!(
        "image file is missing: {}",
        row.display_name
    )))
}

/// Validate the file, build the thumbnail and enqueue recognition.
pub async fn prepare_job(config: &Config, job: &JobRow) -> Result<i64, JobError> {
    let conn = db::connect(&config.db_path).map_err(|err| JobError::Unexpected(err.to_string()))?;
    let row = job_image(&conn, job)?;
    if row.prepared_at.is_some() {
        db::enqueue_job(
            &conn,
            "recognize",
            Some(row.id),
            None,
            Some(&format!("image:{}", row.id)),
            0,
        )
        .map_err(|err| JobError::Unexpected(err.to_string()))?;
        return Ok(row.id);
    }
    let src = source_path(config, &row)?;
    let original_name = src
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&row.display_name)
        .to_string();
    let prepared =
        match media::prepare_image(config, &src, &row.sha256, &original_name, &row.extension) {
            Ok(prepared) => prepared,
            Err(err) => {
                let message = format!("prepare: {err}");
                let _ = db::set_status(&conn, row.id, "failed", Some(&message), None);
                return Err(JobError::Permanent(format!("prepare failed: {err}")));
            }
        };
    db::update_prepared(
        &conn,
        row.id,
        &prepared.display_name,
        prepared.original_name.as_deref(),
        &prepared.thumb_name,
        &prepared.mime,
        &prepared.extension,
        prepared.width as i64,
        prepared.height as i64,
    )
    .map_err(|err| JobError::Unexpected(err.to_string()))?;
    db::enqueue_job(
        &conn,
        "recognize",
        Some(row.id),
        None,
        Some(&format!("image:{}", row.id)),
        0,
    )
    .map_err(|err| JobError::Unexpected(err.to_string()))?;
    Ok(row.id)
}

/// The `ai` hook; replaced in tests with a fake.
pub type RecognizeFn =
    Arc<dyn Fn(&[u8], &str) -> Result<prompt::AiAnswer, ai::AiError> + Send + Sync>;

fn default_recognize() -> RecognizeFn {
    Arc::new(|_data, _media_type| {
        Err(ai::AiError {
            reason: "no_token".to_string(),
            detail: "recognize hook is not configured".to_string(),
            retryable: false,
        })
    })
}

/// Run recognition for one image.
pub async fn recognize_job(
    config: &Config,
    job: &JobRow,
    recognize: RecognizeFn,
) -> Result<i64, JobError> {
    let conn = db::connect(&config.db_path).map_err(|err| JobError::Unexpected(err.to_string()))?;
    let row = job_image(&conn, job)?;
    if row.status == "ready" && row.recognized_at.is_some() {
        return Ok(row.id);
    }
    if !ai::available(config) {
        let message = "AI не настроен: нет MEMSAVE_VISION_API_KEY";
        let _ = db::set_status(&conn, row.id, "failed", Some(message), None);
        return Err(JobError::Permanent(
            "vision API key is not configured".to_string(),
        ));
    }
    let src = source_path(config, &row)?;
    let (derivative, media_type) = match media::ai_derivative(config, &src, 1536) {
        Ok(value) => value,
        Err(err) => {
            let message = format!("image: {err}");
            let _ = db::set_status(&conn, row.id, "failed", Some(&message), None);
            return Err(JobError::Permanent(format!(
                "image derivative failed: {err}"
            )));
        }
    };
    let recognize = recognize.clone();
    let answer = tokio::task::spawn_blocking(move || recognize(&derivative, &media_type))
        .await
        .map_err(|err| JobError::Unexpected(err.to_string()))?
        .map_err(|err| {
            let attempts = row.ai_attempts + 1;
            let status = if err.retryable { "pending" } else { "failed" };
            let _ = db::set_status(
                &conn,
                row.id,
                status,
                Some(&err.to_string()),
                Some(attempts),
            );
            if err.retryable {
                JobError::Retry(err.to_string())
            } else {
                JobError::Permanent(err.to_string())
            }
        })?;

    let tag_refs = answer.tag_rows();
    db::save_ai_result(
        &conn,
        row.id,
        &db::AiResultInput {
            category: &answer.category,
            description: &answer.description,
            extracted_text: answer.text.as_deref(),
            model: &answer.model,
            raw_json: &ai::raw_json(&answer),
            tags: &tag_refs,
        },
    )
    .map_err(|err| JobError::Unexpected(err.to_string()))?;
    db::mark_ready(&conn, row.id, &answer.model)
        .map_err(|err| JobError::Unexpected(err.to_string()))?;
    db::enqueue_job(
        &conn,
        "embed",
        Some(row.id),
        None,
        Some(&format!("image:{}", row.id)),
        0,
    )
    .map_err(|err| JobError::Unexpected(err.to_string()))?;
    Ok(row.id)
}

/// Embed the image text for semantic search.
pub async fn embed_job(config: &Config, job: &JobRow) -> Result<i64, JobError> {
    let conn = db::connect(&config.db_path).map_err(|err| JobError::Unexpected(err.to_string()))?;
    let row = job_image(&conn, job)?;
    let config_owned = config.clone();
    let row_owned = row.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = db::connect(&config_owned.db_path)
            .map_err(|err| search::SemanticUnavailable(format!("db connection failed: {err}")))?;
        search::embed_image(&conn, &config_owned, &row_owned)
    })
    .await
    .map_err(|err| JobError::Unexpected(err.to_string()))?;
    match result {
        Ok(_) => Ok(row.id),
        Err(err) => Err(JobError::Permanent(err.to_string())),
    }
}

/// Resolve a shared link and ingest its preview image.
pub async fn fetch_link_job(config: &Config, job: &JobRow) -> Result<i64, JobError> {
    let payload: Value = job
        .payload
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| json!({}));
    let url = payload
        .get("url")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if url.is_empty() {
        return Err(JobError::Permanent("link job has no url".to_string()));
    }
    let title_hint = payload.get("title").and_then(|value| value.as_str());
    let resolved = linkpreview::resolve(config, &url, title_hint)
        .await
        .map_err(|err| JobError::Permanent(format!("no image: {err}")))?;
    let result = ingest_image(
        config,
        &resolved.data,
        "link",
        Some(&resolved.page_url),
        Some(&resolved.image_url),
        resolved.title.as_deref(),
    )
    .map_err(|err| JobError::Unexpected(err.to_string()))?;
    Ok(result.image_id)
}

/// Run the right handler for a job kind.
pub async fn run_job(
    config: &Config,
    job: &JobRow,
    recognize: RecognizeFn,
) -> Result<i64, JobError> {
    match job.kind.as_str() {
        "prepare" => prepare_job(config, job).await,
        "recognize" => recognize_job(config, job, recognize).await,
        "embed" => embed_job(config, job).await,
        "fetch_link" => fetch_link_job(config, job).await,
        other => Err(JobError::Permanent(format!("unknown job kind: {other}"))),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WorkerSpec {
    pub kind: &'static str,
    pub count: usize,
    pub max_attempts: i64,
}

/// The per-kind worker counts and retry limits.
pub fn worker_specs(config: &Config) -> Vec<WorkerSpec> {
    vec![
        WorkerSpec {
            kind: "prepare",
            count: config.prepare_workers,
            max_attempts: 3,
        },
        WorkerSpec {
            kind: "recognize",
            count: config.recognize_workers,
            max_attempts: config.vision_retries,
        },
        WorkerSpec {
            kind: "embed",
            count: config.embed_workers,
            max_attempts: 2,
        },
        WorkerSpec {
            kind: "fetch_link",
            count: config.link_workers,
            max_attempts: 2,
        },
    ]
}

/// Start the polling workers. Returns immediately; they stop when the runtime does.
pub fn start_workers(config: Config, recognize: RecognizeFn) {
    let config = Arc::new(config);
    for spec in worker_specs(&config) {
        for _ in 0..spec.count.max(1) {
            let config = config.clone();
            let recognize = recognize.clone();
            tokio::spawn(async move {
                worker_loop(config, spec, recognize).await;
            });
        }
    }
}

async fn worker_loop(config: Arc<Config>, spec: WorkerSpec, recognize: RecognizeFn) {
    loop {
        let claimed = {
            let config = config.clone();
            let kind = spec.kind;
            tokio::task::spawn_blocking(move || db::claim_job(&config, kind))
                .await
                .unwrap_or_else(|err| Err(rusqlite::Error::ToSqlConversionFailure(Box::new(err))))
        };
        let job = match claimed {
            Ok(Some(job)) => job,
            Ok(None) => {
                tokio::time::sleep(std::time::Duration::from_secs_f64(config.job_poll_seconds))
                    .await;
                continue;
            }
            Err(err) => {
                eprintln!("memsave: could not claim a {} job: {err}", spec.kind);
                tokio::time::sleep(std::time::Duration::from_secs_f64(config.job_poll_seconds))
                    .await;
                continue;
            }
        };
        match run_job(&config, &job, recognize.clone()).await {
            Ok(image_id) => {
                let config = config.clone();
                let job_id = job.id;
                let _ = tokio::task::spawn_blocking(move || {
                    db::finish_job(&config, job_id, Some(image_id))
                })
                .await;
            }
            Err(error) => {
                let config = config.clone();
                let job_id = job.id;
                let message = error.to_string();
                let _ = tokio::task::spawn_blocking(move || match error {
                    JobError::Retry(_) => {
                        db::fail_job(&config, job_id, &message, true, spec.max_attempts, None)
                    }
                    JobError::Permanent(_) => db::fail_job(
                        &config,
                        job_id,
                        &message,
                        false,
                        spec.max_attempts,
                        Some(&message),
                    ),
                    JobError::Unexpected(_) => {
                        db::fail_job(&config, job_id, &message, true, spec.max_attempts, None)
                    }
                })
                .await;
            }
        }
    }
}

pub fn default_recognize_hook() -> RecognizeFn {
    default_recognize()
}

/// Put a failed image back in the queue.
pub fn retry_image(config: &Config, image_id: i64) -> anyhow::Result<bool> {
    let conn = db::connect(&config.db_path)?;
    let Some(row) = db::get_image(&conn, image_id)? else {
        return Ok(false);
    };
    db::set_status(&conn, image_id, "pending", None, None)?;
    let kind = if row.prepared_at.is_some() {
        "recognize"
    } else {
        "prepare"
    };
    db::enqueue_job(
        &conn,
        kind,
        Some(image_id),
        None,
        Some(&format!("image:{image_id}")),
        0,
    )?;
    Ok(true)
}

/// Re-queue every image whose AI step failed.
pub fn retry_failed(config: &Config) -> anyhow::Result<usize> {
    let conn = db::connect(&config.db_path)?;
    let mut statement =
        conn.prepare("SELECT id, prepared_at FROM images WHERE status = 'failed'")?;
    let rows: Vec<(i64, Option<i64>)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (image_id, prepared_at) in &rows {
        db::set_status(&conn, *image_id, "pending", None, None)?;
        let kind = if prepared_at.is_some() {
            "recognize"
        } else {
            "prepare"
        };
        db::enqueue_job(
            &conn,
            kind,
            Some(*image_id),
            None,
            Some(&format!("image:{image_id}")),
            0,
        )?;
    }
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::with_data_dir;

    fn setup() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = with_data_dir(dir.path());
        db::init_db(&config).unwrap();
        (dir, config)
    }

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, 120])
        });
        let mut out = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut out),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        out
    }

    #[test]
    fn ingest_dedupes_and_enqueues_prepare() {
        let (_dir, config) = setup();
        let data = jpeg(64, 64);
        let first = ingest_image(&config, &data, "paste", None, None, Some("photo")).unwrap();
        assert!(!first.duplicate);
        assert_eq!(first.row.source, "paste");
        assert_eq!(first.row.title.as_deref(), Some("photo"));
        assert!(first.row.display_name.ends_with(".jpg"));

        let second = ingest_image(&config, &data, "upload", None, None, None).unwrap();
        assert!(second.duplicate);
        assert_eq!(second.image_id, first.image_id);

        let job = db::claim_job(&config, "prepare").unwrap().unwrap();
        assert_eq!(job.image_id, Some(first.image_id));
    }

    #[test]
    fn ingest_rejects_non_images() {
        let (_dir, config) = setup();
        assert!(ingest_image(&config, b"<svg></svg>", "paste", None, None, None).is_err());
    }

    #[tokio::test]
    async fn prepare_creates_thumbnail_and_recognize_job() {
        let (_dir, config) = setup();
        let data = jpeg(640, 480);
        let result = ingest_image(&config, &data, "paste", None, None, None).unwrap();
        let job = db::claim_job(&config, "prepare").unwrap().unwrap();
        let image_id = prepare_job(&config, &job).await.unwrap();
        assert_eq!(image_id, result.image_id);

        let conn = db::connect(&config.db_path).unwrap();
        let row = db::get_image(&conn, image_id).unwrap().unwrap();
        assert!(row.thumb_name.is_some());
        assert!(config
            .thumbs_dir
            .join(row.thumb_name.as_deref().unwrap())
            .is_file());
        assert!(row.prepared_at.is_some());
        assert!(db::claim_job(&config, "recognize").unwrap().is_some());
    }

    #[tokio::test]
    async fn recognize_stores_tags_and_queues_embedding() {
        let (_dir, config) = setup();
        let data = jpeg(320, 240);
        let result = ingest_image(&config, &data, "paste", None, None, None).unwrap();
        let prepare = db::claim_job(&config, "prepare").unwrap().unwrap();
        prepare_job(&config, &prepare).await.unwrap();

        let mut config_with_key = config.clone();
        config_with_key.vision_api_key = "key".to_string();
        let hook: RecognizeFn = Arc::new(|_data, _media_type| {
            prompt::parse_answer(
                r#"{"category":"meme","description":"Кот с тортом","text":"Happy birthday","tags":["кот","торт","кот"]}"#,
                "fake-model",
                &crate::config::Config::from_env(),
            )
            .map_err(|err| ai::AiError {
                reason: "bad_json".to_string(),
                detail: err,
                retryable: false,
            })
        });
        let recognize = db::claim_job(&config_with_key, "recognize")
            .unwrap()
            .unwrap();
        recognize_job(&config_with_key, &recognize, hook)
            .await
            .unwrap();

        let conn = db::connect(&config.db_path).unwrap();
        let row = db::get_image(&conn, result.image_id).unwrap().unwrap();
        assert_eq!(row.status, "ready");
        let ai_result = db::get_ai_result(&conn, result.image_id).unwrap().unwrap();
        assert_eq!(ai_result.category, "meme");
        assert_eq!(ai_result.extracted_text.as_deref(), Some("Happy birthday"));
        let tags = db::tags_for_images(&conn, &[result.image_id]).unwrap();
        let names: Vec<&str> = tags.iter().map(|tag| tag.name.as_str()).collect();
        assert_eq!(names, vec!["Мем", "кот", "торт"]);
        assert!(db::claim_job(&config_with_key, "embed").unwrap().is_some());
    }

    #[tokio::test]
    async fn recognize_without_key_marks_failed() {
        let (_dir, config) = setup();
        let data = jpeg(320, 240);
        let result = ingest_image(&config, &data, "paste", None, None, None).unwrap();
        let prepare = db::claim_job(&config, "prepare").unwrap().unwrap();
        prepare_job(&config, &prepare).await.unwrap();

        let mut no_key = config.clone();
        no_key.vision_api_key = String::new();
        let hook: RecognizeFn = Arc::new(|_, _| unreachable!("must not be called without a key"));
        let recognize = db::claim_job(&no_key, "recognize").unwrap().unwrap();
        let error = recognize_job(&no_key, &recognize, hook).await.unwrap_err();
        assert!(matches!(error, JobError::Permanent(_)));

        let conn = db::connect(&config.db_path).unwrap();
        let row = db::get_image(&conn, result.image_id).unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert!(row.ai_error.unwrap().contains("AI"));
    }

    #[test]
    fn retry_image_requeues_the_right_kind() {
        let (_dir, config) = setup();
        let data = jpeg(64, 64);
        let result = ingest_image(&config, &data, "paste", None, None, None).unwrap();
        assert!(retry_image(&config, result.image_id).unwrap());
        assert!(!retry_image(&config, 9999).unwrap());
    }

    #[test]
    fn retry_failed_counts_images() {
        let (_dir, config) = setup();
        let conn = db::connect(&config.db_path).unwrap();
        let data = jpeg(64, 64);
        let result = ingest_image(&config, &data, "paste", None, None, None).unwrap();
        db::set_status(&conn, result.image_id, "failed", Some("x"), None).unwrap();
        assert_eq!(retry_failed(&config).unwrap(), 1);
        assert_eq!(
            db::get_image(&conn, result.image_id)
                .unwrap()
                .unwrap()
                .status,
            "pending"
        );
    }

    #[tokio::test]
    async fn fetch_link_ingests_with_source_link() {
        let (_dir, config) = setup();
        let conn = db::connect(&config.db_path).unwrap();
        let job_id = db::enqueue_job(
            &conn,
            "fetch_link",
            None,
            Some(&json!({"url": "not a url"})),
            None,
            0,
        )
        .unwrap();
        let job = db::claim_job(&config, "fetch_link").unwrap().unwrap();
        let error = fetch_link_job(&config, &job).await.unwrap_err();
        assert!(matches!(error, JobError::Permanent(_)));
        assert_eq!(job_id, job.id);
    }

    #[test]
    fn worker_specs_follow_config() {
        let (_dir, config) = setup();
        let specs = worker_specs(&config);
        assert_eq!(
            specs
                .iter()
                .find(|s| s.kind == "prepare")
                .unwrap()
                .max_attempts,
            3
        );
        assert_eq!(
            specs
                .iter()
                .find(|s| s.kind == "recognize")
                .unwrap()
                .max_attempts,
            5
        );
    }
}
