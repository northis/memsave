//! Version, commit and release metadata used by `/api/version` and the header.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_REPO_URL: &str = "https://github.com/northis/memsave";

/// Values baked in at build time, else read from git.
pub fn commit() -> Option<String> {
    if let Ok(value) = std::env::var("MEMSAVE_COMMIT") {
        if !value.trim().is_empty() {
            return Some(value.trim().to_string());
        }
    }
    head_commit()
}

fn run_git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn git_dir() -> Option<PathBuf> {
    let dot_git = Path::new(".git");
    if dot_git.is_dir() {
        return Some(dot_git.to_path_buf());
    }
    if dot_git.is_file() {
        let text = std::fs::read_to_string(dot_git).ok()?;
        if let Some(rest) = text.trim().strip_prefix("gitdir:") {
            let path = PathBuf::from(rest.trim());
            let path = if path.is_absolute() {
                path
            } else {
                Path::new(".").join(path)
            };
            if path.is_dir() {
                return Some(path);
            }
        }
    }
    None
}

fn read_ref(git_dir: &Path, reference: &str) -> Option<String> {
    let path = git_dir.join(reference);
    if path.is_file() {
        return std::fs::read_to_string(&path)
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
    }
    let packed = git_dir.join("packed-refs");
    let text = std::fs::read_to_string(packed).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((hash, name)) = line.split_once(' ') {
            if name == reference {
                return Some(hash.to_string());
            }
        }
    }
    None
}

pub fn head_commit() -> Option<String> {
    if let Some(commit) = run_git(&["rev-parse", "HEAD"]) {
        return Some(commit);
    }
    let git_dir = git_dir()?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        read_ref(&git_dir, reference.trim())
    } else if head.is_empty() {
        None
    } else {
        Some(head.to_string())
    }
}

pub fn commit_date(commit: Option<&str>) -> Option<String> {
    let commit = commit?;
    if let Ok(override_value) = std::env::var("MEMSAVE_COMMIT_DATE") {
        if !override_value.is_empty() {
            return Some(override_value);
        }
    }
    run_git(&["show", "-s", "--format=%cI", commit])
}

/// Normalize a git remote to an https URL.
pub fn normalize_repo_url(url: Option<&str>) -> String {
    let Some(url) = url else {
        return DEFAULT_REPO_URL.to_string();
    };
    let mut value = url.trim().to_string();
    if let Some(rest) = value.clone().strip_prefix("git@") {
        if let Some((host, path)) = rest.split_once(':') {
            value = format!("https://{host}/{path}");
        }
    } else if let Some(rest) = value.clone().strip_prefix("ssh://") {
        let rest = match rest.split_once('/') {
            Some((authority, tail)) => match authority.split_once('@') {
                Some((_, host)) => format!("{host}/{tail}"),
                None => format!("{authority}/{tail}"),
            },
            None => rest.to_string(),
        };
        value = format!("https://{rest}");
    }
    value = value
        .trim_end_matches(".git")
        .trim_end_matches('/')
        .to_string();
    if value.starts_with("https://") {
        return value;
    }
    if let Some(rest) = value.strip_prefix("http://") {
        return format!("https://{rest}");
    }
    DEFAULT_REPO_URL.to_string()
}

pub fn repo_url() -> String {
    if let Ok(override_value) = std::env::var("MEMSAVE_REPO_URL") {
        if !override_value.is_empty() {
            return normalize_repo_url(Some(&override_value));
        }
    }
    normalize_repo_url(run_git(&["remote", "get-url", "origin"]).as_deref())
}

pub fn dirty() -> bool {
    run_git(&["status", "--porcelain"]).is_some()
}

/// The payload of `/api/version`.
pub fn build_info() -> Value {
    let commit = commit();
    let short = commit
        .as_ref()
        .map(|value| value.chars().take(7).collect::<String>());
    let repo = repo_url();
    let tag = format!("v{VERSION}");
    json!({
        "version": VERSION,
        "commit": commit,
        "short": short,
        "commit_url": commit.as_ref().map(|value| format!("{repo}/commit/{value}")),
        "commit_date": commit_date(commit.as_deref()),
        "dirty": if commit.is_some() { dirty() } else { false },
        "repo_url": repo,
        "tag": tag,
        "tag_url": format!("{repo}/releases/tag/{tag}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_info_shape() {
        let info = build_info();
        assert_eq!(info["version"], VERSION);
        assert_eq!(info["tag"], format!("v{VERSION}"));
        assert!(info["tag_url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/releases/tag/v{VERSION}")));
    }

    #[test]
    fn repo_url_normalization() {
        assert_eq!(
            normalize_repo_url(Some("git@github.com:northis/memsave.git")),
            "https://github.com/northis/memsave"
        );
        assert_eq!(
            normalize_repo_url(Some("ssh://git@github.com/northis/memsave.git")),
            "https://github.com/northis/memsave"
        );
        assert!(normalize_repo_url(None).starts_with("https://"));
    }
}
