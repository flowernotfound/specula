use std::path::{Path, PathBuf};

use ghostty_vt::SemanticPrompt;

use project::display::tilde_path;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    AtPrompt,
    Running { title: Option<String> },
}

enum Name {
    Program(String),
    Folder,
}

pub struct TerminalLabel {
    start_dir: PathBuf,
    home: Option<PathBuf>,
    pwd: Option<PathBuf>,
    phase: Phase,
    marks_seen: bool,
    raw_title: String,
}

impl TerminalLabel {
    pub fn new(start_dir: PathBuf, home: Option<PathBuf>) -> TerminalLabel {
        TerminalLabel {
            start_dir,
            home,
            pwd: None,
            phase: Phase::AtPrompt,
            marks_seen: false,
            raw_title: String::new(),
        }
    }

    pub(crate) fn prompt(&mut self, prompt: SemanticPrompt) {
        self.marks_seen = true;
        self.phase = match prompt {
            SemanticPrompt::OutputStart => Phase::Running { title: None },
            SemanticPrompt::PromptStart
            | SemanticPrompt::InputStart
            | SemanticPrompt::CommandEnd => Phase::AtPrompt,
        };
    }

    pub(crate) fn title_changed(&mut self, title: &str) {
        title.clone_into(&mut self.raw_title);
        if let Phase::Running { title: running } = &mut self.phase {
            *running = (!title.is_empty()).then(|| title.to_owned());
        }
    }

    pub(crate) fn pwd_changed(&mut self, uri: &str) {
        self.pwd = pwd_from_uri(uri);
    }

    /// When `true`, the name is the name of the foreground command and can change, so it is worth
    /// reading the `job` that is passed to `label` and `tooltip`.
    pub(crate) fn needs_job(&self) -> bool {
        if self.marks_seen {
            matches!(self.phase, Phase::Running { title: None })
        } else {
            self.raw_title.is_empty()
        }
    }

    pub(crate) fn label(&self, job: Option<&str>) -> String {
        match self.name(job) {
            Name::Program(name) => name,
            Name::Folder => self.folder_name(),
        }
    }

    pub(crate) fn tooltip(&self, job: Option<&str>) -> String {
        let folder = tilde_path(self.current_dir(), self.home.as_deref());
        match self.name(job) {
            Name::Program(name) => format!("{name}\n{folder}"),
            Name::Folder => folder,
        }
    }

    fn name(&self, job: Option<&str>) -> Name {
        let program = if self.marks_seen {
            match &self.phase {
                Phase::Running { title: Some(title) } => Some(title.as_str()),
                Phase::Running { title: None } => job,
                Phase::AtPrompt => None,
            }
        } else if self.raw_title.is_empty() {
            job
        } else {
            Some(self.raw_title.as_str())
        };
        program.map_or(Name::Folder, |name| Name::Program(name.to_owned()))
    }

    pub(crate) fn current_dir(&self) -> &Path {
        match &self.pwd {
            Some(pwd) if self.marks_seen => pwd,
            _ => &self.start_dir,
        }
    }

    fn folder_name(&self) -> String {
        let dir = self.current_dir();
        if self.home.as_deref() == Some(dir) {
            return "~".to_owned();
        }
        dir.file_name().map_or_else(
            || dir.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }
}

/// Extracts the path from a `file://host/path` URI. The host is discarded and `%XX` is decoded.
/// Returns `None` for an empty value, a value that is not `file://`, a path that does not start
/// with `/`, and a value that does not decode to UTF-8.
pub(crate) fn pwd_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let decoded = percent_decode(path)?;
    Some(PathBuf::from(decoded))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    use SemanticPrompt::{CommandEnd, InputStart, OutputStart, PromptStart};

    const SHELL_TITLE: &str = "user@host:~/work";

    fn label_at(dir: &str) -> TerminalLabel {
        let mut label = TerminalLabel::new(PathBuf::from("/home/u/start"), Some("/home/u".into()));
        label.prompt(PromptStart);
        label.pwd_changed(&format!("file://host{dir}"));
        label.prompt(InputStart);
        label
    }

    // Summary: While waiting at the prompt, the name is the name of the current folder, and the
    // title that the shell set is not used.
    #[test]
    fn at_prompt_shows_folder_name_and_ignores_shell_title() {
        // Arrange: Put it in the state where the prompt was shown in folder a.
        let mut label = label_at("/home/u/a");

        // Act: The shell sets the title, followed by the mark for the start of input.
        label.title_changed(SHELL_TITLE);
        label.prompt(InputStart);

        // Assert: The name stays the folder name.
        assert_eq!(label.label(None), "a");
    }

    // Summary: At the next prompt after cd, the name changes to the new folder.
    #[test]
    fn folder_name_follows_the_next_prompt_after_cd() {
        // Arrange: Put it in the state where cd has finished running in folder a.
        let mut label = label_at("/home/u/a");
        label.prompt(OutputStart);
        label.prompt(CommandEnd);

        // Act: Report folder b and start the next prompt.
        label.pwd_changed("file://host/home/u/b");
        label.prompt(PromptStart);

        // Assert: The name is b.
        assert_eq!(label.label(None), "b");
    }

    // Summary: A title set while a command runs becomes the name, and the name returns to the
    // folder name when the command ends.
    #[test]
    fn running_title_is_shown_until_the_command_ends() {
        // Arrange: Start a command in folder a.
        let mut label = label_at("/home/u/a");
        label.prompt(OutputStart);

        // Act: The program sets a title.
        label.title_changed("job-title");

        // Assert: The name is that title.
        assert_eq!(label.label(Some("node")), "job-title");

        // Act: The command ends.
        label.prompt(CommandEnd);

        // Assert: The name returns to the folder name.
        assert_eq!(label.label(Some("node")), "a");
    }

    // Summary: With no title while a command runs, the name is the command name, and if that cannot
    // be read either, it is the folder name.
    #[test]
    fn running_without_title_shows_job_then_folder() {
        // Arrange: Start a command in folder a.
        let mut label = label_at("/home/u/a");

        // Act: The command runs without setting a title.
        label.prompt(OutputStart);

        // Assert: The name is the command name if there is one, and otherwise the folder name.
        assert_eq!(label.label(Some("sleep")), "sleep");
        assert_eq!(label.label(None), "a");
    }

    // Summary: The title that a previous command set does not remain as the name of the next
    // command.
    #[test]
    fn title_of_the_previous_command_does_not_remain() {
        // Arrange: Put it in the state where one command that sets a title has finished.
        let mut label = label_at("/home/u/a");
        label.prompt(OutputStart);
        label.title_changed("first");
        label.prompt(CommandEnd);
        label.prompt(PromptStart);

        // Act: Start the next command, which does not set a title.
        label.prompt(OutputStart);

        // Assert: The name is the command name.
        assert_eq!(label.label(Some("sleep")), "sleep");
    }

    // Summary: A title that the shell set before a command started is not used as the program's
    // title.
    #[test]
    fn title_set_before_output_start_is_not_a_program_title() {
        // Arrange: At the prompt in folder a, put it in the state where the shell made the command
        // line the title.
        let mut label = label_at("/home/u/a");
        label.title_changed("sleep 5");

        // Act: The command starts.
        label.prompt(OutputStart);

        // Assert: The name is the command name.
        assert_eq!(label.label(Some("sleep")), "sleep");
    }

    // Summary: For a shell that does not send OSC 133, the title, the command name, and the name of
    // the folder where it started are used in that order.
    #[test]
    fn without_marks_title_then_job_then_start_folder() {
        // Arrange: Make a terminal that has not received OSC 133 and has also been told the current
        // folder.
        let mut label = TerminalLabel::new(PathBuf::from("/home/u/start"), Some("/home/u".into()));
        label.pwd_changed("file://host/home/u/elsewhere");

        // Assert: When there is nothing, the name is that of the folder where it started, not the
        // current folder.
        assert_eq!(label.label(None), "start");

        // Assert: If there is a command name, it is the name.
        assert_eq!(label.label(Some("vim")), "vim");

        // Act: Set the title.
        label.title_changed("long title");

        // Assert: The title takes top priority.
        assert_eq!(label.label(Some("vim")), "long title");
    }

    // Summary: The folder name is / for the root, ~ for home, and otherwise the last component.
    #[test]
    fn folder_name_of_root_home_and_others() {
        let cases = [
            ("root", "/", "/"),
            ("home", "/home/u", "~"),
            ("nested", "/home/u/a b/日本", "日本"),
        ];
        for (name, dir, expected) in cases {
            // Arrange: Put it in the state where the prompt was shown in that folder.
            let label = label_at(dir);

            // Act & Assert: The name is as expected.
            assert_eq!(label.label(None), expected, "{name}");
        }
    }

    // Summary: The tooltip is two lines, the name and the current folder, when the name is a
    // command or a title, and only the current folder (shortened to `~` under home) when the name
    // is the folder name.
    #[test]
    fn tooltip_shows_name_and_folder_or_folder_only() {
        // Arrange: Put it in the state where the prompt was shown in a folder under home.
        let mut label = label_at("/home/u/a b");

        // Assert: While waiting, it is only the folder with home shortened to ~.
        assert_eq!(label.tooltip(None), "~/a b");

        // Act: Start a command.
        label.prompt(OutputStart);

        // Assert: The folder follows on the line after the command name.
        assert_eq!(label.tooltip(Some("sleep")), "sleep\n~/a b");

        // Act: Move outside home and wait.
        label.prompt(CommandEnd);
        label.pwd_changed("file://host/opt/x");

        // Assert: A folder outside home stays an absolute path.
        assert_eq!(label.tooltip(None), "/opt/x");
    }

    // Summary: The command name affects the name only when, with OSC 133, a command is running and
    // there is no title, and without OSC 133, when there is no title.
    #[test]
    fn job_is_needed_only_when_it_can_change_the_name() {
        // Arrange: Receive OSC 133 and put it in the waiting state.
        let mut label = label_at("/home/u/a");

        // Assert: It is not needed while waiting.
        assert!(!label.needs_job());

        // Act: Start a command.
        label.prompt(OutputStart);

        // Assert: It is needed while there is no title.
        assert!(label.needs_job());

        // Act: Set the title.
        label.title_changed("t");

        // Assert: It is no longer needed.
        assert!(!label.needs_job());

        // Arrange: Make a terminal that has not received OSC 133.
        let mut label = TerminalLabel::new(PathBuf::from("/home/u/start"), None);

        // Assert: It is needed while there is no title.
        assert!(label.needs_job());

        // Act: Set the title.
        label.title_changed("t");

        // Assert: It is no longer needed.
        assert!(!label.needs_job());
    }

    // Summary: When told a value that cannot be resolved, the previously reported folder is
    // discarded and the name is that of the folder where it started.
    #[test]
    fn unresolvable_pwd_forgets_the_previous_folder() {
        for (name, uri) in [("empty", ""), ("not a file uri", "https://h/a")] {
            // Arrange: Put it in the state where folder a was reported.
            let mut label = label_at("/home/u/a");

            // Act: Get told a value that cannot be resolved.
            label.pwd_changed(uri);

            // Assert: The name is that of the folder where it started.
            assert_eq!(label.label(None), "start", "{name}");
        }
    }

    // Summary: When an empty title is set while a command runs, it is treated the same as no title,
    // and the name is the command name.
    #[test]
    fn empty_title_while_running_is_treated_as_no_title() {
        // Arrange: Put it in the state where a title was set while a command runs.
        let mut label = label_at("/home/u/a");
        label.prompt(OutputStart);
        label.title_changed("job-title");

        // Act: Set an empty title.
        label.title_changed("");

        // Assert: The name is the command name, and the command name is needed.
        assert_eq!(label.label(Some("sleep")), "sleep");
        assert!(label.needs_job());
    }

    // Summary: URI decoding discards the host, decodes %XX, and gives `None` for values that cannot
    // be resolved.
    #[test]
    fn pwd_from_uri_decodes_path_and_drops_host() {
        let cases = [
            (
                "host and escapes",
                "file://host/a%20b/%E6%97%A5",
                Some("/a b/日"),
            ),
            ("empty host", "file:///tmp/x", Some("/tmp/x")),
            ("raw utf-8", "file://h/日本", Some("/日本")),
            ("empty", "", None),
            ("not a file uri", "https://h/a", None),
            ("no path", "file://host", None),
            ("truncated escape", "file://h/a%2", None),
            ("invalid hex", "file://h/a%zz", None),
            ("invalid utf-8", "file://h/%FF", None),
        ];
        for (name, uri, expected) in cases {
            // Act & Assert: It is the expected path or `None`.
            assert_eq!(pwd_from_uri(uri), expected.map(PathBuf::from), "{name}");
        }
    }
}
