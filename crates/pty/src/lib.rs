//! Opens a PTY and starts a child process.

mod posix;
mod shell_integration;

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::PathBuf;

use posix::{MasterReader, MasterWriter};

const FALLBACK_SHELL: &str = "/bin/zsh";
const TERM: &str = "xterm-256color";
const COLORTERM: &str = "truecolor";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    /// Values set on top of the parent process's environment variables.
    pub env: Vec<(OsString, OsString)>,
}

impl Command {
    pub fn new(program: impl Into<OsString>) -> Command {
        Command {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Command {
        self.args.push(arg.into());
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Command {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Command {
        self.cwd = Some(dir.into());
        self
    }

    /// Starts `$SHELL` (`/bin/zsh` when unset or empty) as a login shell.
    pub fn default_shell() -> Command {
        let shell = std::env::var_os("SHELL")
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| FALLBACK_SHELL.into());
        Command::new(shell)
            .arg("-l")
            .env("TERM", TERM)
            .env("COLORTERM", COLORTERM)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitStatus {
    pub exit_code: u32,
    pub success: bool,
}

pub struct Child {
    pid: libc::pid_t,
    exit_status: Option<ExitStatus>,
    master: OwnedFd,
}

impl Child {
    fn new(pid: libc::pid_t, master: OwnedFd) -> Child {
        Child {
            pid,
            exit_status: None,
            master,
        }
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.exit_status.is_none() {
            self.exit_status = posix::try_wait(self.pid)?;
        }
        Ok(self.exit_status.clone())
    }

    /// Blocks until the child exits. A child does not exit while its output is unread, so keep
    /// reading the output while waiting.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = &self.exit_status {
            return Ok(status.clone());
        }
        let status = posix::wait(self.pid)?;
        self.exit_status = Some(status.clone());
        Ok(status)
    }

    /// When the PTY size changes, the foreground process group receives SIGWINCH.
    pub fn resize(
        &self,
        cols: u16,
        rows: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> io::Result<()> {
        posix::resize(
            self.master.as_raw_fd(),
            cols,
            rows,
            pixel_width,
            pixel_height,
        )
    }

    /// Returns `true` when the PTY's foreground process group differs from that of the child that
    /// was started. Returns `false` when the child has exited or the foreground process group
    /// cannot be read.
    pub fn has_foreground_job(&self) -> bool {
        if self.exit_status.is_some() {
            return false;
        }
        posix::foreground_pgid(self.master.as_raw_fd())
            .is_some_and(|foreground| foreground != self.pid)
    }

    /// Returns the process name of the leader when the foreground process group differs from the
    /// child's. Returns `None` when the foreground process group is the same as the child's or
    /// cannot be read. Long names are truncated.
    pub fn foreground_job_name(&self) -> Option<String> {
        if self.exit_status.is_some() {
            return None;
        }
        let foreground = posix::foreground_pgid(self.master.as_raw_fd())?;
        if foreground == self.pid {
            return None;
        }
        process_name(foreground)
    }

    /// Terminates the child process. Sends nothing to a child that has already been reaped. Sends
    /// SIGHUP, and if the child has not exited after waiting up to about 200ms, sends SIGKILL. When
    /// SIGKILL has been sent, returns without reaping. A child with unread output does not end even
    /// after SIGKILL until the output is read or the master is closed.
    pub fn kill(&mut self) -> io::Result<()> {
        if self.exit_status.is_some() {
            return Ok(());
        }
        if let Some(status) = posix::terminate(self.pid)? {
            self.exit_status = Some(status);
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn process_name(pid: i32) -> Option<String> {
    const PROC_NAME_CAPACITY: usize = 64;
    let mut buffer = [0u8; PROC_NAME_CAPACITY];
    // SAFETY: `buffer` can be written for `PROC_NAME_CAPACITY` bytes. `proc_name` returns the
    // number of bytes written, and returns 0 or less on failure.
    let len =
        unsafe { libc::proc_name(pid, buffer.as_mut_ptr().cast(), PROC_NAME_CAPACITY as u32) };
    let len = usize::try_from(len).ok().filter(|len| *len > 0)?;
    Some(String::from_utf8_lossy(&buffer[..len.min(PROC_NAME_CAPACITY)]).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn process_name(_pid: i32) -> Option<String> {
    None
}

pub struct Pty {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub child: Child,
}

impl Pty {
    pub fn spawn(command: &Command, cols: u16, rows: u16) -> io::Result<Pty> {
        let pty = posix::open_pty(cols, rows)?;
        let pid = posix::spawn(command, pty.slave.as_raw_fd())?;
        // Unless the slave is closed, reads do not reach EOF even after the child process exits.
        drop(pty.slave);

        let reader = File::from(pty.fd.try_clone()?);
        let writer = File::from(pty.fd.try_clone()?);
        Ok(Pty {
            reader: Box::new(MasterReader(reader)),
            writer: Box::new(MasterWriter(writer)),
            child: Child::new(pid, pty.fd),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;
    use std::ptr;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn env_value(command: &Command, key: &str) -> Option<OsString> {
        command
            .env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }

    // Summary: The default shell sets TERM and COLORTERM and is started as a login shell.
    #[test]
    fn default_shell_sets_terminal_environment() {
        // Act: Build a Command for the default shell.
        let command = Command::default_shell();

        // Assert: TERM and COLORTERM are set, and the argument is -l.
        assert_eq!(env_value(&command, "TERM"), Some("xterm-256color".into()));
        assert_eq!(env_value(&command, "COLORTERM"), Some("truecolor".into()));
        assert_eq!(command.args, vec![OsString::from("-l")]);
    }

    // Summary: Environment variables that were set reach the child process.
    #[test]
    fn env_reaches_child_process() {
        // Arrange: Build an sh Command with an environment variable set.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("printf '%s|%s' \"$TERM\" \"$COLORTERM\"")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor");

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The value that was set appears in the output.
        assert_eq!(output, b"xterm-256color|truecolor");
    }

    // Summary: The specified working directory is reflected in the child process.
    #[test]
    fn cwd_is_applied() {
        // Arrange: Build a Command that runs pwd, with / as the working directory.
        let command = Command::new("/bin/pwd").cwd("/");

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: / is printed.
        assert_eq!(output, b"/\r\n");
    }

    // Summary: When the child process exits, reads reach EOF and the exit status is available.
    #[test]
    fn reader_reaches_eof_and_exit_status_is_reported() {
        // Arrange: Start an sh that exits with 3.
        let command = Command::new("/bin/sh").arg("-c").arg("exit 3");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();

        // Act: Read to EOF and wait for the exit.
        let output = read_all(&mut pty);
        let status = pty.child.wait().unwrap();

        // Assert: The output is empty and the exit code is 3.
        assert!(output.is_empty());
        assert_eq!(
            status,
            ExitStatus {
                exit_code: 3,
                success: false
            }
        );
    }

    // Summary: What is written to the writer reaches the child process's standard input.
    #[test]
    fn writer_reaches_child_stdin() {
        // Arrange: Start an sh that reads one line and prints it as is.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("read line; printf 'got:%s' \"$line\"");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();

        // Act: Write one line and read to EOF.
        pty.writer.write_all(b"hello\n").unwrap();
        let output = read_all(&mut pty);

        // Assert: The text that was read appears at the end of the output (the start is the
        // terminal echo).
        assert!(output.ends_with(b"got:hello"));
    }

    fn process_exists(pid: libc::pid_t) -> bool {
        // SAFETY: Signal 0 only checks for existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    // Summary: kill does not send a signal to a child that has been treated as observed to exit.
    #[test]
    fn kill_after_exit_was_observed_sends_no_signal() {
        // Arrange: Start a child that keeps running and treat it as observed to have exited.
        let command = Command::new("/bin/sh").arg("-c").arg("read line");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        pty.child.exit_status = Some(ExitStatus {
            exit_code: 0,
            success: true,
        });

        // Act: Kill.
        pty.child.kill().unwrap();

        // Assert: The child stays alive.
        let pid = pty.child.pid;
        let alive = process_exists(pid);
        assert!(alive);
        pty.child.exit_status = None;
        pty.child.kill().unwrap();
    }

    fn wait_or_kill(child: &mut Child) -> ExitStatus {
        if !test_wait::wait_until(|| child.try_wait().unwrap().is_some()) {
            // SAFETY: Sends SIGKILL to our own child that did not exit.
            unsafe { libc::kill(child.pid, libc::SIGKILL) };
            panic!("the child process did not exit");
        }
        child.try_wait().unwrap().unwrap()
    }

    fn read_all(pty: &mut Pty) -> Vec<u8> {
        let reader = std::mem::replace(&mut pty.reader, Box::new(io::empty()));
        read_to_end_within(reader, &mut pty.child)
    }

    fn read_to_end_within(mut reader: Box<dyn Read + Send>, child: &mut Child) -> Vec<u8> {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut out = Vec::new();
            let _ = reader.read_to_end(&mut out);
            let _ = sender.send(out);
        });
        receiver
            .recv_timeout(test_wait::TIMEOUT)
            .unwrap_or_else(|_| {
                // SAFETY: Sends SIGKILL to our own child whose output did not end.
                unsafe { libc::kill(child.pid, libc::SIGKILL) };
                panic!("the output of the child process did not end");
            })
    }

    // Summary: kill first sends SIGHUP, and a child that exits from it is reaped as a normal exit.
    #[test]
    fn kill_sends_sighup_first() {
        // Arrange: Start a child that, on receiving SIGHUP, prints a marker and exits with exit
        // code 0, and wait for it to start running.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("sleep 60 & pid=$!; trap 'kill $pid; echo hup; exit 0' HUP; echo ready; wait");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let mut ready = [0u8; 7];
        pty.reader.read_exact(&mut ready).unwrap();

        // Act: Kill, and read to the end of the output.
        pty.child.kill().unwrap();
        let output = read_to_end_within(pty.reader, &mut pty.child);
        let status = wait_or_kill(&mut pty.child);

        // Assert: The marker is printed, and it shows up as a normal exit with exit code 0.
        assert!(
            String::from_utf8_lossy(&output).contains("hup"),
            "{output:?}"
        );
        assert_eq!(
            status,
            ExitStatus {
                exit_code: 0,
                success: true
            }
        );
    }

    // Summary: kill sends SIGKILL to a child that ignores SIGHUP and shows it as terminated by a
    // signal.
    #[test]
    fn kill_ends_children_that_ignore_sighup() {
        // Arrange: Start a child that ignores SIGHUP and wait for it to start running.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("trap '' HUP; echo ready; read line; read line");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let mut ready = [0u8; 7];
        pty.reader.read_exact(&mut ready).unwrap();

        // Act: Kill and wait for the exit.
        pty.child.kill().unwrap();
        let status = wait_or_kill(&mut pty.child);

        // Assert: It shows up as exit code 1, a failure.
        assert_eq!(
            status,
            ExitStatus {
                exit_code: 1,
                success: false
            }
        );
    }

    fn wait_for_foreground_job(child: &Child, expected: bool) -> bool {
        test_wait::wait_until(|| child.has_foreground_job() == expected)
    }

    // Summary: When a command is running in the foreground, it is judged that there is a foreground
    // job.
    #[test]
    fn foreground_job_is_reported_while_a_command_runs() {
        // Arrange: Start an sh with job control enabled that waits for input and then runs sleep in
        // the foreground.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("set -m; read line; sleep 60");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();

        // Assert: It is false before sleep starts.
        assert!(!pty.child.has_foreground_job());

        // Act: Send one line to make sleep start.
        pty.writer.write_all(b"\n").unwrap();

        // Assert: It is judged that there is a foreground job.
        assert!(wait_for_foreground_job(&pty.child, true));
        let _ = pty.child.kill();
    }

    fn assert_foreground_job_name_becomes(child: &Child, expected: &str) {
        if !test_wait::wait_until(|| child.foreground_job_name().as_deref() == Some(expected)) {
            assert_eq!(child.foreground_job_name().as_deref(), Some(expected));
        }
    }

    // Summary: The process name is returned only while a command is running in the foreground.
    #[cfg(target_os = "macos")]
    #[test]
    fn foreground_job_name_is_the_running_command() {
        // Arrange: Start an sh with job control enabled that waits for input and then runs sleep in
        // the foreground.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("set -m; read line; sleep 60");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();

        // Assert: It is None before sleep starts.
        assert_eq!(pty.child.foreground_job_name(), None);

        // Act: Send one line to make sleep start.
        pty.writer.write_all(b"\n").unwrap();

        // Assert: The name is sleep.
        assert_foreground_job_name_becomes(&pty.child, "sleep");
        let _ = pty.child.kill();
    }

    // Summary: After the child has exited, it is judged that there is no foreground job.
    #[test]
    fn foreground_job_is_false_after_child_exits() {
        // Arrange: Start a child that exits right away and observe the exit.
        let mut pty = Pty::spawn(&Command::new("true"), 80, 24).unwrap();
        let _ = read_all(&mut pty);
        pty.child.wait().unwrap();

        // Act & Assert: The result is false.
        assert!(!pty.child.has_foreground_job());
    }

    // Summary: When the child is known to have exited, the command name is not returned even if a
    // foreground job is still running.
    #[cfg(target_os = "macos")]
    #[test]
    fn foreground_job_name_is_none_after_child_exits() {
        // Arrange: Run sleep in the foreground, get to the point where the name can be read, and
        // then treat the child as exited.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("set -m; read line; sleep 60");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        pty.writer.write_all(b"\n").unwrap();
        assert_foreground_job_name_becomes(&pty.child, "sleep");
        pty.child.exit_status = Some(ExitStatus {
            exit_code: 0,
            success: true,
        });

        // Act & Assert: The name is None.
        assert_eq!(pty.child.foreground_job_name(), None);
        pty.child.exit_status = None;
        let _ = pty.child.kill();
    }

    // Summary: Resizing after startup makes a child that prints stty size print the new numbers of
    // rows and columns.
    #[test]
    fn resize_changes_size_seen_by_child() {
        // Arrange: Start an sh that reads one line and then prints stty size, at 80 columns by 24
        // rows.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("read line; stty size");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();

        // Act: Change to 100 columns by 30 rows, send one line, and read to EOF within the time
        // limit.
        pty.child.resize(100, 30, 0, 0).unwrap();
        pty.writer.write_all(b"\n").unwrap();
        let output = read_to_end_within(pty.reader, &mut pty.child);
        let output = String::from_utf8(output).unwrap();

        // Assert: The output ends with 30 rows and 100 columns.
        assert!(output.trim_end().ends_with("30 100"), "{output:?}");
    }

    // Summary: Starting a program that does not exist gives Err.
    #[test]
    fn spawning_missing_program_fails() {
        // Act: Start a program that does not exist.
        let result = Pty::spawn(&Command::new("/nonexistent/program"), 80, 24);

        // Assert: The result is Err.
        assert!(result.is_err());
    }

    fn private_home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    // Summary: Neither the parent's inheritable fds nor the PTY master reach the child, and no fd
    // numbered 3 or above is open.
    #[test]
    fn child_receives_no_descriptors_besides_stdio() {
        // Arrange: In the parent, open two fds without close-on-exec (one with a low number and one
        // with a high number), and prepare an sh that prints the numbers of the open fds from 3 up
        // to the limit.
        // SAFETY: Opens `/dev/null` for reading and duplicates it to a number of 100 or more with
        // `F_DUPFD`. The fds are closed at the end.
        let (low, high) = unsafe {
            let low = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
            let high = libc::fcntl(low, libc::F_DUPFD, 100);
            (low, high)
        };
        assert!(low > 2 && high >= 100);
        let script = "i=3; while [ $i -le $1 ]; do [ -e /dev/fd/$i ] && printf '%s ' $i; i=$((i+1)); done; printf end";
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .arg("sh")
            .arg((high + 1).to_string());

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let master = pty.child.master.as_raw_fd();
        let output = read_all(&mut pty);
        // SAFETY: Closes each of the two fds opened above exactly once.
        unsafe {
            libc::close(low);
            libc::close(high);
        }

        // Assert: The master is within the range of the fd numbers that were passed, and no fd
        // numbered 3 or above is open.
        assert!(master < high);
        assert_eq!(String::from_utf8(output).unwrap(), "end");
    }

    // Summary: A program with a relative name that does not start with `./` or `../` is searched
    // for and started from each folder of the child's PATH.
    #[test]
    fn program_is_found_through_the_path_of_the_child_environment() {
        // Arrange: Put an executable in a temporary folder and make that folder the only PATH.
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("specula-path-probe");
        std::fs::write(&script, "#!/bin/sh\nprintf found").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let command = Command::new("specula-path-probe").env("PATH", dir.path());

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The executable found through PATH runs.
        assert_eq!(output, b"found");
    }

    // Summary: A relative name containing `/` (not starting with ./ or ../) is searched for and
    // started from under each folder of PATH.
    #[test]
    fn relative_program_with_a_slash_is_found_under_the_path() {
        // Arrange: Put an executable in a subfolder under a temporary folder and make the temporary
        // folder the only PATH.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let script = dir.path().join("sub").join("specula-path-probe");
        std::fs::write(&script, "#!/bin/sh\nprintf found").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let command = Command::new("sub/specula-path-probe").env("PATH", dir.path());

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The executable in the subfolder under PATH runs.
        assert_eq!(output, b"found");
    }

    // Summary: Starting a program that is not on PATH gives Err with the English message
    // "sh not found in PATH".
    #[test]
    fn program_missing_from_the_path_fails() {
        // Arrange: Make an empty folder the only PATH.
        let dir = tempfile::tempdir().unwrap();
        let command = Command::new("sh").env("PATH", dir.path());

        // Act: Start it.
        let error = Pty::spawn(&command, 80, 24).err().unwrap();

        // Assert: The start is Err, and the message is in English.
        assert_eq!(error.to_string(), "sh not found in PATH");
    }

    // Summary: Starting a program that is a directory gives Err with an English message.
    #[test]
    fn program_that_is_a_directory_fails_in_english() {
        // Arrange: Prepare a folder to start.
        let dir = tempfile::tempdir().unwrap();
        let command = Command::new(dir.path());

        // Act: Start it.
        let error = Pty::spawn(&command, 80, 24).err().unwrap();

        // Assert: The message says it is a directory.
        assert_eq!(
            error.to_string(),
            format!("{} is a directory", dir.path().display())
        );
    }

    // Summary: Without a specified working folder, the child is started in HOME from its
    // environment.
    #[test]
    fn default_working_directory_is_home() {
        // Arrange: Prepare pwd with HOME set to a temporary folder and no working folder specified.
        let home = private_home();
        let command = Command::new("/bin/pwd").env("HOME", home.path());

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The HOME folder is printed.
        let expected = home.path().canonicalize().unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap().trim_end(),
            expected.to_str().unwrap()
        );
    }

    // Summary: When the specified working folder does not exist, it is started in HOME.
    #[test]
    fn missing_working_directory_falls_back_to_home() {
        // Arrange: Set HOME to a temporary folder and specify a working folder that does not exist.
        let home = private_home();
        let command = Command::new("/bin/pwd")
            .env("HOME", home.path())
            .cwd("/nonexistent/specula-dir");

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The HOME folder is printed.
        let expected = home.path().canonicalize().unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap().trim_end(),
            expected.to_str().unwrap()
        );
    }

    // Summary: SHELL set on the Command reaches the child.
    #[test]
    fn shell_in_command_env_reaches_child() {
        // Arrange: Prepare an sh with SHELL set.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("printf '%s' \"$SHELL\"")
            .env("SHELL", "/bin/zsh");

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The value that was set appears in the output.
        assert_eq!(output, b"/bin/zsh");
    }

    // Summary: A child that is not a shell also has the PTY as its controlling terminal.
    #[test]
    fn non_shell_child_has_the_pty_as_controlling_terminal() {
        // Arrange: Start a perl that opens the controlling terminal as /dev/tty and prints the
        // terminal's name.
        let command = Command::new("/usr/bin/perl").arg("-MPOSIX").arg("-e").arg(
            r#"open(my $tty, "+<", "/dev/tty") or die "no ctty: $!"; print "tty:", POSIX::ttyname(0);"#,
        );

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = String::from_utf8(read_all(&mut pty)).unwrap();

        // Assert: The terminal name starts with /dev/ttys (without a controlling terminal, perl
        // cannot open /dev/tty and dies, so no name is printed).
        assert!(output.starts_with("tty:/dev/ttys"), "{output:?}");
    }

    // Summary: The child's `argv[0]` is the string of the program as it was specified.
    #[test]
    fn child_argv0_is_the_given_program() {
        // Arrange: Prepare an sh, looked up through PATH, that prints its own command line.
        let command = Command::new("sh").arg("-c").arg("ps -o args= -p $$; true");

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = String::from_utf8(read_all(&mut pty)).unwrap();

        // Assert: The command line starts with `sh`, the name as specified (not the resolved
        // absolute path).
        assert!(output.starts_with("sh -c"), "{output:?}");
    }

    fn child_env_value(command: &Command, key: &str) -> Option<String> {
        let mut pty = Pty::spawn(command, 80, 24).unwrap();
        let output = String::from_utf8(read_all(&mut pty)).unwrap();
        let prefix = format!("{key}=");
        output
            .lines()
            .find_map(|line| line.strip_prefix(&prefix))
            .map(str::to_owned)
    }

    // Summary: SHLVL in the parent's environment reaches the child unchanged.
    #[test]
    fn shlvl_of_the_parent_environment_reaches_child_unchanged() {
        // Arrange: Build a Command for /usr/bin/env, which prints the environment, started with the
        // parent's environment as is.
        let command = Command::new("/usr/bin/env");

        // Act: Start it and read SHLVL from the child's environment.
        let shlvl = child_env_value(&command, "SHLVL");

        // Assert: It equals the parent's SHLVL, and if the parent has none, the child has none
        // either.
        assert_eq!(shlvl, std::env::var("SHLVL").ok());
    }

    // Summary: OLDPWD in the parent's environment reaches the child unchanged.
    #[test]
    fn oldpwd_of_the_parent_environment_reaches_child_unchanged() {
        // Arrange: Build a Command for /usr/bin/env, which prints the environment, started with the
        // parent's environment as is.
        let command = Command::new("/usr/bin/env");

        // Act: Start it and read OLDPWD from the child's environment.
        let oldpwd = child_env_value(&command, "OLDPWD");

        // Assert: It equals the parent's OLDPWD, and if the parent has none, the child has none
        // either.
        assert_eq!(oldpwd, std::env::var("OLDPWD").ok());
    }

    // Summary: SHLVL set on the Command reaches the child unchanged.
    #[test]
    fn shlvl_in_command_env_reaches_child_unchanged() {
        // Arrange: Prepare /usr/bin/env with SHLVL set to 5.
        let command = Command::new("/usr/bin/env").env("SHLVL", "5");

        // Act: Start it and read SHLVL from the child's environment.
        let shlvl = child_env_value(&command, "SHLVL");

        // Assert: It arrives as 5, unchanged.
        assert_eq!(shlvl.as_deref(), Some("5"));
    }

    // Summary: OLDPWD set on the Command reaches the child unchanged.
    #[test]
    fn oldpwd_in_command_env_reaches_child_unchanged() {
        // Arrange: Prepare /usr/bin/env with OLDPWD set.
        let command = Command::new("/usr/bin/env").env("OLDPWD", "/");

        // Act: Start it and read OLDPWD from the child's environment.
        let oldpwd = child_env_value(&command, "OLDPWD");

        // Assert: It arrives as the value that was set, unchanged.
        assert_eq!(oldpwd.as_deref(), Some("/"));
    }

    // Summary: Dropping the writer makes the child's read reach EOF.
    #[test]
    fn dropping_the_writer_gives_the_child_eof() {
        // Arrange: Start an sh that reads standard input until EOF and then prints a marker.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("cat >/dev/null; printf eof");
        let Pty {
            reader,
            writer,
            mut child,
        } = Pty::spawn(&command, 80, 24).unwrap();

        // Act: Drop the writer and read to EOF within the time limit.
        drop(writer);
        let output = read_to_end_within(reader, &mut child);

        // Assert: The child receives EOF, prints the marker, and exits.
        assert!(output.ends_with(b"eof"), "{output:?}");
        assert!(wait_or_kill(&mut child).success);
    }

    const SIGNAL_PROBE: &str = r#"print join(",", map { "$_=" . ($SIG{$_} // "DEFAULT") } qw(HUP INT QUIT TERM ALRM PIPE))"#;

    struct IgnoredSignals(Vec<(libc::c_int, libc::sighandler_t)>);

    impl IgnoredSignals {
        fn new(signals: &[libc::c_int]) -> IgnoredSignals {
            // SAFETY: Sets the signal disposition to SIG_IGN and remembers the previous
            // disposition.
            let saved = signals
                .iter()
                .map(|signal| (*signal, unsafe { libc::signal(*signal, libc::SIG_IGN) }))
                .collect();
            IgnoredSignals(saved)
        }
    }

    impl Drop for IgnoredSignals {
        fn drop(&mut self) {
            for (signal, handler) in &self.0 {
                // SAFETY: Restores the previous disposition remembered in `new`.
                unsafe { libc::signal(*signal, *handler) };
            }
        }
    }

    // Summary: Signals that the parent ignores are also reset to their default disposition in the
    // child.
    #[test]
    fn child_signal_dispositions_are_default() {
        // Arrange: In the parent, ignore SIGHUP, SIGINT, SIGQUIT, SIGTERM, and SIGALRM (SIGPIPE is
        // already ignored by Rust's startup).
        let _ignored = IgnoredSignals::new(&[
            libc::SIGHUP,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGTERM,
            libc::SIGALRM,
        ]);
        let command = Command::new("/usr/bin/perl").arg("-e").arg(SIGNAL_PROBE);

        // Act: Start a perl that prints the disposition of each signal, and read the output to the
        // end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = String::from_utf8(read_all(&mut pty)).unwrap();

        // Assert: Every one has the default disposition.
        assert_eq!(
            output,
            "HUP=DEFAULT,INT=DEFAULT,QUIT=DEFAULT,TERM=DEFAULT,ALRM=DEFAULT,PIPE=DEFAULT"
        );
    }

    // Summary: Even if the thread that started the child blocks signals, no signal is blocked in
    // the child.
    #[test]
    fn child_signal_mask_is_empty() {
        // Arrange: Prepare a perl that prints the number of blocked signals.
        let probe = r#"use POSIX; my $old = POSIX::SigSet->new; sigprocmask(SIG_BLOCK, POSIX::SigSet->new, $old); print scalar(grep { $old->ismember($_) } 1..31)"#;
        let command = Command::new("/usr/bin/perl").arg("-e").arg(probe);

        // Act: Start it from a thread that blocks SIGUSR1, SIGUSR2, and SIGTERM, and read the
        // output to the end.
        let output = thread::spawn(move || {
            // SAFETY: Changes only this thread's mask. The thread ends, so it is not restored.
            unsafe {
                let mut blocked: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut blocked);
                for signal in [libc::SIGUSR1, libc::SIGUSR2, libc::SIGTERM] {
                    libc::sigaddset(&mut blocked, signal);
                }
                libc::pthread_sigmask(libc::SIG_SETMASK, &blocked, ptr::null_mut());
            }
            let mut pty = Pty::spawn(&command, 80, 24).unwrap();
            String::from_utf8(read_all(&mut pty)).unwrap()
        })
        .join()
        .unwrap();

        // Assert: The number of blocked signals is 0.
        assert_eq!(output, "0");
    }

    // Summary: The master and the slave have FD_CLOEXEC set.
    #[test]
    fn master_and_slave_are_close_on_exec() {
        // Act: Open a PTY.
        let pty = posix::open_pty(80, 24).unwrap();

        // Assert: Both have FD_CLOEXEC set, and their numbers are 3 or above.
        for fd in [pty.fd.as_raw_fd(), pty.slave.as_raw_fd()] {
            // SAFETY: Only reads the flags of an open fd.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(
                flags & libc::FD_CLOEXEC != 0 && fd > 2,
                "fd={fd} flags={flags}"
            );
        }
    }

    // Summary: Even when the working folder is a relative path, a relative program starting with ./
    // is started from inside that folder.
    #[test]
    fn relative_working_directory_resolves_relative_program() {
        // Arrange: Create a temporary folder under the current folder and put an executable in it.
        let dir = tempfile::Builder::new()
            .prefix("pty-relative-")
            .tempdir_in(".")
            .unwrap();
        let name = dir.path().file_name().unwrap().to_owned();
        let script = dir.path().join("probe");
        std::fs::write(&script, "#!/bin/sh\nprintf found").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let command = Command::new("./probe").cwd(name);

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);

        // Assert: The executable runs.
        assert_eq!(output, b"found");
    }

    // Summary: An executable text file without `#!` is re-run with sh, and the output and exit code
    // 0 are obtained.
    #[test]
    fn spawning_a_text_file_without_a_shebang_runs_it_with_sh() {
        // Arrange: Create a file with execute permission that does not start with `#!` and contains
        // sh statements.
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("no-shebang");
        std::fs::write(&script, "printf hello-from-sh").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        // Act: Start it, read the output to the end, and wait for the exit.
        let mut pty = Pty::spawn(&Command::new(&script), 80, 24).unwrap();
        let output = read_all(&mut pty);
        let status = pty.child.wait().unwrap();

        // Assert: sh runs the statements, and the exit code is 0.
        assert_eq!(output, b"hello-from-sh");
        assert_eq!(
            status,
            ExitStatus {
                exit_code: 0,
                success: true
            }
        );
    }

    // Summary: A start where `exec` fails gives Err, and the child that was spawned is reaped and
    // does not remain.
    #[test]
    fn spawning_a_command_that_exec_rejects_fails_and_leaves_no_child() {
        // Arrange: Build a command for which `execve` fails with E2BIG because the total size of
        // the arguments exceeds the limit.
        let command = Command::new("/bin/sh").arg("x".repeat(4 << 20));

        // Act: Start it and check the spawned child without waiting for it to be reaped.
        let result = Pty::spawn(&command, 80, 24);
        // SAFETY: `waitpid` only returns `ECHILD` for a pid that has been reaped and is no longer a
        // child.
        let waited =
            unsafe { libc::waitpid(posix::last_forked_pid(), ptr::null_mut(), libc::WNOHANG) };
        let waited_errno = io::Error::last_os_error().raw_os_error();

        // Assert: The `exec` failure (E2BIG) gives Err, and the spawned child has been reaped and
        // does not remain.
        assert_eq!(
            result.err().and_then(|e| e.raw_os_error()),
            Some(libc::E2BIG)
        );
        assert_eq!((waited, waited_errno), (-1, Some(libc::ECHILD)));
    }

    // Summary: A start where the child cannot open `/dev/tty` gives Err with PermissionDenied.
    #[test]
    #[ignore = "needs a sandbox that denies /dev/tty; spawn_reports_a_dev_tty_open_failure runs it"]
    fn spawn_without_access_to_dev_tty_is_permission_denied() {
        // Act: Start a program.
        let result = Pty::spawn(&Command::new("/usr/bin/true").cwd("/"), 80, 24);

        // Assert: The result is Err with PermissionDenied.
        assert_eq!(
            result.err().map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
    }

    // Summary: A failure to open `/dev/tty` in the child is reported as a failure to start it.
    #[test]
    fn spawn_reports_a_dev_tty_open_failure() {
        // Arrange: Prepare a run of only the ignored test that expects the failure, in this test
        // binary, under a sandbox that denies `/dev/tty`.
        let mut sandboxed = std::process::Command::new("/usr/bin/sandbox-exec");
        sandboxed
            .arg("-p")
            .arg(r#"(version 1)(allow default)(deny file-read* file-write* (literal "/dev/tty"))"#)
            .arg(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("tests::spawn_without_access_to_dev_tty_is_permission_denied")
            .arg("--ignored");

        // Act: Run it.
        let run = sandboxed.output().unwrap();

        // Assert: Exactly one test ran, and it passed.
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            run.status.success() && stdout.contains("test result: ok. 1 passed; 0 failed;"),
            "{}\n{stdout}\n{}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
    }

    fn assert_all_reaped(pids: &[libc::pid_t]) {
        let mut pending: Vec<libc::pid_t> = pids.to_vec();
        let reaped = test_wait::wait_until(|| {
            pending.retain(|pid| posix::try_wait(*pid).unwrap().is_none());
            pending.is_empty()
        });
        for pid in &pending {
            // SAFETY: Sends SIGKILL to our own child that did not exit.
            unsafe { libc::kill(*pid, libc::SIGKILL) };
        }
        assert!(reaped, "children that did not exit: {pending:?}");
    }

    // Summary: Even if the master is closed right after starting, no child remains.
    #[test]
    fn closing_the_master_right_after_spawn_leaves_no_child() {
        // Arrange: Repeatedly start an sh that waits for input.
        let command = Command::new("/bin/sh").arg("-c").arg("read line");
        let mut pids = Vec::new();

        // Act: Right after each start, close every end of the PTY.
        for _ in 0..50 {
            let pty = Pty::spawn(&command, 80, 24).unwrap();
            pids.push(pty.child.pid);
            drop(pty);
        }

        // Assert: All the children have exited and can be reaped.
        assert_all_reaped(&pids);
    }

    // Summary: The output of a child that is not a shell reaches a reader that starts 1 second after
    // the child was started.
    #[test]
    fn output_of_an_exited_child_reaches_a_late_reader() {
        // Arrange: Start echo, which prints and exits, and leave its output unread for 1 second.
        // XNU discards unread output about 0.6 seconds after the last close of a terminal.
        let mut pty = Pty::spawn(&Command::new("/bin/echo").arg("kept"), 80, 24).unwrap();
        thread::sleep(Duration::from_secs(1));

        // Act: Read the output to the end.
        let output = read_all(&mut pty);

        // Assert: All of the output arrives before EOF.
        assert_eq!(output, b"kept\r\n");
    }

    // Summary: Reads reach EOF, and the child exits, while a process it left behind is still
    // running.
    #[test]
    fn reader_reaches_eof_while_a_process_left_by_the_child_is_running() {
        // Arrange: Start an sh that leaves behind a sleep that ignores SIGHUP and lasts longer than
        // `test_wait::TIMEOUT`, prints the sleep's pid, and exits.
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg("trap '' HUP; sleep 30 & printf '%s' $!");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();

        // Act: Read the output to the end.
        let output = String::from_utf8(read_all(&mut pty)).unwrap();

        // Assert: EOF arrives while the sleep is still alive, and the child exits successfully.
        let sleeper: libc::pid_t = output.parse().unwrap();
        let alive = process_exists(sleeper);
        // SAFETY: Sends SIGKILL to the sleep that this test's child started.
        unsafe { libc::kill(sleeper, libc::SIGKILL) };
        assert!(alive);
        assert!(wait_or_kill(&mut pty.child).success);
    }

    fn wait_for_output(master: libc::c_int) -> bool {
        let mut poll = libc::pollfd {
            fd: master,
            events: libc::POLLIN,
            revents: 0,
        };
        let limit = test_wait::TIMEOUT.as_millis() as libc::c_int;
        // SAFETY: `poll` is one `pollfd` that stays alive for the duration of the call.
        unsafe { libc::poll(&mut poll, 1, limit) == 1 }
    }

    // Summary: A child whose output nobody reads exits and can be reaped after the Pty is dropped.
    #[test]
    fn dropping_a_pty_that_was_never_read_lets_the_child_exit() {
        // Arrange: Start echo and wait for its output to arrive, without reading it.
        let pty = Pty::spawn(&Command::new("/bin/echo").arg("unread"), 80, 24).unwrap();
        let pid = pty.child.pid;
        assert!(wait_for_output(pty.child.master.as_raw_fd()));

        // Act: Drop the Pty and wait for the child's exit.
        drop(pty);
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(posix::wait(pid));
        });
        let status = receiver.recv_timeout(test_wait::TIMEOUT);
        if status.is_err() {
            // SAFETY: Sends SIGKILL to our own child that did not exit.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }

        // Assert: The child was reaped.
        assert!(matches!(status, Ok(Ok(_))), "{status:?}");
    }

    // Summary: Even when the number of open fds exceeds what one query returns, no fd outside 0, 1,
    // and 2 reaches the child.
    #[test]
    fn child_receives_no_descriptors_when_the_parent_has_more_than_one_batch() {
        // Arrange: Raise the fd limit to 1024 or more, and in the parent open 600 fds without
        // close-on-exec. Prepare an sh that counts them.
        // SAFETY: Reads the limit and raises it if it is too low. Opens `/dev/null` for reading and
        // duplicates it to a number of 100 or more with `F_DUPFD`. The fds are closed at the end.
        let opened = unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
            if limit.rlim_cur < 1024 {
                limit.rlim_cur = 1024.min(limit.rlim_max);
                assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
            }
            let base = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
            let mut opened = vec![base];
            for _ in 0..600 {
                let fd = libc::fcntl(base, libc::F_DUPFD, 100);
                assert!(fd >= 100, "could not open the fd");
                opened.push(fd);
            }
            opened
        };
        let top = *opened.iter().max().unwrap();
        let script = "i=3; while [ $i -le $1 ]; do [ -e /dev/fd/$i ] && printf '%s ' $i; i=$((i+1)); done; printf end";
        let command = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .arg("sh")
            .arg((top + 1).to_string());

        // Act: Start it and read the output to the end.
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let output = read_all(&mut pty);
        for fd in opened {
            // SAFETY: Closes each fd opened above exactly once.
            unsafe { libc::close(fd) };
        }

        // Assert: No fd numbered 3 or above is open.
        assert_eq!(String::from_utf8(output).unwrap(), "end");
    }

    fn descriptors_on_terminal(name: &str) -> Vec<libc::c_int> {
        (3..1024)
            .filter(|fd| {
                let mut buffer = [0 as libc::c_char; 128];
                // SAFETY: `buffer` can be written for 128 bytes. For an fd that is not open, only
                // an error is returned.
                let result = unsafe { libc::ttyname_r(*fd, buffer.as_mut_ptr(), buffer.len()) };
                // SAFETY: On success, `buffer` is NUL-terminated.
                result == 0
                    && unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_bytes() == name.as_bytes()
            })
            .collect()
    }

    // Summary: After the child starts, the parent does not hold the PTY's slave.
    #[test]
    fn parent_holds_no_slave_after_spawn() {
        // Arrange: Start an sh that prints its own terminal's name and waits for input, and read
        // that name.
        let command = Command::new("/bin/sh").arg("-c").arg("tty; read line");
        let mut pty = Pty::spawn(&command, 80, 24).unwrap();
        let mut name = Vec::new();
        while !name.ends_with(b"\n") {
            let mut byte = [0u8; 1];
            assert_eq!(pty.reader.read(&mut byte).unwrap(), 1);
            name.push(byte[0]);
        }
        let name = String::from_utf8(name).unwrap().trim_end().to_owned();

        // Act: Among the fds the parent has open, look for the one that resolves to that terminal's
        // name.
        let held = descriptors_on_terminal(&name);

        pty.writer.write_all(b"\n").unwrap();
        let _ = pty.child.kill();

        // Assert: The parent's fds contain no slave of that terminal (the master's fd has a
        // different name).
        assert_eq!(held, Vec::<libc::c_int>::new(), "{name}");
    }
}
