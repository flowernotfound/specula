use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use async_channel::Sender;

use project::Position;

use crate::args::Target;
use crate::command::COMMAND_ENV;
use crate::exit_after::EXIT_AFTER_ENV;
use crate::perf_env::{LAUNCH_NS_ENV, PERF_LOG_ENV};

const STANDALONE_ENVS: [&str; 4] = [COMMAND_ENV, EXIT_AFTER_ENV, PERF_LOG_ENV, LAUNCH_NS_ENV];
const SOCKET_DIR_MODE: u32 = 0o700;
const MAX_LINE_BYTES: u64 = 8192;
const LOCK_FILE_NAME: &str = "specula.lock";
const FIELD_SEPARATOR: u8 = b'\t';
const FOLDER_MARK: &[u8] = b"D";
const FILE_MARK: &[u8] = b"F";
const ACKNOWLEDGED: &[u8] = b"ok";
const CONNECT_ATTEMPTS: usize = 5;
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

pub enum Role {
    Handoff(UnixStream),
    Listener(UnixListener),
}

fn runs_standalone(is_set: impl Fn(&str) -> bool) -> bool {
    STANDALONE_ENVS.into_iter().any(is_set)
}

pub fn default_socket_path(home: &Path) -> PathBuf {
    home.join("Library/Application Support/specula/specula.sock")
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(SOCKET_DIR_MODE)
        .create(dir)
}

fn remove_stale_socket(socket_path: &Path) -> io::Result<()> {
    match fs::remove_file(socket_path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn connect_or_bind(socket_path: &Path) -> io::Result<Role> {
    for _ in 0..CONNECT_ATTEMPTS {
        match UnixStream::connect(socket_path) {
            Ok(stream) => return Ok(Role::Handoff(stream)),
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                remove_stale_socket(socket_path)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        match UnixListener::bind(socket_path) {
            Ok(listener) => return Ok(Role::Listener(listener)),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "could neither connect to a running Specula nor create a listener",
    ))
}

fn connect_or_listen(socket_path: &Path) -> io::Result<Role> {
    let dir = socket_path.parent().unwrap_or(Path::new("."));
    create_private_dir(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE_NAME))?;
    lock.lock()?;
    connect_or_bind(socket_path)
}

/// When the environment variables say to run standalone, returns `None` without touching the socket
/// or the lock file.
pub fn role_for_launch(
    is_set: impl Fn(&str) -> bool,
    socket_path: &Path,
) -> io::Result<Option<Role>> {
    if runs_standalone(is_set) {
        return Ok(None);
    }
    connect_or_listen(socket_path).map(Some)
}

pub fn retry_may_help(error: &io::Error) -> bool {
    !matches!(
        error.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
    )
}

fn read_line(stream: &UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(stream.take(MAX_LINE_BYTES)).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the connection closed before a full line was read",
        ));
    }
    Ok(line)
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn encode(target: Option<&Target>) -> io::Result<Vec<u8>> {
    let (mark, path, position) = match target {
        None => return Ok(Vec::new()),
        Some(Target::Folder(path)) => (FOLDER_MARK, path, None),
        Some(Target::File { path, position }) => (FILE_MARK, path, *position),
    };
    let path = path.as_os_str().as_bytes();
    if path.contains(&b'\n') || path.contains(&FIELD_SEPARATOR) {
        return Err(invalid_input(
            "a path that contains a newline or a tab cannot be handed off",
        ));
    }
    let mut fields: Vec<Vec<u8>> = vec![mark.to_vec(), path.to_vec()];
    if let Some(position) = position {
        fields.push(position.line.to_string().into_bytes());
        if let Some(column) = position.column {
            fields.push(column.to_string().into_bytes());
        }
    }
    Ok(fields.join(&FIELD_SEPARATOR))
}

fn parse_position(fields: &[&[u8]]) -> Option<Option<Position>> {
    let number = |field: &[u8]| {
        std::str::from_utf8(field)
            .ok()?
            .parse::<u32>()
            .ok()
            .filter(|&number| number >= 1)
    };
    match fields {
        [] => Some(None),
        [line] => Some(Some(Position {
            line: number(line)?,
            column: None,
        })),
        [line, column] => Some(Some(Position {
            line: number(line)?,
            column: Some(number(column)?),
        })),
        _ => None,
    }
}

/// A path that is not a normalized absolute-path folder or file, and a malformed line, give `None`.
/// An empty line gives `Some(None)`.
fn decode(line: &[u8]) -> Option<Option<Target>> {
    if line.is_empty() {
        return Some(None);
    }
    let fields: Vec<&[u8]> = line.split(|&byte| byte == FIELD_SEPARATOR).collect();
    let [mark, path, position @ ..] = fields.as_slice() else {
        return None;
    };
    let path = PathBuf::from(OsString::from_vec(path.to_vec()));
    if path.canonicalize().ok().as_deref() != Some(path.as_path()) {
        return None;
    }
    if *mark == FOLDER_MARK && position.is_empty() && path.is_dir() {
        Some(Some(Target::Folder(path)))
    } else if *mark == FILE_MARK && path.is_file() {
        Some(Some(Target::File {
            path,
            position: parse_position(position)?,
        }))
    } else {
        None
    }
}

/// Passing 0 as `timeout` makes std return `InvalidInput`.
pub fn hand_off(
    mut stream: UnixStream,
    target: Option<&Target>,
    timeout: Duration,
) -> io::Result<()> {
    let line = encode(target)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(&line)?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    if read_line(&stream)? == ACKNOWLEDGED {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the running Specula sent an unexpected reply",
        ))
    }
}

fn read_request(stream: &UnixStream) -> io::Result<Vec<u8>> {
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    read_line(stream)
}

fn acknowledge(mut stream: &UnixStream) -> io::Result<()> {
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    stream.write_all(ACKNOWLEDGED)?;
    stream.write_all(b"\n")
}

pub fn serve(listener: UnixListener, requests: Sender<Option<Target>>) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let received = stream.and_then(|stream| {
                let line = read_request(&stream)?;
                Ok((stream, line))
            });
            let (stream, line) = match received {
                Ok(received) => received,
                Err(error) => {
                    log::warn!("failed to read a handoff from another launch: {error}");
                    continue;
                }
            };
            let Some(target) = decode(&line) else {
                log::warn!(
                    "discarded a handoff from another launch that is neither an absolute folder path nor a file path: {}",
                    String::from_utf8_lossy(&line)
                );
                continue;
            };
            if requests.send_blocking(target).is_err() {
                return;
            }
            if let Err(error) = acknowledge(&stream) {
                log::warn!("failed to send the acknowledgement to another launch: {error}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use async_channel::Receiver;
    use tempfile::TempDir;

    use super::*;

    const SHORT_TIMEOUT: Duration = Duration::from_millis(200);

    fn socket_in(dir: &TempDir) -> PathBuf {
        dir.path().join("specula.sock")
    }

    fn leave_stale_socket(path: &Path) {
        let status = std::process::Command::new("python3")
            .args([
                "-I",
                "-c",
                "import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])",
            ])
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn serving(dir: &TempDir) -> Receiver<Option<Target>> {
        let Role::Listener(listener) = connect_or_listen(&socket_in(dir)).unwrap() else {
            panic!("this launch should have become the listener");
        };
        let (sender, receiver) = async_channel::unbounded();
        serve(listener, sender);
        receiver
    }

    fn next_request(requests: &Receiver<Option<Target>>) -> Option<Target> {
        let mut request = None;
        test_wait::assert_eventually("the handoff did not arrive", || {
            request = requests.try_recv().ok();
            request.is_some()
        });
        request.unwrap()
    }

    fn hand_off_to(dir: &TempDir, target: Option<&Target>) -> io::Result<()> {
        let Role::Handoff(stream) = connect_or_listen(&socket_in(dir)).unwrap() else {
            panic!("this launch should have become the hand-off side");
        };
        hand_off(stream, target, REPLY_TIMEOUT)
    }

    // Summary: When no listener exists, this process becomes the listener.
    #[test]
    fn listens_when_nobody_is_listening() {
        // Arrange: Use an empty temporary folder as the socket folder.
        let dir = tempfile::tempdir().unwrap();

        // Act: Call `connect_or_listen` on the socket folder.
        let role = connect_or_listen(&socket_in(&dir)).unwrap();

        // Assert: It becomes the listening side.
        assert!(matches!(role, Role::Listener(_)));
    }

    // Summary: When a listener exists, this process becomes the handing-off side.
    #[test]
    fn hands_off_when_somebody_is_listening() {
        // Arrange: Create a listener first.
        let dir = tempfile::tempdir().unwrap();
        let _listener = connect_or_listen(&socket_in(&dir)).unwrap();

        // Act: Call `connect_or_listen` once more.
        let role = connect_or_listen(&socket_in(&dir)).unwrap();

        // Assert: It becomes the handing-off side.
        assert!(matches!(role, Role::Handoff(_)));
    }

    // Summary: A stale socket file with no peer is removed and the process listens.
    #[test]
    fn stale_socket_file_is_replaced() {
        // Arrange: Close the listener and leave only the socket file.
        let dir = tempfile::tempdir().unwrap();
        leave_stale_socket(&socket_in(&dir));
        assert!(socket_in(&dir).exists());

        // Act: Call `connect_or_listen`.
        let role = connect_or_listen(&socket_in(&dir)).unwrap();

        // Assert: It becomes the listening side.
        assert!(matches!(role, Role::Listener(_)));

        // Act: Call `connect_or_listen` once more.
        let second = connect_or_listen(&socket_in(&dir)).unwrap();

        // Assert: It connects as the handing-off side to the recreated listener.
        assert!(matches!(second, Role::Handoff(_)));
    }

    // Summary: When an environment variable is set, neither the socket nor the lock file is
    // touched.
    #[test]
    fn standalone_env_leaves_socket_dir_untouched() {
        // Arrange: Use a folder inside a not-yet-existing folder as the socket folder.
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("specula").join("specula.sock");

        // Act: Call `role_for_launch` with one of the environment variables set.
        let role = role_for_launch(|name| name == COMMAND_ENV, &socket).unwrap();

        // Assert: There is no role and the socket folder is not created either.
        assert!(role.is_none());
        assert!(!dir.path().join("specula").exists());
    }

    // Summary: When no environment variable is set, the process listens on the socket or hands off.
    #[test]
    fn no_env_connects_or_listens() {
        // Arrange: Use an empty temporary folder as the socket folder.
        let dir = tempfile::tempdir().unwrap();

        // Act: Call `role_for_launch` with no environment variable set.
        let role = role_for_launch(|_| false, &socket_in(&dir)).unwrap();

        // Assert: It becomes the listening side.
        assert!(matches!(role, Some(Role::Listener(_))));
    }

    // Summary: Removing a stale socket file does not error even when the file does not exist.
    #[test]
    fn removing_missing_stale_socket_is_ok() {
        // Arrange: Prepare a temporary folder with no files.
        let dir = tempfile::tempdir().unwrap();

        // Act & Assert: Removing a nonexistent socket does not error.
        assert!(remove_stale_socket(&socket_in(&dir)).is_ok());
    }

    fn file_in(dir: &TempDir, name: &str) -> PathBuf {
        let path = dir.path().canonicalize().unwrap().join(name);
        fs::write(&path, "x\n").unwrap();
        path
    }

    fn file(path: &Path, position: Option<Position>) -> Target {
        Target::File {
            path: path.to_path_buf(),
            position,
        }
    }

    // Summary: A path that is not an absolute-path folder is discarded on the receiving side.
    #[test]
    fn invalid_folders_are_dropped() {
        // Arrange: Create a listener, and prepare a relative path, a nonexistent path, a file, and
        // a valid folder.
        let dir = tempfile::tempdir().unwrap();
        let requests = serving(&dir);
        let valid = dir.path().canonicalize().unwrap();
        let a_file = file_in(&dir, "plain.txt");

        assert!(Path::new("src").is_dir());
        for invalid in [
            Path::new("relative/dir"),
            Path::new("src"),
            &valid.join("missing"),
            a_file.as_path(),
        ] {
            // Act: Pass the invalid path as a folder.
            let result = hand_off_to(&dir, Some(&Target::Folder(invalid.to_path_buf())));

            // Assert: The handing-off side gets an error.
            assert!(result.is_err(), "{invalid:?}");
        }

        // Act: Pass the valid folder.
        hand_off_to(&dir, Some(&Target::Folder(valid.clone()))).unwrap();

        // Assert: The first one to arrive is the valid folder, and the invalid paths do not arrive.
        assert_eq!(next_request(&requests), Some(Target::Folder(valid)));
    }

    // Summary: A file reaches the receiving side as is, with no position, with a line, or with a
    // line and a column.
    #[test]
    fn handed_off_file_arrives_with_its_position() {
        // Arrange: Create a listener and prepare a file whose name contains a space and Japanese.
        let dir = tempfile::tempdir().unwrap();
        let requests = serving(&dir);
        let path = file_in(&dir, "a b 日本語.rs");
        let positions = [
            None,
            Some(Position {
                line: 42,
                column: None,
            }),
            Some(Position {
                line: 42,
                column: Some(7),
            }),
        ];

        for position in positions {
            // Act: Pass the file.
            hand_off_to(&dir, Some(&file(&path, position))).unwrap();

            // Assert: The same path and position reach the receiving side.
            assert_eq!(next_request(&requests), Some(file(&path, position)));
        }
    }

    // Summary: A path that is not an absolute-path file, and a position that is not an integer of
    // at least 1, are discarded on the receiving side.
    #[test]
    fn invalid_files_are_dropped() {
        // Arrange: Create a listener and prepare a file and a folder.
        let dir = tempfile::tempdir().unwrap();
        let requests = serving(&dir);
        let valid = file_in(&dir, "a.rs");
        let folder = dir.path().canonicalize().unwrap();
        let zero = Some(Position {
            line: 0,
            column: None,
        });
        let zero_column = Some(Position {
            line: 3,
            column: Some(0),
        });

        assert!(Path::new("Cargo.toml").is_file());
        for invalid in [
            file(Path::new("relative.rs"), None),
            file(Path::new("Cargo.toml"), None),
            file(&folder.join("missing.rs"), None),
            file(&folder, None),
            file(&valid, zero),
            file(&valid, zero_column),
        ] {
            // Act: Pass the invalid file.
            let result = hand_off_to(&dir, Some(&invalid));

            // Assert: The handing-off side gets an error.
            assert!(result.is_err(), "{invalid:?}");
        }

        // Act: Pass the valid file.
        hand_off_to(&dir, Some(&file(&valid, None))).unwrap();

        // Assert: The first one to arrive is the valid file, and the invalid ones do not arrive.
        assert_eq!(next_request(&requests), Some(file(&valid, None)));
    }

    // Summary: A line without a kind marker and a malformed line are discarded on the receiving
    // side.
    #[test]
    fn malformed_lines_are_dropped() {
        // Arrange: Prepare a file and a folder.
        let dir = tempfile::tempdir().unwrap();
        let path = file_in(&dir, "a.rs");
        let folder = dir.path().canonicalize().unwrap();
        let path = path.to_str().unwrap();
        let folder = folder.to_str().unwrap();

        // Act & Assert: A line with no marker, an unknown marker, a position attached to a folder,
        // too many fields, a non-numeric position, and a line of only a marker are discarded.
        for line in [
            path.to_owned(),
            format!("X\t{path}"),
            format!("D\t{folder}\t3"),
            format!("F\t{path}\t1\t2\t3"),
            format!("F\t{path}\tx"),
            "F".to_owned(),
        ] {
            assert_eq!(decode(line.as_bytes()), None, "{line:?}");
        }

        // Act & Assert: An empty line is accepted as no folder.
        assert_eq!(decode(b""), Some(None));
    }

    // Summary: Even when a stale socket remains and launches happen simultaneously, exactly one
    // listener results.
    #[test]
    fn concurrent_launches_with_stale_socket_make_one_listener() {
        const LAUNCHES: usize = 8;

        // Arrange: Leave a stale socket file and create a barrier that lines up the launches.
        let dir = tempfile::tempdir().unwrap();
        leave_stale_socket(&socket_in(&dir));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(LAUNCHES));

        // Act: Call `connect_or_listen` from several threads lined up by the barrier.
        let socket = socket_in(&dir);
        let launches: Vec<_> = (0..LAUNCHES)
            .map(|_| {
                let barrier = barrier.clone();
                let socket = socket.clone();
                thread::spawn(move || {
                    barrier.wait();
                    connect_or_listen(&socket).unwrap()
                })
            })
            .collect();
        let roles: Vec<Role> = launches.into_iter().map(|t| t.join().unwrap()).collect();

        // Assert: Only one is the listening side and the rest are the handing-off side.
        let listeners = roles
            .iter()
            .filter(|role| matches!(role, Role::Listener(_)))
            .count();
        assert_eq!(listeners, 1);
    }

    // Summary: If the socket folder does not exist, it is created with permissions usable only by
    // the user.
    #[test]
    fn socket_dir_is_created_private() {
        // Arrange: Use a folder inside a not-yet-existing folder as the socket folder.
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("specula").join("specula.sock");

        // Act: Call `connect_or_listen`.
        let _role = connect_or_listen(&socket).unwrap();

        // Assert: The folder's permissions are those usable only by the user.
        let mode = fs::metadata(socket.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, SOCKET_DIR_MODE);
    }

    // Summary: A passed path can be read as is on the receiving side.
    #[test]
    fn handed_off_folder_is_received_as_is() {
        // Arrange: Create a listener and prepare a folder whose path contains a space and Japanese.
        let dir = tempfile::tempdir().unwrap();
        let requests = serving(&dir);
        let folder = dir
            .path()
            .canonicalize()
            .unwrap()
            .join("a b")
            .join("日本語");
        fs::create_dir_all(&folder).unwrap();

        // Act: Pass that path.
        hand_off_to(&dir, Some(&Target::Folder(folder.clone()))).unwrap();

        // Assert: The same path reaches the receiving side.
        assert_eq!(next_request(&requests), Some(Target::Folder(folder)));
    }

    // Summary: Handing off with no folder also means no folder on the receiving side.
    #[test]
    fn handed_off_no_folder_is_received_as_none() {
        // Arrange: Create a listener.
        let dir = tempfile::tempdir().unwrap();
        let requests = serving(&dir);

        // Act: Hand off with no folder.
        hand_off_to(&dir, None).unwrap();

        // Assert: `None` reaches the receiving side, not an empty path.
        assert_eq!(next_request(&requests), None);
    }

    // Summary: When no reply comes, the handing-off side gets an error.
    #[test]
    fn missing_reply_is_error() {
        // Arrange: Create a listener that accepts a connection but does not reply.
        let dir = tempfile::tempdir().unwrap();
        let silent = UnixListener::bind(socket_in(&dir)).unwrap();
        let stream = UnixStream::connect(socket_in(&dir)).unwrap();
        let _accepted = silent.accept().unwrap();

        // Act: Hand off with a short wait.
        let result = hand_off(
            stream,
            Some(&Target::Folder(PathBuf::from("/tmp"))),
            SHORT_TIMEOUT,
        );

        // Assert: It is an error.
        assert!(result.is_err());
    }

    // Summary: A path containing a newline or a tab is an error.
    #[test]
    fn path_with_newline_or_tab_is_error() {
        // Arrange: Create a listener.
        let dir = tempfile::tempdir().unwrap();
        let _requests = serving(&dir);

        for path in ["/tmp/a\nb", "/tmp/a\tb"] {
            // Act: Pass a path containing a newline or a tab, as a folder and as a file.
            let as_folder = hand_off_to(&dir, Some(&Target::Folder(PathBuf::from(path))));
            let as_file = hand_off_to(&dir, Some(&file(Path::new(path), None)));

            // Assert: Both are errors.
            assert!(as_folder.is_err() && as_file.is_err(), "{path:?}");
        }
    }

    // Summary: An existing file and folder whose names contain a tab are errors on the sending
    // side.
    #[test]
    fn existing_path_with_tab_is_refused_by_the_sender() {
        // Arrange: Create a listener and prepare a file and a folder whose names contain a tab.
        let dir = tempfile::tempdir().unwrap();
        let _requests = serving(&dir);
        let base = dir.path().canonicalize().unwrap();
        let tabbed_file = base.join("a\tb.rs");
        let tabbed_folder = base.join("c\td");
        fs::write(&tabbed_file, "x\n").unwrap();
        fs::create_dir(&tabbed_folder).unwrap();

        // Act: Pass each of them.
        let as_file = hand_off_to(&dir, Some(&file(&tabbed_file, None)));
        let as_folder = hand_off_to(&dir, Some(&Target::Folder(tabbed_folder)));

        // Assert: Both give `InvalidInput` on the sending side, not a refusal by the receiving
        // side.
        assert_eq!(as_file.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(as_folder.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }

    // Summary: A path that contains `..` or symbolic links and is not normalized is discarded on
    // the receiving side.
    #[test]
    fn non_canonical_paths_are_dropped() {
        // Arrange: Prepare a real folder and file, and a symbolic link to that folder.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("real/sub")).unwrap();
        fs::write(base.join("real/a.rs"), "x\n").unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("link")).unwrap();
        let line = |mark: &str, path: &Path| format!("{mark}\t{}", path.display());

        // Act & Assert: The real path is accepted, and paths that contain `..` or go through a
        // symbolic link are discarded.
        assert!(decode(line("F", &base.join("real/a.rs")).as_bytes()).is_some());
        assert!(decode(line("D", &base.join("real/sub")).as_bytes()).is_some());
        for invalid in [
            line("F", &base.join("real/sub/../a.rs")),
            line("F", &base.join("link/a.rs")),
            line("D", &base.join("real/sub/..")),
            line("D", &base.join("link")),
        ] {
            assert_eq!(decode(invalid.as_bytes()), None, "{invalid:?}");
        }
    }

    // Summary: When any of the measurement or test environment variables is set, the process runs
    // standalone.
    #[test]
    fn any_measurement_env_means_standalone() {
        for name in STANDALONE_ENVS {
            // Act: Check with only that environment variable set.
            let standalone = runs_standalone(|candidate| candidate == name);

            // Assert: It runs standalone.
            assert!(standalone, "{name}");
        }
    }

    // Summary: When none of the environment variables is set, it does not run standalone.
    #[test]
    fn no_env_means_not_standalone() {
        // Act & Assert: With nothing set, it does not become standalone.
        assert!(!runs_standalone(|_| false));
    }

    // Summary: The hand-off errors are written in English.
    #[test]
    fn hand_off_errors_are_in_english() {
        // Arrange: Create a connected pair whose peer already sent an unexpected reply, and one
        // whose peer closed without replying.
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.write_all(b"nope\n").unwrap();
        let (closed, closed_peer) = UnixStream::pair().unwrap();
        drop(closed_peer);

        // Act: Hand off, and encode a path that cannot be sent.
        let unexpected = hand_off(stream, None, SHORT_TIMEOUT).unwrap_err();
        let eof = read_line(&closed).unwrap_err();
        let refused = encode(Some(&Target::Folder(PathBuf::from("/tmp/a\nb")))).unwrap_err();

        // Assert: Each message is the English sentence.
        assert_eq!(
            unexpected.to_string(),
            "the running Specula sent an unexpected reply"
        );
        assert_eq!(
            eof.to_string(),
            "the connection closed before a full line was read"
        );
        assert_eq!(
            refused.to_string(),
            "a path that contains a newline or a tab cannot be handed off"
        );
    }
}
