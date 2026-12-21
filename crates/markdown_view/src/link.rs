//! Decides how to open a link from its string. Does not touch GPUI.

use std::path::{Component, Path, PathBuf};

const EXTERNAL_SCHEMES: [&str; 3] = ["http", "https", "mailto"];
const LINE_ANCHOR_PREFIX: &str = "L";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    pub path: PathBuf,
    /// The line number (1-based).
    pub line: Option<u32>,
    pub anchor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Url(String),
    Anchor(String),
    Open(FileLink),
    Ignore,
}

pub(super) fn scheme(link: &str) -> Option<&str> {
    let (scheme, _) = link.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some(scheme)
}

pub(super) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |byte: u8| (byte as char).to_digit(16);
        let escaped = (bytes[at] == b'%' && at + 2 < bytes.len())
            .then(|| hex(bytes[at + 1]).zip(hex(bytes[at + 2])))
            .flatten();
        match escaped {
            Some((high, low)) => {
                decoded.push((high * 16 + low) as u8);
                at += 3;
            }
            None => {
                decoded.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

pub(super) fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push("..");
                }
            }
            other => normalized.push(other),
        }
    }
    normalized
}

/// For the forms `L10` and `L10-L20`, the first line number (1-based).
fn line_of(fragment: &str) -> Option<u32> {
    let range = fragment.strip_prefix(LINE_ANCHOR_PREFIX)?;
    let (first, rest) = match range.split_once('-') {
        Some((first, rest)) => (first, Some(rest)),
        None => (range, None),
    };
    let last_is_valid = rest.is_none_or(|rest| {
        rest.strip_prefix(LINE_ANCHOR_PREFIX)
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    });
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) || !last_is_valid {
        return None;
    }
    first.parse().ok().filter(|&line| line > 0)
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}

/// `directory` is the directory of the `.md` file that contains the link.
pub(super) fn resolve(link: &str, directory: &Path) -> Action {
    if let Some(scheme) = scheme(link) {
        return if EXTERNAL_SCHEMES
            .iter()
            .any(|external| scheme.eq_ignore_ascii_case(external))
        {
            Action::Url(link.to_owned())
        } else {
            Action::Ignore
        };
    }
    if let Some(anchor) = link.strip_prefix('#') {
        return Action::Anchor(percent_decode(anchor));
    }
    let (path, fragment) = match link.split_once('#') {
        Some((path, fragment)) => (path, Some(percent_decode(fragment))),
        None => (link, None),
    };
    let path = percent_decode(path);
    if path.is_empty() {
        return Action::Ignore;
    }
    let path = normalize(&directory.join(path));
    if !path.is_file() {
        return Action::Ignore;
    }
    let fragment = fragment.filter(|fragment| !fragment.is_empty());
    let line = fragment.as_deref().and_then(line_of);
    let anchor = fragment.filter(|_| line.is_none() && is_markdown(&path));
    Action::Open(FileLink { path, line, anchor })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn fixture() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/other.md"), "# x\n").unwrap();
        fs::write(dir.path().join("sub/code.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.path().join("sub/日本語 ファイル.md"), "# x\n").unwrap();
        fs::write(dir.path().join("top.md"), "# x\n").unwrap();
        dir
    }

    fn open(path: PathBuf, line: Option<u32>, anchor: Option<&str>) -> Action {
        Action::Open(FileLink {
            path,
            line,
            anchor: anchor.map(str::to_owned),
        })
    }

    // Summary: A link string gets the way of opening decided for each table row.
    #[test]
    fn links_resolve_as_the_table_says() {
        // Arrange: A directory with a subdirectory and files, and its `sub/` as the base directory.
        let dir = fixture();
        let root = dir.path();
        let base = root.join("sub");
        let cases = [
            (
                "outside URL (https)",
                "https://example.com/a?b=c#d",
                Action::Url("https://example.com/a?b=c#d".to_owned()),
            ),
            (
                "outside URL (http)",
                "http://example.com/",
                Action::Url("http://example.com/".to_owned()),
            ),
            (
                "mail",
                "mailto:a@example.com",
                Action::Url("mailto:a@example.com".to_owned()),
            ),
            (
                "javascript is not opened",
                "javascript:alert(1)",
                Action::Ignore,
            ),
            ("file is not opened", "file:///etc/passwd", Action::Ignore),
            (
                "an uppercase scheme is not opened either",
                "FILE:///etc/passwd",
                Action::Ignore,
            ),
            (
                "heading in the same document",
                "#section-1",
                Action::Anchor("section-1".to_owned()),
            ),
            (
                "encoded heading",
                "#%E8%A6%8B%E5%87%BA%E3%81%97",
                Action::Anchor("見出し".to_owned()),
            ),
            (
                "relative path",
                "other.md",
                open(base.join("other.md"), None, None),
            ),
            (
                "parent directory",
                "../top.md",
                open(root.join("top.md"), None, None),
            ),
            (
                "absolute path",
                &format!("{}/top.md", root.display()),
                open(root.join("top.md"), None, None),
            ),
            (
                "percent encoding",
                "%E6%97%A5%E6%9C%AC%E8%AA%9E%20%E3%83%95%E3%82%A1%E3%82%A4%E3%83%AB.md",
                open(base.join("日本語 ファイル.md"), None, None),
            ),
            (
                "line",
                "code.rs#L10",
                open(base.join("code.rs"), Some(10), None),
            ),
            (
                "line range",
                "code.rs#L10-L20",
                open(base.join("code.rs"), Some(10), None),
            ),
            (
                "md with a heading",
                "other.md#Section",
                open(base.join("other.md"), None, Some("Section")),
            ),
            (
                "md with an encoded heading",
                "other.md#%E8%A6%8B%E5%87%BA%E3%81%97",
                open(base.join("other.md"), None, Some("見出し")),
            ),
            (
                "line in md",
                "other.md#L3",
                open(base.join("other.md"), Some(3), None),
            ),
            (
                "a heading on a non-md file is dropped",
                "code.rs#intro",
                open(base.join("code.rs"), None, None),
            ),
            ("missing file", "missing.md", Action::Ignore),
            ("directory", "../sub", Action::Ignore),
            ("empty path", "?x", Action::Ignore),
        ];

        for (name, link, expected) in cases {
            // Act: Resolve it.
            let action = resolve(link, &base);

            // Assert: The way of opening is as in the table row.
            assert_eq!(action, expected, "{name}: {link}");
        }
    }

    // Summary: A line specification reads only the form `L` and digits (and `-L` and digits), and
    // does not read 0 or malformed ones.
    #[test]
    fn only_well_formed_line_anchors_are_lines() {
        // Act & Assert: Only those that match the form become lines.
        assert_eq!(line_of("L1"), Some(1));
        assert_eq!(line_of("L10-L20"), Some(10));
        assert_eq!(line_of("L10-20"), None);
        assert_eq!(line_of("L10-Lx"), None);
        assert_eq!(line_of("L10-L"), None);
        assert_eq!(line_of("L0"), None);
        assert_eq!(line_of("L"), None);
        assert_eq!(line_of("L10-"), None);
        assert_eq!(line_of("L1a"), None);
        assert_eq!(line_of("10"), None);
    }
}
