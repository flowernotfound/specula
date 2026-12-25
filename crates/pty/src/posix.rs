//! Opens a PTY, spawns a child with `fork` and `execve`, and waits for and terminates it.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::ptr;
use std::sync::Once;
use std::time::{Duration, Instant};

use crate::Command;

const ENV_SHELL_FALLBACK: &str = "/bin/sh";
const HUP_GRACE: Duration = Duration::from_millis(200);
const CHILD_DEFAULT_SIGNALS: [libc::c_int; 7] = [
    libc::SIGCHLD,
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGALRM,
    libc::SIGPIPE,
];
const FD_LIST_BATCH: usize = 256;
const FALLBACK_FD_LIMIT: libc::c_long = 1 << 16;
const EXEC_FAILED_EXIT_CODE: libc::c_int = 127;

#[cfg(test)]
thread_local! {
    static LAST_FORKED: std::cell::Cell<libc::pid_t> = const { std::cell::Cell::new(0) };
}

/// The pid of the child that this thread most recently `fork`ed.
#[cfg(test)]
pub(crate) fn last_forked_pid() -> libc::pid_t {
    LAST_FORKED.get()
}

unsafe extern "C" {
    fn notify_register_check(name: *const libc::c_char, out_token: *mut libc::c_int) -> u32;
    fn notify_cancel(token: libc::c_int) -> u32;
}

pub(crate) struct Master {
    pub(crate) fd: OwnedFd,
    pub(crate) slave: OwnedFd,
}

/// Opens the master and the slave. Both get numbers outside 0, 1, and 2, and have `FD_CLOEXEC` set.
pub(crate) fn open_pty(cols: u16, rows: u16) -> io::Result<Master> {
    let mut master: RawFd = -1;
    let mut slave: RawFd = -1;
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: The two output fds and `size` stay alive for the duration of the call. No name or
    // termios is passed (null).
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: An fd with no other owner, returned by a successful `openpty`.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    Ok(Master {
        fd: above_stdio(master)?,
        slave: above_stdio(slave)?,
    })
}

/// Duplicates `fd` into an fd numbered 3 or above with `FD_CLOEXEC` set, and returns it. The
/// original fd is closed.
fn above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: `fd` is an open fd. On success, it returns a new fd.
    let moved = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if moved == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: An fd with no other owner, returned by `fcntl`.
    Ok(unsafe { OwnedFd::from_raw_fd(moved) })
}

pub(crate) fn resize(master: RawFd, cols: u16, rows: u16, px_w: u16, px_h: u16) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: px_w,
        ws_ypixel: px_h,
    };
    // SAFETY: `size` stays alive for the duration of the call. TIOCSWINSZ only reads the `winsize`.
    let result =
        unsafe { libc::ioctl(master, libc::TIOCSWINSZ as _, &size as *const libc::winsize) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The master's foreground process group. `None` when it cannot be read.
pub(crate) fn foreground_pgid(master: RawFd) -> Option<libc::pid_t> {
    // SAFETY: `tcgetpgrp` only reads the fd.
    let pgid = unsafe { libc::tcgetpgrp(master) };
    (pgid > 0).then_some(pgid)
}

fn cstring(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot pass a string that contains NUL",
        )
    })
}

fn passwd_entry() -> Option<(Option<OsString>, Option<OsString>)> {
    // SAFETY: The returned struct is in static storage and can be overwritten by the next `getpw*`
    // on any thread. Here, the string that was read is copied and returned right away.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() {
            return None;
        }
        let read = |field: *const libc::c_char| {
            (!field.is_null())
                .then(|| OsStr::from_bytes(CStr::from_ptr(field).to_bytes()).to_owned())
        };
        Some((read((*entry).pw_shell), read((*entry).pw_dir)))
    }
}

fn is_executable(path: &Path) -> bool {
    cstring(path.as_os_str()).is_ok_and(|path| {
        // SAFETY: `path` is a NUL-terminated string.
        unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
    })
}

/// Returns the environment made by layering `command.env` on `env` (the parent's environment). When
/// `SHELL` is not in `env`, it is filled in with the shell from the password database (or `/bin/sh`
/// if that cannot be executed).
fn environment(mut env: Vec<(OsString, OsString)>, command: &Command) -> Vec<(OsString, OsString)> {
    if !env.iter().any(|(key, _)| key == "SHELL") {
        let shell = passwd_entry()
            .and_then(|(shell, _)| shell)
            .filter(|shell| is_executable(Path::new(shell)))
            .unwrap_or_else(|| ENV_SHELL_FALLBACK.into());
        env.push(("SHELL".into(), shell));
    }
    for (key, value) in &command.env {
        match env.iter_mut().find(|(existing, _)| existing == key) {
            Some(entry) => entry.1 = value.clone(),
            None => env.push((key.clone(), value.clone())),
        }
    }
    env
}

fn env_value<'a>(env: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsString> {
    env.iter()
        .find(|(existing, _)| existing == key)
        .map(|(_, v)| v)
}

/// The default working folder: `HOME`, else the value from the password database, else `/`. A
/// `HOME` that is not UTF-8 is not used.
fn home_dir(env: &[(OsString, OsString)]) -> PathBuf {
    if let Some(home) = env_value(env, "HOME").filter(|home| home.to_str().is_some()) {
        return home.into();
    }
    match passwd_entry() {
        Some((_, Some(home))) => home.into(),
        _ => "/".into(),
    }
}

/// Decides where the program's executable is. A name starting with `./` or `../` is resolved from
/// the working folder; any other relative name (which may contain `/`) is searched for in each
/// folder of `PATH` in `env`. An absolute path is used as is.
fn resolve_program(
    program: &OsStr,
    cwd: &Path,
    env: &[(OsString, OsString)],
) -> io::Result<PathBuf> {
    let program_path = Path::new(program);
    if program_path.is_relative() {
        if matches!(
            program_path.components().next(),
            Some(Component::CurDir | Component::ParentDir)
        ) {
            return check_executable(cwd.join(program_path));
        }
        let Some(path) = env_value(env, "PATH") else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no PATH to look for {} in", program_path.display()),
            ));
        };
        for dir in std::env::split_paths(path) {
            let candidate = cwd.join(dir).join(program_path);
            if !candidate.is_dir() && is_executable(&candidate) {
                return Ok(candidate);
            }
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} not found in PATH", program_path.display()),
        ));
    }
    check_executable(program_path.to_owned())
}

fn check_executable(path: PathBuf) -> io::Result<PathBuf> {
    if path.is_dir() {
        return Err(io::Error::other(format!(
            "{} is a directory",
            path.display()
        )));
    }
    if !is_executable(&path) {
        let kind = if path.exists() {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::NotFound
        };
        return Err(io::Error::new(
            kind,
            format!("{} is not executable", path.display()),
        ));
    }
    Ok(path)
}

/// Prepares in the parent, before `fork`, what the child will use.
struct Launch {
    program: CString,
    _argv: Vec<CString>,
    argv_ptrs: Vec<*const libc::c_char>,
    /// The argv passed to `/bin/sh` when `execve` fails with ENOEXEC. As with `execvp`, it is laid
    /// out as `[argv[0], resolved path, original arguments...]`.
    shell_argv_ptrs: Vec<*const libc::c_char>,
    _envp: Vec<CString>,
    envp_ptrs: Vec<*const libc::c_char>,
    cwd: CString,
    empty_mask: libc::sigset_t,
    fallback_fd_limit: libc::c_int,
}

impl Launch {
    fn prepare(command: &Command, parent_env: Vec<(OsString, OsString)>) -> io::Result<Launch> {
        let env = environment(parent_env, command);
        let chosen = command
            .cwd
            .as_ref()
            .filter(|dir| dir.is_dir())
            .cloned()
            .unwrap_or_else(|| home_dir(&env));
        let cwd = std::path::absolute(chosen)?;
        let program = resolve_program(&command.program, &cwd, &env)?;

        let mut argv = vec![cstring(&command.program)?];
        for arg in &command.args {
            argv.push(cstring(arg)?);
        }
        let mut envp = Vec::with_capacity(env.len());
        for (key, value) in &env {
            let mut entry = key.as_bytes().to_vec();
            entry.push(b'=');
            entry.extend_from_slice(value.as_bytes());
            envp.push(CString::new(entry).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot pass an environment variable that contains NUL",
                )
            })?);
        }
        let null_terminated = |strings: &[CString]| -> Vec<*const libc::c_char> {
            strings
                .iter()
                .map(|string| string.as_ptr())
                .chain([ptr::null()])
                .collect()
        };
        // SAFETY: `sigemptyset` initializes the `sigset_t` that is passed to an empty set.
        let empty_mask = unsafe {
            let mut mask: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut mask);
            mask
        };
        // SAFETY: `sysconf` only reads a value.
        let open_max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
        let program = cstring(program.as_os_str())?;
        let shell_argv_ptrs = [argv[0].as_ptr(), program.as_ptr()]
            .into_iter()
            .chain(argv[1..].iter().map(|arg| arg.as_ptr()))
            .chain([ptr::null()])
            .collect();
        Ok(Launch {
            program,
            argv_ptrs: null_terminated(&argv),
            shell_argv_ptrs,
            _argv: argv,
            envp_ptrs: null_terminated(&envp),
            _envp: envp,
            cwd: cstring(cwd.as_os_str())?,
            empty_mask,
            fallback_fd_limit: open_max.clamp(libc::c_long::from(3), FALLBACK_FD_LIMIT) as _,
        })
    }
}

/// On macOS, after fork, a child sometimes aborted and was left behind because of libnotify's
/// first-time initialization.
fn init_libnotify() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let mut token: libc::c_int = 0;
        // SAFETY: The name is a NUL-terminated string, and `token` is a writable location. On
        // success, the token that was obtained is discarded.
        unsafe {
            if notify_register_check(c"specula.pty.init".as_ptr(), &mut token) == 0 {
                notify_cancel(token);
            }
        }
    });
}

/// Returns, as (read end, write end), a pipe that tells the parent the errno when the child fails
/// in `exec`. Both are numbered 3 or above and have `FD_CLOEXEC` set. When `exec` succeeds, the
/// write end closes and the read end reaches EOF.
fn report_pipe() -> io::Result<(File, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: `fds` can hold two fds.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: An fd with no other owner, returned by a successful `pipe`.
    let (read_end, write_end) =
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    Ok((File::from(above_stdio(read_end)?), above_stdio(write_end)?))
}

/// Spawns `command` with `slave` as its controlling terminal and returns the child's pid. When
/// `exec` fails, reaps the child and returns `Err`. Passes no fd other than 0, 1, and 2.
pub(crate) fn spawn(command: &Command, slave: RawFd) -> io::Result<libc::pid_t> {
    init_libnotify();
    let launch = Launch::prepare(command, std::env::vars_os().collect())?;
    let (mut report_read, report_write) = report_pipe()?;

    // SAFETY: The child (return value 0) runs only `exec_in_child`.
    let pid = unsafe { libc::fork() };
    if pid == -1 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // SAFETY: In the child, `launch` and the two fds are valid.
        unsafe { exec_in_child(&launch, slave, report_write.as_raw_fd()) }
    }
    #[cfg(test)]
    LAST_FORKED.set(pid);
    drop(report_write);

    let mut buffer = [0u8; size_of::<libc::c_int>()];
    let mut filled = 0;
    while filled < buffer.len() {
        match report_read.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                kill_and_reap(pid);
                return Err(error);
            }
        }
    }
    match filled {
        0 => Ok(pid),
        len if len == buffer.len() => {
            reap(pid);
            Err(io::Error::from_raw_os_error(libc::c_int::from_ne_bytes(
                buffer,
            )))
        }
        _ => {
            kill_and_reap(pid);
            Err(io::Error::from(io::ErrorKind::UnexpectedEof))
        }
    }
}

fn reap(pid: libc::pid_t) {
    let _ = wait(pid);
}

fn kill_and_reap(pid: libc::pid_t) {
    let _ = signal(pid, libc::SIGKILL);
    reap(pid);
}

/// In the `fork`ed child, proceeds to `execve`. If `execve` fails with ENOEXEC, runs it again with
/// `/bin/sh`. On failure, writes the errno to `report` and exits. In the child, calls only libc
/// functions that are expected not to allocate memory or take locks.
///
/// # Safety
///
/// Call this in the child right after `fork`, while `launch`, `slave`, and `report` remain valid.
unsafe fn exec_in_child(launch: &Launch, slave: RawFd, report: RawFd) -> ! {
    // SAFETY: All the arguments are valid.
    unsafe {
        if libc::setsid() == -1 || libc::ioctl(slave, libc::TIOCSCTTY as _, 0) == -1 {
            fail_exec(report);
        }
        keep_unread_output_after_exit(report);
        for stdio in 0..3 {
            if libc::dup2(slave, stdio) == -1 || libc::fcntl(stdio, libc::F_SETFD, 0) == -1 {
                fail_exec(report);
            }
        }
        for signal in CHILD_DEFAULT_SIGNALS {
            if libc::signal(signal, libc::SIG_DFL) == libc::SIG_ERR {
                fail_exec(report);
            }
        }
        if libc::sigprocmask(libc::SIG_SETMASK, &launch.empty_mask, ptr::null_mut()) == -1 {
            fail_exec(report);
        }
        close_inherited_fds(report, launch.fallback_fd_limit);
        if libc::chdir(launch.cwd.as_ptr()) == -1 {
            fail_exec(report);
        }
        libc::execve(
            launch.program.as_ptr(),
            launch.argv_ptrs.as_ptr(),
            launch.envp_ptrs.as_ptr(),
        );
        // A file without `#!` is run again with `/bin/sh`, as `execvp` does.
        if *libc::__error() == libc::ENOEXEC {
            libc::execve(
                c"/bin/sh".as_ptr(),
                launch.shell_argv_ptrs.as_ptr(),
                launch.envp_ptrs.as_ptr(),
            );
        }
        fail_exec(report)
    }
}

/// # Safety
///
/// Call this in the child right after `fork`, once it has a controlling terminal, while `report`
/// remains valid.
unsafe fn keep_unread_output_after_exit(report: RawFd) {
    // XNU discards unread output about 0.6 s after the last close of a terminal. A session leader
    // that opened `/dev/tty` instead waits on exit until the output is read or the master is closed.
    // Seen on xnu-11215 (macOS 15). Remove this once the last close keeps unread output.
    // SAFETY: The path is a NUL-terminated string. `open` and `close` are async-signal-safe.
    // `report` remains valid by the caller's contract, as `fail_exec` requires.
    unsafe {
        let tty = libc::open(
            c"/dev/tty".as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC,
        );
        if tty == -1 {
            fail_exec(report);
        }
        libc::close(tty);
    }
}

/// Writes the errno to `report` and ends the child.
///
/// # Safety
///
/// Call this in the child right after `fork`, while `report` remains valid.
unsafe fn fail_exec(report: RawFd) -> ! {
    // SAFETY: `__error` returns the location of the calling thread's errno. `write` and `_exit` are
    // async-signal-safe.
    unsafe {
        let errno = *libc::__error();
        libc::write(report, (&raw const errno).cast(), size_of::<libc::c_int>());
        libc::_exit(EXEC_FAILED_EXIT_CODE)
    }
}

/// Closes every fd outside 0, 1, 2, and `keep`. Reads the open fds with `proc_pidinfo`, and when
/// that cannot be read, closes them one by one up to the upper limit on numbers.
///
/// # Safety
///
/// Call this in the child right after `fork`.
unsafe fn close_inherited_fds(keep: RawFd, fallback_limit: libc::c_int) {
    // SAFETY: `proc_fdinfo` is a struct of only integers and may be initialized with 0. `entries`
    // can be written for `size` bytes.
    unsafe {
        let mut entries: [libc::proc_fdinfo; FD_LIST_BATCH] = std::mem::zeroed();
        let size = size_of_val(&entries) as libc::c_int;
        let pid = libc::getpid();
        loop {
            let filled = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                entries.as_mut_ptr().cast(),
                size,
            );
            if filled <= 0 {
                for fd in 3..fallback_limit {
                    if fd != keep {
                        libc::close(fd);
                    }
                }
                return;
            }
            let count = (filled as usize / size_of::<libc::proc_fdinfo>()).min(FD_LIST_BATCH);
            for entry in entries.iter().take(count) {
                if entry.proc_fd > 2 && entry.proc_fd != keep {
                    libc::close(entry.proc_fd);
                }
            }
            if count < FD_LIST_BATCH {
                return;
            }
        }
    }
}

/// How the reaped child ended. When it ended by a signal, it is treated as exit code 1, a failure.
pub(crate) fn exit_status_from_raw(raw: libc::c_int) -> crate::ExitStatus {
    if libc::WIFEXITED(raw) {
        let code = libc::WEXITSTATUS(raw) as u32;
        crate::ExitStatus {
            exit_code: code,
            success: code == 0,
        }
    } else {
        crate::ExitStatus {
            exit_code: 1,
            success: false,
        }
    }
}

pub(crate) fn try_wait(pid: libc::pid_t) -> io::Result<Option<crate::ExitStatus>> {
    let mut raw: libc::c_int = 0;
    loop {
        // SAFETY: `raw` is a writable location.
        let result = unsafe { libc::waitpid(pid, &mut raw, libc::WNOHANG) };
        match result {
            0 => return Ok(None),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            _ => return Ok(Some(exit_status_from_raw(raw))),
        }
    }
}

pub(crate) fn wait(pid: libc::pid_t) -> io::Result<crate::ExitStatus> {
    let mut raw: libc::c_int = 0;
    loop {
        // SAFETY: `raw` is a writable location.
        let result = unsafe { libc::waitpid(pid, &mut raw, 0) };
        if result != -1 {
            return Ok(exit_status_from_raw(raw));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn signal(pid: libc::pid_t, signal: libc::c_int) -> io::Result<()> {
    // SAFETY: `kill` only passes a pid and a signal number.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Sends SIGHUP and reaps a child that exits within `HUP_GRACE`. If it does not exit, sends
/// SIGKILL. When the child could be reaped, returns that status.
pub(crate) fn terminate(pid: libc::pid_t) -> io::Result<Option<crate::ExitStatus>> {
    signal(pid, libc::SIGHUP)?;
    wait_for_exit(pid, HUP_GRACE);
    if let Some(status) = try_wait(pid)? {
        return Ok(Some(status));
    }
    signal(pid, libc::SIGKILL)?;
    Ok(None)
}

/// Waits with kqueue for the child's exit notification, up to `timeout`. When registration fails,
/// returns without waiting.
fn wait_for_exit(pid: libc::pid_t, timeout: Duration) {
    // SAFETY: The kqueue fd is closed inside this function. `change` and `event` stay alive for the
    // duration of the call.
    unsafe {
        let queue = libc::kqueue();
        if queue == -1 {
            return;
        }
        let change = libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: ptr::null_mut(),
        };
        let mut event: libc::kevent = std::mem::zeroed();
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let limit = libc::timespec {
                tv_sec: remaining.as_secs() as libc::time_t,
                tv_nsec: remaining.subsec_nanos() as libc::c_long,
            };
            let result = libc::kevent(queue, &change, 1, &mut event, 1, &limit);
            let interrupted =
                result == -1 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted;
            if !interrupted || remaining.is_zero() {
                break;
            }
        }
        libc::close(queue);
    }
}

/// The master's read end. When all the slaves have closed (EIO), it is treated as EOF.
pub(crate) struct MasterReader<R>(pub(crate) R);

impl<R: Read> Read for MasterReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buffer) {
            Err(error) if error.raw_os_error() == Some(libc::EIO) => Ok(0),
            other => other,
        }
    }
}

/// The master's write end. When dropped, it sends a newline and the EOF character (`VEOF`), making
/// the child's read reach EOF.
pub(crate) struct MasterWriter(pub(crate) std::fs::File);

impl Write for MasterWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Drop for MasterWriter {
    fn drop(&mut self) {
        // SAFETY: `termios` is the output that `tcgetattr` writes, and it is read only on success.
        let eof = unsafe {
            let mut termios: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(self.0.as_raw_fd(), &mut termios) != 0 {
                return;
            }
            termios.c_cc[libc::VEOF]
        };
        // The EOF character takes effect only at the start of a line, so the newline is sent first.
        if eof != 0 {
            let _ = self.0.write_all(&[b'\n', eof]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingReader(i32);

    impl Read for FailingReader {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(self.0))
        }
    }

    // Summary: EIO when all the slaves have closed can be read as EOF.
    #[test]
    fn reader_treats_eio_as_eof() {
        // Arrange: Wrap a reader that returns EIO.
        let mut reader = MasterReader(FailingReader(libc::EIO));

        // Act & Assert: Reading returns 0 bytes.
        assert_eq!(reader.read(&mut [0u8; 8]).unwrap(), 0);
    }

    // Summary: A read failure other than EIO is returned as it is.
    #[test]
    fn reader_passes_other_errors_through() {
        // Arrange: Wrap a reader that returns EBADF.
        let mut reader = MasterReader(FailingReader(libc::EBADF));

        // Act: Read.
        let error = reader.read(&mut [0u8; 8]).unwrap_err();

        // Assert: EBADF is returned.
        assert_eq!(error.raw_os_error(), Some(libc::EBADF));
    }

    // Summary: When the parent's environment has no SHELL, an executable shell is filled in.
    #[test]
    fn environment_supplies_shell_when_the_parent_has_none() {
        // Arrange: Prepare a parent environment without SHELL and a Command that overlays nothing.
        let parent = vec![("HOME".into(), "/home/probe".into())];

        // Act: Build the environment.
        let env = environment(parent, &Command::new("x"));

        // Assert: An executable SHELL is added, keeping the parent's values.
        assert_eq!(env_value(&env, "HOME"), Some(&"/home/probe".into()));
        let shell = env_value(&env, "SHELL").unwrap();
        assert!(is_executable(Path::new(shell)), "{shell:?}");
    }

    // Summary: When the parent's environment has SHELL, it is used as it is, and the Command's
    // values are layered on top.
    #[test]
    fn environment_keeps_parent_shell_and_applies_command_values() {
        // Arrange: Prepare a parent environment with SHELL and a Command that overrides SHELL.
        let parent = vec![("SHELL".into(), "/parent/shell".into())];
        let command = Command::new("x").env("EXTRA", "1");
        let overridden = Command::new("x").env("SHELL", "/command/shell");

        // Act: Build the environment for each.
        let kept = environment(parent.clone(), &command);
        let replaced = environment(parent, &overridden);

        // Assert: The parent's SHELL remains, and the Command's values are added or override.
        assert_eq!(env_value(&kept, "SHELL"), Some(&"/parent/shell".into()));
        assert_eq!(env_value(&kept, "EXTRA"), Some(&"1".into()));
        assert_eq!(
            env_value(&replaced, "SHELL"),
            Some(&"/command/shell".into())
        );
    }
}
