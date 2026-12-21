//! Turns paths into a form shown to people.

use std::path::{Path, PathBuf};

/// A path under the home directory becomes a string with the leading part shortened to `~`; any
/// other path stays absolute.
pub fn tilde_path(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// A path under `folder` becomes relative to `folder`; any other path, and any path when `folder`
/// is absent, stays as `path`.
pub fn relative_to_folder(folder: Option<&Path>, path: &Path) -> PathBuf {
    folder
        .and_then(|folder| path.strip_prefix(folder).ok())
        .unwrap_or(path)
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: Only paths under the home directory shrink to `~`; paths outside it, and any path
    // when there is no home, stay absolute.
    #[test]
    fn tilde_path_shortens_only_paths_under_home() {
        let home = Path::new("/home/u");
        let cases = [
            ("under home", "/home/u/a/b.rs", Some(home), "~/a/b.rs"),
            ("home itself", "/home/u", Some(home), "~"),
            (
                "same name prefix",
                "/home/uu/b.rs",
                Some(home),
                "/home/uu/b.rs",
            ),
            ("outside home", "/etc/b.rs", Some(home), "/etc/b.rs"),
            ("no home", "/etc/b.rs", None, "/etc/b.rs"),
        ];
        for (name, path, home, expected) in cases {
            // Act & Assert: The strings are as expected.
            assert_eq!(tilde_path(Path::new(path), home), expected, "{name}");
        }
    }

    // Summary: Only paths under the folder become relative to it; paths outside it, and any path
    // when there is no folder, stay as they are.
    #[test]
    fn relative_to_folder_strips_only_the_folder_prefix() {
        let folder = Path::new("/w/p");
        let cases = [
            ("under folder", "/w/p/a/b.rs", Some(folder), "a/b.rs"),
            ("same name prefix", "/w/pp/b.rs", Some(folder), "/w/pp/b.rs"),
            ("outside folder", "/etc/b.rs", Some(folder), "/etc/b.rs"),
            ("no folder", "/w/p/b.rs", None, "/w/p/b.rs"),
        ];
        for (name, path, folder, expected) in cases {
            // Act & Assert: The paths are as expected.
            assert_eq!(
                relative_to_folder(folder, Path::new(path)),
                PathBuf::from(expected),
                "{name}"
            );
        }
    }
}
