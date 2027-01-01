//! SQLite storage: schema, image rows, tags, embeddings and the job queue.

use crate::config::Config;
use crate::text::{fold_text, tag_key};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: i64 = 1;

/// The schema is kept byte-compatible with the Python service so an existing
/// `memsave.db` opens unchanged.
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS images (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    sha256 TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    original_name TEXT,
    thumb_name TEXT,
    mime TEXT NOT NULL,
    extension TEXT NOT NULL,
    width INTEGER,
    height INTEGER,
    size_bytes INTEGER NOT NULL,
    source TEXT NOT NULL DEFAULT 'upload',
    source_url TEXT,
    image_url TEXT,
    title TEXT,
    saved_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    ai_error TEXT,
    ai_attempts INTEGER NOT NULL DEFAULT 0,
    ai_model TEXT,
    prepared_at INTEGER,
    recognized_at INTEGER,
    search_text TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS ix_images_saved_at ON images(saved_at DESC);
CREATE INDEX IF NOT EXISTS ix_images_status ON images(status);
CREATE INDEX IF NOT EXISTS ix_images_sha ON images(sha256);

CREATE TABLE IF NOT EXISTS ai_results (
    image_id INTEGER PRIMARY KEY REFERENCES images(id) ON DELETE CASCADE,
    category TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    extracted_text TEXT,
    model TEXT,
    raw_json TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    folded TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'tag',
    UNIQUE(folded, kind)
);

CREATE TABLE IF NOT EXISTS image_tags (
    image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    rank INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (image_id, tag_id)
);

CREATE INDEX IF NOT EXISTS ix_image_tags_tag ON image_tags(tag_id, image_id);

CREATE TABLE IF NOT EXISTS image_embeddings (
    image_id INTEGER PRIMARY KEY REFERENCES images(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    dim INTEGER NOT NULL,
    vector BLOB NOT NULL,
    text_hash TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_embeddings_model ON image_embeddings(model);

CREATE TABLE IF NOT EXISTS jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    image_id INTEGER,
    payload TEXT,
    dedupe_key TEXT,
    status TEXT NOT NULL DEFAULT 'queued',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    result_image_id INTEGER,
    result_error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_jobs_claim ON jobs(kind, status, next_attempt_at, id);

CREATE VIRTUAL TABLE IF NOT EXISTS images_fts USING fts5(
    description,
    extracted_text,
    tags,
    category,
    title,
    tokenize = 'unicode61 remove_diacritics 2'
);
"#;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Open a connection with the same pragmas the Python service uses.
pub fn connect(path: &std::path::Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 10000; PRAGMA journal_mode = WAL;",
    )?;
    Ok(conn)
}

/// Create the directories and the schema if they do not exist yet.
pub fn init_db(config: &Config) -> anyhow::Result<()> {
    config.ensure_dirs()?;
    let conn = connect(&config.db_path)?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        anyhow::bail!("database schema {version} is newer than this memsave");
    }
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
    Ok(())
}

/// A full image row.
#[derive(Debug, Clone)]
pub struct ImageRow {
    pub id: i64,
    pub sha256: String,
    pub display_name: String,
    pub original_name: Option<String>,
    pub thumb_name: Option<String>,
    pub mime: String,
    pub extension: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub size_bytes: i64,
    pub source: String,
    pub source_url: Option<String>,
    pub image_url: Option<String>,
    pub title: Option<String>,
    pub saved_at: i64,
    pub status: String,
    pub ai_error: Option<String>,
    pub ai_attempts: i64,
    pub ai_model: Option<String>,
    pub prepared_at: Option<i64>,
    pub recognized_at: Option<i64>,
    pub search_text: String,
}

fn image_from_row(row: &Row<'_>) -> rusqlite::Result<ImageRow> {
    Ok(ImageRow {
        id: row.get("id")?,
        sha256: row.get("sha256")?,
        display_name: row.get("display_name")?,
        original_name: row.get("original_name")?,
        thumb_name: row.get("thumb_name")?,
        mime: row.get("mime")?,
        extension: row.get("extension")?,
        width: row.get("width")?,
        height: row.get("height")?,
        size_bytes: row.get("size_bytes")?,
        source: row.get("source")?,
        source_url: row.get("source_url")?,
        image_url: row.get("image_url")?,
        title: row.get("title")?,
        saved_at: row.get("saved_at")?,
        status: row.get("status")?,
        ai_error: row.get("ai_error")?,
        ai_attempts: row.get("ai_attempts")?,
        ai_model: row.get("ai_model")?,
        prepared_at: row.get("prepared_at")?,
        recognized_at: row.get("recognized_at")?,
        search_text: row.get("search_text")?,
    })
}

pub fn get_image(conn: &Connection, image_id: i64) -> rusqlite::Result<Option<ImageRow>> {
    conn.query_row(
        "SELECT * FROM images WHERE id = ?",
        params![image_id],
        image_from_row,
    )
    .optional()
}

pub fn get_image_by_sha(conn: &Connection, sha: &str) -> rusqlite::Result<Option<ImageRow>> {
    conn.query_row(
        "SELECT * FROM images WHERE sha256 = ?",
        params![sha],
        image_from_row,
    )
    .optional()
}

#[derive(Debug, Clone)]
pub struct NewImage<'a> {
    pub sha256: &'a str,
    pub display_name: &'a str,
    pub original_name: Option<&'a str>,
    pub mime: &'a str,
    pub extension: &'a str,
    pub width: i64,
    pub height: i64,
    pub size_bytes: i64,
    pub source: &'a str,
    pub source_url: Option<&'a str>,
    pub image_url: Option<&'a str>,
    pub title: Option<&'a str>,
    pub saved_at: Option<i64>,
}

pub fn insert_image(conn: &Connection, image: &NewImage<'_>) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO images (
            sha256, display_name, original_name, mime, extension, width, height,
            size_bytes, source, source_url, image_url, title, saved_at, status
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending')",
        params![
            image.sha256,
            image.display_name,
            image.original_name,
            image.mime,
            image.extension,
            image.width,
            image.height,
            image.size_bytes,
            image.source,
            image.source_url,
            image.image_url,
            image.title,
            image.saved_at.unwrap_or_else(now),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// The parts of an AI answer that are stored together.
#[derive(Debug, Clone)]
pub struct AiResultInput<'a> {
    pub category: &'a str,
    pub description: &'a str,
    pub extracted_text: Option<&'a str>,
    pub model: &'a str,
    pub raw_json: &'a str,
    pub tags: &'a [(String, String)],
}

/// Store the AI answer, replace tags and rebuild the FTS row.
pub fn save_ai_result(
    conn: &Connection,
    image_id: i64,
    input: &AiResultInput<'_>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO ai_results (image_id, category, description, extracted_text, model, raw_json, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(image_id) DO UPDATE SET
             category = excluded.category,
             description = excluded.description,
             extracted_text = excluded.extracted_text,
             model = excluded.model,
             raw_json = excluded.raw_json,
             created_at = excluded.created_at",
        params![
            image_id,
            input.category,
            input.description,
            input.extracted_text,
            input.model,
            input.raw_json,
            now()
        ],
    )?;
    replace_tags(conn, image_id, input.tags)?;
    refresh_search(
        conn,
        image_id,
        input.category,
        input.description,
        input.extracted_text,
        input.tags,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn update_prepared(
    conn: &Connection,
    image_id: i64,
    display_name: &str,
    original_name: Option<&str>,
    thumb_name: &str,
    mime: &str,
    extension: &str,
    width: i64,
    height: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE images
            SET display_name = ?, original_name = ?, thumb_name = ?, mime = ?, extension = ?,
                width = ?, height = ?, prepared_at = ?
          WHERE id = ?",
        params![
            display_name,
            original_name,
            thumb_name,
            mime,
            extension,
            width,
            height,
            now(),
            image_id
        ],
    )?;
    Ok(())
}

pub fn set_status(
    conn: &Connection,
    image_id: i64,
    status: &str,
    error: Option<&str>,
    attempts: Option<i64>,
) -> rusqlite::Result<()> {
    match attempts {
        None => {
            conn.execute(
                "UPDATE images SET status = ?, ai_error = ? WHERE id = ?",
                params![status, error, image_id],
            )?;
        }
        Some(attempts) => {
            conn.execute(
                "UPDATE images SET status = ?, ai_error = ?, ai_attempts = ? WHERE id = ?",
                params![status, error, attempts, image_id],
            )?;
        }
    }
    Ok(())
}

pub fn mark_ready(conn: &Connection, image_id: i64, model: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE images SET status = 'ready', ai_error = NULL, ai_model = ?, recognized_at = ? WHERE id = ?",
        params![model, now(), image_id],
    )?;
    Ok(())
}

/// `tags`: `(display name, kind)` in rank order.
pub fn replace_tags(
    conn: &Connection,
    image_id: i64,
    tags: &[(String, String)],
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM image_tags WHERE image_id = ?",
        params![image_id],
    )?;
    let mut seen: Vec<(String, String)> = Vec::new();
    for (rank, (name, kind)) in tags.iter().enumerate() {
        let folded = tag_key(name);
        if folded.is_empty() {
            continue;
        }
        let key = (folded.clone(), kind.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        conn.execute(
            "INSERT INTO tags (name, folded, kind) VALUES (?, ?, ?)
             ON CONFLICT(folded, kind) DO UPDATE SET name = excluded.name",
            params![name, folded, kind],
        )?;
        let tag_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM tags WHERE folded = ? AND kind = ?",
                params![folded, kind],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(tag_id) = tag_id {
            conn.execute(
                "INSERT OR REPLACE INTO image_tags (image_id, tag_id, rank) VALUES (?, ?, ?)",
                params![image_id, tag_id, rank as i64],
            )?;
        }
    }
    Ok(())
}

pub fn refresh_search(
    conn: &Connection,
    image_id: i64,
    category: &str,
    description: &str,
    extracted_text: Option<&str>,
    tags: &[(String, String)],
) -> rusqlite::Result<()> {
    let title: Option<String> = conn
        .query_row(
            "SELECT title FROM images WHERE id = ?",
            params![image_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let tag_names: Vec<&str> = tags.iter().map(|(name, _)| name.as_str()).collect();
    let tag_text = tag_names.join(" ");
    let parts: Vec<&str> = [
        category,
        description,
        extracted_text.unwrap_or(""),
        tag_text.as_str(),
        title.as_deref().unwrap_or(""),
    ]
    .iter()
    .copied()
    .filter(|part| !part.is_empty())
    .collect();
    let search_text = fold_text(&parts.join(" "));
    conn.execute(
        "UPDATE images SET search_text = ? WHERE id = ?",
        params![search_text, image_id],
    )?;
    conn.execute("DELETE FROM images_fts WHERE rowid = ?", params![image_id])?;
    conn.execute(
        "INSERT INTO images_fts (rowid, description, extracted_text, tags, category, title)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            image_id,
            description,
            extracted_text.unwrap_or(""),
            tag_names.join(" "),
            category,
            title.as_deref().unwrap_or("")
        ],
    )?;
    Ok(())
}

pub fn delete_image(conn: &Connection, image_id: i64) -> rusqlite::Result<Option<ImageRow>> {
    let Some(row) = get_image(conn, image_id)? else {
        return Ok(None);
    };
    conn.execute("DELETE FROM images_fts WHERE rowid = ?", params![image_id])?;
    conn.execute("DELETE FROM jobs WHERE image_id = ?", params![image_id])?;
    conn.execute("DELETE FROM images WHERE id = ?", params![image_id])?;
    Ok(Some(row))
}

pub fn images_by_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<ImageRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("SELECT * FROM images WHERE id IN ({placeholders})");
    let mut statement = conn.prepare(&sql)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(ids.iter()), image_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Debug, Clone)]
pub struct TagRow {
    pub image_id: i64,
    pub id: i64,
    pub name: String,
    pub folded: String,
    pub kind: String,
    pub rank: i64,
}

pub fn tags_for_images(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<TagRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT it.image_id, t.id, t.name, t.folded, t.kind, it.rank
           FROM image_tags it
           JOIN tags t ON t.id = it.tag_id
          WHERE it.image_id IN ({placeholders})
          ORDER BY it.image_id, it.rank, t.name"
    );
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement
        .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
            Ok(TagRow {
                image_id: row.get("image_id")?,
                id: row.get("id")?,
                name: row.get("name")?,
                folded: row.get("folded")?,
                kind: row.get("kind")?,
                rank: row.get("rank")?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.sort_by_key(|tag| (tag.image_id, tag.rank));
    Ok(rows)
}

#[derive(Debug, Clone)]
pub struct AiResult {
    pub image_id: i64,
    pub category: String,
    pub description: String,
    pub extracted_text: Option<String>,
    pub model: Option<String>,
    pub raw_json: Option<String>,
    pub created_at: i64,
}

pub fn get_ai_result(conn: &Connection, image_id: i64) -> rusqlite::Result<Option<AiResult>> {
    conn.query_row(
        "SELECT * FROM ai_results WHERE image_id = ?",
        params![image_id],
        |row| {
            Ok(AiResult {
                image_id: row.get("image_id")?,
                category: row.get("category")?,
                description: row.get("description")?,
                extracted_text: row.get("extracted_text")?,
                model: row.get("model")?,
                raw_json: row.get("raw_json")?,
                created_at: row.get("created_at")?,
            })
        },
    )
    .optional()
}

/// The JSON object returned by the gallery API for one image.
pub fn image_payload(conn: &Connection, row: &ImageRow, detail: bool) -> rusqlite::Result<Value> {
    let tags = tags_for_images(conn, &[row.id])?;
    let ai = get_ai_result(conn, row.id)?;
    let mut payload = json!({
        "id": row.id,
        "sha256": row.sha256,
        "width": row.width,
        "height": row.height,
        "saved_at": row.saved_at,
        "status": row.status,
        "source": row.source,
        "source_url": row.source_url,
        "image_url": row.image_url,
        "url": if row.display_name.is_empty() { Value::Null } else { json!(format!("/images/{}", row.display_name)) },
        "thumb_url": row.thumb_name.as_ref().map(|name| format!("/thumbs/{name}")),
        "mime": row.mime,
        "size_bytes": row.size_bytes,
        "category": ai.as_ref().map(|ai| ai.category.clone()),
        "description": "",
        "text": Value::Null,
        "tags": tags
            .iter()
            .map(|tag| json!({"name": tag.name, "kind": tag.kind, "rank": tag.rank}))
            .collect::<Vec<_>>(),
        "ai_error": row.ai_error,
    });
    if detail {
        if let Some(ai) = &ai {
            payload["description"] = json!(ai.description);
            payload["text"] = match &ai.extracted_text {
                Some(text) => json!(text),
                None => Value::Null,
            };
        }
        payload["title"] = json!(row.title);
        payload["original_name"] = json!(row.original_name);
        payload["ai_model"] = json!(row.ai_model);
        payload["recognized_at"] = json!(row.recognized_at);
    }
    Ok(payload)
}

// ---------------------------------------------------------------------------
// Jobs

pub fn enqueue_job(
    conn: &Connection,
    kind: &str,
    image_id: Option<i64>,
    payload: Option<&Value>,
    dedupe_key: Option<&str>,
    delay: i64,
) -> rusqlite::Result<i64> {
    if let Some(dedupe_key) = dedupe_key {
        if !dedupe_key.is_empty() {
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT id FROM jobs WHERE kind = ? AND dedupe_key = ? AND status IN ('queued', 'processing')",
                    params![kind, dedupe_key],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(existing) = existing {
                return Ok(existing);
            }
        }
    }
    let ts = now();
    let payload_text = payload.map(|value| value.to_string());
    conn.execute(
        "INSERT INTO jobs (kind, image_id, payload, dedupe_key, status, next_attempt_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, 'queued', ?, ?, ?)",
        params![
            kind,
            image_id,
            payload_text,
            dedupe_key,
            ts + delay.max(0),
            ts,
            ts
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: i64,
    pub kind: String,
    pub image_id: Option<i64>,
    pub payload: Option<String>,
    pub dedupe_key: Option<String>,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
    pub result_image_id: Option<i64>,
    pub result_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn job_from_row(row: &Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        id: row.get("id")?,
        kind: row.get("kind")?,
        image_id: row.get("image_id")?,
        payload: row.get("payload")?,
        dedupe_key: row.get("dedupe_key")?,
        status: row.get("status")?,
        attempts: row.get("attempts")?,
        next_attempt_at: row.get("next_attempt_at")?,
        last_error: row.get("last_error")?,
        result_image_id: row.get("result_image_id")?,
        result_error: row.get("result_error")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

/// Take the oldest due job of `kind` and mark it `processing`.
///
/// `BEGIN IMMEDIATE` makes sure two workers never claim the same row.
pub fn claim_job(config: &Config, kind: &str) -> rusqlite::Result<Option<JobRow>> {
    let ts = now();
    let conn = connect(&config.db_path)?;
    conn.execute("BEGIN IMMEDIATE", [])?;
    let row = conn
        .query_row(
            "SELECT * FROM jobs
              WHERE kind = ? AND status = 'queued' AND next_attempt_at <= ?
              ORDER BY next_attempt_at, id
              LIMIT 1",
            params![kind, ts],
            job_from_row,
        )
        .optional()?;
    let Some(job) = row else {
        conn.execute("COMMIT", [])?;
        return Ok(None);
    };
    conn.execute(
        "UPDATE jobs SET status = 'processing', updated_at = ? WHERE id = ?",
        params![ts, job.id],
    )?;
    conn.execute("COMMIT", [])?;
    Ok(Some(job))
}

pub fn finish_job(
    config: &Config,
    job_id: i64,
    result_image_id: Option<i64>,
) -> rusqlite::Result<()> {
    let conn = connect(&config.db_path)?;
    conn.execute(
        "UPDATE jobs SET status = 'done', updated_at = ?, result_image_id = COALESCE(?, result_image_id) WHERE id = ?",
        params![now(), result_image_id, job_id],
    )?;
    Ok(())
}

pub fn fail_job(
    config: &Config,
    job_id: i64,
    error: &str,
    retryable: bool,
    max_attempts: i64,
    result_error: Option<&str>,
) -> rusqlite::Result<()> {
    let ts = now();
    let conn = connect(&config.db_path)?;
    let attempts: Option<i64> = conn
        .query_row(
            "SELECT attempts FROM jobs WHERE id = ?",
            params![job_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(attempts) = attempts else {
        return Ok(());
    };
    let attempts = attempts + 1;
    let truncated = truncate_to(error, 1000);
    if retryable && attempts < max_attempts {
        let delay = (5i64.saturating_mul(1i64 << (attempts - 1).min(6))).min(300);
        conn.execute(
            "UPDATE jobs
                SET status = 'queued', attempts = ?, next_attempt_at = ?, last_error = ?,
                    result_error = ?, updated_at = ?
              WHERE id = ?",
            params![attempts, ts + delay, truncated, result_error, ts, job_id],
        )?;
    } else {
        let final_error = result_error.unwrap_or(&truncated);
        conn.execute(
            "UPDATE jobs
                SET status = 'failed', attempts = ?, last_error = ?, result_error = ?, updated_at = ?
              WHERE id = ?",
            params![attempts, truncated, final_error, ts, job_id],
        )?;
    }
    Ok(())
}

fn truncate_to(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// Put orphaned `processing` jobs back in the queue at startup.
pub fn reset_processing(config: &Config) -> rusqlite::Result<usize> {
    let conn = connect(&config.db_path)?;
    let count = conn.execute(
        "UPDATE jobs SET status = 'queued', updated_at = ? WHERE status = 'processing'",
        params![now()],
    )?;
    Ok(count)
}

pub fn get_job(conn: &Connection, job_id: i64) -> rusqlite::Result<Option<JobRow>> {
    conn.query_row(
        "SELECT * FROM jobs WHERE id = ?",
        params![job_id],
        job_from_row,
    )
    .optional()
}

pub fn job_payload(row: &JobRow) -> Value {
    let payload: Value = row
        .payload
        .as_ref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null);
    json!({
        "id": row.id,
        "kind": row.kind,
        "status": row.status,
        "attempts": row.attempts,
        "error": row.result_error.clone().or_else(|| row.last_error.clone()),
        "image_id": row.image_id,
        "result_image_id": row.result_image_id,
        "payload": payload,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

// ---------------------------------------------------------------------------
// Embeddings

pub fn save_embedding(
    conn: &Connection,
    image_id: i64,
    model: &str,
    dim: i64,
    vector: &[u8],
    text_hash: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO image_embeddings (image_id, model, dim, vector, text_hash, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(image_id) DO UPDATE SET
             model = excluded.model, dim = excluded.dim, vector = excluded.vector,
             text_hash = excluded.text_hash, updated_at = excluded.updated_at",
        params![image_id, model, dim, vector, text_hash, now()],
    )?;
    Ok(())
}

pub fn all_embeddings(
    conn: &Connection,
    model: &str,
) -> rusqlite::Result<Vec<(i64, Vec<u8>, i64)>> {
    let mut statement =
        conn.prepare("SELECT image_id, vector, dim FROM image_embeddings WHERE model = ?")?;
    let rows = statement
        .query_map(params![model], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn has_embeddings(conn: &Connection, model: &str) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM image_embeddings WHERE model = ? LIMIT 1",
            params![model],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

// ---------------------------------------------------------------------------
// Stats

pub fn stats(conn: &Connection) -> rusqlite::Result<Value> {
    let (images, bytes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*) AS n, COALESCE(SUM(size_bytes), 0) AS total FROM images",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut by_status = serde_json::Map::new();
    let mut statement = conn.prepare("SELECT status, COUNT(*) FROM images GROUP BY status")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (status, count) = row?;
        by_status.insert(status, json!(count));
    }
    let tags: i64 = conn.query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))?;
    let embeddings: i64 = conn.query_row("SELECT COUNT(*) FROM image_embeddings", [], |row| {
        row.get(0)
    })?;
    Ok(json!({
        "images": images,
        "bytes": bytes,
        "by_status": by_status,
        "tags": tags,
        "embeddings": embeddings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_config() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::with_data_dir(dir.path());
        init_db(&config).unwrap();
        (dir, config)
    }

    #[test]
    fn init_is_idempotent_and_keeps_version() {
        let (_dir, config) = fresh_config();
        init_db(&config).unwrap();
        let conn = connect(&config.db_path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
    }

    /// A `NewImage` with a repeated-digit SHA so tests stay readable.
    fn test_image<'a>(sha: &'a str, display: &'a str) -> NewImage<'a> {
        NewImage {
            sha256: sha,
            display_name: display,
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
        }
    }

    #[test]
    fn insert_dedupes_by_sha() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        let sha = "a".repeat(64);
        let new = test_image(&sha, "a.jpg");
        let id = insert_image(&conn, &new).unwrap();
        assert!(insert_image(&conn, &new).is_err());
        assert_eq!(get_image_by_sha(&conn, &sha).unwrap().unwrap().id, id);
    }

    #[test]
    fn save_ai_result_replaces_tags_and_builds_fts() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        let sha = "b".repeat(64);
        let id = insert_image(&conn, &test_image(&sha, "b.jpg")).unwrap();
        let tags = vec![
            ("Мем".to_string(), "category".to_string()),
            ("кот".to_string(), "tag".to_string()),
            ("торт".to_string(), "tag".to_string()),
        ];
        save_ai_result(
            &conn,
            id,
            &AiResultInput {
                category: "meme",
                description: "Кот смотрит на торт",
                extracted_text: Some("Happy birthday"),
                model: "fake",
                raw_json: "{}",
                tags: &tags,
            },
        )
        .unwrap();
        mark_ready(&conn, id, "fake").unwrap();

        let payload = image_payload(&conn, &get_image(&conn, id).unwrap().unwrap(), true).unwrap();
        assert_eq!(payload["category"], "meme");
        assert_eq!(payload["text"], "Happy birthday");
        let names: Vec<&str> = payload["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tag| tag["name"].as_str().unwrap())
            .collect();
        assert_eq!(&names[..3], &["Мем", "кот", "торт"]);

        let matches: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM images_fts WHERE images_fts MATCH '\"кот\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(matches, 1);
    }

    #[test]
    fn delete_image_removes_fts_and_jobs() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        let sha = "c".repeat(64);
        let id = insert_image(&conn, &test_image(&sha, "c.jpg")).unwrap();
        enqueue_job(
            &conn,
            "prepare",
            Some(id),
            None,
            Some(&format!("image:{id}")),
            0,
        )
        .unwrap();
        assert!(delete_image(&conn, id).unwrap().is_some());
        assert!(get_image(&conn, id).unwrap().is_none());
        let jobs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE image_id = ?",
                params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(jobs, 0);
    }

    #[test]
    fn enqueue_dedupes_queued_jobs() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        let first = enqueue_job(&conn, "prepare", Some(1), None, Some("image:1"), 0).unwrap();
        let second = enqueue_job(&conn, "prepare", Some(1), None, Some("image:1"), 0).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn claim_job_marks_processing_and_skips_future_jobs() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        enqueue_job(&conn, "prepare", None, None, None, 1000).unwrap();
        assert!(claim_job(&config, "prepare").unwrap().is_none());
        conn.execute("UPDATE jobs SET next_attempt_at = 0", [])
            .unwrap();
        let job = claim_job(&config, "prepare").unwrap().unwrap();
        assert_eq!(job.status, "queued");
        let status: String = conn
            .query_row(
                "SELECT status FROM jobs WHERE id = ?",
                params![job.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "processing");
        assert!(claim_job(&config, "prepare").unwrap().is_none());
    }

    #[test]
    fn fail_job_backs_off_then_gives_up() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        let job_id = enqueue_job(&conn, "recognize", None, None, None, 0).unwrap();
        claim_job(&config, "recognize").unwrap().unwrap();
        fail_job(&config, job_id, "boom", true, 3, None).unwrap();
        let job = get_job(&conn, job_id).unwrap().unwrap();
        assert_eq!(job.status, "queued");
        assert_eq!(job.attempts, 1);
        assert!(job.next_attempt_at > now());
        let delay = job.next_attempt_at - now();
        assert!((4..=6).contains(&delay));

        conn.execute("UPDATE jobs SET next_attempt_at = 0", [])
            .unwrap();
        claim_job(&config, "recognize").unwrap().unwrap();
        fail_job(&config, job_id, "boom", true, 3, None).unwrap();
        conn.execute("UPDATE jobs SET next_attempt_at = 0", [])
            .unwrap();
        claim_job(&config, "recognize").unwrap().unwrap();
        fail_job(&config, job_id, "boom", true, 3, None).unwrap();
        let job = get_job(&conn, job_id).unwrap().unwrap();
        assert_eq!(job.status, "failed");
        assert_eq!(job.result_error.as_deref(), Some("boom"));
    }

    #[test]
    fn reset_processing_requeues_orphans() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        enqueue_job(&conn, "prepare", None, None, None, 0).unwrap();
        claim_job(&config, "prepare").unwrap().unwrap();
        assert_eq!(reset_processing(&config).unwrap(), 1);
        assert!(claim_job(&config, "prepare").unwrap().is_some());
    }

    #[test]
    fn stats_counts_everything() {
        let (_dir, config) = fresh_config();
        let conn = connect(&config.db_path).unwrap();
        let sha = "d".repeat(64);
        let mut image = test_image(&sha, "d.jpg");
        image.size_bytes = 42;
        insert_image(&conn, &image).unwrap();
        let stats = stats(&conn).unwrap();
        assert_eq!(stats["images"], 1);
        assert_eq!(stats["bytes"], 42);
        assert_eq!(stats["by_status"]["pending"], 1);
    }
}
