//! Safe content serving policy for repository files.
//!
//! Repository files are untrusted. Only an allowlist of passive media and text
//! types is served inline; everything else (HTML, SVG, scripts, unknown) is
//! forced to `attachment; application/octet-stream` so a committed file can
//! never execute in the viewer's origin.

use axum::http::{HeaderMap, HeaderName, HeaderValue, header};

use crate::error::ViewError;

/// How the viewer may present a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    Image,
    Video,
    Audio,
    Text,
    Model,
    None,
}

impl Preview {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Text => "text",
            Self::Model => "model",
            Self::None => "none",
        }
    }
}

/// Inline-safe MIME type and preview kind for a file name, if any.
pub fn classify(name: &str) -> (&'static str, Preview) {
    let extension = name
        .rsplit('/')
        .next()
        .and_then(|leaf| leaf.rsplit_once('.'))
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" => ("image/png", Preview::Image),
        "jpg" | "jpeg" => ("image/jpeg", Preview::Image),
        "gif" => ("image/gif", Preview::Image),
        "webp" => ("image/webp", Preview::Image),
        "avif" => ("image/avif", Preview::Image),
        "mp4" | "m4v" => ("video/mp4", Preview::Video),
        "webm" => ("video/webm", Preview::Video),
        "mov" => ("video/quicktime", Preview::Video),
        "mp3" => ("audio/mpeg", Preview::Audio),
        "wav" => ("audio/wav", Preview::Audio),
        "ogg" | "oga" => ("audio/ogg", Preview::Audio),
        "m4a" => ("audio/mp4", Preview::Audio),
        "flac" => ("audio/flac", Preview::Audio),
        "glb" => ("model/gltf-binary", Preview::Model),
        "gltf" => ("model/gltf+json", Preview::Model),
        "splat" | "ply" => ("application/octet-stream", Preview::Model),
        "txt" | "md" | "yaml" | "yml" | "toml" | "json" | "csv" | "log" | "rs" | "ts" | "tsx"
        | "js" | "jsx" | "py" | "sh" | "css" | "xml" | "srt" | "vtt" | "ini" | "cfg" => {
            ("text/plain; charset=utf-8", Preview::Text)
        }
        _ => ("application/octet-stream", Preview::None),
    }
}

/// Response headers for a file: inline only when the type is a passive
/// previewable one and `download` was not requested.
pub fn file_headers(name: &str, download: bool) -> HeaderMap {
    let (mime, preview) = classify(name);
    let inline = !download && preview != Preview::None;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    let disposition = if inline { "inline" } else { "attachment" };
    let safe_name = download_file_name(name);
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("{disposition}; filename=\"{safe_name}\""))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
    );
    headers
}

fn download_file_name(name: &str) -> String {
    let leaf = name.rsplit('/').next().unwrap_or("download");
    let cleaned: String = leaf
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned
    }
}

/// Validate a Lore content address (`<hash hex>-<context hex>`) taken from a
/// request before it is interpolated into an upstream URL.
pub fn validate_content_address(address: &str) -> Result<(), ViewError> {
    let valid = address.len() <= 256
        && address.matches('-').count() == 1
        && address
            .split('-')
            .all(|part| part.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
        && address
            .split('-')
            .next()
            .is_some_and(|hash| hash.len() == 64);
    if valid {
        Ok(())
    } else {
        Err(ViewError::BadRequest(
            "address must be <64 hex hash>-<hex context>".into(),
        ))
    }
}

/// Validate a repository name taken from a request.
pub fn validate_repo_name(name: &str) -> Result<(), ViewError> {
    let valid = !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.');
    if valid {
        Ok(())
    } else {
        Err(ViewError::BadRequest("invalid repository name".into()))
    }
}

/// Validate a repository-relative tree path. Rejects traversal and absolute
/// paths; the empty string denotes the repository root.
pub fn validate_tree_path(path: &str) -> Result<(), ViewError> {
    let valid = path.len() <= 1024
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|segment| segment != ".." && segment != ".");
    if valid || path.is_empty() {
        Ok(())
    } else {
        Err(ViewError::BadRequest("invalid path".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_content_types_are_never_inline() {
        for name in ["a.html", "a.svg", "a.htm", "a.exe", "noext", "a.xhtml"] {
            let headers = file_headers(name, false);
            assert_eq!(
                headers[header::CONTENT_TYPE],
                "application/octet-stream",
                "{name}"
            );
            assert!(
                headers[header::CONTENT_DISPOSITION]
                    .to_str()
                    .unwrap()
                    .starts_with("attachment"),
                "{name}"
            );
        }
    }

    #[test]
    fn passive_media_is_inline_unless_download_requested() {
        let inline = file_headers("dir/hero.PNG", false);
        assert_eq!(inline[header::CONTENT_TYPE], "image/png");
        assert!(
            inline[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("inline")
        );
        let download = file_headers("dir/hero.png", true);
        assert!(
            download[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("attachment")
        );
        assert_eq!(inline[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(inline[header::CACHE_CONTROL], "private, no-store");
    }

    #[test]
    fn file_names_cannot_inject_header_content() {
        let headers = file_headers("x/\"; evil=1\r\n.png", false);
        let value = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
        assert!(!value.contains('\r') && !value.contains("evil=1\""));
    }

    #[test]
    fn classifies_preview_kinds() {
        assert_eq!(classify("a.mp4").1, Preview::Video);
        assert_eq!(classify("a.wav").1, Preview::Audio);
        assert_eq!(classify("a.glb").1, Preview::Model);
        assert_eq!(classify("README.md").1, Preview::Text);
        assert_eq!(classify("a.bin").1, Preview::None);
        assert_eq!(Preview::Text.as_str(), "text");
    }

    #[test]
    fn address_validation() {
        let hash = "a".repeat(64);
        assert!(validate_content_address(&format!("{hash}-00ff")).is_ok());
        assert!(validate_content_address(&format!("{hash}-")).is_ok());
        assert!(validate_content_address(&format!("{hash}-../x")).is_err());
        assert!(validate_content_address("abc-def").is_err());
        assert!(validate_content_address(&hash).is_err());
        assert!(validate_content_address(&format!("{}-0", "A".repeat(64))).is_err());
    }

    #[test]
    fn path_and_repo_validation() {
        assert!(validate_tree_path("").is_ok());
        assert!(validate_tree_path("a/b.txt").is_ok());
        assert!(validate_tree_path("../etc").is_err());
        assert!(validate_tree_path("a/../b").is_err());
        assert!(validate_tree_path("/abs").is_err());
        assert!(validate_tree_path("a\\b").is_err());
        assert!(validate_repo_name("my-repo_1.x").is_ok());
        assert!(validate_repo_name("").is_err());
        assert!(validate_repo_name("../x").is_err());
        assert!(validate_repo_name(".hidden").is_err());
        assert!(validate_repo_name("a/b").is_err());
    }
}
