//! Resolve a shared page to its preview image (OpenGraph/Twitter Cards).
//!
//! Every URL — the page, each redirect, and every candidate image — goes through
//! `assert_public_url`, which is the SSRF boundary: only http/https on ports 80/443,
//! and no private, loopback, link-local, reserved, multicast or unspecified addresses.

use crate::config::Config;
use crate::media;
use regex::Regex;
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;
use url::Url;

pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
(KHTML, like Gecko) Chrome/131.0 Safari/537.36";
pub const BOT_UA: &str = "Twitterbot/1.0";
const X_SYNDICATION_URL: &str = "https://cdn.syndication.twimg.com/tweet-result";
const FX_TWITTER_URL: &str = "https://api.fxtwitter.com/status/";
const TWITTER_OEMBED_URL: &str = "https://publish.twitter.com/oembed";

/// A link could not be fetched safely, or has no usable preview image.
#[derive(Debug, Clone)]
pub struct LinkError(pub String);

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for LinkError {}

/// The page has no usable preview image.
#[derive(Debug, Clone)]
pub struct NoImage(pub String);

impl std::fmt::Display for NoImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for NoImage {}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub data: Vec<u8>,
    pub media_type: String,
    pub image_url: String,
    pub page_url: String,
    pub title: Option<String>,
}

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s<>"']+"#).unwrap())
}

fn pic_twitter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)https?://pic\.twitter\.com/[A-Za-z0-9]+").unwrap())
}

fn twitter_status_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^https?://(?:www\.|mobile\.)?(?:x|twitter)\.com/(?:[^/]+/status|i/web/status)/(\d+)")
            .unwrap()
    })
}

fn twitter_photo_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)/photo/(\d+)").unwrap())
}

/// The first http(s) URL in free text, without trailing punctuation.
pub fn extract_first_url(text: &str) -> Option<String> {
    let matched = url_re().find(text)?;
    let trimmed = matched
        .as_str()
        .trim_end_matches(|ch: char| ".,);]}>\"'".contains(ch));
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_v4(mapped);
            }
            is_disallowed_v6(v6)
        }
    }
}

fn is_disallowed_v4(ip: Ipv4Addr) -> bool {
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_unspecified()
        || ip.is_documentation()
}

fn is_disallowed_v6(ip: Ipv6Addr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (ip.segments()[0] & 0xffc0) == 0xfe80
}

/// The SSRF boundary. Rejects anything that is not a public http(s) endpoint.
pub fn assert_public_url(url: &str) -> Result<(), LinkError> {
    let parsed = Url::parse(url).map_err(|_| LinkError("link is not a valid url".to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(LinkError("only http(s) links are supported".to_string()));
    }
    let host = parsed
        .host_str()
        .map(|host| host.to_lowercase())
        .unwrap_or_default();
    if host.is_empty() {
        return Err(LinkError("link has no host".to_string()));
    }
    if host == "localhost"
        || host == "localhost.localdomain"
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return Err(LinkError("private host is not allowed".to_string()));
    }
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if parsed.scheme() == "https" { 443 } else { 80 });
    if port != 80 && port != 443 {
        return Err(LinkError("port is not allowed".to_string()));
    }
    let host_literal = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_literal.parse::<IpAddr>() {
        if is_disallowed_ip(ip) {
            return Err(LinkError(
                "private network address is not allowed".to_string(),
            ));
        }
        return Ok(());
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(LinkError("private host is not allowed".to_string()));
    }
    let addresses: Vec<IpAddr> = std::net::ToSocketAddrs::to_socket_addrs(&(host_literal, port))
        .map_err(|_| LinkError("host does not resolve".to_string()))?
        .map(|address| address.ip())
        .collect();
    if addresses.is_empty() {
        return Err(LinkError("host does not resolve".to_string()));
    }
    for ip in addresses {
        if is_disallowed_ip(ip) {
            return Err(LinkError(
                "private network address is not allowed".to_string(),
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Fetched {
    pub url: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

fn http_headers(config: &Config, user_agent: &str) -> Vec<(String, String)> {
    let _ = config;
    vec![
        ("User-Agent".to_string(), user_agent.to_string()),
        (
            "Accept".to_string(),
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8"
                .to_string(),
        ),
        (
            "Accept-Language".to_string(),
            "en-US,en;q=0.8,ru;q=0.6".to_string(),
        ),
    ]
}

fn image_headers() -> Vec<(String, String)> {
    vec![
        ("User-Agent".to_string(), BROWSER_UA.to_string()),
        (
            "Accept".to_string(),
            "image/avif,image/webp,image/png,image/jpeg,image/*;q=0.8,*/*;q=0.5".to_string(),
        ),
    ]
}

/// Fetch with a size cap, manual redirect handling and the SSRF check before each hop.
async fn fetch(
    config: &Config,
    url: &str,
    max_bytes: usize,
    headers: &[(String, String)],
) -> Result<Fetched, LinkError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.link_timeout))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| LinkError(err.to_string()))?;

    let mut current = url.to_string();
    for _ in 0..=config.link_max_redirects {
        assert_public_url(&current)?;
        let mut request = client.get(&current);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|err| LinkError(err.to_string()))?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(|value| value.to_string())
                .filter(|value| !value.is_empty())
                .ok_or_else(|| LinkError(format!("redirect without location ({status})")))?;
            let base = Url::parse(&current).map_err(|err| LinkError(err.to_string()))?;
            current = base
                .join(&location)
                .map_err(|err| LinkError(err.to_string()))?
                .to_string();
            continue;
        }
        if status >= 400 {
            return Err(LinkError(format!("http {status}")));
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let mut data: Vec<u8> = Vec::new();
        let mut stream = response.bytes_stream();
        use futures_util::StreamExt;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| LinkError(err.to_string()))?;
            if data.len() + chunk.len() > max_bytes {
                return Err(LinkError("response is too large".to_string()));
            }
            data.extend_from_slice(&chunk);
        }
        return Ok(Fetched {
            url: current,
            content_type,
            data,
        });
    }
    Err(LinkError("too many redirects".to_string()))
}

// --- HTML metadata -------------------------------------------------------

fn meta_values(html: &str) -> Vec<(String, String)> {
    let mut values: Vec<(String, String)> = Vec::new();
    for tag in html.split('<') {
        let tag = tag.trim();
        if !tag.starts_with("meta") {
            continue;
        }
        let key = attribute(tag, "property")
            .or_else(|| attribute(tag, "name"))
            .or_else(|| attribute(tag, "itemprop"));
        let content = attribute(tag, "content");
        if let (Some(key), Some(content)) = (key, content) {
            values.push((key.trim().to_lowercase(), content.trim().to_string()));
        }
    }
    values
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let pattern = Regex::new(&format!(r#"(?i){name}\s*=\s*"([^"]*)""#)).ok()?;
    pattern.captures(tag).map(|caps| caps[1].to_string())
}

fn json_ld_images(html: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("application/ld+json") {
        let after = &rest[start..];
        let content = after.find('>').and_then(|open| {
            let body = &after[open + 1..];
            let end = body.find("</script>")?;
            Some(&body[..end])
        });
        if let Some(body) = content {
            if let Ok(value) = serde_json::from_str::<Value>(body.trim()) {
                walk_images(&value, &mut result);
            }
            rest = &after[content.map(|_| 1).unwrap_or(1)..];
        } else {
            break;
        }
    }
    result
}

fn walk_images(value: &Value, result: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(image) = map.get("image") {
                match image {
                    Value::String(url) => result.push(url.clone()),
                    Value::Array(items) => {
                        for item in items {
                            match item {
                                Value::String(url) => result.push(url.clone()),
                                Value::Object(obj) => {
                                    if let Some(url) = obj.get("url").and_then(|v| v.as_str()) {
                                        result.push(url.to_string());
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Value::Object(obj) => {
                        if let Some(url) = obj.get("url").and_then(|v| v.as_str()) {
                            result.push(url.to_string());
                        }
                    }
                    _ => {}
                }
            }
            for child in map.values() {
                walk_images(child, result);
            }
        }
        Value::Array(items) => {
            for item in items {
                walk_images(item, result);
            }
        }
        _ => {}
    }
}

fn image_candidates(html: &str, page_url: &str) -> Vec<String> {
    let meta = meta_values(html);
    let mut candidates: Vec<String> = Vec::new();
    for key in [
        "og:image:secure_url",
        "og:image:url",
        "og:image",
        "twitter:image",
        "twitter:image:src",
        "image",
    ] {
        if let Some((_, value)) = meta.iter().find(|(name, _)| name == key) {
            if !value.is_empty() {
                candidates.push(value.clone());
            }
        }
    }
    for tag in html.split('<') {
        let tag = tag.trim();
        if !tag.starts_with("link") || !tag.contains("image_src") {
            continue;
        }
        if let Some(href) = attribute(tag, "href") {
            candidates.push(href);
        }
    }
    candidates.extend(json_ld_images(html));

    let base = Url::parse(page_url).ok();
    let mut seen: Vec<String> = Vec::new();
    let mut result: Vec<String> = Vec::new();
    for raw in candidates {
        let absolute = match (&base, Url::parse(raw.trim())) {
            (_, Ok(absolute)) => absolute,
            (Some(base), Err(_)) => match base.join(raw.trim()) {
                Ok(absolute) => absolute,
                Err(_) => continue,
            },
            (None, Err(_)) => continue,
        };
        let text = absolute.to_string();
        if !text.starts_with("http://") && !text.starts_with("https://") {
            continue;
        }
        if seen.contains(&text) {
            continue;
        }
        seen.push(text.clone());
        result.push(text);
    }
    result
}

fn page_title(html: &str) -> Option<String> {
    let meta = meta_values(html);
    let title = meta
        .iter()
        .find(|(name, _)| name == "og:title")
        .or_else(|| meta.iter().find(|(name, _)| name == "twitter:title"))
        .map(|(_, value)| value.clone())
        .or_else(|| {
            let start = html
                .find("<title")
                .and_then(|pos| html[pos..].find('>').map(|off| pos + off + 1));
            let start = start?;
            let end = html[start..].find("</title>").map(|off| start + off)?;
            let text = html[start..end].trim();
            if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            }
        })?;
    let collapsed = title.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(collapsed.chars().take(300).collect())
}

fn parse_page(
    html: &str,
    page_url: &str,
    title_hint: Option<&str>,
) -> (Vec<String>, Option<String>) {
    let candidates = image_candidates(html, page_url);
    let title = page_title(html).or_else(|| title_hint.map(|value| value.to_string()));
    (candidates, title)
}

fn looks_html(content_type: &str, data: &[u8]) -> bool {
    content_type.contains("html")
        || data
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .is_some_and(|i| data[i] == b'<')
}

async fn download_image(config: &Config, url: &str, referer: &str) -> Option<Resolved> {
    let mut headers = image_headers();
    headers.push(("Referer".to_string(), referer.to_string()));
    let fetched = fetch(
        config,
        url,
        (config.link_max_image_mb * 1024 * 1024) as usize,
        &headers,
    )
    .await
    .ok()?;
    if !fetched.content_type.is_empty() && !fetched.content_type.starts_with("image/") {
        return None;
    }
    let info = media::inspect_image(config, &fetched.data).ok()?;
    Some(Resolved {
        data: fetched.data,
        media_type: info.mime,
        image_url: fetched.url,
        page_url: referer.to_string(),
        title: None,
    })
}

// --- X / Twitter ---------------------------------------------------------

fn tweet_reference(url: &str) -> Option<(String, Option<usize>)> {
    let caps = twitter_status_re().captures(url)?;
    let tweet_id = caps.get(1)?.as_str().to_string();
    let photo = twitter_photo_re()
        .captures(url)
        .and_then(|caps| caps.get(1))
        .and_then(|value| value.as_str().parse::<usize>().ok());
    Some((tweet_id, photo))
}

fn strip_urls(text: &str) -> String {
    let without = url_re().replace_all(text, "");
    without.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip_title(value: String) -> Option<String> {
    let clipped: String = value.chars().take(300).collect();
    if clipped.is_empty() {
        None
    } else {
        Some(clipped)
    }
}

async fn x_syndication_media(config: &Config, tweet_id: &str) -> (Vec<String>, Option<String>) {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.link_timeout))
        .build()
    {
        Ok(client) => client,
        Err(_) => return (Vec::new(), None),
    };
    let response = client
        .get(X_SYNDICATION_URL)
        .header("User-Agent", BROWSER_UA)
        .query(&[("id", tweet_id), ("lang", "en"), ("token", "memsave")])
        .send()
        .await
        .ok();
    let Some(response) = response else {
        return (Vec::new(), None);
    };
    if response.status().as_u16() != 200 {
        return (Vec::new(), None);
    }
    let Ok(data) = response.json::<Value>().await else {
        return (Vec::new(), None);
    };

    let mut urls: Vec<String> = Vec::new();
    if let Some(photos) = data.get("photos").and_then(|v| v.as_array()) {
        for item in photos {
            for key in ["url", "media_url_https"] {
                if let Some(value) = item.get(key).and_then(|v| v.as_str()) {
                    if value.starts_with("http://") || value.starts_with("https://") {
                        urls.push(value.to_string());
                    }
                }
            }
        }
    }
    if let Some(details) = data.get("mediaDetails").and_then(|v| v.as_array()) {
        for item in details {
            if item.get("type").and_then(|v| v.as_str()) != Some("photo") {
                continue;
            }
            if let Some(value) = item.get("media_url_https").and_then(|v| v.as_str()) {
                if value.starts_with("http://") || value.starts_with("https://") {
                    urls.push(value.to_string());
                }
            }
        }
    }
    let mut unique: Vec<String> = Vec::new();
    for url in urls {
        if !unique.contains(&url) {
            unique.push(url);
        }
    }

    let title = data.get("text").and_then(|v| v.as_str()).map(|text| {
        let cleaned = strip_urls(text);
        let with_user = match (
            cleaned.is_empty(),
            data.get("user")
                .and_then(|u| u.get("name"))
                .and_then(|v| v.as_str()),
        ) {
            (false, Some(name)) => format!("{name}: {cleaned}"),
            _ => cleaned,
        };
        clip_title(with_user)
    });
    let title = title.flatten();
    (unique, title)
}

async fn fxtwitter_media(config: &Config, tweet_id: &str) -> (Vec<String>, Option<String>) {
    if !config.x_fallback {
        return (Vec::new(), None);
    }
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.link_timeout))
        .build()
    {
        Ok(client) => client,
        Err(_) => return (Vec::new(), None),
    };
    let response = client
        .get(format!("{FX_TWITTER_URL}{tweet_id}"))
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
        .ok();
    let Some(response) = response else {
        return (Vec::new(), None);
    };
    if response.status().as_u16() != 200 {
        return (Vec::new(), None);
    }
    let Ok(data) = response.json::<Value>().await else {
        return (Vec::new(), None);
    };
    let Some(tweet) = data.get("tweet") else {
        return (Vec::new(), None);
    };
    let Some(media) = tweet.get("media") else {
        return (Vec::new(), None);
    };

    let mut urls: Vec<String> = Vec::new();
    if let Some(photos) = media.get("photos").and_then(|v| v.as_array()) {
        for item in photos {
            if let Some(url) = item.get("url").and_then(|v| v.as_str()) {
                urls.push(url.to_string());
            }
        }
    }
    if let Some(all) = media.get("all").and_then(|v| v.as_array()) {
        for item in all {
            if item.get("type").and_then(|v| v.as_str()) == Some("photo") {
                if let Some(url) = item.get("url").and_then(|v| v.as_str()) {
                    urls.push(url.to_string());
                }
            }
        }
    }
    let mut unique: Vec<String> = Vec::new();
    for url in urls {
        if (url.starts_with("http://") || url.starts_with("https://")) && !unique.contains(&url) {
            unique.push(url);
        }
    }

    let title = tweet.get("text").and_then(|v| v.as_str()).map(|text| {
        let cleaned = strip_urls(text);
        let with_author = match (
            cleaned.is_empty(),
            tweet
                .get("author")
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str()),
        ) {
            (false, Some(name)) => format!("{name}: {cleaned}"),
            _ => cleaned,
        };
        clip_title(with_author)
    });
    (unique, title.flatten())
}

async fn twitter_oembed(config: &Config, page_url: &str) -> Vec<String> {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(config.link_timeout))
        .build()
    {
        Ok(client) => client,
        Err(_) => return Vec::new(),
    };
    let response = client
        .get(TWITTER_OEMBED_URL)
        .header("User-Agent", BROWSER_UA)
        .query(&[("url", page_url), ("omit_script", "1")])
        .send()
        .await
        .ok();
    let Some(response) = response else {
        return Vec::new();
    };
    if response.status().as_u16() != 200 {
        return Vec::new();
    }
    let payload: Value = match response.json().await {
        Ok(payload) => payload,
        Err(_) => return Vec::new(),
    };
    let html = payload.get("html").and_then(|v| v.as_str()).unwrap_or("");
    let mut unique: Vec<String> = Vec::new();
    for matched in pic_twitter_re().find_iter(html) {
        let url = matched.as_str().to_string();
        if !unique.contains(&url) {
            unique.push(url);
        }
    }
    unique
}

async fn try_candidates(
    config: &Config,
    candidates: &[String],
    page_url: &str,
) -> Option<Resolved> {
    for candidate in candidates {
        if let Some(resolved) = download_image(config, candidate, page_url).await {
            return Some(resolved);
        }
    }
    None
}

/// Resolve a page (or a direct image URL) to its preview image.
pub async fn resolve(
    config: &Config,
    url: &str,
    title_hint: Option<&str>,
) -> Result<Resolved, NoImage> {
    let url = url.trim().to_string();
    if url.is_empty() {
        return Err(NoImage("empty link".to_string()));
    }

    if let Some((tweet_id, photo_index)) = tweet_reference(&url) {
        let (mut photos, mut tweet_title) = x_syndication_media(config, &tweet_id).await;
        if photos.is_empty() {
            let (fallback_photos, fallback_title) = fxtwitter_media(config, &tweet_id).await;
            photos = fallback_photos;
            if tweet_title.is_none() {
                tweet_title = fallback_title;
            }
        }
        if !photos.is_empty() {
            if let Some(index) = photo_index {
                if index >= 1 && index <= photos.len() {
                    let mut reordered = vec![photos[index - 1].clone()];
                    for (position, value) in photos.iter().enumerate() {
                        if position + 1 != index {
                            reordered.push(value.clone());
                        }
                    }
                    photos = reordered;
                }
            }
            for candidate in &photos {
                if let Some(resolved) = download_image(config, candidate, &url).await {
                    return Ok(Resolved {
                        data: resolved.data,
                        media_type: resolved.media_type,
                        image_url: resolved.image_url,
                        page_url: url,
                        title: tweet_title.or_else(|| title_hint.map(|value| value.to_string())),
                    });
                }
            }
        }
    }

    let page = match fetch(
        config,
        &url,
        config
            .link_max_html_bytes
            .max((config.link_max_image_mb * 1024 * 1024) as usize),
        &http_headers(config, BROWSER_UA),
    )
    .await
    {
        Ok(page) => page,
        Err(err) => return Err(NoImage(err.to_string())),
    };

    let html = looks_html(&page.content_type, &page.data);
    if page.content_type.starts_with("image/") || !html {
        match media::inspect_image(config, &page.data) {
            Ok(info) => {
                return Ok(Resolved {
                    data: page.data,
                    media_type: info.mime,
                    image_url: page.url.clone(),
                    page_url: page.url,
                    title: title_hint.map(|value| value.to_string()),
                })
            }
            Err(_) => {
                if !html {
                    return Err(NoImage("link is not a page or an image".to_string()));
                }
            }
        }
    }
    if !html {
        return Err(NoImage("link is not a page or an image".to_string()));
    }

    let html_text = String::from_utf8_lossy(&page.data);
    let (candidates, title) = parse_page(&html_text, &page.url, title_hint);
    if let Some(resolved) = try_candidates(config, &candidates, &page.url).await {
        return Ok(Resolved {
            data: resolved.data,
            media_type: resolved.media_type,
            image_url: resolved.image_url,
            page_url: page.url,
            title,
        });
    }

    // Some sites only serve previews to crawler user agents.
    let bot = fetch(
        config,
        &page.url,
        config.link_max_html_bytes,
        &http_headers(config, BOT_UA),
    )
    .await;
    if let Ok(bot_page) = bot {
        let bot_html = String::from_utf8_lossy(&bot_page.data);
        let (bot_candidates, bot_title) = parse_page(&bot_html, &bot_page.url, title.as_deref());
        if let Some(resolved) = try_candidates(config, &bot_candidates, &bot_page.url).await {
            return Ok(Resolved {
                data: resolved.data,
                media_type: resolved.media_type,
                image_url: resolved.image_url,
                page_url: bot_page.url,
                title: bot_title.or(title),
            });
        }
    }

    let host = Url::parse(&page.url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(|host| host.to_lowercase()))
        .unwrap_or_default();
    if matches!(
        host.as_str(),
        "x.com" | "www.x.com" | "twitter.com" | "www.twitter.com" | "mobile.twitter.com"
    ) {
        for candidate in twitter_oembed(config, &page.url).await {
            if let Some(resolved) = download_image(config, &candidate, &page.url).await {
                return Ok(Resolved {
                    data: resolved.data,
                    media_type: resolved.media_type,
                    image_url: resolved.image_url,
                    page_url: page.url,
                    title,
                });
            }
        }
    }

    Err(NoImage("no preview image found".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::with_data_dir;

    fn config() -> Config {
        with_data_dir(std::path::Path::new("."))
    }

    const HTML: &str = r#"
<!doctype html>
<html><head>
  <title>Preview page</title>
  <meta property="og:image" content="/img/cat.jpg">
  <meta name="twitter:image" content="https://cdn.example.com/dog.jpg">
  <link rel="image_src" href="/img/third.jpg">
  <script type="application/ld+json">{"image": {"url": "/img/ld.jpg"}}</script>
</head><body>Hello</body></html>
"#;

    #[test]
    fn extract_first_url_trims_punctuation() {
        assert_eq!(
            extract_first_url("look https://x.com/a/status/1, ok"),
            Some("https://x.com/a/status/1".to_string())
        );
        assert_eq!(extract_first_url("no link"), None);
    }

    #[test]
    fn image_candidates_order_and_absolute_urls() {
        let candidates = image_candidates(HTML, "https://example.com/post/1");
        assert_eq!(candidates[0], "https://example.com/img/cat.jpg");
        assert!(candidates.contains(&"https://cdn.example.com/dog.jpg".to_string()));
        assert!(candidates.contains(&"https://example.com/img/third.jpg".to_string()));
        assert!(candidates.contains(&"https://example.com/img/ld.jpg".to_string()));
    }

    #[test]
    fn tweet_reference_parses_photo_index() {
        assert_eq!(
            tweet_reference(
                "https://x.com/SanchoVoltov_V2/status/2118360223811613070/photo/2?a=1&s=19"
            ),
            Some(("2118360223811613070".to_string(), Some(2)))
        );
        assert_eq!(
            tweet_reference("https://twitter.com/user/status/12345"),
            Some(("12345".to_string(), None))
        );
        assert_eq!(tweet_reference("https://example.com/post/1"), None);
    }

    #[test]
    fn private_addresses_are_rejected() {
        assert!(assert_public_url("http://127.0.0.1/secret").is_err());
        assert!(assert_public_url("http://10.0.0.5/secret").is_err());
        assert!(assert_public_url("ftp://example.com/file").is_err());
        assert!(assert_public_url("http://localhost/x").is_err());
        assert!(assert_public_url("http://192.168.1.1/x").is_err());
        assert!(assert_public_url("http://[::1]/x").is_err());
        assert!(assert_public_url("http://example.com:8080/x").is_err());
    }

    #[test]
    fn public_url_is_accepted() {
        assert!(assert_public_url("https://example.com/post/1").is_ok());
    }

    #[test]
    fn page_title_prefers_og_then_title() {
        assert_eq!(page_title(HTML).as_deref(), Some("Preview page"));
    }

    #[test]
    fn looks_html_detects_content() {
        assert!(looks_html("text/html; charset=utf-8", b"  <!doctype html>"));
        assert!(!looks_html("image/jpeg", b"\xff\xd8\xff"));
    }

    #[test]
    fn strip_urls_removes_links() {
        assert_eq!(
            strip_urls("Высокая плотность тела https://t.co/IN5QcxLBqG"),
            "Высокая плотность тела"
        );
    }

    #[test]
    fn resolve_rejects_empty_link() {
        let config = config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = runtime.block_on(resolve(&config, "  ", None)).unwrap_err();
        assert_eq!(error.0, "empty link");
    }
}
