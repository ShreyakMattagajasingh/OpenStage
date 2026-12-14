//! File and id naming rules for imported models.

use std::path::{Component, Path, PathBuf};

const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// One path segment that is safe to create on Windows, macOS and Linux:
/// no separators, drive colons, wildcards or control characters; not `.`/`..`;
/// no trailing dot or space; not a reserved device name; at most 120 bytes.
pub fn is_safe_segment(s: &str) -> bool {
    if s.is_empty() || s == "." || s == ".." || s.len() > 120 {
        return false;
    }
    if s.ends_with('.') || s.ends_with(' ') || s.starts_with(' ') {
        return false;
    }
    if s.chars().any(|c| {
        c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return false;
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_lowercase();
    !RESERVED.contains(&stem.as_str())
}

/// Validate a relative path made of safe segments (separator `/`).
pub fn safe_relative_path(rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for seg in rel.split('/') {
        if !is_safe_segment(seg) {
            return None;
        }
        out.push(seg);
    }
    if out.components().all(|c| matches!(c, Component::Normal(_))) {
        Some(out)
    } else {
        None
    }
}

/// Lowercase ASCII slug for ids: `[a-z0-9_]`, collapsed, at most `max` bytes.
pub fn slug(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut last_us = true;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
        if out.len() >= max {
            break;
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        "model".to_string()
    } else {
        out
    }
}

/// A safe single file name derived from untrusted text: keeps letters, digits,
/// `.`, `_`, `-`; everything else becomes `_`. Never empty, never a reserved
/// name. The extension (if any) is kept lowercase.
pub fn sanitize_file_name(name: &str) -> String {
    let last = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let mut cleaned: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    cleaned = cleaned.trim_matches(|c| c == '.' || c == '_').to_string();
    if cleaned.len() > 80 {
        let ext = Path::new(&cleaned)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let keep = 80usize.saturating_sub(ext.len());
        cleaned.truncate(keep);
        cleaned.push_str(&ext);
    }
    if cleaned.is_empty() || !is_safe_segment(&cleaned) {
        return "model".to_string();
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments() {
        for ok in ["duck.glb", "My Model.bin", "tex_01.png", "ünï.png"] {
            assert!(is_safe_segment(ok), "{ok}");
        }
        for bad in [
            "", ".", "..", "a/b", "a\\b", "C:", "con", "NUL.txt", "x.", "x ", "a*b", "a\u{0}b",
            "a?b",
        ] {
            assert!(!is_safe_segment(bad), "{bad:?}");
        }
    }

    #[test]
    fn relative_paths() {
        assert_eq!(
            safe_relative_path("textures/a.png"),
            Some(PathBuf::from("textures").join("a.png"))
        );
        for bad in ["../a", "a/../b", "/abs", "a//b", "a/./b", "C:/x", "a\\b"] {
            assert!(safe_relative_path(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn sanitize_names() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("..\\..\\boot.glb"), "boot.glb");
        assert_eq!(
            sanitize_file_name("My Cool Duck!!.GLB"),
            "My_Cool_Duck__.GLB"
        );
        assert_eq!(sanitize_file_name("con.glb"), "model");
        assert_eq!(sanitize_file_name(""), "model");
        assert_eq!(sanitize_file_name("..."), "model");
        assert!(sanitize_file_name(&"a".repeat(500)).len() <= 80);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Rubber Duck (v2)", 40), "rubber_duck_v2");
        assert_eq!(slug("***", 40), "model");
        assert!(slug(&"ab ".repeat(50), 10).len() <= 10);
    }
}
