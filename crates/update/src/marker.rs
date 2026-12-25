//! The marker (`updated.json`) that an install leaves for the next launch, which reads it to tell
//! the user which version they were updated to.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde_json::Value;

const MARKER_FILE: &str = "Library/Application Support/specula/updated.json";
const TEMP_SUFFIX: &str = ".tmp";

/// What was installed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Updated {
    pub version: String,
    pub notes_url: String,
}

pub fn updated_marker_path(home: &Path) -> PathBuf {
    home.join(MARKER_FILE)
}

/// Writes `updated` to `path`, making its directory: the content goes to a temporary file next to
/// it first, and then replaces `path`, so a reader never sees half of it.
pub fn write_updated_marker(path: &Path, updated: &Updated) -> io::Result<()> {
    let text = format!(
        r#"{{"version":{},"notes_url":{}}}"#,
        Value::from(updated.version.as_str()),
        Value::from(updated.notes_url.as_str()),
    );
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(TEMP_SUFFIX);
    let temp = PathBuf::from(temp);
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// Reads the marker at `path`. Content that is not a marker is an error of the kind `InvalidData`.
pub fn read_updated_marker(path: &Path) -> io::Result<Updated> {
    let value: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
    let field = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("it has no \"{name}\" string"),
                )
            })
    };
    Ok(Updated {
        version: field("version")?,
        notes_url: field("notes_url")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Updated {
        Updated {
            version: "1.2.3".to_owned(),
            notes_url: "https://example.test/\"notes\"".to_owned(),
        }
    }

    // Summary: A written marker is read back as it was, its directory is made, and no temporary
    // file is left.
    #[test]
    fn a_written_marker_is_read_back() {
        // Arrange: A home without the directory of the marker.
        let home = tempfile::tempdir().unwrap();
        let path = updated_marker_path(home.path());

        // Act: Write the marker.
        write_updated_marker(&path, &sample()).unwrap();

        // Assert: It reads back, and it is the only file in its directory.
        assert_eq!(read_updated_marker(&path).unwrap(), sample());
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["updated.json"]);
    }

    // Summary: A missing marker is reported as not found, and content that is not a marker as an
    // error of another kind.
    #[test]
    fn a_missing_marker_and_a_broken_one_are_different_errors() {
        // Arrange: A directory.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("updated.json");

        // Act & Assert: No file.
        let error = read_updated_marker(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);

        // Act & Assert: Text that is cut off, and JSON without the fields as strings.
        for text in [
            "",
            r#"{"version":"1.2.3""#,
            r#"{"version":"1.2.3"}"#,
            r#"{"version":1,"notes_url":"https://example.test/"}"#,
        ] {
            fs::write(&path, text).unwrap();
            let error = read_updated_marker(&path).unwrap_err();
            assert_ne!(error.kind(), io::ErrorKind::NotFound, "{text}");
        }
    }
}
