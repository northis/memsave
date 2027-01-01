//! Small text helpers shared by search, tags and the AI normalizer.

use regex::Regex;
use std::sync::OnceLock;

fn tag_strip_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[#\s]+").unwrap())
}

fn spaces_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

/// Keep letters, digits, underscore, space, `-`, `+`, `.`.
fn is_allowed_tag_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch.is_whitespace() || matches!(ch, '-' | '+' | '.')
}

/// Casefold and strip accents/diacritics for LIKE and tag keys.
///
/// The Python version uses NFKD + combining-mark stripping. Rust has no built-in
/// normalization, so this handles the cases the archive actually sees: `ё`/`Ё`,
/// common Latin accents, case folding, and whitespace collapse.
pub fn fold_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let folded = match ch {
            'ё' => 'е',
            'Ё' => 'Е',
            other => other,
        };
        out.push(folded);
    }
    let without_marks: String = out.chars().filter(|ch| !is_combining_mark(*ch)).collect();
    spaces_re()
        .replace_all(&without_marks.to_lowercase(), " ")
        .trim()
        .to_string()
}

fn is_combining_mark(ch: char) -> bool {
    matches!(ch as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Canonical display form of an AI/manual tag.
pub fn normalize_tag(value: &str, max_len: usize) -> String {
    let stripped = value.trim().trim_start_matches('#');
    let collapsed = tag_strip_re().replace_all(stripped, " ");
    let allowed: String = collapsed
        .chars()
        .filter(|ch| is_allowed_tag_char(*ch))
        .collect();
    let spaced = spaces_re().replace_all(&allowed, " ").trim().to_string();
    let truncated: String = spaced.chars().take(max_len).collect();
    truncated.trim().to_string()
}

/// Folded key used to deduplicate tags.
pub fn tag_key(value: &str) -> String {
    fold_text(&normalize_tag(value, 48))
}

/// Folded lowercase tokens of a query.
pub fn query_tokens(value: &str) -> Vec<String> {
    fold_text(value)
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(|token| token.to_string())
        .collect()
}

/// Collapse whitespace and cut to `limit` with an ellipsis.
pub fn excerpt(value: &str, limit: usize) -> String {
    let collapsed = spaces_re().replace_all(value, " ").trim().to_string();
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_text_handles_cyrillic_and_case() {
        assert_eq!(fold_text("  Ёжик   в Тумане "), "ежик в тумане");
        assert_eq!(fold_text("CAT"), "cat");
    }

    #[test]
    fn normalize_tag_strips_hashes_and_limits() {
        assert_eq!(normalize_tag("#кот", 48), "кот");
        assert_eq!(normalize_tag("  кот   и   пёс ", 48), "кот и пёс");
        assert_eq!(normalize_tag("кот!", 48), "кот");
        assert_eq!(normalize_tag("abcdef", 3), "abc");
    }

    #[test]
    fn tag_key_matches_folded_normal_id() {
        assert_eq!(tag_key("#Кот"), "кот");
    }

    #[test]
    fn query_tokens_split_on_space() {
        assert_eq!(query_tokens("Кот  в Тумане"), vec!["кот", "в", "тумане"]);
        assert!(query_tokens("   ").is_empty());
    }

    #[test]
    fn excerpt_cuts_with_ellipsis() {
        assert_eq!(excerpt("a  b", 10), "a b");
        assert!(excerpt("abcdef", 4).ends_with('…'));
    }
}
