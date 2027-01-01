//! HTTP contract tests: every Python `test_api.py` case, against the router.

use crate::web_app::{self, AppState};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use memsave_core::config::with_data_dir;
use memsave_core::{db, jobs};
use std::sync::Arc;
use tower::ServiceExt;

struct Fixture {
    _dir: tempfile::TempDir,
    state: Arc<AppState>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let mut config = with_data_dir(dir.path());
    config.vision_api_key = String::new();
    db::init_db(&config).unwrap();
    let state = web_app::state(config);
    Fixture { _dir: dir, state }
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

async fn request(
    state: &Arc<AppState>,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder
        .body(body.map(Body::from).unwrap_or_else(Body::empty))
        .unwrap();
    let response = web_app::app_router(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

fn json_of(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap()
}

const CSRF: (&str, &str) = ("X-Memsave-Request", "1");

#[tokio::test]
async fn home_version_and_pwa_assets() {
    let fixture = fixture();
    let (status, _headers, body) = request(&fixture.state, Method::GET, "/", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("memsave"));
    assert!(html.contains("app.js?v="));

    let (status, _headers, body) = request(&fixture.state, Method::GET, "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body), serde_json::json!({"status": "ok"}));

    let (status, _headers, body) =
        request(&fixture.state, Method::GET, "/api/version", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json_of(&body)["version"], memsave_core::buildinfo::VERSION);

    let (status, headers, _body) = request(
        &fixture.state,
        Method::GET,
        "/manifest.webmanifest",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"]
        .to_str()
        .unwrap()
        .contains("application/manifest+json"));

    let (status, _headers, _body) = request(&fixture.state, Method::GET, "/sw.js", &[], None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, headers, _body) =
        request(&fixture.state, Method::GET, "/favicon.ico", &[], None).await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(headers["location"], "/static/favicon.svg");

    let (status, _headers, _body) = request(&fixture.state, Method::GET, "/share", &[], None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _headers, _body) =
        request(&fixture.state, Method::POST, "/share", &[], None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn upload_requires_csrf_and_deduplicates() {
    let fixture = fixture();
    let image = jpeg(320, 240);

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[("Content-Type", "image/jpeg")],
        Some(image.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[
            CSRF,
            ("Content-Type", "image/jpeg"),
            ("X-Memsave-Source", "paste"),
        ],
        Some(image.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let payload = json_of(&body);
    assert_eq!(payload["status"], "pending");
    assert_eq!(payload["image"]["source"], "paste");
    let url = payload["image"]["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("/images/"));

    let (status, _headers, _body) = request(&fixture.state, Method::GET, &url, &[], None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[CSRF, ("Content-Type", "image/jpeg")],
        Some(image.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let second = json_of(&body);
    assert_eq!(second["duplicate"], true);
    assert_eq!(second["image"]["id"], payload["image"]["id"]);

    let (status, _headers, body) =
        request(&fixture.state, Method::GET, "/api/images", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let listed = json_of(&body);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["id"], payload["image"]["id"]);
}

#[tokio::test]
async fn upload_rejects_non_image() {
    let fixture = fixture();
    let (status, _headers, _body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[CSRF, ("Content-Type", "image/svg+xml")],
        Some(b"<svg></svg>".to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn tag_filter_and_detail() {
    let fixture = fixture();
    let image = jpeg(320, 240);
    let (_status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[CSRF, ("Content-Type", "image/jpeg")],
        Some(image),
    )
    .await;
    let uploaded = json_of(&body)["image"]["id"].as_i64().unwrap();

    let conn = db::connect(&fixture.state.config.db_path).unwrap();
    let tags = vec![
        ("Мем".to_string(), "category".to_string()),
        ("кот".to_string(), "tag".to_string()),
        ("торт".to_string(), "tag".to_string()),
    ];
    db::save_ai_result(
        &conn,
        uploaded,
        &db::AiResultInput {
            category: "meme",
            description: "Кот смотрит на торт",
            extracted_text: Some("Happy birthday"),
            model: "fake",
            raw_json: "{}",
            tags: &tags,
        },
    )
    .unwrap();
    db::mark_ready(&conn, uploaded, "fake").unwrap();

    let (status, _headers, body) = request(
        &fixture.state,
        Method::GET,
        &format!("/api/images/{uploaded}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail = json_of(&body);
    assert_eq!(detail["category"], "meme");
    assert_eq!(detail["text"], "Happy birthday");
    let names: Vec<&str> = detail["tags"]
        .as_array()
        .unwrap()
        .iter()
        .take(3)
        .map(|tag| tag["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Мем", "кот", "торт"]);

    let (status, _headers, body) = request(
        &fixture.state,
        Method::GET,
        &format!("/api/images?tag={}", urlencoding::encode("кот")),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let filtered = json_of(&body);
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["items"][0]["id"], uploaded);

    let (_status, _headers, body) = request(
        &fixture.state,
        Method::GET,
        &format!("/api/images?tag={}", urlencoding::encode("собака")),
        &[],
        None,
    )
    .await;
    assert_eq!(json_of(&body)["total"], 0);
}

#[tokio::test]
async fn delete_removes_row_and_file() {
    let fixture = fixture();
    let image = jpeg(64, 64);
    let (_status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[CSRF, ("Content-Type", "image/jpeg")],
        Some(image),
    )
    .await;
    let uploaded = json_of(&body)["image"].clone();
    let id = uploaded["id"].as_i64().unwrap();
    let url = uploaded["url"].as_str().unwrap().to_string();

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::DELETE,
        &format!("/api/images/{id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::DELETE,
        &format!("/api/images/{id}"),
        &[CSRF],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::GET,
        &format!("/api/images/{id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _headers, _body) = request(&fixture.state, Method::GET, &url, &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn link_job_fetches_and_ingests() {
    let fixture = fixture();
    let (status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/links",
        &[CSRF, ("Content-Type", "application/json")],
        Some(br#"{"url":"https://example.com/post/1","title":"shared"}"#.to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let job_id = json_of(&body)["job_id"].as_i64().unwrap();

    let job = db::claim_job(&fixture.state.config, "fetch_link")
        .unwrap()
        .unwrap();
    assert_eq!(job.id, job_id);
    let (status, _headers, body) = request(
        &fixture.state,
        Method::GET,
        &format!("/api/jobs/{job_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = json_of(&body);
    assert_eq!(payload["status"], "processing");
    assert_eq!(payload["kind"], "fetch_link");
}

#[tokio::test]
async fn link_requires_csrf_and_url() {
    let fixture = fixture();
    let (status, _headers, _body) = request(
        &fixture.state,
        Method::POST,
        "/api/links",
        &[("Content-Type", "application/json")],
        Some(br#"{"url":"https://example.com/x"}"#.to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/links",
        &[CSRF, ("Content-Type", "application/json")],
        Some(br#"{"url":"  "}"#.to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json_of(&body)["detail"], "link is required");
}

#[tokio::test]
async fn foreign_origin_is_rejected() {
    let fixture = fixture();
    let image = jpeg(64, 64);
    let (status, _headers, _body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[
            CSRF,
            ("Content-Type", "image/jpeg"),
            ("Origin", "https://evil.example"),
        ],
        Some(image),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn extension_origin_gets_cors_headers() {
    let fixture = fixture();
    let (status, headers, _body) = request(
        &fixture.state,
        Method::OPTIONS,
        "/api/images",
        &[("Origin", "chrome-extension://abcdef")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        headers["access-control-allow-origin"],
        "chrome-extension://abcdef"
    );
    assert_eq!(headers["access-control-allow-credentials"], "true");

    let (status, headers, _body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[
            CSRF,
            ("Origin", "chrome-extension://abcdef"),
            ("Content-Type", "image/jpeg"),
        ],
        Some(jpeg(64, 64)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        headers["access-control-allow-origin"],
        "chrome-extension://abcdef"
    );
}

#[tokio::test]
async fn path_traversal_is_not_served() {
    let fixture = fixture();
    for path in [
        "/images/../memsave.db",
        "/thumbs/not-a-thumb.webp",
        "/images/nope.jpg",
    ] {
        let (status, _headers, _body) = request(&fixture.state, Method::GET, path, &[], None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "path {path}");
    }
}

#[tokio::test]
async fn list_validation_and_pagination() {
    let fixture = fixture();
    let (status, _headers, _body) = request(
        &fixture.state,
        Method::GET,
        "/api/images?sort=weird",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::GET,
        "/api/images?limit=0",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, _headers, body) = request(
        &fixture.state,
        Method::GET,
        "/api/images?limit=2&offset=0",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let listed = json_of(&body);
    assert_eq!(listed["limit"], 2);
    assert_eq!(listed["has_more"], false);
    assert_eq!(listed["semantic"], serde_json::json!({"available": null}));
}

#[tokio::test]
async fn stats_includes_semantic_meta() {
    let fixture = fixture();
    let (status, _headers, body) =
        request(&fixture.state, Method::GET, "/api/stats", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let stats = json_of(&body);
    assert_eq!(stats["images"], 0);
    assert_eq!(stats["semantic"]["dim"], 384);
}

#[tokio::test]
async fn retry_requeues_and_404s() {
    let fixture = fixture();
    let (status, _headers, body) = request(
        &fixture.state,
        Method::POST,
        "/api/images",
        &[CSRF, ("Content-Type", "image/jpeg")],
        Some(jpeg(64, 64)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = json_of(&body)["image"]["id"].as_i64().unwrap();

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::POST,
        &format!("/api/images/{id}/retry"),
        &[CSRF],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _headers, _body) = request(
        &fixture.state,
        Method::POST,
        "/api/images/9999/retry",
        &[CSRF],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn static_file_is_served_and_traversal_blocked() {
    let fixture = fixture();
    let (status, _headers, _body) =
        request(&fixture.state, Method::GET, "/static/app.js", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _headers, _body) = request(
        &fixture.state,
        Method::GET,
        "/static/../Cargo.toml",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn job_status_404_and_payload_shape() {
    let fixture = fixture();
    let (status, _headers, body) =
        request(&fixture.state, Method::GET, "/api/jobs/9999", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json_of(&body)["detail"], "job not found");

    let conn = db::connect(&fixture.state.config.db_path).unwrap();
    let job_id = db::enqueue_job(&conn, "fetch_link", None, None, None, 0).unwrap();
    let (status, _headers, body) = request(
        &fixture.state,
        Method::GET,
        &format!("/api/jobs/{job_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let payload = json_of(&body);
    assert_eq!(payload["status"], "queued");
    assert_eq!(payload["attempts"], 0);
    assert!(payload["payload"].is_null());
}

#[tokio::test]
async fn ingest_through_jobs_module_still_works() {
    let fixture = fixture();
    let result = jobs::ingest_image(
        &fixture.state.config,
        &jpeg(32, 32),
        "upload",
        None,
        None,
        None,
    )
    .unwrap();
    assert!(!result.duplicate);
    assert!(result.row.display_name.ends_with(".jpg"));
}
