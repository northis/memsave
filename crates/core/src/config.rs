//! Runtime configuration, read from the environment once.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn env_or(name: &str, default: &str) -> String {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => default.to_string(),
    }
}

fn env_int(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

fn env_float(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

fn env_bool(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => !matches!(
            value.trim().to_lowercase().as_str(),
            "0" | "false" | "no" | "off"
        ),
        _ => default,
    }
}

/// Directories and limits, resolved once per process.
#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub images_dir: PathBuf,
    pub thumbs_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub models_dir: PathBuf,

    pub host: String,
    pub port: u16,

    pub vision_api_key: String,
    pub vision_model: String,
    pub vision_base_url: String,
    pub vision_timeout: u64,
    pub vision_max_mb: u64,
    pub vision_retries: i64,

    pub max_upload_bytes: usize,
    pub max_pixels: u64,

    pub link_timeout: u64,
    pub link_max_html_bytes: usize,
    pub link_max_redirects: usize,
    pub link_max_image_mb: u64,
    pub x_fallback: bool,

    pub jobs_enabled: bool,
    pub prepare_workers: usize,
    pub recognize_workers: usize,
    pub embed_workers: usize,
    pub link_workers: usize,
    pub job_poll_seconds: f64,

    pub embedding_model: String,
    pub embedding_dim: i64,
    pub embedding_version: i64,
    pub semantic_candidates: usize,
    pub semantic_min_score: f64,
    pub semantic_relative_score: f64,
    pub rrf_k: i64,

    pub max_text: usize,
    pub max_tags: usize,
    pub max_tag_len: usize,
    pub max_description: usize,
}

/// The vision key: a Docker secret file wins over the environment.
///
/// The host decrypts a `dpapi:`/keyring value and mounts the plaintext at
/// `/run/secrets/memsave_vision_api_key`; a plain `.env` value still works for
/// a plain `docker run` and for `memsave serve` without Docker.
fn vision_api_key() -> String {
    let dir = std::env::var_os("MEMSAVE_SECRETS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/secrets"));
    let path = dir.join("memsave_vision_api_key");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let value = text.trim().trim_matches('"').to_string();
        if !value.is_empty() {
            return value;
        }
    }
    env_or("MEMSAVE_VISION_API_KEY", "")
}

/// Extensions accepted as images and their MIME types.
pub const CONTENT_TYPES: &[(&str, &str)] = &[
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("png", "image/png"),
    ("webp", "image/webp"),
    ("gif", "image/gif"),
    ("heic", "image/heic"),
    ("heif", "image/heif"),
    ("avif", "image/avif"),
    ("bmp", "image/bmp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
];

/// Bash: the repository root, where `.env` lives.
pub fn base_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn expand_user(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

impl Config {
    pub fn from_env() -> Self {
        let data_raw = expand_user(&env_or("MEMSAVE_DATA_DIR", "data"));
        let data_dir = if data_raw.is_absolute() {
            data_raw
        } else {
            base_dir().join(data_raw)
        };

        let max_upload_mb = env_int("MEMSAVE_MAX_UPLOAD_MB", 20) as usize;
        let link_max_html_mb = env_int("MEMSAVE_LINK_MAX_HTML_MB", 3) as usize;

        Self {
            db_path: data_dir.join("memsave.db"),
            images_dir: data_dir.join("images"),
            thumbs_dir: data_dir.join("thumbs"),
            backups_dir: data_dir.join("backups"),
            models_dir: data_dir.join("models"),
            data_dir,

            host: env_or("HOST", "0.0.0.0"),
            port: env_int("PORT", 8780) as u16,

            vision_api_key: vision_api_key(),
            vision_model: env_or("MEMSAVE_VISION_MODEL", "deepseek/deepseek-v4.1-flash"),
            vision_base_url: env_or("MEMSAVE_VISION_BASE_URL", "https://openrouter.ai/api/v1"),
            vision_timeout: env_int("MEMSAVE_VISION_TIMEOUT", 60) as u64,
            vision_max_mb: env_int("MEMSAVE_VISION_MAX_MB", 10) as u64,
            vision_retries: env_int("MEMSAVE_VISION_RETRIES", 5),

            max_upload_bytes: max_upload_mb * 1024 * 1024,
            max_pixels: env_int("MEMSAVE_MAX_PIXELS", 40_000_000) as u64,

            link_timeout: env_int("MEMSAVE_LINK_TIMEOUT", 15) as u64,
            link_max_html_bytes: link_max_html_mb * 1024 * 1024,
            link_max_redirects: env_int("MEMSAVE_LINK_MAX_REDIRECTS", 5) as usize,
            link_max_image_mb: env_int("MEMSAVE_LINK_MAX_IMAGE_MB", 20) as u64,
            x_fallback: env_bool("MEMSAVE_X_FALLBACK", true),

            jobs_enabled: env_bool("MEMSAVE_JOBS", true),
            prepare_workers: env_int("MEMSAVE_PREPARE_WORKERS", 2) as usize,
            recognize_workers: env_int("MEMSAVE_RECOGNIZE_WORKERS", 1) as usize,
            embed_workers: env_int("MEMSAVE_EMBED_WORKERS", 1) as usize,
            link_workers: env_int("MEMSAVE_LINK_WORKERS", 1) as usize,
            job_poll_seconds: env_float("MEMSAVE_JOB_POLL_SECONDS", 1.0),

            embedding_model: env_or(
                "MEMSAVE_EMBEDDING_MODEL",
                "sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2",
            ),
            embedding_dim: env_int("MEMSAVE_EMBEDDING_DIM", 384),
            embedding_version: env_int("MEMSAVE_EMBEDDING_VERSION", 1),
            semantic_candidates: env_int("MEMSAVE_SEMANTIC_CANDIDATES", 400) as usize,
            semantic_min_score: env_float("MEMSAVE_SEMANTIC_MIN_SCORE", 0.18),
            semantic_relative_score: env_float("MEMSAVE_SEMANTIC_RELATIVE_SCORE", 0.65),
            rrf_k: env_int("MEMSAVE_RRF_K", 60),

            max_text: env_int("MEMSAVE_MAX_TEXT", 6000) as usize,
            max_tags: env_int("MEMSAVE_MAX_TAGS", 6) as usize,
            max_tag_len: 48,
            max_description: 600,
        }
    }

    /// Create every directory the service writes to.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for directory in [
            &self.data_dir,
            &self.images_dir,
            &self.thumbs_dir,
            &self.backups_dir,
            &self.models_dir,
        ] {
            std::fs::create_dir_all(directory)?;
        }
        Ok(())
    }

    /// MIME type for a file extension, or `application/octet-stream`.
    pub fn media_type(extension: &str) -> String {
        let key = extension.trim_start_matches('.').to_lowercase();
        CONTENT_TYPES
            .iter()
            .find(|(ext, _)| *ext == key)
            .map(|(_, mime)| mime.to_string())
            .unwrap_or_else(|| "application/octet-stream".to_string())
    }

    /// Extensions allowed in `/images/{name}`.
    pub fn media_extensions() -> Vec<&'static str> {
        CONTENT_TYPES.iter().map(|(ext, _)| *ext).collect()
    }
}

static GLOBAL: OnceLock<Config> = OnceLock::new();

/// The process-wide config, loaded on first use.
pub fn global() -> &'static Config {
    GLOBAL.get_or_init(Config::from_env)
}

/// A config rooted at a specific data directory (used by tests and the CLI).
pub fn with_data_dir(data_dir: &Path) -> Config {
    let mut config = Config::from_env();
    let data_dir = data_dir.to_path_buf();
    config.db_path = data_dir.join("memsave.db");
    config.images_dir = data_dir.join("images");
    config.thumbs_dir = data_dir.join("thumbs");
    config.backups_dir = data_dir.join("backups");
    config.models_dir = data_dir.join("models");
    config.data_dir = data_dir;
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_types_are_known() {
        assert_eq!(Config::media_type("jpg"), "image/jpeg");
        assert_eq!(Config::media_type(".JPEG"), "image/jpeg");
        assert_eq!(Config::media_type("unknown"), "application/octet-stream");
        assert!(Config::media_extensions().contains(&"heic"));
    }

    #[test]
    fn defaults_match_python() {
        let config = Config::from_env();
        assert_eq!(config.port, 8780);
        assert_eq!(config.max_pixels, 40_000_000);
        assert_eq!(config.max_tags, 6);
        assert_eq!(config.max_tag_len, 48);
        assert_eq!(config.max_description, 600);
        assert_eq!(config.rrf_k, 60);
        assert!((config.semantic_min_score - 0.18).abs() < 1e-9);
    }

    #[test]
    fn secret_file_wins_over_env() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("memsave_vision_api_key"), "from-file\n").unwrap();
        std::env::set_var("MEMSAVE_SECRETS_DIR", dir.path());
        std::env::set_var("MEMSAVE_VISION_API_KEY", "from-env");
        assert_eq!(vision_api_key(), "from-file");
        std::fs::remove_file(dir.path().join("memsave_vision_api_key")).unwrap();
        assert_eq!(vision_api_key(), "from-env");
        std::env::remove_var("MEMSAVE_SECRETS_DIR");
        std::env::remove_var("MEMSAVE_VISION_API_KEY");
    }
}
