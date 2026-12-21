//! File transfer policy controls and untrusted filename sanitization.

/// Direction policy for clipboard or file transfers between paired devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferPolicyDirection {
    /// Transfers disabled completely.
    Off,
    /// Only outgoing transfers are permitted.
    SendOnly,
    /// Only incoming transfers are permitted.
    ReceiveOnly,
    /// Transfers allowed in both directions.
    Bidirectional,
}

/// Validates a received single-segment file name against path traversal and OS reserved characters.
///
/// Returns `Some(name)` only when `input` is a safe single file name without directory separators,
/// traversal markers, drive letters, or control characters.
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

    Some(input)
}

#[cfg(test)]
mod tests {
    use super::{TransferPolicyDirection, sanitize_file_name};

    #[test]
    fn rejects_path_traversal_and_unsafe_names() {
        assert_eq!(sanitize_file_name(""), None);
        assert_eq!(sanitize_file_name("."), None);
        assert_eq!(sanitize_file_name(".."), None);
        assert_eq!(sanitize_file_name("../etc/passwd"), None);
        assert_eq!(sanitize_file_name("..\\evil.exe"), None);
        assert_eq!(sanitize_file_name("C:foo.txt"), None);
        assert_eq!(sanitize_file_name("dir/file.txt"), None);
        assert_eq!(sanitize_file_name("bad\0name.txt"), None);
        assert_eq!(sanitize_file_name("trailing."), None);
    }

    #[test]
    fn accepts_valid_utf8_file_names() {
        assert_eq!(
            sanitize_file_name("report-2026.pdf"),
            Some("report-2026.pdf")
        );
        assert_eq!(sanitize_file_name("简历.docx"), Some("简历.docx"));
        assert_ne!(
            TransferPolicyDirection::Off,
            TransferPolicyDirection::Bidirectional
        );
    }
}
