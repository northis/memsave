//! The vision prompt, response schema and tolerant answer normalization.

use crate::config::Config;
use crate::text::{normalize_tag, tag_key};
use base64::Engine;
use serde_json::{json, Value};

/// Categories the model may return, with their Russian labels.
pub const CATEGORIES: &[(&str, &str)] = &[
    ("meme", "Мем"),
    ("reaction", "Реакция"),
    ("screenshot", "Скриншот"),
    ("photo", "Фото"),
    ("art", "Арт"),
    ("text", "Текст"),
    ("other", "Другое"),
];

/// The prompt sent verbatim to the vision model.
pub const SYSTEM_PROMPT: &str = r#"You catalogue images for a personal meme archive.
Answer with one JSON object and nothing else - no markdown, no commentary.
Keys:
  category: one of "meme", "reaction", "screenshot", "photo", "art", "text", "other"
  description: one or two short sentences in Russian describing what is shown and,
               for a meme, the joke or context.
  text: every legible word in the image exactly as written, preserving line breaks,
        or null when the image has no text.
  tags: 3-6 Russian lowercase tags, most specific first: characters, franchises,
        meme names, animals, topics, emotions. No duplicates and no generic words
        like "картинка", "изображение" or "мем" (the category already covers it).

Rules:
  - Read the image; never invent details that are not visible.
  - If the image is a recognizable meme, put its name or reference in tags.
  - description is used for search; keep it short and concrete.
  - text is for search and must never be translated or paraphrased.
  - If the image is a screenshot with a lot of text, copy the meaningful text up to
    6000 characters.
"#;

#[derive(Debug, Clone, PartialEq)]
pub struct AiAnswer {
    pub category: String,
    pub category_label: String,
    pub description: String,
    pub text: Option<String>,
    pub tags: Vec<String>,
    pub model: String,
    pub raw_json: String,
}

impl AiAnswer {
    /// Rows for `image_tags`: category first, then free tags.
    pub fn tag_rows(&self) -> Vec<(String, String)> {
        let mut rows = vec![(self.category_label.clone(), "category".to_string())];
        let mut seen = vec![tag_key(&self.category_label), tag_key(&self.category)];
        for tag in &self.tags {
            let key = tag_key(tag);
            if !key.is_empty() && !seen.contains(&key) {
                seen.push(key);
                rows.push((tag.clone(), "tag".to_string()));
            }
        }
        rows
    }
}

/// Extract the first balanced `{...}` object, tolerating markdown fences.
pub fn balanced_object(text: &str) -> Result<String, String> {
    let mut value = text.trim().to_string();
    if value.starts_with("```") {
        let mut lines: Vec<&str> = value.lines().collect();
        if lines.first().is_some_and(|line| line.starts_with("```")) {
            lines.remove(0);
        }
        if lines.last().is_some_and(|line| line.trim() == "```") {
            lines.pop();
        }
        value = lines.join("\n").trim().to_string();
    }
    let bytes = value.as_bytes();
    let start = value
        .find('{')
        .ok_or_else(|| "no JSON object in the answer".to_string())?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (index, ch) in value.char_indices().skip_while(|(i, _)| *i < start) {
        let _ = bytes;
        if in_string {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(value[start..=index].to_string());
                }
            }
            _ => {}
        }
    }
    Err("unbalanced JSON object in the answer".to_string())
}

fn clean_tags(value: &Value, config: &Config) -> Vec<String> {
    let items: Vec<String> = match value {
        Value::String(text) => text
            .replace('#', "")
            .split(',')
            .map(|s| s.to_string())
            .collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    };
    let mut result: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        let tag = normalize_tag(&item, config.max_tag_len);
        let key = tag_key(&tag);
        if key.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        result.push(tag);
        if result.len() >= config.max_tags {
            break;
        }
    }
    result
}

fn collapse(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse and normalize the model answer. `Err` means the answer is not usable.
pub fn parse_answer(content: &str, model: &str, config: &Config) -> Result<AiAnswer, String> {
    let raw = balanced_object(content)?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|_| "answer is not valid JSON".to_string())?;
    let object = parsed
        .as_object()
        .ok_or_else(|| "answer is not valid JSON".to_string())?;

    let category_raw = object
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("other")
        .trim()
        .to_lowercase();
    let category = if CATEGORIES.iter().any(|(key, _)| *key == category_raw) {
        category_raw
    } else {
        "other".to_string()
    };
    let category_label = CATEGORIES
        .iter()
        .find(|(key, _)| *key == category)
        .map(|(_, label)| label.to_string())
        .unwrap_or_else(|| "Другое".to_string());

    let description: String = collapse(
        object
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    )
    .chars()
    .take(config.max_description)
    .collect();
    let text = object
        .get("text")
        .and_then(|v| v.as_str())
        .map(|value| value.chars().take(config.max_text).collect::<String>())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    Ok(AiAnswer {
        category,
        category_label,
        description,
        text,
        tags: clean_tags(object.get("tags").unwrap_or(&Value::Null), config),
        model: model.to_string(),
        raw_json: content.chars().take(40000).collect(),
    })
}

/// The OpenAI-compatible request body.
pub fn build_request(data: &[u8], media_type: &str, model: &str) -> Value {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let image_url = format!("data:{media_type};base64,{encoded}");
    json!({
        "model": model,
        "temperature": 0,
        "max_tokens": 2000,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": "Catalogue this image and return the JSON object."},
                    {"type": "image_url", "image_url": {"url": image_url}},
                ]
            }
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::from_env()
    }

    #[test]
    fn parse_answer_tolerates_markdown_and_deduplicates_tags() {
        let content = r##"```json
        {"category": "meme", "description": "  Кот   смотрит ", "text": "Hello", "tags": ["#кот", "кот", "торт"]}
        ```"##;
        let answer = parse_answer(content, "fake", &config()).unwrap();
        assert_eq!(answer.category, "meme");
        assert_eq!(answer.category_label, "Мем");
        assert_eq!(answer.description, "Кот смотрит");
        assert_eq!(answer.text.as_deref(), Some("Hello"));
        assert_eq!(answer.tags, vec!["кот", "торт"]);
        assert_eq!(
            answer.tag_rows()[0],
            ("Мем".to_string(), "category".to_string())
        );
    }

    #[test]
    fn unknown_category_becomes_other() {
        let answer = parse_answer(
            r#"{"category":"spaceship","description":"x","tags":[]}"#,
            "fake",
            &config(),
        )
        .unwrap();
        assert_eq!(answer.category, "other");
        assert_eq!(answer.category_label, "Другое");
    }

    #[test]
    fn missing_json_is_rejected() {
        assert!(parse_answer("not json at all", "fake", &config()).is_err());
        assert!(parse_answer("{broken", "fake", &config()).is_err());
    }

    #[test]
    fn tags_as_string_are_split() {
        let answer = parse_answer(
            r##"{"category":"meme","tags":"#кот, торт"}"##,
            "fake",
            &config(),
        )
        .unwrap();
        assert_eq!(answer.tags, vec!["кот", "торт"]);
    }

    #[test]
    fn tag_rows_dedupe_against_category() {
        let answer = parse_answer(
            r#"{"category":"meme","tags":["мем","кот"]}"#,
            "fake",
            &config(),
        )
        .unwrap();
        let rows = answer.tag_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].0, "кот");
    }

    #[test]
    fn request_has_system_prompt_and_data_url() {
        let request = build_request(b"image", "image/jpeg", "m");
        assert_eq!(request["temperature"], 0);
        assert_eq!(request["max_tokens"], 2000);
        assert_eq!(request["messages"][0]["role"], "system");
        let url = request["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
    }
}
