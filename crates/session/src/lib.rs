//! Connects the PTY, the Terminal, and the reader and writer threads, turning the child process's
//! output into screen text.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ghostty_vt::{DefaultColors, Terminal};
use pty::{Child, Pty};

pub use pty::{Command, ExitStatus};

const READ_BUFFER_SIZE: usize = 8192;
const SCROLLBACK_LIMIT_BYTES: usize = 10_000_000;
const RESIZE_COALESCE_PERIOD: Duration = Duration::from_millis(25);

struct GridSize {
    cols: u16,
    rows: u16,
    cell_width_px: u32,
    cell_height_px: u32,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Terminal(ghostty_vt::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "PTY I/O failed: {error}"),
            Error::Terminal(error) => write!(f, "terminal operation failed: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Error {
        Error::Io(error)
    }
}

impl From<ghostty_vt::Error> for Error {
    fn from(error: ghostty_vt::Error) -> Error {
        Error::Terminal(error)
    }
}

pub struct Session {
    terminal: Arc<Mutex<Terminal>>,
    input: Sender<Vec<u8>>,
    child: Arc<Mutex<Option<Child>>>,
    resizes: Sender<GridSize>,
    reader: JoinHandle<()>,
}

impl Session {
    /// `on_update` is called each time the reader thread updates the Terminal, and when it finishes
    /// reading the PTY. It is called with the Terminal lock released. It is also called after a
    /// size set by `resize` has been applied. When the reader thread ends, `on_update` is dropped.
    pub fn spawn(
        command: &Command,
        colors: &DefaultColors,
        cols: u16,
        rows: u16,
        on_update: impl Fn() + Send + Sync + 'static,
    ) -> Result<Session, Error> {
        let Pty {
            reader,
            writer,
            child,
        } = Pty::spawn(command, cols, rows)?;
        let (input, queue) = mpsc::channel();

        let mut terminal = Terminal::new(cols, rows, colors)?;
        terminal.set_scrollback_limit(SCROLLBACK_LIMIT_BYTES)?;
        let reply_input = input.clone();
        terminal.set_pty_responder(Box::new(move |reply| {
            let _ = reply_input.send(reply.to_vec());
        }))?;
        let terminal = Arc::new(Mutex::new(terminal));
        let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(on_update);
        let resize_notifier = Arc::downgrade(&on_update);

        thread::Builder::new()
            .name("session-writer".into())
            .spawn(move || write_queued(writer, &queue))?;
        let reader = thread::Builder::new()
            .name("session-reader".into())
            .spawn({
                let terminal = Arc::clone(&terminal);
                move || feed_terminal(reader, &terminal, &*on_update)
            })?;

        let child = Arc::new(Mutex::new(Some(child)));
        let (resizes, pending_resizes) = mpsc::channel();
        thread::Builder::new()
            .name("session-resizer".into())
            .spawn({
                let terminal = Arc::clone(&terminal);
                let child = Arc::clone(&child);
                move || {
                    apply_coalesced_resizes(
                        &pending_resizes,
                        (cols, rows),
                        &terminal,
                        &child,
                        &resize_notifier,
                    );
                }
            })?;

        Ok(Session {
            terminal,
            input,
            child,
            resizes,
            reader,
        })
    }

    /// Queues the input for writing to the PTY and returns immediately.
    /// Returns `Err` when the writer thread has ended because a write to the PTY failed.
    pub fn write_input(&self, bytes: &[u8]) -> Result<(), Error> {
        self.input.send(bytes.to_vec()).map_err(|_| {
            Error::Io(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the PTY writer thread has ended",
            ))
        })
    }

    pub fn with_terminal<R>(&self, f: impl FnOnce(&Terminal) -> R) -> R {
        f(&lock_ignoring_poison(&self.terminal))
    }

    /// Call only short work from `f`.
    pub fn with_terminal_mut<R>(&self, f: impl FnOnce(&mut Terminal) -> R) -> R {
        f(&mut lock_ignoring_poison(&self.terminal))
    }

    /// The size is queued and the call returns immediately. After `RESIZE_COALESCE_PERIOD` from the
    /// first change, the last size in that window is applied to the child's PTY and the Terminal
    /// together. Returns `Err` and queues nothing when the column count or row count is 0. Does
    /// nothing when the column and row counts equal the last applied values, even if the pixel
    /// counts differ.
    pub fn resize(
        &self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> Result<(), Error> {
        if cols == 0 || rows == 0 {
            return Err(Error::Terminal(ghostty_vt::Error::InvalidValue));
        }
        let _ = self.resizes.send(GridSize {
            cols,
            rows,
            cell_width_px,
            cell_height_px,
        });
        Ok(())
    }

    pub fn try_exit_status(&self) -> Result<Option<ExitStatus>, Error> {
        let mut child = lock_ignoring_poison(&self.child);
        Ok(match child.as_mut() {
            Some(child) => child.try_wait()?,
            None => None,
        })
    }

    pub fn has_foreground_job(&self) -> bool {
        lock_ignoring_poison(&self.child)
            .as_ref()
            .is_some_and(Child::has_foreground_job)
    }

    pub fn foreground_job_name(&self) -> Option<String> {
        lock_ignoring_poison(&self.child)
            .as_ref()
            .and_then(Child::foreground_job_name)
    }

    pub fn is_reader_finished(&self) -> bool {
        self.reader.is_finished()
    }
}

fn apply_coalesced_resizes(
    pending: &Receiver<GridSize>,
    mut applied: (u16, u16),
    terminal: &Mutex<Terminal>,
    child: &Mutex<Option<Child>>,
    resize_notifier: &Weak<dyn Fn() + Send + Sync>,
) {
    while let Ok(mut latest) = pending.recv() {
        let deadline = Instant::now() + RESIZE_COALESCE_PERIOD;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match pending.recv_timeout(left) {
                Ok(next) => latest = next,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if (latest.cols, latest.rows) == applied {
            continue;
        }
        let terminal_resized = {
            let mut terminal = lock_ignoring_poison(terminal);
            let child_resized = match lock_ignoring_poison(child).as_ref() {
                Some(child) => child
                    .resize(
                        latest.cols,
                        latest.rows,
                        total_pixels(latest.cols, latest.cell_width_px),
                        total_pixels(latest.rows, latest.cell_height_px),
                    )
                    .map_err(|error| log::warn!("failed to resize the PTY: {error}"))
                    .is_ok(),
                None => true,
            };
            let terminal_resized = terminal
                .resize(
                    latest.cols,
                    latest.rows,
                    latest.cell_width_px,
                    latest.cell_height_px,
                )
                .map_err(|error| log::warn!("failed to resize the Terminal: {error:?}"))
                .is_ok();
            if child_resized && terminal_resized {
                applied = (latest.cols, latest.rows);
            }
            terminal_resized
        };
        if terminal_resized && let Some(on_update) = resize_notifier.upgrade() {
            on_update();
        }
    }
}

fn total_pixels(cells: u16, cell_px: u32) -> u16 {
    u16::try_from(u32::from(cells).saturating_mul(cell_px)).unwrap_or(u16::MAX)
}

fn write_queued(mut writer: Box<dyn Write + Send>, queue: &Receiver<Vec<u8>>) {
    for bytes in queue {
        if writer
            .write_all(&bytes)
            .and_then(|()| writer.flush())
            .is_err()
        {
            return;
        }
    }
}

fn feed_terminal(
    mut reader: Box<dyn Read + Send>,
    terminal: &Mutex<Terminal>,
    on_update: &dyn Fn(),
) {
    let mut buffer = [0u8; READ_BUFFER_SIZE];
    loop {
        match reader.read(&mut buffer) {
            Ok(len) if len > 0 => {
                lock_ignoring_poison(terminal).write(&buffer[..len]);
                on_update();
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Ok(_) | Err(_) => {
                on_update();
                return;
            }
        }
    }
}

fn lock_ignoring_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn reap_in_background(mut child: Child) {
    let _ = thread::Builder::new()
        .name("session-reaper".into())
        .spawn(move || {
            let _ = child.kill();
            let _ = child.wait();
        });
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(child) = lock_ignoring_poison(&self.child).take() {
            reap_in_background(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{OnceLock, Weak};
    use std::time::{Duration, Instant};

    use ghostty_vt::Rgb;
    use test_wait::wait_until;

    use super::*;

    const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
    const TEST_COLORS: DefaultColors = DefaultColors {
        foreground: Rgb {
            r: 255,
            g: 255,
            b: 255,
        },
        background: BLACK,
        ansi: [BLACK; 16],
    };

    const HANG_LIMIT: Duration = Duration::from_secs(test_wait::TIMEOUT.as_secs() + 5);
    const DROP_LIMIT: Duration = Duration::from_millis(150);
    const GRANDCHILD_LIFETIME_SECS: u64 = 30;

    const _: () = assert!(HANG_LIMIT.as_millis() > test_wait::TIMEOUT.as_millis());
    const _: () = assert!(GRANDCHILD_LIFETIME_SECS > test_wait::TIMEOUT.as_secs());

    fn screen_text(session: &Session) -> String {
        session
            .with_terminal(|terminal| terminal.plain_text())
            .unwrap()
    }

    fn wait_for_text(session: &Session, needle: &str) -> bool {
        wait_until(|| screen_text(session).contains(needle))
    }

    struct ChunkedReader {
        bytes: Vec<u8>,
        chunk_size: usize,
    }

    impl Read for ChunkedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let len = self.chunk_size.min(self.bytes.len()).min(buffer.len());
            buffer[..len].copy_from_slice(&self.bytes[..len]);
            self.bytes.drain(..len);
            Ok(len)
        }
    }

    fn sh(script: &str) -> Command {
        Command::new("/bin/sh").arg("-c").arg(script)
    }

    // Summary: The Terminal of a spawned Session keeps scrollback up to about the limit and
    // accumulates no more than that.
    #[test]
    fn spawned_terminal_stops_scrollback_at_limit() {
        const LINES: usize = 60_000;
        // Brackets the row count that remains at 10MB (about 14,000 rows); 5MB (about 6,700 rows)
        // and 20MB (about 28,000 rows) fall outside.
        const MIN_ROWS: usize = 10_000;
        const MAX_ROWS: usize = 18_000;

        // Arrange: Prepare a command that prints LINES rows of 79 characters and exits.
        let line = "x".repeat(79);
        let command = sh(&format!("yes {line} | head -n {LINES}; echo done-marker"));

        // Act: Start the Session, wait for the output to finish, and read the memory usage.
        let session = Session::spawn(&command, &TEST_COLORS, 80, 24, || {}).unwrap();
        assert!(wait_for_text(&session, "done-marker"));
        let usage = session
            .with_terminal(|terminal| terminal.memory_usage())
            .unwrap();

        // Assert: A number of rows matching the limit remains, and no more than that.
        assert!(
            usage.scrollback_rows > MIN_ROWS,
            "scrollback_rows={}",
            usage.scrollback_rows
        );
        assert!(
            usage.scrollback_rows < MAX_ROWS,
            "scrollback_rows={}",
            usage.scrollback_rows
        );
    }

    // Summary: The output of ls appears in the screen text within a few seconds.
    #[test]
    fn ls_output_appears_in_screen_text() {
        // Arrange: Create a temporary directory containing two files.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("alpha.txt"), "").unwrap();
        fs::write(dir.path().join("beta.txt"), "").unwrap();

        // Act: Start ls in that directory.
        let session = Session::spawn(
            &Command::new("ls").cwd(dir.path()),
            &TEST_COLORS,
            80,
            24,
            || {},
        )
        .unwrap();

        // Assert: Both file names appear in the screen text.
        assert!(wait_for_text(&session, "alpha.txt"));
        assert!(wait_for_text(&session, "beta.txt"));
    }

    // Summary: Japanese text emitted by the child process appears in the screen text unchanged.
    #[test]
    fn japanese_output_appears_in_screen_text() {
        // Act: Print full-width characters with printf.
        let session = Session::spawn(
            &sh("printf 'こんにちは、世界'"),
            &TEST_COLORS,
            80,
            24,
            || {},
        )
        .unwrap();

        // Assert: The full-width characters appear in the screen text unchanged.
        assert!(wait_for_text(&session, "こんにちは、世界"));
    }

    // Summary: Japanese output split in the middle of a character also reaches the screen without
    // loss.
    #[test]
    fn japanese_output_split_mid_character_is_not_corrupted() {
        // Arrange: Create a reader that returns each 3-byte character two bytes at a time, and an
        // 80-column by 24-row Terminal.
        let text = "あいうえおかきくけこ\r\n".repeat(100);
        let reader = ChunkedReader {
            bytes: text.clone().into_bytes(),
            chunk_size: 2,
        };
        let terminal = Mutex::new(Terminal::new(80, 24, &TEST_COLORS).unwrap());

        // Act: Feed it into the Terminal until reading finishes.
        feed_terminal(Box::new(reader), &terminal, &|| {});

        // Assert: The screen text contains no replacement characters and equals the text that was
        // written.
        let screen = terminal.lock().unwrap().plain_text().unwrap();
        assert_eq!(screen, text.replace("\r\n", "\n").trim_end());
    }

    // Summary: A string sent with write_input reaches the child process.
    #[test]
    fn input_reaches_child_process() {
        // Arrange: Start an sh that reads one line and prints what it read.
        let script = r#"read line; printf 'got:%s' "$line""#;
        let session = Session::spawn(&sh(script), &TEST_COLORS, 80, 24, || {}).unwrap();

        // Act: Send the string and a newline.
        session.write_input(b"hello-from-input\r").unwrap();

        // Assert: What the child process read appears in the screen text.
        assert!(wait_for_text(&session, "got:hello-from-input"));
    }

    // Summary: The Terminal's response to a terminal query (a cursor position report) reaches the
    // child process.
    #[test]
    fn cursor_position_report_reaches_child_process() {
        // Arrange: Prepare an sh that emits the query and prints the response it receives with ESC
        // rewritten to ^.
        let script = r#"stty raw -echo
printf '\033[6n'
reply=$(dd bs=1 count=6 2>/dev/null)
printf 'REPLY:%s\r\n' "$reply" | tr '\033' '^'"#;

        // Act: Start it.
        let session = Session::spawn(&sh(script), &TEST_COLORS, 80, 24, || {}).unwrap();

        // Assert: The screen text shows a report for row 1 (1-based), column 1 (1-based) (ending in
        // R).
        assert!(wait_for_text(&session, "REPLY:^[1;1R"));
    }

    // Summary: When the child process exits, its exit status is available and the reader thread
    // ends too.
    #[test]
    fn exit_status_and_reader_finish_after_child_exits() {
        // Act: Start true, which exits immediately.
        let session = Session::spawn(&Command::new("true"), &TEST_COLORS, 80, 24, || {}).unwrap();

        // Assert: The exit status is obtained as success and the reader thread ends.
        assert!(wait_until(|| session.try_exit_status().unwrap().is_some()));
        assert_eq!(
            session.try_exit_status().unwrap(),
            Some(ExitStatus {
                exit_code: 0,
                success: true
            })
        );
        assert!(wait_until(|| session.is_reader_finished()));
    }

    // Summary: When the child exits and the reader thread ends, the on_update that was passed in is
    // dropped.
    #[test]
    fn on_update_is_dropped_when_reader_finishes() {
        // Arrange: Prepare an on_update that holds a value whose drop can be detected.
        let marker = Arc::new(());
        let held = Arc::clone(&marker);

        // Act: Start true, which exits immediately, and wait for the reader thread to end.
        let session = Session::spawn(&Command::new("true"), &TEST_COLORS, 80, 24, move || {
            let _ = &held;
        })
        .unwrap();
        assert!(wait_until(|| session.is_reader_finished()));

        // Assert: With the Session still alive, the reference count of the value held by on_update
        // drops to one.
        assert!(wait_until(|| Arc::strong_count(&marker) == 1));
    }

    // Summary: While running, there is no exit status and the reader thread does not end.
    #[test]
    fn running_child_has_no_exit_status() {
        // Arrange: Start a long-running sleep.
        let session = Session::spawn(
            &Command::new("sleep").arg("60"),
            &TEST_COLORS,
            80,
            24,
            || {},
        )
        .unwrap();

        // Act: Check the exit status and whether the reader thread has ended.
        let status = session.try_exit_status().unwrap();
        let finished = session.is_reader_finished();

        // Assert: The exit status is None and the reader thread is running.
        assert_eq!(status, None);
        assert!(!finished);
    }

    // Summary: Drop returns promptly even with a child that ignores SIGHUP and a grandchild that
    // keeps holding the PTY.
    #[test]
    fn dropping_running_session_returns_promptly() {
        // Arrange: Start an sh that ignores SIGHUP and is replaced by a sleep, leaving a grandchild
        // sleep behind.
        let script = "trap '' HUP; sleep 3 & echo ready; exec sleep 60";
        let session = Session::spawn(&sh(script), &TEST_COLORS, 80, 24, || {}).unwrap();
        assert!(wait_for_text(&session, "ready"));

        // Act: Measure how long the drop takes.
        let started = Instant::now();
        drop(session);
        let elapsed = started.elapsed();

        // Assert: It returns in less than the grace period before SIGKILL (about 200ms).
        assert!(elapsed < DROP_LIMIT, "drop took {elapsed:?}");
    }

    // Summary: Even when a `setsid` grandchild keeps holding the PTY and stays alive, dropping the
    // Session ends the thread that holds the Terminal and the Terminal is freed.
    #[test]
    fn dropping_session_releases_terminal_while_grandchild_holds_pty() {
        // Arrange: Start an sh that keeps a grandchild alive, which calls `setsid` and holds the
        // PTY, for longer than `test_wait::TIMEOUT`, and hold the Terminal by a weak reference.
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild");
        let script = format!(
            "python3 -c 'import os,time; os.setsid(); time.sleep({GRANDCHILD_LIFETIME_SECS})' & echo $! > {}; sleep 1; echo ready; exec sleep 60",
            pid_file.display()
        );
        let session = Session::spawn(&sh(&script), &TEST_COLORS, 80, 24, || {}).unwrap();
        assert!(wait_for_text(&session, "ready"));
        let grandchild = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
        let terminal = Arc::downgrade(&session.terminal);

        // Act: Drop it.
        drop(session);

        // Assert: With the grandchild still alive, the Terminal is freed.
        let released = wait_until(|| terminal.upgrade().is_none());
        let grandchild_alive = !process_state(grandchild.parse().unwrap()).is_empty();
        let _ = std::process::Command::new("kill").arg(&grandchild).status();
        assert!(grandchild_alive);
        assert!(released);
    }

    // Summary: Dropping the Session ends the child process and reaps it.
    #[test]
    fn dropping_session_reaps_child() {
        // Arrange: Start an sh that ignores SIGHUP, writes its own pid to a file, and then waits.
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let script = format!(
            "trap '' HUP; echo $$ > {}; exec sleep 60",
            pid_file.display()
        );
        let session = Session::spawn(&sh(&script), &TEST_COLORS, 80, 24, || {}).unwrap();
        assert!(wait_until(|| fs::read_to_string(&pid_file)
            .map(|pid| pid.ends_with('\n'))
            .unwrap_or(false)));
        let pid: i32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // Act: Drop it.
        drop(session);

        // Assert: That process disappears within a few seconds, leaving no zombie.
        assert!(wait_until(|| process_state(pid).is_empty()));
    }

    // Summary: Even when the child does not read its input and large input and output overlap, the
    // screen stays readable.
    #[test]
    fn unread_input_does_not_block_screen_access() {
        // Arrange: Start an sh that emits a query and a large amount of output without reading its
        // input.
        let script = r"stty raw -echo; printf '\033[6n'; yes | head -c 100000; printf '\rDONE'";
        let session = Arc::new(Session::spawn(&sh(script), &TEST_COLORS, 80, 24, || {}).unwrap());

        // Act: Send 1 MiB from one thread and keep reading the screen from another thread.
        let writer = Arc::clone(&session);
        thread::spawn(move || writer.write_input(&vec![b'x'; 1 << 20]));
        let (done_sender, done_receiver) = mpsc::channel();
        thread::spawn(move || {
            let reached = wait_for_text(&session, "DONE");
            let _ = done_sender.send(reached);
        });

        // Assert: The end of the output appears on the screen within a few seconds.
        let reached = done_receiver
            .recv_timeout(HANG_LIMIT)
            .expect("the screen reader stopped");
        assert!(reached);
    }

    fn spawn_reporting_screen(command: &Command) -> (Arc<Session>, mpsc::Receiver<String>) {
        let (sender, receiver) = mpsc::channel();
        let slot: Arc<OnceLock<Weak<Session>>> = Arc::new(OnceLock::new());
        let callback_slot = Arc::clone(&slot);
        let session = Arc::new(
            Session::spawn(command, &TEST_COLORS, 80, 24, move || {
                if let Some(session) = callback_slot.get().and_then(Weak::upgrade) {
                    let _ = sender.send(screen_text(&session));
                }
            })
            .unwrap(),
        );
        slot.set(Arc::downgrade(&session)).unwrap();
        (session, receiver)
    }

    fn wait_for_reported(receiver: &mpsc::Receiver<String>, needle: &str) -> bool {
        let deadline = Instant::now() + test_wait::TIMEOUT;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match receiver.recv_timeout(left) {
                Ok(text) if text.contains(needle) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    // Summary: When there is output on_update is called, and reading the Terminal inside it shows
    // the output.
    #[test]
    fn on_update_is_called_after_output_reaches_terminal() {
        // Act: Start a child that prints output and keeps running, and read and send the screen
        // text inside on_update.
        let (_session, receiver) =
            spawn_reporting_screen(&sh("printf 'updated-output'; exec sleep 60"));

        // Assert: Within the time limit, screen text containing the output arrives.
        assert!(wait_for_reported(&receiver, "updated-output"));
    }

    // Summary: Even when the child exits without any output, on_update is called when reading
    // finishes.
    #[test]
    fn on_update_is_called_when_reader_finishes() {
        // Arrange: Pass an on_update that sends a notification when called.
        let (sender, receiver) = mpsc::channel();

        // Act: Start true, which exits without printing anything.
        let _session = Session::spawn(&Command::new("true"), &TEST_COLORS, 80, 24, move || {
            let _ = sender.send(());
        })
        .unwrap();

        // Assert: Within the time limit, it is called at least once.
        assert!(receiver.recv_timeout(test_wait::TIMEOUT).is_ok());
    }

    const SIGWINCH_LOGGER: &str = r"import os, signal, sys
log = sys.argv[1]
def on_winch(*_):
    size = os.get_terminal_size(0)
    with open(log, 'a') as f:
        f.write(f'{size.lines} {size.columns}\n')
signal.signal(signal.SIGWINCH, on_winch)
print('ready', flush=True)
while True:
    signal.pause()
";

    const SIGWINCH_LINE_PRINTER: &str = r"import os, signal, tty
tty.setraw(0)
def on_winch(*_):
    cols = os.get_terminal_size(0).columns
    os.write(1, b'x' * cols + b'\033[6n')
    reply = b''
    while not reply.endswith(b'R'):
        reply += os.read(0, 32)
    os.write(1, b'\r\nREPORT:' + reply[2:-1] + b'\r\n')
signal.signal(signal.SIGWINCH, on_winch)
os.write(1, b'ready\r\n')
while True:
    signal.pause()
";

    fn spawn_python(
        dir: &tempfile::TempDir,
        script: &str,
        log: Option<&Path>,
        cols: u16,
        on_update: impl Fn() + Send + Sync + 'static,
    ) -> Session {
        let script_path = dir.path().join("script.py");
        fs::write(&script_path, script).unwrap();
        let mut command = Command::new("python3").arg(&script_path);
        if let Some(log) = log {
            command = command.arg(log);
        }
        let session = Session::spawn(&command, &TEST_COLORS, cols, 24, on_update).unwrap();
        assert!(wait_for_text(&session, "ready"));
        session
    }

    fn terminal_size(session: &Session) -> (u16, u16) {
        let mut state = ghostty_vt::RenderState::new().unwrap();
        let frame = session.with_terminal(|terminal| {
            state.update(terminal).unwrap();
            state.frame().unwrap()
        });
        (frame.cols, frame.rows)
    }

    fn log_lines(log: &Path) -> Vec<String> {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    // Summary: Right after resize, both the Terminal and the child's PTY still have the old size,
    // and both have the new size around RESIZE_COALESCE_PERIOD.
    #[test]
    fn resize_reaches_terminal_and_child_together_after_coalesce_period() {
        // Arrange: Start a child that records the PTY size on every SIGWINCH, at 80 columns by 24
        // rows.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("winch");
        let session = spawn_python(&dir, SIGWINCH_LOGGER, Some(&log), 80, || {});
        // One sleep can be lucky on a busy machine, so the scheduler counts as calm only when
        // every one of several sleeps of the period finishes in under twice the period.
        let mut slowest_sleep = Duration::ZERO;
        for _ in 0..10 {
            let calibration = Instant::now();
            thread::sleep(RESIZE_COALESCE_PERIOD);
            slowest_sleep = slowest_sleep.max(calibration.elapsed());
        }
        let scheduler_is_calm = slowest_sleep < RESIZE_COALESCE_PERIOD * 2;

        // Act: Change to 100 columns by 30 rows.
        let requested = Instant::now();
        session.resize(100, 30, 9, 17).unwrap();
        let before = (terminal_size(&session), log_lines(&log));
        let checked_in_time = requested.elapsed() < RESIZE_COALESCE_PERIOD / 2;

        // Assert: When the check was in time, the Terminal is still 80 columns by 24 rows and no
        // SIGWINCH has reached the child.
        if checked_in_time {
            assert_eq!(before.0, (80, 24));
            assert!(before.1.is_empty());
        }

        // Assert: After waiting, the child records 30 rows by 100 columns and the Terminal is 100
        // columns by 30 rows.
        assert!(wait_until(|| !log_lines(&log).is_empty()));
        let reached_after = requested.elapsed();
        assert_eq!(terminal_size(&session), (100, 30));
        assert_eq!(log_lines(&log), ["30 100"]);

        // Act: A single scheduling stall can delay one measurement by far more than the period,
        // so while the bound is missed, measure again with the opposite size, up to five times in
        // total. A real delay misses the bound every time.
        let bound = RESIZE_COALESCE_PERIOD * 4;
        let mut fastest = reached_after;
        for attempt in 1..5 {
            if fastest < bound {
                break;
            }
            let (cols, rows) = if attempt % 2 == 1 {
                (80, 24)
            } else {
                (100, 30)
            };
            let seen = log_lines(&log).len();
            let requested = Instant::now();
            session.resize(cols, rows, 9, 17).unwrap();
            assert!(wait_until(|| log_lines(&log).len() > seen));
            fastest = fastest.min(requested.elapsed());
        }

        // Assert: In a quiet environment, the fastest time until a resize is applied is under four
        // times RESIZE_COALESCE_PERIOD.
        if scheduler_is_calm {
            assert!(fastest < bound, "{fastest:?}");
        }
    }

    // Summary: While the Terminal lock is held, SIGWINCH does not reach the child even after
    // RESIZE_COALESCE_PERIOD passes, and it does once the lock is released.
    #[test]
    fn child_resize_waits_for_terminal_lock() {
        // Arrange: Start a child that records the PTY size on every SIGWINCH, at 80 columns by 24
        // rows.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("winch");
        let session = spawn_python(&dir, SIGWINCH_LOGGER, Some(&log), 80, || {});

        // Act: Change to 100 columns by 30 rows while holding the Terminal lock for four times
        // RESIZE_COALESCE_PERIOD.
        let log_while_locked = session.with_terminal(|_| {
            session.resize(100, 30, 9, 17).unwrap();
            thread::sleep(RESIZE_COALESCE_PERIOD * 4);
            log_lines(&log)
        });

        // Assert: SIGWINCH does not arrive while the lock is held, and once it is released the
        // child records 30 rows by 100 columns.
        assert!(log_while_locked.is_empty());
        assert!(wait_until(|| !log_lines(&log).is_empty()));
        assert_eq!(log_lines(&log), ["30 100"]);
    }

    // Summary: While the child's PTY cannot be changed, the Terminal does not take the new size
    // either.
    #[test]
    fn terminal_is_not_resized_before_pty() {
        // Arrange: Start a sleeping child at 80 columns by 24 rows.
        let session = Session::spawn(
            &Command::new("sleep").arg("60"),
            &TEST_COLORS,
            80,
            24,
            || {},
        )
        .unwrap();

        // Act: Change to 100 columns by 30 rows while holding the lock on the means of changing the
        // child's PTY, and wait four times RESIZE_COALESCE_PERIOD.
        let child_guard = lock_ignoring_poison(&session.child);
        session.resize(100, 30, 9, 17).unwrap();
        thread::sleep(RESIZE_COALESCE_PERIOD * 4);
        let size_while_pty_blocked = match session.terminal.try_lock() {
            Ok(terminal) => {
                let mut state = ghostty_vt::RenderState::new().unwrap();
                state.update(&terminal).unwrap();
                let frame = state.frame().unwrap();
                Some((frame.cols, frame.rows))
            }
            Err(_) => None,
        };
        drop(child_guard);

        // Assert: If the Terminal lock could be taken it is still 80 columns by 24 rows, and once
        // the lock is released it becomes 100 columns by 30 rows.
        assert!(size_while_pty_blocked.is_none_or(|size| size == (80, 24)));
        assert!(wait_until(|| terminal_size(&session) == (100, 30)));
    }

    // Summary: A resize back to the original size is also applied to the Terminal and the child's
    // PTY.
    #[test]
    fn resize_back_to_original_size_is_applied() {
        // Arrange: Start a child that records the PTY size on every SIGWINCH, at 80 columns by 24
        // rows.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("winch");
        let session = spawn_python(&dir, SIGWINCH_LOGGER, Some(&log), 80, || {});

        // Act: Change to 100 columns by 30 rows and wait for it to be applied, then return to 80
        // columns by 24 rows.
        session.resize(100, 30, 9, 17).unwrap();
        assert!(wait_until(|| log_lines(&log).len() == 1));
        session.resize(80, 24, 9, 17).unwrap();

        // Assert: The child records 24 rows by 80 columns and the Terminal is 80 columns by 24
        // rows.
        assert!(wait_until(|| log_lines(&log).len() == 2));
        assert_eq!(log_lines(&log), ["30 100", "24 80"]);
        assert_eq!(terminal_size(&session), (80, 24));
    }

    // Summary: Even with consecutive resizes, SIGWINCH arrives at most once per
    // `RESIZE_COALESCE_PERIOD` and the last size is applied.
    #[test]
    fn rapid_resizes_are_coalesced_and_end_with_last_size() {
        const SPAN: Duration = Duration::from_millis(25 * 10);

        // Arrange: Start a child that records the PTY size on every SIGWINCH.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("winch");
        let session = spawn_python(&dir, SIGWINCH_LOGGER, Some(&log), 80, || {});

        // Act: Keep changing the column count at 5ms intervals and wait for the last size to be
        // applied; then widen by one more column and wait for it to be applied.
        let started = Instant::now();
        let mut last_cols = 80;
        while started.elapsed() < SPAN {
            last_cols += 1;
            session.resize(last_cols, 24, 9, 17).unwrap();
            thread::sleep(Duration::from_millis(5));
        }
        let elapsed = started.elapsed();
        let last_line = format!("24 {last_cols}");
        assert!(wait_until(|| log_lines(&log).last() == Some(&last_line)));
        let terminal_after_last = terminal_size(&session);
        let follow_up_line = format!("24 {}", last_cols + 1);
        session.resize(last_cols + 1, 24, 9, 17).unwrap();
        assert!(wait_until(
            || log_lines(&log).last() == Some(&follow_up_line)
        ));

        // Assert: The child ends at the last size, and SIGWINCH count is at most the elapsed time
        // divided by 25ms, plus two.
        let mut lines = log_lines(&log);
        lines.pop();
        let allowed = elapsed.as_millis() / 25 + 2;
        assert!(
            lines.len() as u128 <= allowed,
            "{lines:?} elapsed={elapsed:?}"
        );
        assert_eq!(lines.last(), Some(&last_line));
        assert_eq!(terminal_after_last, (last_cols, 24));

        // Assert: It is applied at least twice while the changes continued.
        assert!(lines.len() >= 2, "{lines:?} elapsed={elapsed:?}");
    }

    // Summary: A row the child prints across the full new width after SIGWINCH enters the resized
    // Terminal without wrapping.
    #[test]
    fn output_after_sigwinch_lands_in_resized_terminal() {
        // Arrange: Start, at 40 columns, a child that after SIGWINCH prints as many characters as
        // the new column count and queries the cursor position.
        let dir = tempfile::tempdir().unwrap();
        let session = spawn_python(&dir, SIGWINCH_LINE_PRINTER, None, 40, || {});

        // Act: Change to 80 columns.
        session.resize(80, 24, 9, 17).unwrap();

        // Assert: After printing 80 characters, the cursor is at column 80 (1-based), not wrapped.
        assert!(wait_for_text(&session, "REPORT:"));
        let text = screen_text(&session);
        let report = text
            .lines()
            .find(|line| line.starts_with("REPORT:"))
            .unwrap();
        assert!(report.ends_with(";80"), "{text}");
    }

    // Summary: Resizing to the current size sends no SIGWINCH to the child and does not call
    // on_update.
    #[test]
    fn resize_to_same_size_does_nothing() {
        // Arrange: Prepare a child that records on every SIGWINCH and an on_update that counts its
        // calls, start it at 80 columns by 24 rows, and wait until on_update is called for the
        // first output.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("winch");
        let updates = Arc::new(AtomicUsize::new(0));
        let session = spawn_python(&dir, SIGWINCH_LOGGER, Some(&log), 80, {
            let updates = Arc::clone(&updates);
            move || {
                updates.fetch_add(1, Ordering::SeqCst);
            }
        });
        assert!(wait_until(|| updates.load(Ordering::SeqCst) >= 1));
        let before = updates.load(Ordering::SeqCst);

        // Act: Resize to the same 80 columns by 24 rows, wait well beyond the coalescing period,
        // then resize to a different size.
        session.resize(80, 24, 9, 17).unwrap();
        thread::sleep(RESIZE_COALESCE_PERIOD * 4);
        let unchanged_updates = updates.load(Ordering::SeqCst);
        let unchanged_log = log_lines(&log);
        session.resize(81, 24, 9, 17).unwrap();

        // Assert: The same size causes neither SIGWINCH nor on_update, and a different size
        // delivers SIGWINCH once.
        assert_eq!(unchanged_updates, before);
        assert!(unchanged_log.is_empty());
        assert!(wait_until(|| !log_lines(&log).is_empty()));
        assert_eq!(log_lines(&log), ["24 81"]);
    }

    // Summary: on_update is called after the size is applied, and the Terminal read inside it has
    // the new size.
    #[test]
    fn on_update_is_called_after_resize_with_new_size() {
        // Arrange: Build an on_update from a Weak reference to the Session that sends the Terminal
        // size each time it is called.
        let (sender, receiver) = mpsc::channel();
        let slot: Arc<OnceLock<Weak<Session>>> = Arc::new(OnceLock::new());
        let callback_slot = Arc::clone(&slot);
        let sender = Mutex::new(sender);
        let session = Arc::new(
            Session::spawn(
                &Command::new("sleep").arg("60"),
                &TEST_COLORS,
                80,
                24,
                move || {
                    if let Some(session) = callback_slot.get().and_then(Weak::upgrade) {
                        let _ = sender.lock().unwrap().send(terminal_size(&session));
                    }
                },
            )
            .unwrap(),
        );
        slot.set(Arc::downgrade(&session)).unwrap();

        // Act: Change to 100 columns by 30 rows.
        session.resize(100, 30, 9, 17).unwrap();

        // Assert: Within the time limit, an on_update that read a 100-column by 30-row Terminal
        // arrives.
        let deadline = Instant::now() + test_wait::TIMEOUT;
        let mut reached = false;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match receiver.recv_timeout(left) {
                Ok((100, 30)) => {
                    reached = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert!(reached);
    }

    // Summary: A resize to 0 columns or 0 rows gives Err and changes neither the Terminal size nor
    // the child's PTY size.
    #[test]
    fn resize_to_zero_fails_and_changes_nothing() {
        // Arrange: Start a child that records on every SIGWINCH, at 80 columns by 24 rows.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("winch");
        let session = spawn_python(&dir, SIGWINCH_LOGGER, Some(&log), 80, || {});

        // Act: Change to 0 columns and 0 rows, then to 81 columns by 24 rows, and wait for it to
        // reach the child.
        let zero_cols = session.resize(0, 24, 9, 17);
        let zero_rows = session.resize(80, 0, 9, 17);
        let size_after_zero = terminal_size(&session);
        session.resize(81, 24, 9, 17).unwrap();
        assert!(wait_until(|| !log_lines(&log).is_empty()));

        // Assert: Both give Err, the Terminal stays 80 columns by 24 rows, and the only SIGWINCH
        // that reached the child is for 81 columns by 24 rows.
        assert!(zero_cols.is_err());
        assert!(zero_rows.is_err());
        assert_eq!(size_after_zero, (80, 24));
        assert_eq!(log_lines(&log), ["24 81"]);
        assert_eq!(terminal_size(&session), (81, 24));
    }

    // Summary: A string pasted through with_terminal_mut reaches the child process.
    #[test]
    fn paste_through_with_terminal_mut_reaches_child() {
        // Arrange: Start an sh that reads one line and prints what it read.
        let script = r#"read line; printf 'got:%s' "$line""#;
        let session = Session::spawn(&sh(script), &TEST_COLORS, 80, 24, || {}).unwrap();

        // Act: Paste a one-line string, then send a newline.
        let outcome = session.with_terminal_mut(|terminal| terminal.paste("pasted-text", false));
        session.write_input(b"\r").unwrap();

        // Assert: The paste is sent and what the child read appears on the screen.
        assert_eq!(outcome.unwrap(), ghostty_vt::PasteOutcome::Sent);
        assert!(wait_for_text(&session, "got:pasted-text"));
    }

    fn process_state(pid: i32) -> String {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    // Summary: The two kinds of session error print English messages that carry the cause.
    #[test]
    fn error_messages_are_in_english() {
        // Act: Print an I/O error and a terminal error.
        let io = Error::Io(io::Error::other("broken pipe")).to_string();
        let terminal = Error::Terminal(ghostty_vt::Error::NoValue).to_string();

        // Assert: Both are English and include the cause.
        assert_eq!(io, "PTY I/O failed: broken pipe");
        assert_eq!(terminal, "terminal operation failed: no value");
    }
}
