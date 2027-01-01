//! File-system operations for originals, display copies and thumbnails.

use crate::config::Config;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Hex SHA-256 of the bytes.
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// A name that cannot escape its directory.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.contains('\\') && name != "." && name != ".."
}

pub fn image_path(config: &Config, name: &str) -> Result<PathBuf, String> {
    if !safe_name(name) {
        return Err("unsafe image name".to_string());
    }
    Ok(config.images_dir.join(name))
}

pub fn thumb_path(config: &Config, name: &str) -> Result<PathBuf, String> {
    if !safe_name(name) {
        return Err("unsafe thumb name".to_string());
    }
    Ok(config.thumbs_dir.join(name))
}

/// Write through a `.part` file and rename, so a reader never sees half a file.
pub fn write_bytes_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_file_name(format!(
        "{}.part",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    std::fs::write(&temp, data)?;
    std::fs::rename(&temp, path)
}

/// Store the original bytes under `{sha}.{extension}`; existing files are kept.
pub fn save_original(
    config: &Config,
    data: &[u8],
    sha: &str,
    extension: &str,
) -> std::io::Result<(PathBuf, String)> {
    let name = format!("{sha}.{extension}");
    let path = config.images_dir.join(&name);
    if !path.exists() {
        write_bytes_atomic(&path, data)?;
    }
    Ok((path, name))
}

/// Best-effort removal of the files that belong to an image row.
pub fn remove_image_files(
    config: &Config,
    display_name: Option<&str>,
    original_name: Option<&str>,
    thumb_name: Option<&str>,
) {
    for (directory, name) in [
        (&config.images_dir, display_name),
        (&config.images_dir, original_name),
        (&config.thumbs_dir, thumb_name),
    ] {
        let Some(name) = name else { continue };
        let path = directory.join(name);
        if path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha_is_hex_and_stable() {
        assert_eq!(sha256_bytes(b"abc").len(), 64);
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn safe_name_rejects_traversal() {
        assert!(safe_name("a.jpg"));
        assert!(!safe_name(""));
        assert!(!safe_name("../x"));
        assert!(!safe_name("a/b"));
        assert!(!safe_name(".."));
    }

    #[test]
    fn save_original_keeps_existing_and_writes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::with_data_dir(dir.path());
        config.ensure_dirs().unwrap();
        let (path, name) = save_original(&config, b"one", "abc", "jpg").unwrap();
        assert_eq!(name, "abc.jpg");
        assert_eq!(std::fs::read(&path).unwrap(), b"one");
        let (same, _) = save_original(&config, b"two", "abc", "jpg").unwrap();
        assert_eq!(std::fs::read(&same).unwrap(), b"one");
        assert!(!config.images_dir.join("abc.jpg.part").exists());
    }
}
