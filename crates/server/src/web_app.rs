//! The axum app: routes, middleware, static files and small helpers.

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use memsave_core::config::Config;
use memsave_core::db;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Shared application state.
pub struct AppState {
    pub config: Config,
    pub static_dir: PathBuf,
}

pub fn state(config: Config) -> Arc<AppState> {
    let static_dir = static_dir();
    Arc::new(AppState { config, static_dir })
}

fn static_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MEMSAVE_STATIC_DIR") {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            return path;
        }
    }
    for candidate in ["static", "../static", "../../static"] {
        let path = PathBuf::from(candidate);
        if path.is_dir() {
            return path;
        }
    }
    PathBuf::from("static")
}

/// Build the router. Middleware layers are added outermost-last.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/share", get(share_page).post(share_fallback))
        .route("/manifest.webmanifest", get(manifest))
        .route("/sw.js", get(service_worker))
        .route("/favicon.ico", get(favicon))
        .route("/static/{*path}", get(static_file))
        .route("/health", get(health))
        .route("/api/version", get(version))
        .route("/api/images", get(list_images))
        .route("/api/images/{image_id}", get(get_image))
        .route("/api/jobs/{job_id}", get(job_status))
        .route("/api/stats", get(stats))
        .route("/images/{name}", get(image_file))
        .route("/thumbs/{name}", get(thumb_file))
        .with_state(state)
}

// --- helpers -------------------------------------------------------------

pub fn json_no_store(value: Value) -> Response {
    let mut response = Json(value).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub fn error_response(status: StatusCode, detail: &str) -> Response {
    json_no_store(json!({"detail": detail})).with_status(status)
}

trait WithStatus {
    fn with_status(self, status: StatusCode) -> Response;
}

impl WithStatus for Response {
    fn with_status(mut self, status: StatusCode) -> Response {
        *self.status_mut() = status;
        self
    }
}

pub fn effective_host(headers: &HeaderMap) -> String {
    let raw = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let raw = raw.split(',').next().unwrap_or("").trim();
    raw.split(':').next().unwrap_or("").to_lowercase()
}

pub fn is_extension_origin(origin: &str) -> bool {
    origin.starts_with("chrome-extension://")
        || origin.starts_with("moz-extension://")
        || origin.starts_with("safari-web-extension://")
}

/// The CSRF check shared by every mutating route.
pub fn check_csrf(headers: &HeaderMap) -> Result<(), String> {
    let marker = headers
        .get("x-memsave-request")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if marker != "1" {
        return Err("missing X-Memsave-Request header".to_string());
    }
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if origin.is_empty() || origin == "null" {
        return Ok(());
    }
    if is_extension_origin(origin) {
        return Ok(());
    }
    let Ok(parsed) = url::Url::parse(origin) else {
        return Ok(());
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Ok(());
    }
    let host = parsed
        .host_str()
        .map(|host| host.to_lowercase())
        .unwrap_or_default();
    if !host.is_empty() && host != effective_host(headers) {
        return Err("foreign origin".to_string());
    }
    Ok(())
}

async fn require_csrf(request: axum::extract::Request, next: middleware::Next) -> Response {
    if request.method() != Method::GET && request.method() != Method::HEAD {
        if let Err(detail) = check_csrf(request.headers()) {
            return error_response(StatusCode::FORBIDDEN, &detail);
        }
    }
    next.run(request).await
}

async fn cors_and_cache(request: axum::extract::Request, next: middleware::Next) -> Response {
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let is_extension = is_extension_origin(&origin);
    let is_preflight = is_extension && request.method() == Method::OPTIONS;
    let path = request.uri().path().to_string();

    let mut response = if is_preflight {
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .unwrap()
    } else {
        next.run(request).await
    };

    if is_extension {
        let headers = response.headers_mut();
        if let Ok(value) = HeaderValue::from_str(&origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(
                "Content-Type, X-Memsave-Request, X-Memsave-Source, X-Memsave-Page-URL, \
                 X-Memsave-Image-URL, X-Memsave-Filename, X-Memsave-Title",
            ),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("86400"),
        );
    }
    if path.starts_with("/api/") {
        response
            .headers_mut()
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("no-store"));
    }
    response
}

fn read_template(state: &AppState, name: &str) -> Result<String, String> {
    std::fs::read_to_string(state.static_dir.join(name))
        .map(|html| html.replace("{{VERSION}}", memsave_core::buildinfo::VERSION))
        .map_err(|err| err.to_string())
}

fn html_response(html: String, cache: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(html))
        .unwrap()
}

fn file_response(path: &Path, content_type: &str, cache: &'static str) -> Result<Response, String> {
    let data = std::fs::read(path).map_err(|_| "not found".to_string())?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(data))
        .map_err(|err| err.to_string())
}

fn mime_for_extension(name: &str) -> &'static str {
    let extension = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match extension.as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

// --- routes --------------------------------------------------------------

async fn index(axum::extract::State(state): axum::extract::State<Arc<AppState>>) -> Response {
    match read_template(&state, "index.html") {
        Ok(html) => html_response(html, "no-cache"),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn share_page(axum::extract::State(state): axum::extract::State<Arc<AppState>>) -> Response {
    match read_template(&state, "share.html") {
        Ok(html) => html_response(html, "no-store"),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err),
    }
}

async fn share_fallback() -> Response {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, "/share?error=sw")
        .body(Body::empty())
        .unwrap()
}

async fn manifest(axum::extract::State(state): axum::extract::State<Arc<AppState>>) -> Response {
    match file_response(
        &state.static_dir.join("manifest.webmanifest"),
        "application/manifest+json",
        "no-cache",
    ) {
        Ok(response) => response,
        Err(detail) => error_response(StatusCode::NOT_FOUND, &detail),
    }
}

async fn service_worker(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
) -> Response {
    match file_response(
        &state.static_dir.join("sw.js"),
        "application/javascript",
        "no-cache",
    ) {
        Ok(mut response) => {
            response
                .headers_mut()
                .insert("service-worker-allowed", HeaderValue::from_static("/"));
            response
        }
        Err(detail) => error_response(StatusCode::NOT_FOUND, &detail),
    }
}

async fn favicon() -> Response {
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(header::LOCATION, "/static/favicon.svg")
        .body(Body::empty())
        .unwrap()
}

async fn static_file(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(path): axum::extract::Path<String>,
) -> Response {
    if path.is_empty() || path.contains("..") || path.starts_with('/') {
        return error_response(StatusCode::NOT_FOUND, "not found");
    }
    let base = match state.static_dir.canonicalize() {
        Ok(base) => base,
        Err(_) => return error_response(StatusCode::NOT_FOUND, "not found"),
    };
    let candidate = state.static_dir.join(&path);
    let resolved = match candidate.canonicalize() {
        Ok(resolved) if resolved.starts_with(&base) && resolved.is_file() => resolved,
        _ => return error_response(StatusCode::NOT_FOUND, "not found"),
    };
    match file_response(&resolved, mime_for_extension(&path), "no-cache") {
        Ok(response) => response,
        Err(detail) => error_response(StatusCode::NOT_FOUND, &detail),
    }
}

pub async fn health() -> Response {
    json_no_store(json!({"status": "ok"}))
}

async fn version() -> Response {
    json_no_store(memsave_core::buildinfo::build_info())
}

async fn list_images(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let q = query.get("q").cloned().unwrap_or_default();
    let tag = query.get("tag").cloned();
    let sort = query
        .get("sort")
        .cloned()
        .unwrap_or_else(|| "new".to_string());
    if sort != "new" && sort != "old" {
        return error_response(StatusCode::UNPROCESSABLE_ENTITY, "sort must be new or old");
    }
    let offset: i64 = match query.get("offset").map(|value| value.parse::<i64>()) {
        Some(Ok(value)) if value >= 0 => value,
        Some(_) => return error_response(StatusCode::UNPROCESSABLE_ENTITY, "offset must be >= 0"),
        None => 0,
    };
    let limit: i64 = match query.get("limit").map(|value| value.parse::<i64>()) {
        Some(Ok(value)) if (1..=100).contains(&value) => value,
        Some(_) => return error_response(StatusCode::UNPROCESSABLE_ENTITY, "limit must be 1..100"),
        None => 40,
    };

    let config = state.config.clone();
    let q_clone = q.clone();
    let tag_clone = tag.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::connect(&config.db_path).map_err(|err| err.to_string())?;
        let normalized_tag = tag_clone
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(|value| memsave_core::text::normalize_tag(value, config.max_tag_len));
        let found = memsave_core::search::search_images(
            &conn,
            &config,
            &q_clone,
            normalized_tag.as_deref(),
            &sort,
            limit as usize,
            offset as usize,
        )
        .map_err(|err| err.to_string())?;
        let items: Vec<Value> = found
            .rows
            .iter()
            .filter_map(|row| db::image_payload(&conn, row, false).ok())
            .collect();
        let meta = if q_clone.is_empty() {
            json!({"available": null})
        } else {
            memsave_core::search::semantic_meta(&conn, &config).map_err(|err| err.to_string())?
        };
        let has_more = offset + (items.len() as i64) < found.total;
        Ok(json!({
            "items": items,
            "total": found.total,
            "offset": offset,
            "limit": limit,
            "sort": sort,
            "q": q_clone,
            "tag": tag_clone,
            "mode": found.mode,
            "semantic_available": found.semantic_available,
            "semantic": meta,
            "has_more": has_more,
        }))
    })
    .await;

    match result {
        Ok(Ok(value)) => json_no_store(value),
        Ok(Err(detail)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &detail),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn read_limited_body(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Result<Vec<u8>, (StatusCode, String)> {
    if let Some(raw) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
    {
        if let Ok(length) = raw.trim().parse::<usize>() {
            if length > limit {
                return Err((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "file is too large".to_string(),
                ));
            }
        }
    }
    use http_body_util::BodyExt;
    let collected = body
        .collect()
        .await
        .map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?
        .to_bytes();
    if collected.len() > limit {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "file is too large".to_string(),
        ));
    }
    Ok(collected.to_vec())
}

fn external_url(value: Option<String>) -> Option<String> {
    let value = value?;
    if value.is_empty() {
        return None;
    }
    let trimmed: String = value.chars().take(4000).collect();
    let parsed = url::Url::parse(&trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host_str().unwrap_or("").is_empty() {
        return None;
    }
    Some(trimmed)
}

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(name).and_then(|value| value.to_str().ok())?;
    let decoded = urlencoding::decode(raw)
        .map(|value| value.into_owned())
        .unwrap_or_else(|_| raw.to_string());
    Some(decoded)
}

async fn upload_image(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if let Err(detail) = check_csrf(&headers) {
        return error_response(StatusCode::FORBIDDEN, &detail);
    }
    let data = match read_limited_body(&headers, body, state.config.max_upload_bytes).await {
        Ok(data) => data,
        Err((status, detail)) => return error_response(status, &detail),
    };
    if data.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "empty body");
    }
    let source = header_value(&headers, "x-memsave-source")
        .unwrap_or_else(|| "upload".to_string())
        .to_lowercase();
    let source = if ["paste", "upload", "share", "link", "extension"].contains(&source.as_str()) {
        source
    } else {
        "upload".to_string()
    };
    let title = header_value(&headers, "x-memsave-title")
        .map(|value| value.trim().chars().take(500).collect::<String>())
        .filter(|value| !value.is_empty());
    let page_url = external_url(header_value(&headers, "x-memsave-page-url"));
    let image_url = external_url(header_value(&headers, "x-memsave-image-url"));
    let filename = header_value(&headers, "x-memsave-filename");
    let final_title = title.or(filename);

    let config = state.config.clone();
    let result = tokio::task::spawn_blocking(move || {
        memsave_core::jobs::ingest_image(
            &config,
            &data,
            &source,
            page_url.as_deref(),
            image_url.as_deref(),
            final_title.as_deref(),
        )
    })
    .await;

    let ingest = match result {
        Ok(Ok(ingest)) => ingest,
        Ok(Err(err)) => {
            let message = err.to_string();
            let status = if message.contains("not a supported image")
                || message.contains("unsupported format")
                || message.contains("too large in pixels")
                || message.contains("could not be decoded")
            {
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            } else {
                StatusCode::BAD_REQUEST
            };
            return error_response(status, &message);
        }
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };

    let conn = match db::connect(&state.config.db_path) {
        Ok(conn) => conn,
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let Some(row) = db::get_image(&conn, ingest.image_id).ok().flatten() else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "image row disappeared");
    };
    let payload = match db::image_payload(&conn, &row, true) {
        Ok(payload) => payload,
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let status = if ingest.duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    json_no_store(json!({
        "status": if ingest.duplicate { "duplicate" } else { "pending" },
        "duplicate": ingest.duplicate,
        "image": payload,
    }))
    .with_status(status)
}

async fn get_image(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(image_id): axum::extract::Path<i64>,
) -> Response {
    let conn = match db::connect(&state.config.db_path) {
        Ok(conn) => conn,
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    match db::get_image(&conn, image_id) {
        Ok(Some(row)) => match db::image_payload(&conn, &row, true) {
            Ok(payload) => json_no_store(payload),
            Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        },
        Ok(None) => error_response(StatusCode::NOT_FOUND, "image not found"),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn delete_image_route(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Path(image_id): axum::extract::Path<i64>,
) -> Response {
    if let Err(detail) = check_csrf(&headers) {
        return error_response(StatusCode::FORBIDDEN, &detail);
    }
    let conn = match db::connect(&state.config.db_path) {
        Ok(conn) => conn,
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    match db::delete_image(&conn, image_id) {
        Ok(Some(row)) => {
            memsave_core::storage::remove_image_files(
                &state.config,
                Some(&row.display_name),
                row.original_name.as_deref(),
                row.thumb_name.as_deref(),
            );
            json_no_store(json!({"deleted": true}))
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "image not found"),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn retry_image_route(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Path(image_id): axum::extract::Path<i64>,
) -> Response {
    if let Err(detail) = check_csrf(&headers) {
        return error_response(StatusCode::FORBIDDEN, &detail);
    }
    match memsave_core::jobs::retry_image(&state.config, image_id) {
        Ok(true) => json_no_store(json!({"queued": true})),
        Ok(false) => error_response(StatusCode::NOT_FOUND, "image not found"),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn save_link(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    if let Err(detail) = check_csrf(&headers) {
        return error_response(StatusCode::FORBIDDEN, &detail);
    }
    let url_field = payload
        .get("url")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim();
    let text_field = payload
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let title = payload.get("title").and_then(|value| value.as_str());
    let url = if url_field.is_empty() {
        memsave_core::linkpreview::extract_first_url(text_field).unwrap_or_default()
    } else {
        url_field.to_string()
    };
    let url: String = url.chars().take(4000).collect();
    if url.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "link is required");
    }
    let conn = match db::connect(&state.config.db_path) {
        Ok(conn) => conn,
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let job_payload = json!({"url": url, "title": title});
    match db::enqueue_job(&conn, "fetch_link", None, Some(&job_payload), None, 0) {
        Ok(job_id) => json_no_store(json!({"status": "queued", "job_id": job_id}))
            .with_status(StatusCode::ACCEPTED),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn job_status(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(job_id): axum::extract::Path<i64>,
) -> Response {
    let conn = match db::connect(&state.config.db_path) {
        Ok(conn) => conn,
        Err(err) => return error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    match db::get_job(&conn, job_id) {
        Ok(Some(row)) => {
            let mut payload = db::job_payload(&row);
            if let Some(image_id) = row.result_image_id {
                if let Some(image) = db::get_image(&conn, image_id).ok().flatten() {
                    if let Ok(detail) = db::image_payload(&conn, &image, true) {
                        payload["image"] = detail;
                    }
                }
            }
            json_no_store(payload)
        }
        Ok(None) => error_response(StatusCode::NOT_FOUND, "job not found"),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

async fn stats(axum::extract::State(state): axum::extract::State<Arc<AppState>>) -> Response {
    let config = state.config.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db::connect(&config.db_path).map_err(|err| err.to_string())?;
        let mut value = db::stats(&conn).map_err(|err| err.to_string())?;
        value["semantic"] =
            memsave_core::search::semantic_meta(&conn, &config).map_err(|err| err.to_string())?;
        Ok(value)
    })
    .await;
    match result {
        Ok(Ok(value)) => json_no_store(value),
        Ok(Err(detail)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &detail),
        Err(err) => error_response(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

fn serve_file(
    state: &AppState,
    directory: &Path,
    name: &str,
    content_type: Option<&str>,
) -> Response {
    if !memsave_core::storage::safe_name(name) {
        return error_response(StatusCode::NOT_FOUND, "not found");
    }
    let extension = name.rsplit('.').next().unwrap_or("").to_lowercase();
    if directory == state.config.images_dir
        && !memsave_core::config::Config::media_extensions().contains(&extension.as_str())
    {
        return error_response(StatusCode::NOT_FOUND, "not found");
    }
    if directory == state.config.thumbs_dir && extension != "webp" {
        return error_response(StatusCode::NOT_FOUND, "not found");
    }
    let base = match directory.canonicalize() {
        Ok(base) => base,
        Err(_) => return error_response(StatusCode::NOT_FOUND, "not found"),
    };
    let candidate = directory.join(name);
    let resolved = match candidate.canonicalize() {
        Ok(resolved) if resolved.starts_with(&base) && resolved.is_file() => resolved,
        _ => return error_response(StatusCode::NOT_FOUND, "not found"),
    };
    let mime = content_type
        .map(|value| value.to_string())
        .unwrap_or_else(|| memsave_core::config::Config::media_type(&extension));
    let Ok(data) = std::fs::read(&resolved) else {
        return error_response(StatusCode::NOT_FOUND, "not found");
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
        .body(Body::from(data))
        .unwrap()
}

async fn image_file(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    serve_file(&state, &state.config.images_dir, &name, None)
}

async fn thumb_file(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    serve_file(&state, &state.config.thumbs_dir, &name, Some("image/webp"))
}

/// The CSRF-guarded routes, as opposed to `/share` where the service worker
/// posts without the marker header.
fn guarded(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/images", post(upload_image))
        .route(
            "/api/images/{image_id}",
            axum::routing::delete(delete_image_route),
        )
        .route("/api/images/{image_id}/retry", post(retry_image_route))
        .route("/api/links", post(save_link))
        .layer(middleware::from_fn(require_csrf))
        .with_state(state)
}

/// The full app: public routes, guarded routes, then the CORS/cache layer.
pub fn app_router(state: Arc<AppState>) -> Router {
    let guarded_routes = guarded(state.clone());
    router(state)
        .merge(guarded_routes)
        .layer(middleware::from_fn(cors_and_cache))
}
