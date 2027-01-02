//! The saved layout of the windows (`session.json`): its types, reading, and atomic writing
//! (independent of GPUI).

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const SESSION_FILE: &str = "Library/Application Support/specula/session.json";
const TEMP_SUFFIX: &str = ".tmp";

pub fn session_path(home: &Path) -> PathBuf {
    home.join(SESSION_FILE)
}

/// The windows to bring back, from the frontmost to the backmost.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Session {
    pub windows: Vec<Window>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub folder: Option<PathBuf>,
    /// `None` when the display of the window was not known.
    pub bounds: Option<Bounds>,
    pub root: Node,
    /// The number of the focused pane, counted from the left of the tree.
    pub focused: usize,
}

/// Where a window was, in logical pixels from the top left of its display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    /// The UUID of the display.
    pub display: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// When set, the position and size are the ones the window returns to on leaving fullscreen.
    pub fullscreen: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Node {
    Split(Split),
    Pane(Pane),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Split {
    pub axis: Axis,
    pub ratios: Vec<f32>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Pane {
    /// Keeps the tabs that `keep` accepts. The selection stays on the selected tab, or else goes to
    /// the nearest one before it that stays, or else to the first.
    pub fn retain_tabs(&mut self, mut keep: impl FnMut(&Tab) -> bool) {
        let selected = self.active.min(self.tabs.len().saturating_sub(1));
        let mut position = 0;
        let mut kept = 0;
        let mut active = 0;
        self.tabs.retain(|tab| {
            let stays = keep(tab);
            if stays {
                if position <= selected {
                    active = kept;
                }
                kept += 1;
            }
            position += 1;
            stays
        });
        self.active = active;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tab {
    Terminal {
        cwd: PathBuf,
    },
    File(FileTab),
    /// A preview shown beside the file tab of `path` in the same window.
    SidePreview {
        path: PathBuf,
    },
    /// The architecture diagram of the folder of the window.
    Architecture {
        /// The shown diagram. `None` is the first one.
        scope: Option<Scope>,
        /// The shown directory, relative to the folder and empty for the folder itself. `None`
        /// is every directory.
        directory: Option<PathBuf>,
    },
}

/// A diagram of the architecture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Code,
    /// `None` is the diagram that names no environment.
    Environment(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileTab {
    pub path: PathBuf,
    /// Whether the next file opened in the pane that has no tab yet replaces this tab.
    pub preview: bool,
    /// What a Markdown tab shows. `None` for other files.
    pub showing: Option<Showing>,
    pub cursor: Cursor,
    /// The topmost line of the source (fractional, 0-based).
    pub top_line: f32,
    /// The source line at the top of the Markdown preview (fractional, 0-based). `None` for other
    /// files, and for a preview that has neither read its file nor been asked to scroll to a line.
    pub preview_top_line: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Showing {
    Preview,
    Source,
}

/// A 0-based line and the byte position within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cursor {
    pub line: usize,
    pub byte: usize,
}

#[derive(Serialize)]
struct FileOut<'a> {
    version: u32,
    windows: &'a [Window],
}

#[derive(Deserialize)]
struct FileIn {
    windows: Vec<Window>,
}

#[derive(Debug)]
pub enum ReadError {
    Io(io::Error),
    Parse(String),
    Version(Option<u64>),
    Shape(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Io(error) => write!(f, "cannot read: {error}"),
            ReadError::Parse(error) => write!(f, "not valid JSON: {error}"),
            ReadError::Version(Some(version)) => write!(f, "unsupported version {version}"),
            ReadError::Version(None) => write!(f, "no version"),
            ReadError::Shape(error) => write!(f, "unexpected shape: {error}"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Reads the session at `path`.
pub fn read(path: &Path) -> Result<Session, ReadError> {
    let text = fs::read_to_string(path).map_err(ReadError::Io)?;
    parse(&text)
}

fn parse(text: &str) -> Result<Session, ReadError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| ReadError::Parse(error.to_string()))?;
    let version = value.get("version").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(VERSION)) {
        return Err(ReadError::Version(version));
    }
    let file: FileIn =
        serde_json::from_value(value).map_err(|error| ReadError::Shape(error.to_string()))?;
    Ok(Session {
        windows: file.windows,
    })
}

/// Writes `session` to `path`: the content goes to a temporary file next to it first, and then
/// replaces `path`, so a reader never sees half of it.
pub fn write(path: &Path, session: &Session) -> io::Result<()> {
    let text = serde_json::to_string_pretty(&FileOut {
        version: VERSION,
        windows: &session.windows,
    })
    .map_err(io::Error::other)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    type ErrorCheck = fn(&ReadError) -> bool;

    fn pane(cwds: &[&str], active: usize) -> Node {
        Node::Pane(Pane {
            tabs: cwds
                .iter()
                .map(|cwd| Tab::Terminal { cwd: cwd.into() })
                .collect(),
            active,
        })
    }

    fn sample() -> Session {
        Session {
            windows: vec![
                Window {
                    folder: Some("/repo".into()),
                    bounds: None,
                    root: Node::Split(Split {
                        axis: Axis::Horizontal,
                        ratios: vec![0.25, 0.75],
                        children: vec![
                            pane(&["/repo/crates"], 0),
                            Node::Split(Split {
                                axis: Axis::Vertical,
                                ratios: vec![0.5, 0.5],
                                children: vec![pane(&["/a", "/b"], 1), pane(&["/c"], 0)],
                            }),
                        ],
                    }),
                    focused: 2,
                },
                Window {
                    folder: None,
                    bounds: None,
                    root: pane(&["/"], 0),
                    focused: 0,
                },
            ],
        }
    }

    // Summary: A written session reads back equal, and the file has the documented shape.
    #[test]
    fn a_written_session_reads_back_equal() {
        // Arrange: A temporary directory that does not hold the parent directory of the file yet.
        let dir = tempfile::tempdir().unwrap();
        let path = session_path(dir.path());

        // Act: Write the sample, then read it.
        write(&path, &sample()).unwrap();
        let read_back = read(&path).unwrap();

        // Assert: Both are equal, and the first window starts with the documented keys.
        assert_eq!(read_back, sample());
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["windows"][0]["root"]["split"]["axis"], "horizontal");
        assert_eq!(
            value["windows"][0]["root"]["split"]["children"][0]["pane"]["tabs"][0]["terminal"]["cwd"],
            "/repo/crates"
        );
        assert_eq!(value["windows"][1]["folder"], serde_json::Value::Null);
    }

    // Summary: A session with file tabs and a side preview reads back equal, and the file has the
    // documented shape.
    #[test]
    fn a_session_with_file_tabs_reads_back_equal() {
        // Arrange: A pane with a Markdown file tab showing its preview, a preview tab of another
        // file, a side preview, and a Markdown file tab showing its source.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let session = Session {
            windows: vec![Window {
                folder: None,
                bounds: None,
                root: Node::Pane(Pane {
                    tabs: vec![
                        Tab::File(FileTab {
                            path: "/p/README.md".into(),
                            preview: false,
                            showing: Some(Showing::Preview),
                            cursor: Cursor { line: 12, byte: 4 },
                            top_line: 3.5,
                            preview_top_line: Some(8.25),
                        }),
                        Tab::File(FileTab {
                            path: "/p/a.rs".into(),
                            preview: true,
                            showing: None,
                            cursor: Cursor::default(),
                            top_line: 0.0,
                            preview_top_line: None,
                        }),
                        Tab::SidePreview {
                            path: "/p/README.md".into(),
                        },
                        Tab::File(FileTab {
                            path: "/p/NOTES.md".into(),
                            preview: false,
                            showing: Some(Showing::Source),
                            cursor: Cursor::default(),
                            top_line: 0.0,
                            preview_top_line: Some(0.0),
                        }),
                    ],
                    active: 1,
                }),
                focused: 0,
            }],
        };

        // Act: Write it, then read it.
        write(&path, &session).unwrap();
        let read_back = read(&path).unwrap();

        // Assert: Both are equal, and the tabs have the documented keys.
        assert_eq!(read_back, session);
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let tabs = &value["windows"][0]["root"]["pane"]["tabs"];
        assert_eq!(
            tabs,
            &serde_json::json!([
                {"file": {
                    "path": "/p/README.md",
                    "preview": false,
                    "showing": "preview",
                    "cursor": {"line": 12, "byte": 4},
                    "top_line": 3.5,
                    "preview_top_line": 8.25
                }},
                {"file": {
                    "path": "/p/a.rs",
                    "preview": true,
                    "showing": null,
                    "cursor": {"line": 0, "byte": 0},
                    "top_line": 0.0,
                    "preview_top_line": null
                }},
                {"side_preview": {"path": "/p/README.md"}},
                {"file": {
                    "path": "/p/NOTES.md",
                    "preview": false,
                    "showing": "source",
                    "cursor": {"line": 0, "byte": 0},
                    "top_line": 0.0,
                    "preview_top_line": 0.0
                }}
            ])
        );
    }

    // Summary: A diagram tab reads back equal, and the file has the expected shape.
    #[test]
    fn a_session_with_a_diagram_reads_back_equal() {
        // Arrange: A pane with diagrams of each kind of scope, and one of the defaults.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let session = Session {
            windows: vec![Window {
                folder: Some("/p".into()),
                bounds: None,
                root: Node::Pane(Pane {
                    tabs: vec![
                        Tab::Architecture {
                            scope: Some(Scope::Environment(Some("dev".into()))),
                            directory: Some("data".into()),
                        },
                        Tab::Architecture {
                            scope: Some(Scope::Environment(None)),
                            directory: None,
                        },
                        Tab::Architecture {
                            scope: Some(Scope::Code),
                            directory: None,
                        },
                        Tab::Architecture {
                            scope: None,
                            directory: None,
                        },
                    ],
                    active: 0,
                }),
                focused: 0,
            }],
        };

        // Act: Write it, then read it.
        write(&path, &session).unwrap();
        let read_back = read(&path).unwrap();

        // Assert: The sessions are equal, and the tabs have the expected keys.
        assert_eq!(read_back, session);
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            value["windows"][0]["root"]["pane"]["tabs"],
            serde_json::json!([
                {"architecture": {"scope": {"environment": "dev"}, "directory": "data"}},
                {"architecture": {"scope": {"environment": null}, "directory": null}},
                {"architecture": {"scope": "code", "directory": null}},
                {"architecture": {"scope": null, "directory": null}}
            ])
        );
    }

    // Summary: A session written without any diagram tab is read.
    #[test]
    fn a_session_without_diagrams_still_reads() {
        // Arrange: The text of a session with a terminal and a side preview.
        let text = r#"{"version": 1, "windows": [{"folder": "/p", "bounds": null, "focused": 0,
            "root": {"pane": {"active": 1, "tabs": [
                {"terminal": {"cwd": "/p"}},
                {"side_preview": {"path": "/p/README.md"}}
            ]}}}]}"#;

        // Act: Parse it.
        let session = parse(text).unwrap();

        // Assert: The tabs are read.
        assert_eq!(
            session.windows[0].root,
            Node::Pane(Pane {
                tabs: vec![
                    Tab::Terminal { cwd: "/p".into() },
                    Tab::SidePreview {
                        path: "/p/README.md".into()
                    },
                ],
                active: 1,
            })
        );
    }

    // Summary: A session with the bounds of a window is written as the expected JSON and reads
    // back equal.
    #[test]
    fn a_session_with_window_bounds_reads_back_equal() {
        // Arrange: A window with bounds, a window without, and the whole text of their file.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let window = |bounds| Window {
            folder: None,
            bounds,
            root: Node::Pane(Pane {
                tabs: Vec::new(),
                active: 0,
            }),
            focused: 0,
        };
        let session = Session {
            windows: vec![
                window(Some(Bounds {
                    display: "6F1A0C52-2B7E-4D0C-9E8A-3B1D2C4E5F60".into(),
                    x: 120.0,
                    y: 64.0,
                    width: 1280.0,
                    height: 820.5,
                    fullscreen: true,
                })),
                window(None),
            ],
        };
        let text = r#"{
  "version": 1,
  "windows": [
    {
      "folder": null,
      "bounds": {
        "display": "6F1A0C52-2B7E-4D0C-9E8A-3B1D2C4E5F60",
        "x": 120.0,
        "y": 64.0,
        "width": 1280.0,
        "height": 820.5,
        "fullscreen": true
      },
      "root": {
        "pane": {
          "tabs": [],
          "active": 0
        }
      },
      "focused": 0
    },
    {
      "folder": null,
      "bounds": null,
      "root": {
        "pane": {
          "tabs": [],
          "active": 0
        }
      },
      "focused": 0
    }
  ]
}"#;

        // Act: Write the session, then read the literal text.
        write(&path, &session).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        let read_back = parse(text).unwrap();

        // Assert: The file is the literal text, and the text reads as the session.
        assert_eq!(written, text);
        assert_eq!(read_back, session);
    }

    // Summary: Input that is not a session of this version is refused with the matching error.
    #[test]
    fn broken_input_is_a_read_error() {
        // Arrange: Inputs that are not JSON, have another version or none, and have the wrong
        // shape.
        let cases: [(&str, ErrorCheck); 5] = [
            ("{ not json", |e| matches!(e, ReadError::Parse(_))),
            ("", |e| matches!(e, ReadError::Parse(_))),
            (r#"{"version": 2, "windows": []}"#, |e| {
                matches!(e, ReadError::Version(Some(2)))
            }),
            (r#"{"windows": []}"#, |e| {
                matches!(e, ReadError::Version(None))
            }),
            (r#"{"version": 1, "windows": "none"}"#, |e| {
                matches!(e, ReadError::Shape(_))
            }),
        ];

        for (text, expected) in cases {
            // Act: Parse the input.
            let error = parse(text).unwrap_err();

            // Assert: The error is the expected kind.
            assert!(expected(&error), "{text:?} gave {error}");
        }
    }

    // Summary: Reading a file that does not exist is an I/O error.
    #[test]
    fn a_missing_file_is_an_io_error() {
        // Arrange: A path that does not exist.
        let dir = tempfile::tempdir().unwrap();

        // Act: Read it.
        let error = read(&dir.path().join("none.json")).unwrap_err();

        // Assert: The error is an I/O error.
        assert!(matches!(error, ReadError::Io(_)));
    }

    // Summary: Writing replaces the previous content and leaves no temporary file.
    #[test]
    fn writing_replaces_the_file_and_leaves_no_temporary_file() {
        // Arrange: A file that already holds another session.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        write(&path, &Session::default()).unwrap();

        // Act: Write the sample over it.
        write(&path, &sample()).unwrap();

        // Assert: The directory holds only the file, with the new content.
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("session.json")]);
        assert_eq!(read(&path).unwrap(), sample());
    }

    // Summary: A failed write leaves no temporary file.
    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        // Arrange: A destination that is a directory, so the rename fails.
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("session.json");
        fs::create_dir(&blocked).unwrap();

        // Act: Write to the directory.
        let result = write(&blocked, &sample());

        // Assert: The write failed and the directory holds only the blocker.
        assert!(result.is_err());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("session.json")]);
    }

    // Summary: A write that cannot make its temporary file keeps the old content of the file.
    #[test]
    fn a_write_that_cannot_make_the_temporary_file_keeps_the_old_content() {
        // Arrange: A written session, and a directory where the temporary file would go.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        write(&path, &Session::default()).unwrap();
        let before = fs::read_to_string(&path).unwrap();
        fs::create_dir(dir.path().join("session.json.tmp")).unwrap();

        // Act: Write another session.
        let result = write(&path, &sample());

        // Assert: The write failed and the file is as it was.
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    // Summary: The session path lies under the given home.
    #[test]
    fn the_session_path_is_under_the_home() {
        // Act & Assert: The path is the fixed place under the home.
        assert_eq!(
            session_path(Path::new("/h")),
            PathBuf::from("/h/Library/Application Support/specula/session.json")
        );
    }
}
