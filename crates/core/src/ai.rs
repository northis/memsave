//! OpenAI-compatible vision client.

use crate::config::Config;
use crate::prompt::{build_request, parse_answer, AiAnswer};
use serde_json::Value;

/// A vision call failed; `retryable` decides whether the job is requeued.
#[derive(Debug, Clone)]
pub struct AiError {
    pub reason: String,
    pub detail: String,
    pub retryable: bool,
}

impl AiError {
    fn new(reason: &str, detail: &str, retryable: bool) -> Self {
        Self {
            reason: reason.to_string(),
            detail: detail.to_string(),
            retryable,
        }
    }
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.reason)
        } else {
            write!(f, "{}: {}", self.reason, self.detail)
        }
    }
}

impl std::error::Error for AiError {}

pub fn available(config: &Config) -> bool {
    !config.vision_api_key.trim().is_empty()
}

/// The base URL without a trailing slash or `/chat/completions`.
pub fn base_url(config: &Config) -> String {
    let mut base = config
        .vision_base_url
        .trim()
        .trim_end_matches('/')
        .to_string();
    if base.ends_with("/chat/completions") {
        base = base[..base.len() - "/chat/completions".len()]
            .trim_end_matches('/')
            .to_string();
    }
    base
}

/// Send one image to the vision model and normalize the answer.
pub async fn recognize_bytes(
    config: &Config,
    data: &[u8],
    media_type: &str,
) -> Result<AiAnswer, AiError> {
    if !available(config) {
        return Err(AiError::new(
            "no_token",
            "MEMSAVE_VISION_API_KEY is not set",
            false,
        ));
    }
    if data.len() as u64 > config.vision_max_mb * 1024 * 1024 {
        return Err(AiError::new(
            "too_large",
            "image is too large for the vision request",
            false,
        ));
    }

    let payload = build_request(data, media_type, &config.vision_model);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.vision_timeout))
        .build()
        .map_err(|err| AiError::new("transport", &err.to_string(), true))?;

    let url = format!("{}/chat/completions", base_url(config));
    let response = client
        .post(&url)
        .bearer_auth(&config.vision_api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|err| {
            if err.is_timeout() {
                AiError::new("timeout", &err.to_string(), true)
            } else {
                AiError::new("transport", &err.to_string(), true)
            }
        })?;

    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    match status {
        401..=403 => {
            return Err(AiError::new(
                &format!("http_{status}"),
                &truncate(&body),
                false,
            ))
        }
        429 => return Err(AiError::new("http_429", &truncate(&body), true)),
        500..=599 => {
            return Err(AiError::new(
                &format!("http_{status}"),
                &truncate(&body),
                true,
            ))
        }
        400..=499 => {
            return Err(AiError::new(
                &format!("http_{status}"),
                &truncate(&body),
                false,
            ))
        }
        _ => {}
    }

    let envelope: Value = serde_json::from_str(&body)
        .map_err(|_| AiError::new("bad_shape", "unexpected response envelope", false))?;
    let content = envelope
        .get("choices")
        .and_then(|choices| choices.get(0))
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(|content| content.as_str())
        .ok_or_else(|| AiError::new("bad_shape", "unexpected response envelope", false))?;

    parse_answer(content, &config.vision_model, config)
        .map_err(|err| AiError::new("bad_json", &err, false))
}

fn truncate(value: &str) -> String {
    value.chars().take(300).collect()
}

/// The normalized JSON stored in `ai_results.raw_json`.
pub fn raw_json(answer: &AiAnswer) -> String {
    serde_json::json!({
        "category": answer.category,
        "description": answer.description,
        "text": answer.text,
        "tags": answer.tags,
        "model": answer.model,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::with_data_dir;

    fn config() -> Config {
        with_data_dir(std::path::Path::new("."))
    }

    #[test]
    fn base_url_strips_suffix() {
        let mut config = config();
        config.vision_base_url = "https://openrouter.ai/api/v1/".to_string();
        assert_eq!(base_url(&config), "https://openrouter.ai/api/v1");
        config.vision_base_url = "https://x/v1/chat/completions".to_string();
        assert_eq!(base_url(&config), "https://x/v1");
    }

    #[tokio::test]
    async fn missing_key_is_no_token() {
        let mut config = config();
        config.vision_api_key = String::new();
        let error = recognize_bytes(&config, b"fake", "image/jpeg")
            .await
            .unwrap_err();
        assert_eq!(error.reason, "no_token");
        assert!(!error.retryable);
    }

    #[tokio::test]
    async fn too_large_is_rejected_before_sending() {
        let mut config = config();
        config.vision_api_key = "key".to_string();
        config.vision_max_mb = 0;
        let error = recognize_bytes(&config, b"fake", "image/jpeg")
            .await
            .unwrap_err();
        assert_eq!(error.reason, "too_large");
        assert!(!error.retryable);
    }

    #[test]
    fn available_needs_a_key() {
        let mut config = config();
        config.vision_api_key = "  ".to_string();
        assert!(!available(&config));
        config.vision_api_key = "key".to_string();
        assert!(available(&config));
    }

    #[test]
    fn raw_json_keeps_the_answer_fields() {
        let answer = AiAnswer {
            category: "meme".to_string(),
            category_label: "Мем".to_string(),
            description: "кот".to_string(),
            text: None,
            tags: vec!["кот".to_string()],
            model: "m".to_string(),
            raw_json: String::new(),
        };
        let value: Value = serde_json::from_str(&raw_json(&answer)).unwrap();
        assert_eq!(value["category"], "meme");
        assert_eq!(value["tags"][0], "кот");
        assert!(value["text"].is_null());
    }
}
