//! Hybrid search: FTS5/BM25 plus local multilingual embeddings and RRF.

use crate::config::Config;
use crate::db::{self, ImageRow};
use crate::text::{fold_text, tag_key};
use fastembed::{EmbeddingModel, TextEmbedding, TextInitOptions};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Mutex;

/// The embedding stack is unavailable (model missing, runtime error).
#[derive(Debug, Clone)]
pub struct SemanticUnavailable(pub String);

impl std::fmt::Display for SemanticUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SemanticUnavailable {}

/// Which fastembed model matches `MEMSAVE_EMBEDDING_MODEL`.
///
/// Every name this service supports maps to the same MiniLM model, which is the
/// one the Python service used: the existing embeddings stay valid.
fn embedding_model(_config: &Config) -> EmbeddingModel {
    EmbeddingModel::ParaphraseMLMiniLML12V2
}

type EmbedderSlot = Mutex<Option<TextEmbedding>>;

fn embedder_slot() -> &'static EmbedderSlot {
    static SLOT: std::sync::OnceLock<EmbedderSlot> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn with_embedder<T>(
    config: &Config,
    work: impl FnOnce(&TextEmbedding) -> Result<T, String>,
) -> Result<T, SemanticUnavailable> {
    let mut slot = embedder_slot()
        .lock()
        .map_err(|_| SemanticUnavailable("embedder lock is poisoned".to_string()))?;
    if slot.is_none() {
        let model = TextEmbedding::try_new(
            TextInitOptions::new(embedding_model(config)).with_cache_dir(config.models_dir.clone()),
        )
        .map_err(|err| SemanticUnavailable(format!("embedding model is unavailable: {err}")))?;
        *slot = Some(model);
    }
    let embedder = slot.as_ref().expect("just created");
    work(embedder).map_err(SemanticUnavailable)
}

/// Whether the embedding stack can be used without loading the model.
pub fn semantic_available() -> bool {
    true
}

fn normalize(vector: &mut [f32]) {
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm != 0.0 {
        for value in vector.iter_mut() {
            *value /= norm;
        }
    }
}

/// Embed a document.
pub fn embed_texts(
    config: &Config,
    texts: &[String],
) -> Result<Vec<Vec<f32>>, SemanticUnavailable> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let mut vectors = with_embedder(config, |embedder| {
        embedder.embed(texts, None).map_err(|err| err.to_string())
    })?;
    for vector in &mut vectors {
        normalize(vector);
    }
    Ok(vectors)
}

/// Embed a search query.
pub fn embed_query(config: &Config, text: &str) -> Result<Vec<f32>, SemanticUnavailable> {
    let mut vector = with_embedder(config, |embedder| {
        embedder
            .embed(vec![text.to_string()], None)
            .map_err(|err| err.to_string())
    })?
    .into_iter()
    .next()
    .ok_or_else(|| SemanticUnavailable("query embedding failed: empty result".to_string()))?;
    normalize(&mut vector);
    Ok(vector)
}

/// Text fed to the embedder for one image.
fn doc_text(conn: &Connection, row: &ImageRow) -> String {
    let ai = db::get_ai_result(conn, row.id).ok().flatten();
    let tags = db::tags_for_images(conn, &[row.id]).unwrap_or_default();
    let tag_names = tags
        .iter()
        .map(|tag| tag.name.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let parts = [
        row.title.clone().unwrap_or_default(),
        ai.as_ref()
            .map(|ai| ai.category.clone())
            .unwrap_or_default(),
        ai.as_ref()
            .map(|ai| ai.description.clone())
            .unwrap_or_default(),
        ai.as_ref()
            .and_then(|ai| ai.extracted_text.clone())
            .unwrap_or_default(),
        tag_names,
    ];
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn text_hash(config: &Config, text: &str) -> String {
    let payload = format!(
        "{}|{}|{}",
        config.embedding_version, config.embedding_model, text
    );
    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    hex::encode(hasher.finalize())
}

fn vector_to_bytes(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn bytes_to_vector(bytes: &[u8]) -> Vec<f32> {
    let chunks: &[[u8; 4]] = bytes.as_chunks::<4>().0;
    chunks
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

/// Embed one image's text. Returns `false` when the embedding is already current.
pub fn embed_image(
    conn: &Connection,
    config: &Config,
    row: &ImageRow,
) -> Result<bool, SemanticUnavailable> {
    let text = doc_text(conn, row);
    if text.is_empty() {
        return Ok(false);
    }
    let digest = text_hash(config, &text);
    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT model, text_hash FROM image_embeddings WHERE image_id = ?",
            params![row.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    if let Some((model, hash)) = existing {
        if model == config.embedding_model && hash == digest {
            return Ok(false);
        }
    }
    let vector = embed_texts(config, &[text])?
        .into_iter()
        .next()
        .ok_or_else(|| SemanticUnavailable("embedding failed: empty result".to_string()))?;
    db::save_embedding(
        conn,
        row.id,
        &config.embedding_model,
        vector.len() as i64,
        &vector_to_bytes(&vector),
        &digest,
    )
    .map_err(|err| SemanticUnavailable(format!("embedding save failed: {err}")))?;
    Ok(true)
}

#[derive(Debug, Clone, Default)]
pub struct ReindexResult {
    pub updated: usize,
    pub skipped: usize,
    pub errors: usize,
    pub total: usize,
}

/// Recompute embeddings for ready images.
pub fn reindex(conn: &Connection, config: &Config, full: bool) -> ReindexResult {
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM images WHERE status = 'ready' ORDER BY id")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()
        })
        .unwrap_or_default();
    let rows = db::images_by_ids(conn, &ids).unwrap_or_default();
    if full {
        let _ = conn.execute("DELETE FROM image_embeddings", []);
    }
    let mut result = ReindexResult {
        total: rows.len(),
        ..Default::default()
    };
    for row in rows {
        match embed_image(conn, config, &row) {
            Ok(true) => result.updated += 1,
            Ok(false) => result.skipped += 1,
            Err(err) => {
                eprintln!("memsave: semantic reindex stopped: {err}");
                result.errors += 1;
                break;
            }
        }
    }
    result
}

fn tag_clause(tag: Option<&str>) -> Option<String> {
    let tag = tag?;
    let folded = tag_key(tag);
    if folded.is_empty() {
        return None;
    }
    Some(folded)
}

fn allowed_ids(conn: &Connection, tag: Option<&str>) -> Option<Vec<i64>> {
    let tag = tag?;
    let folded = tag_key(tag);
    if folded.is_empty() {
        return Some(Vec::new());
    }
    let mut statement = conn
        .prepare("SELECT it.image_id FROM image_tags it JOIN tags t ON t.id = it.tag_id WHERE t.folded = ?")
        .ok()?;
    let ids = statement
        .query_map(params![folded], |row| row.get::<_, i64>(0))
        .ok()?
        .filter_map(|item| item.ok())
        .collect();
    Some(ids)
}

fn list_images(
    conn: &Connection,
    tag: Option<&str>,
    sort: &str,
    limit: usize,
    offset: usize,
) -> rusqlite::Result<(Vec<ImageRow>, i64)> {
    let folded = tag_clause(tag);
    let (filter, params_vec): (String, Vec<String>) = match folded {
        Some(folded) => (
            "WHERE EXISTS (SELECT 1 FROM image_tags it JOIN tags t ON t.id = it.tag_id \
             WHERE it.image_id = images.id AND t.folded = ?)"
                .to_string(),
            vec![folded],
        ),
        None => (String::new(), Vec::new()),
    };
    let order = if sort == "old" { "ASC" } else { "DESC" };
    let count_sql = format!("SELECT COUNT(*) FROM images {filter}");
    let total: i64 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(params_vec.iter()),
        |row| row.get(0),
    )?;
    let sql = format!(
        "SELECT * FROM images {filter} ORDER BY saved_at {order}, id {order} LIMIT ? OFFSET ?"
    );
    let mut params_all = params_vec;
    params_all.push(limit.to_string());
    params_all.push(offset.to_string());
    let mut statement = conn.prepare(&sql)?;
    let ids: Vec<i64> = statement
        .query_map(rusqlite::params_from_iter(params_all.iter()), |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let rows = db::images_by_ids(conn, &ids)?;
    let ordered = ids
        .iter()
        .filter_map(|id| rows.iter().find(|row| row.id == *id).cloned())
        .collect();
    Ok((ordered, total))
}

fn fts_ids(
    conn: &Connection,
    config: &Config,
    query: &str,
    allowed: Option<&Vec<i64>>,
) -> Vec<i64> {
    let tokens: Vec<String> = fold_text(query)
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(|token| token.replace('"', ""))
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let fts_query = tokens
        .iter()
        .map(|token| format!("\"{token}\""))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut statement = match conn.prepare(
        "SELECT rowid FROM images_fts WHERE images_fts MATCH ? ORDER BY bm25(images_fts) LIMIT ?",
    ) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };
    let rows: Vec<i64> = match statement.query_map(
        params![fts_query, config.semantic_candidates as i64],
        |row| row.get(0),
    ) {
        Ok(iter) => iter.filter_map(|item| item.ok()).collect(),
        Err(_) => return Vec::new(),
    };
    match allowed {
        Some(allowed) => rows.into_iter().filter(|id| allowed.contains(id)).collect(),
        None => rows,
    }
}

fn like_ids(
    conn: &Connection,
    config: &Config,
    query: &str,
    allowed: Option<&Vec<i64>>,
    limit: usize,
) -> Vec<i64> {
    let tokens: Vec<String> = fold_text(query)
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(|token| token.to_string())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let clauses = tokens
        .iter()
        .map(|_| "LOWER(images.search_text) LIKE ?")
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut params_all: Vec<String> = tokens.iter().map(|token| format!("%{token}%")).collect();
    let max_limit = limit.max(config.semantic_candidates) as i64;
    params_all.push(max_limit.to_string());
    let sql = format!(
        "SELECT images.id FROM images WHERE {clauses} ORDER BY images.saved_at DESC LIMIT ?"
    );
    let mut statement = match conn.prepare(&sql) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };
    let rows: Vec<i64> = match statement
        .query_map(rusqlite::params_from_iter(params_all.iter()), |row| {
            row.get(0)
        }) {
        Ok(iter) => iter.filter_map(|item| item.ok()).collect(),
        Err(_) => return Vec::new(),
    };
    match allowed {
        Some(allowed) => rows.into_iter().filter(|id| allowed.contains(id)).collect(),
        None => rows,
    }
}

fn vector_ids(
    conn: &Connection,
    config: &Config,
    query: &str,
    allowed: Option<&Vec<i64>>,
    limit: usize,
) -> Result<Vec<i64>, SemanticUnavailable> {
    let query_vector = embed_query(config, query)?;
    let rows = db::all_embeddings(conn, &config.embedding_model)
        .map_err(|err| SemanticUnavailable(format!("embedding read failed: {err}")))?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut image_ids: Vec<i64> = Vec::new();
    let mut scored: Vec<(i64, f32)> = Vec::new();
    for (image_id, blob, _dim) in rows {
        if let Some(allowed) = allowed {
            if !allowed.contains(&image_id) {
                continue;
            }
        }
        let vector = bytes_to_vector(&blob);
        if vector.len() != query_vector.len() {
            continue;
        }
        let score: f32 = vector
            .iter()
            .zip(query_vector.iter())
            .map(|(a, b)| a * b)
            .sum();
        image_ids.push(image_id);
        scored.push((image_id, score));
    }
    if scored.is_empty() {
        return Ok(Vec::new());
    }
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let take = limit.max(1).min(scored.len());
    let best = scored[0].1;
    let threshold = config
        .semantic_min_score
        .max(best as f64 * config.semantic_relative_score);
    Ok(scored
        .into_iter()
        .take(take)
        .filter(|(_, score)| (*score as f64) >= threshold)
        .map(|(id, _)| id)
        .collect())
}

/// Reciprocal-rank fusion of the text and vector orderings.
fn rrf(config: &Config, text_ids: &[i64], vector_ids: &[i64]) -> Vec<i64> {
    let mut scores: Vec<(i64, f64)> = Vec::new();
    let mut add = |id: i64, rank: usize| {
        let delta = 1.0 / (config.rrf_k as f64 + rank as f64 + 1.0);
        match scores.iter_mut().find(|(existing, _)| *existing == id) {
            Some((_, score)) => *score += delta,
            None => scores.push((id, delta)),
        }
    };
    for (rank, id) in text_ids.iter().enumerate() {
        add(*id, rank);
    }
    for (rank, id) in vector_ids.iter().enumerate() {
        add(*id, rank);
    }
    let text_rank = |id: i64| {
        text_ids
            .iter()
            .position(|candidate| *candidate == id)
            .unwrap_or(usize::MAX)
    };
    scores.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| text_rank(a.0).cmp(&text_rank(b.0)))
            .then_with(|| b.0.cmp(&a.0))
    });
    scores.into_iter().map(|(id, _)| id).collect()
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub rows: Vec<ImageRow>,
    pub total: i64,
    pub mode: String,
    pub semantic_available: bool,
}

/// The one search entry point: browse, full-text, and hybrid.
pub fn search_images(
    conn: &Connection,
    config: &Config,
    query: &str,
    tag: Option<&str>,
    sort: &str,
    limit: usize,
    offset: usize,
) -> rusqlite::Result<SearchResult> {
    let query = query.trim();
    let sort = if sort == "old" { "old" } else { "new" };
    let semantic = semantic_available();
    if query.is_empty() {
        let (rows, total) = list_images(conn, tag, sort, limit, offset)?;
        return Ok(SearchResult {
            rows,
            total,
            mode: "browse".to_string(),
            semantic_available: semantic,
        });
    }

    let allowed = allowed_ids(conn, tag);
    if let Some(ids) = &allowed {
        if ids.is_empty() {
            return Ok(SearchResult {
                rows: Vec::new(),
                total: 0,
                mode: "text".to_string(),
                semantic_available: semantic,
            });
        }
    }

    let mut text_ids = fts_ids(conn, config, query, allowed.as_ref());
    let mut mode = "text".to_string();
    let mut vector: Vec<i64> = Vec::new();
    if semantic && db::has_embeddings(conn, &config.embedding_model)? {
        match vector_ids(
            conn,
            config,
            query,
            allowed.as_ref(),
            config.semantic_candidates,
        ) {
            Ok(ids) => {
                if !ids.is_empty() {
                    mode = "hybrid".to_string();
                }
                vector = ids;
            }
            Err(err) => {
                eprintln!("memsave: semantic search unavailable: {err}");
                return Ok(SearchResult {
                    rows: Vec::new(),
                    total: 0,
                    mode,
                    semantic_available: false,
                });
            }
        }
    }

    if text_ids.is_empty() {
        text_ids = like_ids(
            conn,
            config,
            query,
            allowed.as_ref(),
            config.semantic_candidates,
        );
    }
    if text_ids.is_empty() && vector.is_empty() {
        return Ok(SearchResult {
            rows: Vec::new(),
            total: 0,
            mode,
            semantic_available: semantic,
        });
    }

    let fused = if vector.is_empty() {
        text_ids
    } else {
        rrf(config, &text_ids, &vector)
    };
    let total = fused.len() as i64;
    let page: Vec<i64> = fused.iter().skip(offset).take(limit).copied().collect();
    let rows_by_id = db::images_by_ids(conn, &page)?;
    let rows = page
        .iter()
        .filter_map(|id| rows_by_id.iter().find(|row| row.id == *id).cloned())
        .collect();
    Ok(SearchResult {
        rows,
        total,
        mode,
        semantic_available: semantic,
    })
}

/// Counts shown next to the search box.
pub fn semantic_meta(conn: &Connection, config: &Config) -> rusqlite::Result<Value> {
    let ready: i64 = conn.query_row(
        "SELECT COUNT(*) FROM images WHERE status = 'ready'",
        [],
        |r| r.get(0),
    )?;
    let embedded: i64 = conn.query_row(
        "SELECT COUNT(*) FROM image_embeddings WHERE model = ?",
        params![config.embedding_model],
        |r| r.get(0),
    )?;
    Ok(json!({
        "available": semantic_available(),
        "model": config.embedding_model,
        "dim": config.embedding_dim,
        "embedded": embedded,
        "stale": (ready - embedded).max(0),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::with_data_dir;
    use crate::db::{init_db, NewImage};

    fn setup() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = with_data_dir(dir.path());
        init_db(&config).unwrap();
        (dir, config)
    }

    fn add_image(
        conn: &Connection,
        config: &Config,
        sha: &str,
        description: &str,
        tags: &[&str],
        saved_at: i64,
    ) -> i64 {
        let display = format!("{sha}.jpg");
        let id = db::insert_image(
            conn,
            &NewImage {
                sha256: sha,
                display_name: &display,
                original_name: None,
                mime: "image/jpeg",
                extension: "jpg",
                width: 10,
                height: 10,
                size_bytes: 10,
                source: "upload",
                source_url: None,
                image_url: None,
                title: None,
                saved_at: Some(saved_at),
            },
        )
        .unwrap();
        let mut rows = vec![("Мем".to_string(), "category".to_string())];
        rows.extend(tags.iter().map(|tag| (tag.to_string(), "tag".to_string())));
        db::save_ai_result(
            conn,
            id,
            &db::AiResultInput {
                category: "meme",
                description,
                extracted_text: Some(description),
                model: "fake",
                raw_json: "{}",
                tags: &rows,
            },
        )
        .unwrap();
        db::mark_ready(conn, id, "fake").unwrap();
        let _ = config;
        id
    }

    #[test]
    fn fts_finds_exact_tokens_and_browse_sorts() {
        let (_dir, config) = setup();
        let conn = db::connect(&config.db_path).unwrap();
        let cat = add_image(
            &conn,
            &config,
            &"a".repeat(64),
            "Кот смотрит на торт",
            &["кот", "торт"],
            100,
        );
        let _dog = add_image(
            &conn,
            &config,
            &"b".repeat(64),
            "Собака в парке",
            &["собака"],
            200,
        );

        let found = search_images(&conn, &config, "кот", None, "new", 40, 0).unwrap();
        assert_eq!(
            found.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![cat]
        );

        let tagged = search_images(&conn, &config, "", Some("кот"), "new", 40, 0).unwrap();
        assert_eq!(
            tagged.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![cat]
        );

        let browsed = search_images(&conn, &config, "", None, "old", 40, 0).unwrap();
        assert_eq!(browsed.rows.len(), 2);
        assert!(browsed.rows[0].saved_at <= browsed.rows[1].saved_at);

        let none = search_images(&conn, &config, "", Some("нет-такого"), "new", 40, 0).unwrap();
        assert_eq!(none.total, 0);
    }

    #[test]
    fn partial_word_falls_back_to_like() {
        let (_dir, config) = setup();
        let conn = db::connect(&config.db_path).unwrap();
        let cat = add_image(
            &conn,
            &config,
            &"c".repeat(64),
            "Кот в коробке",
            &["кот"],
            100,
        );
        let found = search_images(&conn, &config, "короб", None, "new", 40, 0).unwrap();
        assert_eq!(
            found.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![cat]
        );
    }

    #[test]
    fn rrf_prefers_agreement_and_breaks_ties_by_text_rank() {
        let (_dir, config) = setup();
        let order = rrf(&config, &[1, 2], &[2, 1]);
        assert_eq!(order.len(), 2);
        assert_eq!(order[0], 1);
        let only_text = rrf(&config, &[5, 3], &[]);
        assert_eq!(only_text, vec![5, 3]);
    }

    #[test]
    fn semantic_meta_counts_embeddings() {
        let (_dir, config) = setup();
        let conn = db::connect(&config.db_path).unwrap();
        let id = add_image(&conn, &config, &"d".repeat(64), "Кот", &["кот"], 100);
        db::save_embedding(
            &conn,
            id,
            &config.embedding_model,
            4,
            &vector_to_bytes(&[1.0, 0.0, 0.0, 0.0]),
            "h",
        )
        .unwrap();
        let meta = semantic_meta(&conn, &config).unwrap();
        assert_eq!(meta["embedded"], 1);
        assert_eq!(meta["stale"], 0);
        assert_eq!(meta["dim"], 384);
    }

    #[test]
    fn vector_roundtrip() {
        let vector = vec![0.25f32, -0.5, 1.0];
        assert_eq!(bytes_to_vector(&vector_to_bytes(&vector)), vector);
    }
}
