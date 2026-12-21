//! Starts a real zsh on a PTY and checks that the shell integration sends the OSC 133 marks and
//! that resizing does not multiply prompts.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use ghostty_vt::{DefaultColors, Rgb};
use pty::Pty;
use session::{Command, Session};
use test_wait::wait_until;

const ZSH: &str = "/bin/zsh";
const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
const COLORS: DefaultColors = DefaultColors {
    foreground: Rgb {
        r: 255,
        g: 255,
        b: 255,
    },
    background: BLACK,
    ansi: [BLACK; 16],
};
const COLS: u16 = 80;
const NARROW_COLS: u16 = 40;
const ROWS: u16 = 24;
const READY: &str = "READY>";
const MARK_B: &str = "\x1b]133;B\x07";
const PROMPT_FIRST_LINE: &str = "P1:";

fn write_files(home: &Path, files: &[(&str, &str)]) {
    for (name, content) in files {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn zsh(home: &Path, integrated: bool, original_zdotdir: Option<&Path>) -> Command {
    let mut command = if integrated || original_zdotdir.is_some() {
        Command::new(ZSH).arg("-l")
    } else {
        Command::new("/usr/bin/env")
            .arg("-u")
            .arg("ZDOTDIR")
            .arg(ZSH)
            .arg("-l")
    };
    command = command
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "specula-test");
    if let Some(zdotdir) = original_zdotdir {
        command = command.env("ZDOTDIR", zdotdir);
    }
    if integrated {
        command = command.with_shell_integration(home, original_zdotdir.map(Into::into));
    }
    command
}

fn screen_text(session: &Session) -> String {
    session
        .with_terminal(|terminal| terminal.plain_text())
        .unwrap()
}

fn wait_for_screen_text(session: &Session, needle: &str) -> bool {
    wait_until(|| screen_text(session).contains(needle))
}

/// A FIFO for asking zsh to print the marker that `.zshrc` places.
struct MarkerFifo {
    writer: fs::File,
}

const MARKER_ZSHRC: &str = r#"
exec {MARKER_FD}<>"$HOME/marker"
_marker() { local token; read -r -u $1 token; print -rn -- $'\e]2;MARK-'$token$'\a' }
_arm_marker() { zle -F $MARKER_FD _marker }
autoload -Uz add-zle-hook-widget
add-zle-hook-widget line-init _arm_marker
"#;

fn marker_title(token: &str) -> String {
    format!("MARK-{token}")
}

fn marker_sequence(token: &str) -> String {
    format!("\x1b]2;{}\x07", marker_title(token))
}

impl MarkerFifo {
    fn create(home: &Path) -> PathBuf {
        let path = home.join("marker");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        path
    }

    fn open(path: &Path) -> Self {
        let writer = fs::OpenOptions::new().write(true).open(path).unwrap();
        Self { writer }
    }

    fn request(&mut self, token: &str) {
        self.writer
            .write_all(format!("{token}\n").as_bytes())
            .unwrap();
    }

    fn wait_for_redraw_with_two_markers(&mut self, session: &Session, token: &str) {
        for round in 1..=2 {
            let token = format!("{token}-{round}");
            self.request(&token);
            let title = marker_title(&token);
            assert!(
                wait_until(|| session.with_terminal(|terminal| terminal
                    .title()
                    .is_ok_and(|current| current == title))),
                "marker {token} did not arrive"
            );
        }
    }
}

fn count_lines(path: &Path) -> usize {
    fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

fn last_line(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    text.lines().last().map(str::to_owned)
}

fn winch_reported(winch_log: &Path, winch_count: usize, cols: u16) -> bool {
    count_lines(winch_log) >= winch_count && last_line(winch_log) == Some(cols.to_string())
}

const TWO_LINE_PROMPT_ZSHRC: &str = r#"
unsetopt PROMPT_SP
print KEEP-ME
PS1=$'P1:'"${(l:50::x:)}"$'\nREADY> '
RPROMPT='12:34'
TRAPWINCH() { print -r -- $COLUMNS >> "$HOME/winch" }
"#;

fn resize_and_settle(
    session: &Session,
    marker: &mut MarkerFifo,
    cols: u16,
    winch_count: usize,
    winch_log: &Path,
) {
    session.resize(cols, ROWS, 0, 0).unwrap();
    assert!(
        wait_until(|| winch_reported(winch_log, winch_count, cols)),
        "zsh did not receive SIGWINCH"
    );
    marker.wait_for_redraw_with_two_markers(session, &format!("resize-{winch_count}"));
}

fn collect_output(
    pty: Pty,
) -> (
    Arc<Mutex<Vec<u8>>>,
    pty::Child,
    Box<dyn std::io::Write + Send>,
) {
    let output = Arc::new(Mutex::new(Vec::new()));
    let mut reader = pty.reader;
    let sink = Arc::clone(&output);
    thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        while let Ok(len) = reader.read(&mut buffer) {
            if len == 0 {
                break;
            }
            sink.lock().unwrap().extend_from_slice(&buffer[..len]);
        }
    });
    (output, pty.child, pty.writer)
}

fn output_text(output: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&output.lock().unwrap()).into_owned()
}

fn screen_after_width_changes(integrated: bool) -> String {
    let home = tempfile::tempdir().unwrap();
    write_files(
        home.path(),
        &[(".zshrc", &format!("{TWO_LINE_PROMPT_ZSHRC}{MARKER_ZSHRC}"))],
    );
    let marker_path = MarkerFifo::create(home.path());
    let session = Session::spawn(
        &zsh(home.path(), integrated, None),
        &COLORS,
        COLS,
        ROWS,
        || {},
    )
    .unwrap();
    assert!(wait_for_screen_text(&session, READY));
    let mut marker = MarkerFifo::open(&marker_path);
    marker.wait_for_redraw_with_two_markers(&session, "start");
    let winch_log = home.path().join("winch");
    resize_and_settle(&session, &mut marker, NARROW_COLS, 1, &winch_log);
    resize_and_settle(&session, &mut marker, COLS, 2, &winch_log);
    resize_and_settle(&session, &mut marker, NARROW_COLS, 3, &winch_log);
    screen_text(&session)
}

fn first_line_count(text: &str) -> usize {
    text.lines()
        .filter(|line| line.starts_with(PROMPT_FIRST_LINE))
        .count()
}

// Summary: A two-row prompt with characters at the right edge stays on screen exactly once after
// narrowing, widening, and narrowing the width.
#[test]
fn prompt_does_not_pile_up_when_width_changes() {
    // Act: With a zsh that has the integration and a .zshrc printing a two-row prompt, change the
    // width to 40 columns, 80 columns, then 40 columns.
    let text = screen_after_width_changes(true);

    // Assert: There is exactly one first row of the prompt, and one piece of output before the
    // prompt remains.
    assert_eq!(first_line_count(&text), 1, "{text}");
    assert_eq!(text.matches("KEEP-ME").count(), 1, "{text}");
}

const REDRAWABLE_PROMPT_ZSHRC: &str = r#"
unsetopt PROMPT_SP
print KEEP-ME
PS1=$'P1:'"${(l:50::x:)}"$'\nREADY> '
RPROMPT='12:34'
TRAPWINCH() { print -r -- $COLUMNS >> "$HOME/winch" }
exec {REDRAW_FD}<>"$HOME/redraw"
_redraw() { local line; read -r -u $1 line; print -r -- $COLUMNS >> "$HOME/redrawn"; zle reset-prompt }
_arm_redraw() { zle -F $REDRAW_FD _redraw }
autoload -Uz add-zle-hook-widget
add-zle-hook-widget line-init _arm_redraw
"#;

fn screen_after_resize_and_redraw(redraw_first: bool) -> String {
    let home = tempfile::tempdir().unwrap();
    write_files(
        home.path(),
        &[(
            ".zshrc",
            &format!("{REDRAWABLE_PROMPT_ZSHRC}{MARKER_ZSHRC}"),
        )],
    );
    let fifo = home.path().join("redraw");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let marker_path = MarkerFifo::create(home.path());
    let session =
        Session::spawn(&zsh(home.path(), true, None), &COLORS, COLS, ROWS, || {}).unwrap();
    assert!(wait_for_screen_text(&session, READY));
    let mut marker = MarkerFifo::open(&marker_path);
    marker.wait_for_redraw_with_two_markers(&session, "start");
    let mut redraw_trigger = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
    let winch_log = home.path().join("winch");
    let redrawn_log = home.path().join("redrawn");

    if redraw_first {
        redraw_trigger.write_all(b"go\n").unwrap();
        assert!(
            wait_until(|| count_lines(&redrawn_log) >= 1),
            "zsh did not receive the redraw request"
        );
        marker.wait_for_redraw_with_two_markers(&session, "redrawn");
        resize_and_settle(&session, &mut marker, NARROW_COLS, 1, &winch_log);
    } else {
        session.resize(NARROW_COLS, ROWS, 0, 0).unwrap();
        assert!(
            wait_until(|| winch_reported(&winch_log, 1, NARROW_COLS)),
            "zsh did not receive SIGWINCH"
        );
        redraw_trigger.write_all(b"go\n").unwrap();
        assert!(
            wait_until(|| count_lines(&redrawn_log) >= 1),
            "zsh did not receive the redraw request"
        );
        marker.wait_for_redraw_with_two_markers(&session, "redrawn");
    }
    screen_text(&session)
}

// Summary: Resizing after the shell has finished redrawing still leaves exactly one prompt on
// screen.
#[test]
fn prompt_does_not_pile_up_when_resized_after_redraw() {
    // Act: Request a redraw and wait for it to appear on screen, then change to 40 columns and wait
    // for the redraw after SIGWINCH.
    let text = screen_after_resize_and_redraw(true);

    // Assert: There is exactly one first row of the prompt, and one piece of output before the
    // prompt remains.
    assert_eq!(first_line_count(&text), 1, "{text}");
    assert_eq!(text.matches("KEEP-ME").count(), 1, "{text}");
}

// Summary: Even when the shell redraws after zsh has received the resize via SIGWINCH, exactly one
// prompt stays on screen.
#[test]
fn prompt_does_not_pile_up_when_redrawn_after_sigwinch() {
    // Act: Change to 40 columns and wait for zsh to handle SIGWINCH, then request a redraw and wait
    // for it to appear on screen.
    let text = screen_after_resize_and_redraw(false);

    // Assert: There is exactly one first row of the prompt, and one piece of output before the
    // prompt remains.
    assert_eq!(first_line_count(&text), 1, "{text}");
    assert_eq!(text.matches("KEEP-ME").count(), 1, "{text}");
}

// Summary: A zsh without the integration piles up prompts on screen under the same width changes.
#[test]
fn prompt_piles_up_without_integration_when_width_changes() {
    // Act: With a zsh without the integration, change the width to 40 columns, 80 columns, then 40
    // columns.
    let text = screen_after_width_changes(false);

    // Assert: Two or more first rows of the prompt remain.
    assert!(first_line_count(&text) >= 2, "{text}");
}

// Summary: zsh sends the marks for prompt start, prompt end, before command execution, and command
// end in the same order under any theme.
#[test]
fn zsh_sends_prompt_and_command_marks_in_order() {
    let zshrcs = [
        ("static", "PS1='READY> '\n"),
        (
            "precmd_functions",
            "_theme() { PS1='READY> ' }\nprecmd_functions+=(_theme)\n",
        ),
        ("precmd", "precmd() { PS1='READY> ' }\n"),
    ];
    for (name, zshrc) in zshrcs {
        // Arrange: Start a zsh with the integration, using a HOME that holds a .zshrc setting the
        // prompt.
        let home = tempfile::tempdir().unwrap();
        write_files(
            home.path(),
            &[(".zshrc", &format!("unsetopt PROMPT_SP\n{zshrc}"))],
        );
        let pty = Pty::spawn(&zsh(home.path(), true, None), COLS, ROWS).unwrap();
        let (output, mut child, mut writer) = collect_output(pty);
        assert!(wait_until(|| output_text(&output).contains("READY> ")));

        // Act: Run a command that exits with exit code 3, and wait for the next prompt.
        std::io::Write::write_all(&mut writer, b"(exit 3)\n").unwrap();
        assert!(
            wait_until(|| output_text(&output).matches(MARK_B).count() >= 2),
            "{name}: {:?}",
            output_text(&output)
        );
        let _ = child.kill();

        // Assert: The marks appear in the order A, B, C, D;3, A, B, and there is no D before the
        // first prompt.
        let text = output_text(&output);
        let marks: Vec<&str> = text
            .split("\x1b]133;")
            .skip(1)
            .map(|rest| rest.split('\x07').next().unwrap())
            .collect();
        assert_eq!(
            marks,
            ["A;redraw=1", "B", "C", "D;3", "A;redraw=1", "B"],
            "{name}: {text:?}"
        );
    }
}

// Summary: Even when the prompt settings change how `%` is interpreted, the mark strings do not
// appear on screen and the prompt appears as is.
#[test]
fn marks_do_not_leak_into_unusual_prompts() {
    let cases = [
        (
            "prompt_percent off",
            "unsetopt PROMPT_PERCENT\nPS1='READY> '\n",
            "READY>",
        ),
        ("single trailing percent", "PS1='READY%'\n", "READY%"),
        (
            "percent after escaped percent",
            "PS1='READY%%%'\n",
            "READY%%",
        ),
    ];
    for (name, zshrc, expected) in cases {
        // Arrange: Start a zsh with the integration, using a HOME that holds a .zshrc setting the
        // prompt.
        let home = tempfile::tempdir().unwrap();
        write_files(
            home.path(),
            &[(
                ".zshrc",
                &format!("unsetopt PROMPT_SP\n{zshrc}{MARKER_ZSHRC}"),
            )],
        );
        let marker_path = MarkerFifo::create(home.path());

        // Act: Wait for the first prompt, then wait for the marker printed after it.
        let session =
            Session::spawn(&zsh(home.path(), true, None), &COLORS, COLS, ROWS, || {}).unwrap();
        assert!(wait_for_screen_text(&session, "READY"), "{name}");
        MarkerFifo::open(&marker_path).wait_for_redraw_with_two_markers(&session, "start");

        // Assert: The last row of the screen is only the prompt that was set.
        let text = screen_text(&session);
        let last_line = text.lines().rfind(|line| !line.trim().is_empty());
        assert_eq!(
            last_line.map(str::trim_end),
            Some(expected),
            "{name}: {text:?}"
        );
    }
}

// Summary: The prompt is drawn once when it can be built with the marks from the start, and redrawn
// only when the theme rebuilds PS1 after precmd.
#[test]
fn prompt_is_redrawn_only_when_theme_rebuilds_ps1_after_marking() {
    let cases = [
        ("static", "PS1='READY> '\n", 1),
        ("precmd", "precmd() { PS1='READY> ' }\n", 1),
        (
            "precmd_functions",
            "_theme() { PS1='READY> ' }\nprecmd_functions+=(_theme)\n",
            2,
        ),
    ];
    for (name, zshrc, expected_draws) in cases {
        // Arrange: Create a HOME holding a .zshrc that sets the prompt.
        let home = tempfile::tempdir().unwrap();
        write_files(
            home.path(),
            &[(
                ".zshrc",
                &format!("unsetopt PROMPT_SP\n{zshrc}{MARKER_ZSHRC}"),
            )],
        );
        let marker_path = MarkerFifo::create(home.path());

        // Act: Start a zsh with the integration, wait for the B mark of the first prompt, then wait
        // for the marker printed after it.
        let pty = Pty::spawn(&zsh(home.path(), true, None), COLS, ROWS).unwrap();
        let (output, mut child, _writer) = collect_output(pty);
        let marked_draws = |output: &Mutex<Vec<u8>>| output_text(output).matches(MARK_B).count();
        assert!(wait_until(|| marked_draws(&output) >= 1), "{name}");
        let mut marker = MarkerFifo::open(&marker_path);
        marker.request("start");
        assert!(
            wait_until(|| output_text(&output).contains(&marker_sequence("start"))),
            "{name}: the marker did not arrive"
        );
        let _ = child.kill();

        // Assert: The number of times the prompt text was drawn matches the expectation for each
        // theme.
        let text = output_text(&output);
        assert_eq!(
            text.matches("READY> ").count(),
            expected_draws,
            "{name}: {text:?}"
        );
    }
}

const ORDER_FILES: [&str; 4] = [".zshenv", ".zprofile", ".zshrc", ".zlogin"];

fn write_order_files(dir: &Path, order_file: &Path, extra_zshrc: &str) {
    for name in ORDER_FILES {
        let body = format!(
            "print -r -- '{name} ZDOTDIR='${{ZDOTDIR-unset}}' SPECULA_ZSH_ZDOTDIR='${{SPECULA_ZSH_ZDOTDIR-unset}} >> '{}'\n{}",
            order_file.display(),
            if name == ".zshrc" { extra_zshrc } else { "" }
        );
        fs::write(dir.join(name), body).unwrap();
    }
}

fn read_order(home: &Path, order_file: &Path, integrated: bool, zdotdir: Option<&Path>) -> String {
    let session =
        Session::spawn(&zsh(home, integrated, zdotdir), &COLORS, COLS, ROWS, || {}).unwrap();
    assert!(wait_for_screen_text(&session, READY));
    fs::read_to_string(order_file).unwrap()
}

// Summary: The user's config files are read in the same order with and without the integration,
// ZDOTDIR is the same while reading, and the integration's environment variables do not remain.
#[test]
fn user_files_are_read_in_the_same_order_with_and_without_integration() {
    for with_original_zdotdir in [false, true] {
        // Arrange: Prepare a HOME or ZDOTDIR whose config files record the order they were read and
        // the ZDOTDIR.
        let home = tempfile::tempdir().unwrap();
        let zdotdir = home.path().join("zd");
        fs::create_dir(&zdotdir).unwrap();
        let (files_dir, original): (PathBuf, Option<&Path>) = if with_original_zdotdir {
            (zdotdir.clone(), Some(&zdotdir))
        } else {
            (home.path().to_path_buf(), None)
        };
        let ready_zshrc = format!("PS1='{READY}'\n");
        let order_file = home.path().join("order");
        write_order_files(&files_dir, &order_file, &ready_zshrc);

        // Act: Start with and without the integration, and read the order in which the files were
        // read.
        let plain = read_order(home.path(), &order_file, false, original);
        fs::remove_file(&order_file).unwrap();
        let integrated = read_order(home.path(), &order_file, true, original);

        // Assert: The order is that of the four files, and it is the same with and without the
        // integration.
        let expected_zdotdir =
            original.map_or("unset".to_string(), |dir| dir.display().to_string());
        let expected: String = ORDER_FILES
            .iter()
            .map(|name| format!("{name} ZDOTDIR={expected_zdotdir} SPECULA_ZSH_ZDOTDIR=unset\n"))
            .collect();
        assert_eq!(plain, expected);
        assert_eq!(integrated, expected);
    }
}

fn current_pwd(session: &Session) -> String {
    session.with_terminal(|terminal| terminal.pwd().unwrap().to_owned())
}

// Summary: A zsh with the integration sends the current folder via OSC 7 at every prompt, encoding
// spaces and Japanese as %XX.
#[test]
fn zsh_reports_current_folder_with_escaped_path() {
    // Arrange: Start a zsh with the integration and wait for the first prompt.
    let home = tempfile::tempdir().unwrap();
    write_files(
        home.path(),
        &[(".zshrc", "unsetopt PROMPT_SP\nPS1='READY> '\n")],
    );
    let session =
        Session::spawn(&zsh(home.path(), true, None), &COLORS, COLS, ROWS, || {}).unwrap();
    assert!(wait_for_screen_text(&session, READY));

    // Assert: At the first prompt, it sends a URI ending in the path of the folder it started in.
    let started_in = home.path().canonicalize().unwrap();
    assert!(
        wait_until(|| {
            let pwd = current_pwd(&session);
            pwd.starts_with("file://") && pwd.ends_with(started_in.to_str().unwrap())
        }),
        "{}",
        current_pwd(&session)
    );

    // Act: Create a folder whose name contains a space and Japanese, and cd into it.
    session
        .write_input("mkdir -p 'a b/日本 語' && cd 'a b/日本 語'\n".as_bytes())
        .unwrap();

    // Assert: At the next prompt, it sends the encoded path.
    assert!(
        wait_until(|| current_pwd(&session).ends_with("/a%20b/%E6%97%A5%E6%9C%AC%20%E8%AA%9E")),
        "{}",
        current_pwd(&session)
    );
}
