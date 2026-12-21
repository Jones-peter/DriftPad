//! Untrusted file and relative folder path sanitization (anti-traversal & OS reserved names).

use std::path::PathBuf;

/// Maximum total UTF-8 byte length of a relative transfer path.
pub const MAX_RELATIVE_PATH_BYTES: usize = 1024;
/// Maximum directory nesting depth for received folder transfers.
pub const MAX_RELATIVE_PATH_DEPTH: usize = 32;

const WINDOWS_RESERVED_STEMS: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    WINDOWS_RESERVED_STEMS
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
}

/// Validates a received single-segment file or directory name against path traversal and OS reserved names.
///
/// Returns `Some(name)` only when `input` is a safe single segment without directory separators,
/// traversal markers, drive colons, control characters, trailing dots/spaces, or Windows device names.
#[must_use]
pub fn sanitize_file_name(input: &str) -> Option<&str> {
    if input.is_empty() || input == "." || input == ".." {
        return None;
    }

    let has_forbidden = input.chars().any(|ch| {
        matches!(
            ch,
            '/' | '\\' | ':' | '\0' | '<' | '>' | '"' | '|' | '?' | '*'
        ) || ch.is_control()
    });
    if has_forbidden {
        return None;
    }

    if input.ends_with('.') || input.ends_with(' ') {
        return None;
    }

    if is_windows_reserved_name(input) {
        return None;
    }

    Some(input)
}

/// Validates a canonical `/`-separated relative transfer path (e.g. `"photos/2026/desk.png"`).
///
/// Rejects absolute paths, backslashes, drive colons, `..`, empty segments, excessive depth,
/// and reserved device names on every segment.
#[must_use]
pub fn sanitize_relative_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty()
        || raw.len() > MAX_RELATIVE_PATH_BYTES
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
        || raw.contains(':')
    {
        return None;
    }

    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for segment in raw.split('/') {
        depth += 1;
        if depth > MAX_RELATIVE_PATH_DEPTH {
            return None;
        }
        let clean = sanitize_file_name(segment)?;
        out.push(clean);
    }

    if depth == 0 { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{sanitize_file_name, sanitize_relative_path};

    #[test]
    fn rejects_path_traversal_and_reserved_names() {
        assert_eq!(sanitize_file_name(""), None);
        assert_eq!(sanitize_file_name("."), None);
        assert_eq!(sanitize_file_name(".."), None);
        assert_eq!(sanitize_file_name("../etc/passwd"), None);
        assert_eq!(sanitize_file_name("..\\evil.exe"), None);
        assert_eq!(sanitize_file_name("C:foo.txt"), None);
        assert_eq!(sanitize_file_name("dir/file.txt"), None);
        assert_eq!(sanitize_file_name("bad\0name.txt"), None);
        assert_eq!(sanitize_file_name("trailing."), None);
        assert_eq!(sanitize_file_name("CON"), None);
        assert_eq!(sanitize_file_name("nul.txt"), None);
        assert_eq!(sanitize_file_name("COM1.log"), None);
    }

    #[test]
    fn sanitizes_valid_relative_folder_paths_and_rejects_escapes() {
        assert_eq!(sanitize_relative_path("/etc/passwd"), None);
        assert_eq!(sanitize_relative_path("a/../b.txt"), None);
        assert_eq!(sanitize_relative_path("a\\b.txt"), None);
        assert_eq!(sanitize_relative_path("sub/NUL.txt"), None);
        assert_eq!(sanitize_relative_path("sub//double.txt"), None);

        let expected: PathBuf = ["project", "assets", "report-2026.pdf"].iter().collect();
        assert_eq!(
            sanitize_relative_path("project/assets/report-2026.pdf"),
            Some(expected)
        );
    }
}
