//! Reads the hand-written settings file `config.toml`, watches it for changes, and collects its
//! errors.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use ::settings::Language;
use ::settings::{
    CONFIG_FILE, Setting, Settings, SettingsError, SettingsErrorKind, ThemeName, config_path,
    new_config_text, new_config_text_with_language, parse, text_with_language, text_with_theme,
    write_atomically,
};
use gpui::{App, Global, PromptLevel};
use watch::{Changes, Watcher};

use crate::notice;
use crate::texts::texts;

pub struct SettingsGlobal(Settings);

impl Global for SettingsGlobal {}

#[derive(Default)]
struct ErrorList(Vec<SettingsError>);

impl Global for ErrorList {}

/// Returns the settings that `install` put in place (forgetting to install panics).
pub fn current(cx: &App) -> &Settings {
    &cx.global::<SettingsGlobal>().0
}

/// The language of the screens: the `language` of the current settings.
pub fn language(cx: &App) -> Language {
    current(cx).language
}

pub fn settings_errors(cx: &App) -> &[SettingsError] {
    cx.try_global::<ErrorList>()
        .map_or(&[], |errors| errors.0.as_slice())
}

enum Read {
    Missing,
    Text(String),
    Unreadable(String),
}

fn read_config(path: &Path) -> Read {
    match fs::read_to_string(path) {
        Ok(text) => Read::Text(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Read::Missing,
        Err(error) => Read::Unreadable(error.to_string()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    settings: Settings,
    errors: Vec<SettingsError>,
}

fn next_state(previous: Settings, read: Read) -> State {
    match read {
        Read::Missing => State {
            settings: Settings::default(),
            errors: Vec::new(),
        },
        Read::Unreadable(reason) => State {
            settings: previous,
            errors: vec![SettingsError::new(
                None,
                SettingsErrorKind::Unreadable { reason },
            )],
        },
        Read::Text(text) => {
            let loaded = parse(&text);
            State {
                settings: loaded.settings.unwrap_or(previous),
                errors: loaded.errors,
            }
        }
    }
}

struct Runtime {
    path: Option<PathBuf>,
    watcher: Option<Watcher>,
}

impl Global for Runtime {}

pub fn config_file(cx: &App) -> Option<&Path> {
    cx.try_global::<Runtime>()?.path.as_deref()
}

/// Replaces the current settings. Does nothing when they equal the previous ones, and returns
/// whether it replaced them.
pub(crate) fn set_current(settings: Settings, cx: &mut App) -> bool {
    if cx
        .try_global::<SettingsGlobal>()
        .is_some_and(|current| current.0 == settings)
    {
        return false;
    }
    cx.set_global(SettingsGlobal(settings));
    true
}

/// Replaces the settings and the list of errors. Does nothing when both equal the previous ones,
/// and returns whether anything changed.
fn set_state(state: State, cx: &mut App) -> bool {
    let errors_changed = state.errors != settings_errors(cx);
    if errors_changed {
        cx.set_global(ErrorList(state.errors));
    }
    set_current(state.settings, cx) || errors_changed
}

/// Called once at startup. Reads the settings, and starts watching when the directory that holds
/// the settings file exists.
pub fn install(cx: &mut App) {
    install_with(cx, |name| std::env::var_os(name));
}

pub(crate) fn install_with(cx: &mut App, env: impl Fn(&str) -> Option<OsString>) {
    let path = config_path(env);
    if path.is_none() {
        log::warn!("cannot read the settings file because HOME is not set");
    }
    let read = path.as_deref().map_or(Read::Missing, read_config);
    set_state(next_state(Settings::default(), read), cx);
    cx.set_global(Runtime {
        path,
        watcher: None,
    });
    start_watching(cx);
}

pub fn start_watching(cx: &mut App) {
    let Some(runtime) = cx.try_global::<Runtime>() else {
        return;
    };
    let Some(dir) = runtime
        .path
        .as_deref()
        .and_then(Path::parent)
        .filter(|dir| dir.is_dir() && runtime.watcher.is_none())
        .map(Path::to_path_buf)
    else {
        return;
    };
    let (sender, receiver) = async_channel::unbounded();
    let watcher = match Watcher::new(&dir, false, move |changes| {
        sender.send_blocking(changes).ok();
    }) {
        Ok(watcher) => watcher,
        Err(error) => {
            log::warn!("cannot watch {}: {error}", dir.display());
            return;
        }
    };
    cx.global_mut::<Runtime>().watcher = Some(watcher);
    reload(cx);
    cx.spawn(async move |cx| {
        while let Ok(changes) = receiver.recv().await {
            if touches_config(&changes) {
                cx.update(reload);
            }
        }
    })
    .detach();
}

fn touches_config(changes: &Changes) -> bool {
    match changes {
        Changes::Rescan => true,
        Changes::Paths(paths) => paths
            .iter()
            .any(|path| path.file_name().is_some_and(|name| name == CONFIG_FILE)),
    }
}

/// Reloads the settings file. Does nothing when both the settings and the errors equal the previous
/// ones.
fn reload(cx: &mut App) {
    let Some(path) = config_file(cx) else { return };
    let state = next_state(*current(cx), read_config(path));
    if set_state(state, cx) {
        cx.refresh_windows();
    }
}

/// Switches to `theme` immediately, and rewrites only `theme` in the settings file.
pub fn set_theme(theme: ThemeName, cx: &mut App) {
    let language = language(cx);
    apply_change(
        Setting::Theme,
        Settings {
            theme,
            ..*current(cx)
        },
        new_config_text(theme, language),
        |text| text_with_theme(text, theme),
        cx,
    );
}

/// Switches to `language` immediately, and rewrites only `language` in the settings file.
pub fn set_language(language: Language, cx: &mut App) {
    apply_change(
        Setting::Language,
        Settings {
            language,
            ..*current(cx)
        },
        new_config_text_with_language(language),
        |text| text_with_language(text, language),
        cx,
    );
}

/// Switches to `settings` immediately, and rewrites the one setting `setting` in the settings
/// file with `rewrite`. Creates the file with `new_text` when it does not exist. When it cannot be
/// read or has a format error, it neither switches nor writes, and shows the reason. When writing
/// fails, the switch has already happened, and that is reported.
fn apply_change(
    setting: Setting,
    settings: Settings,
    new_text: String,
    rewrite: impl FnOnce(&str) -> Result<String, String>,
    cx: &mut App,
) {
    let texts = texts(cx);
    let noun = texts.noun(setting);
    let title = (texts.cannot_switch_title)(noun);
    let Some(path) = config_file(cx).map(Path::to_path_buf) else {
        notice::show_notice(PromptLevel::Critical, &title, texts.no_home_detail, cx);
        return;
    };
    let (text, current) = match read_config(&path) {
        Read::Missing => (new_text, None),
        Read::Unreadable(reason) => {
            notice::show_notice(
                PromptLevel::Critical,
                &title,
                &(texts.cannot_read_detail)(noun, &reason),
                cx,
            );
            return;
        }
        Read::Text(current) => match rewrite(&current) {
            Ok(text) => (text, Some(current)),
            Err(reason) => {
                notice::show_notice(
                    PromptLevel::Critical,
                    &title,
                    &(texts.has_errors_detail)(noun, &reason),
                    cx,
                );
                return;
            }
        },
    };
    if set_current(settings, cx) {
        cx.refresh_windows();
    }
    if current.as_deref() == Some(text.as_str()) {
        return;
    }
    if let Err(error) = write_atomically(&path, &text) {
        notice::show_notice(
            PromptLevel::Critical,
            texts.cannot_write_title,
            &(texts.cannot_write_detail)(noun, &path, &error.to_string()),
            cx,
        );
        return;
    }
    start_watching(cx);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::TestAppContext;

    use super::*;
    use crate::test_support::{assert_eventually, install_in, write_config};

    fn errors_now(cx: &mut TestAppContext) -> Vec<SettingsError> {
        cx.update(|cx| settings_errors(cx).to_vec())
    }

    // Summary: Replacing the settings with the same value as before does not notify the observers
    // of the settings.
    #[gpui::test]
    fn setting_the_same_value_does_not_notify_observers(cx: &mut TestAppContext) {
        // Arrange: Put Dusk in place, and count how many times the settings observer is called.
        let count = Rc::new(Cell::new(0));
        cx.update(|cx| {
            set_current(Settings::default(), cx);
            let count = count.clone();
            cx.observe_global::<SettingsGlobal>(move |_| count.set(count.get() + 1))
                .detach();
        });

        // Act: Replace with the same value, then replace with Dawn.
        let same = cx.update(|cx| set_current(Settings::default(), cx));
        let after_same = count.get();
        let changed = cx.update(|cx| {
            set_current(
                Settings {
                    theme: ThemeName::Dawn,
                    ..Settings::default()
                },
                cx,
            )
        });

        // Assert: The same value does not replace the settings or call the observer; a different
        // value replaces them and calls it once.
        assert!(!same);
        assert_eq!(after_same, 0);
        assert!(changed);
        assert_eq!(count.get(), 1);
    }

    // Summary: At startup, `install` reports no error when the file is missing or valid, and
    // reports an error without a location when it cannot be read.
    #[gpui::test]
    fn install_reads_a_missing_valid_and_unreadable_file(cx: &mut TestAppContext) {
        cx.executor().allow_parking();

        // Act: Install with a home that has no settings file.
        let missing = tempfile::tempdir().unwrap();
        install_in(cx, missing.path());

        // Assert: There is no error, and the settings are the default.
        assert_eq!(errors_now(cx), []);
        assert_eq!(cx.update(|cx| *current(cx)), Settings::default());

        // Act: Install with a home that has a valid file.
        let valid = tempfile::tempdir().unwrap();
        write_config(valid.path(), "theme = \"dusk\"\n");
        install_in(cx, valid.path());

        // Assert: There is no error.
        assert_eq!(errors_now(cx), []);

        // Act: Install with a home that has a file without read permission.
        let denied = tempfile::tempdir().unwrap();
        let path = write_config(denied.path(), "theme = \"dusk\"\n");
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        install_in(cx, denied.path());

        // Assert: One error without a location is reported.
        let errors = errors_now(cx);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].line, None);
        assert!(matches!(
            errors[0].kind,
            SettingsErrorKind::Unreadable { .. }
        ));
    }

    fn unknown_theme_errors() -> Vec<SettingsError> {
        vec![SettingsError::new(
            Some(1),
            SettingsErrorKind::UnknownValue {
                setting: Setting::Theme,
                value: "nope".to_owned(),
                allowed: vec!["dusk", "dawn"],
            },
        )]
    }

    // Summary: Errors appear and disappear both when the settings file is rewritten directly and
    // when it is replaced by writing under another name and renaming.
    #[gpui::test]
    fn rewriting_the_file_updates_errors(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has a valid file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "theme = \"dusk\"\n");
        install_in(cx, home.path());
        assert_eq!(errors_now(cx), []);

        // Act: Write directly to make it invalid.
        fs::write(&path, "theme = \"nope\"\n").unwrap();

        // Assert: The error appears.
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx) == unknown_theme_errors()
        });

        // Act: Write directly to fix it.
        fs::write(&path, "theme = \"dusk\"\n").unwrap();

        // Assert: The error disappears.
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx).is_empty()
        });

        // Act: Write under another name and rename to make it invalid.
        let temporary = path.with_file_name("config.toml.tmp");
        fs::write(&temporary, "theme = \"nope\"\n").unwrap();
        fs::rename(&temporary, &path).unwrap();

        // Assert: The error appears.
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx) == unknown_theme_errors()
        });

        // Act: Write under another name and rename to fix it.
        fs::write(&temporary, "theme = \"dusk\"\n").unwrap();
        fs::rename(&temporary, &path).unwrap();

        // Assert: The error disappears.
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx).is_empty()
        });
    }

    // Summary: A notification of `Rescan` or `config.toml` triggers a reload of the settings file,
    // and a notification for another file does not.
    #[test]
    fn rescan_touches_the_config_but_other_files_do_not() {
        // Act: Decide for each notification.
        let rescan = touches_config(&Changes::Rescan);
        let config = touches_config(&Changes::Paths(vec![PathBuf::from("/d/config.toml")]));
        let other = touches_config(&Changes::Paths(vec![PathBuf::from("/d/other.toml")]));

        // Assert: Only `Rescan` and `config.toml` trigger a reload.
        assert!(rescan);
        assert!(config);
        assert!(!other);
    }

    // Summary: On an unreadable or malformed file it reports an error and keeps the previous
    // settings (including a non-default theme and language); on a missing file it returns to the
    // default with no error.
    #[test]
    fn next_state_keeps_the_previous_settings_on_failure() {
        // Arrange: Make the previous settings Dawn and Japanese, which are not the defaults.
        let previous = Settings {
            theme: ThemeName::Dawn,
            language: Language::Ja,
            ..Settings::default()
        };

        // Act: Compute the next state for a malformed file, an unreadable file, and a missing file,
        // in that order.
        let broken = next_state(previous, Read::Text("theme = \n".to_owned()));
        let unreadable = next_state(previous, Read::Unreadable("permission denied".to_owned()));
        let missing = next_state(previous, Read::Missing);

        // Assert: The first two carry errors and stay at the previous Dawn and Japanese.
        assert_eq!(broken.settings, previous);
        assert_eq!(broken.errors.len(), 1);
        assert_eq!(unreadable.settings, previous);
        assert_eq!(
            unreadable.errors,
            [SettingsError::new(
                None,
                SettingsErrorKind::Unreadable {
                    reason: "permission denied".to_owned()
                }
            )]
        );

        // Assert: When the file is missing, there is no error and the settings return to the
        // default Dusk and English.
        assert_eq!(missing.errors, []);
        assert_eq!(missing.settings, Settings::default());
    }

    // Summary: Saving again with the same content does not replace the errors global.
    #[gpui::test]
    fn saving_the_same_content_does_not_replace_globals(cx: &mut TestAppContext) {
        // Arrange: Read a file that has errors, and count the changes of the global.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "theme = \"nope\"\n");
        install_in(cx, home.path());
        let changes = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = changes.clone();
        cx.update(|cx| {
            cx.observe_global::<ErrorList>(move |_| counter.set(counter.get() + 1))
                .detach();
        });

        // Act: Reload twice with the same content.
        cx.update(reload);
        cx.update(reload);
        cx.run_until_parked();

        // Assert: No replacement happens.
        assert_eq!(changes.get(), 0);

        // Act: Reload after changing the content.
        fs::write(&path, "theme = \"dusk\"\n").unwrap();
        cx.update(reload);
        cx.run_until_parked();

        // Assert: One replacement happens.
        assert_eq!(changes.get(), 1);
    }

    // Summary: When the file is missing, `set_theme` creates it from the template, writes `theme`,
    // and switches the theme global.
    #[gpui::test]
    fn set_theme_creates_the_file_from_the_template(cx: &mut TestAppContext) {
        // Arrange: Install with a temporary home that has no settings file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        install_in(cx, home.path());
        let path = home.path().join(".config/specula/config.toml");
        assert!(!path.exists());

        // Act: Choose Dawn.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The file is created with the template body plus a Dawn entry, and the settings
        // and the Theme global become Dawn.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# Settings for Specula. Changes take effect as soon as you save.\n# Settings and their default values:\n\n# Theme: \"dusk\" or \"dawn\".\ntheme = \"dawn\"\n\n# Language: \"en\" (English) or \"ja\" (Japanese).\n# language = \"en\"\n\n# Automatic update check: true or false. When false, Specula does not check for a newer release\n# by itself. The menu item \"Check for Updates…\" still works.\n# auto_update = true\n\n# Restore the previous windows, splits and terminal directories on launch: true or false. When\n# false, Specula neither reads nor writes the saved session and starts with one window.\n# restore_session = true\n"
        );
        assert_eq!(cx.update(|cx| current(cx).theme), ThemeName::Dawn);
        assert_eq!(
            cx.update(|cx| *crate::theme::Theme::of(cx)),
            crate::theme::Theme::DAWN
        );
    }

    // Summary: When the file exists, `set_theme` rewrites only the `theme` entry, keeps the other
    // lines and comments, and stays Dawn even after the reload by the watcher that actually
    // happens.
    #[gpui::test]
    fn set_theme_rewrites_only_the_theme_line(cx: &mut TestAppContext) {
        // Arrange: Install with a file that has comments and other entries.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "# 設定\ntheme = \"dusk\" # 好み\ncolour = 1\n");
        install_in(cx, home.path());

        // Act: Choose Dawn.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: Only the value of `theme` changes.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# 設定\ntheme = \"dawn\" # 好み\ncolour = 1\n"
        );
        assert_eq!(cx.update(|cx| current(cx).theme), ThemeName::Dawn);

        // Act: Add one entry, and wait for its error to appear (the watcher has reloaded).
        let written = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{written}extra = 2\n")).unwrap();
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx)
                == [
                    SettingsError::new(
                        Some(3),
                        SettingsErrorKind::UnknownKey {
                            name: "colour".to_owned(),
                        },
                    ),
                    SettingsError::new(
                        Some(4),
                        SettingsErrorKind::UnknownKey {
                            name: "extra".to_owned(),
                        },
                    ),
                ]
        });

        // Assert: The theme stays Dawn even after the reload.
        assert_eq!(cx.update(|cx| current(cx).theme), ThemeName::Dawn);
    }

    // Summary: Calling `set_theme` in a directory that cannot be written switches the screen,
    // leaves the file unchanged, and shows a notice.
    #[gpui::test]
    fn set_theme_keeps_the_file_and_notifies_when_it_cannot_write(cx: &mut TestAppContext) {
        // Arrange: Open one window, and install with a home whose file is in a directory that
        // cannot be written.
        cx.executor().allow_parking();
        let _window = cx.add_empty_window();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "theme = \"dusk\"\n");
        install_in(cx, home.path());
        let dir = path.parent().unwrap();
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();

        // Act: Choose Dawn.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));
        cx.run_until_parked();
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

        // Assert: The file is unchanged, the settings have switched to Dawn, and a notice is shown.
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme = \"dusk\"\n");
        assert_eq!(cx.update(|cx| current(cx).theme), ThemeName::Dawn);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Close");
    }

    // Summary: Rewriting keeps the permissions of the settings file unchanged.
    #[gpui::test]
    fn set_theme_keeps_the_file_permissions(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has a file with permission 0600.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "theme = \"dusk\"\n");
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        install_in(cx, home.path());

        // Act: Choose Dawn.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The content is rewritten, and the permission stays 0600.
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme = \"dawn\"\n");
        let mode =
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
    }

    // Summary: Rewriting `theme` by hand replaces the `Theme` global through the watcher's reload.
    #[gpui::test]
    fn editing_the_file_by_hand_replaces_the_theme_global(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has a Dusk file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "theme = \"dusk\"\n");
        install_in(cx, home.path());
        assert_eq!(
            cx.update(|cx| *crate::theme::Theme::of(cx)),
            crate::theme::Theme::DUSK
        );

        // Act: Rewrite it to Dawn by hand.
        fs::write(&path, "theme = \"dawn\"\n").unwrap();

        // Assert: The `Theme` global becomes Dawn.
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.update(|cx| *crate::theme::Theme::of(cx)) == crate::theme::Theme::DAWN
        });
    }

    // Summary: When the settings file is a symbolic link, `set_theme` keeps the link and rewrites
    // the content of its target.
    #[gpui::test]
    fn set_theme_writes_through_a_symlink(cx: &mut TestAppContext) {
        // Arrange: Put the real file elsewhere, and install with a home where the settings file
        // location links to it.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let real = home.path().join("real.toml");
        fs::write(&real, "theme = \"dusk\"\n").unwrap();
        let path = home.path().join(".config/specula/config.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        install_in(cx, home.path());

        // Act: Choose Dawn.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The settings file stays a link, and the real file is rewritten.
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "theme = \"dawn\"\n");
    }

    // Summary: After `set_theme` creates the file, content rewritten by hand takes effect.
    #[gpui::test]
    fn editing_a_file_created_by_set_theme_is_picked_up(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has no settings file, and choose Dawn to create the
        // file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        install_in(cx, home.path());
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));
        let path = home.path().join(".config/specula/config.toml");
        assert!(path.exists());

        // Act: Rewrite it to Dusk by hand.
        fs::write(&path, "theme = \"dusk\"\n").unwrap();

        // Assert: The settings and the `Theme` global return to Dusk.
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.update(|cx| {
                current(cx).theme == ThemeName::Dusk
                    && *crate::theme::Theme::of(cx) == crate::theme::Theme::DUSK
            })
        });
    }

    // Summary: When the file is missing, `set_language` creates it from the template, writes
    // `language`, switches the settings global, and keeps the theme.
    #[gpui::test]
    fn set_language_creates_the_file_from_the_template(cx: &mut TestAppContext) {
        // Arrange: Install with a temporary home that has no settings file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        install_in(cx, home.path());
        let path = home.path().join(".config/specula/config.toml");
        assert!(!path.exists());

        // Act: Choose Japanese.
        cx.update(|cx| set_language(Language::Ja, cx));

        // Assert: The file is created with the template body plus a Japanese entry, and the
        // settings become Japanese with the default theme.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# Specula の設定。保存するとすぐに反映される。\n# 項目と既定の値：\n\n# テーマ。使えるのは \"dusk\"（夕暮れ）と \"dawn\"（夜明け）。\n# theme = \"dusk\"\n\n# 言語。使えるのは \"en\"（English）と \"ja\"（日本語）。\nlanguage = \"ja\"\n\n# 自動のアップデート確認。true か false。false にすると、Specula は新しい版を自動では確認しない。\n# メニューの「アップデートを確認…」は使える。\n# auto_update = true\n\n# 起動時に前回のウィンドウ・分割・ターミナルのディレクトリを戻す。true か false。false にすると、\n# Specula は保存した配置を読まず、書かず、ウィンドウ 1 つで始まる。\n# restore_session = true\n"
        );
        assert_eq!(
            cx.update(|cx| *current(cx)),
            Settings {
                language: Language::Ja,
                ..Settings::default()
            }
        );
    }

    // Summary: When the file is missing, `set_language` to English creates it from the English
    // template.
    #[gpui::test]
    fn set_language_to_english_creates_the_english_template(cx: &mut TestAppContext) {
        // Arrange: Install with a temporary home that has no settings file, in Japanese.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        install_in(cx, home.path());
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        let path = home.path().join(".config/specula/config.toml");
        assert!(!path.exists());

        // Act: Choose English.
        cx.update(|cx| set_language(Language::En, cx));

        // Assert: The file is created with the English template plus an English entry.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# Settings for Specula. Changes take effect as soon as you save.\n# Settings and their default values:\n\n# Theme: \"dusk\" or \"dawn\".\n# theme = \"dusk\"\n\n# Language: \"en\" (English) or \"ja\" (Japanese).\nlanguage = \"en\"\n\n# Automatic update check: true or false. When false, Specula does not check for a newer release\n# by itself. The menu item \"Check for Updates…\" still works.\n# auto_update = true\n\n# Restore the previous windows, splits and terminal directories on launch: true or false. When\n# false, Specula neither reads nor writes the saved session and starts with one window.\n# restore_session = true\n"
        );
    }

    // Summary: When the file exists, `set_language` rewrites only the `language` entry, keeps the
    // other lines, comments, and the theme, and the language stays after the watcher's reload.
    #[gpui::test]
    fn set_language_rewrites_only_the_language_line(cx: &mut TestAppContext) {
        // Arrange: Install with a file that has comments, a theme, and the language.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(
            home.path(),
            "# 設定\nlanguage = \"en\" # 好み\ntheme = \"dawn\"\n",
        );
        install_in(cx, home.path());

        // Act: Choose Japanese.
        cx.update(|cx| set_language(Language::Ja, cx));

        // Assert: Only the value of `language` changes, and the theme stays Dawn.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# 設定\nlanguage = \"ja\" # 好み\ntheme = \"dawn\"\n"
        );
        assert_eq!(
            cx.update(|cx| *current(cx)),
            Settings {
                theme: ThemeName::Dawn,
                language: Language::Ja,
                ..Settings::default()
            }
        );

        // Act: Add one entry, and wait for its error to appear (the watcher has reloaded).
        let written = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{written}extra = 2\n")).unwrap();
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx)
                == [SettingsError::new(
                    Some(4),
                    SettingsErrorKind::UnknownKey {
                        name: "extra".to_owned(),
                    },
                )]
        });

        // Assert: The language stays Japanese after the reload.
        assert_eq!(cx.update(|cx| current(cx).language), Language::Ja);
    }

    // Summary: Choosing a theme keeps the language, and choosing a language keeps the theme.
    #[gpui::test]
    fn changing_one_setting_keeps_the_other(cx: &mut TestAppContext) {
        // Arrange: Install with a temporary home that has no settings file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        install_in(cx, home.path());

        // Act: Choose Japanese, then Dawn.
        cx.update(|cx| set_language(Language::Ja, cx));
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: Both are in effect.
        let both = Settings {
            theme: ThemeName::Dawn,
            language: Language::Ja,
            ..Settings::default()
        };
        assert_eq!(cx.update(|cx| *current(cx)), both);
        let path = home.path().join(".config/specula/config.toml");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("language = \"ja\""), "{text}");
        assert!(text.contains("theme = \"dawn\""), "{text}");

        // Act: Choose English.
        cx.update(|cx| set_language(Language::En, cx));

        // Assert: The theme stays Dawn.
        assert_eq!(
            cx.update(|cx| *current(cx)),
            Settings {
                language: Language::En,
                ..both
            }
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("language = \"en\""), "{text}");
        assert!(text.contains("theme = \"dawn\""), "{text}");
    }

    // Summary: Rewriting `language` by hand replaces the settings global through the watcher's
    // reload, and an unknown value is reported as an error and falls back to English.
    #[gpui::test]
    fn editing_the_language_by_hand_replaces_the_settings(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has a Japanese file.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "language = \"ja\"\n");
        install_in(cx, home.path());
        assert_eq!(cx.update(|cx| current(cx).language), Language::Ja);

        // Act: Rewrite it to an unknown value by hand.
        fs::write(&path, "language = \"fr\"\n").unwrap();

        // Assert: The error appears and the language is English again.
        assert_eventually(cx, "the condition was not met", |cx| {
            errors_now(cx)
                == [SettingsError::new(
                    Some(1),
                    SettingsErrorKind::UnknownValue {
                        setting: Setting::Language,
                        value: "fr".to_owned(),
                        allowed: vec!["en", "ja"],
                    },
                )]
        });
        assert_eq!(cx.update(|cx| current(cx).language), Language::En);

        // Act: Rewrite it to Japanese by hand.
        fs::write(&path, "language = \"ja\"\n").unwrap();

        // Assert: The language becomes Japanese again.
        assert_eventually(cx, "the condition was not met", |cx| {
            cx.update(|cx| current(cx).language) == Language::Ja
        });
    }

    // Summary: `language` returns the language of the current settings, and follows a change.
    #[gpui::test]
    fn language_follows_the_current_settings(cx: &mut TestAppContext) {
        // Arrange: Put the default settings in place.
        cx.update(crate::test_support::install_defaults);

        // Act: Read the language, switch to Japanese, and read it again.
        let before = cx.update(|cx| language(cx));
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        let after = cx.update(|cx| language(cx));

        // Assert: It is English first and Japanese afterwards.
        assert_eq!(before, Language::En);
        assert_eq!(after, Language::Ja);
    }

    // Summary: When the settings file's location is unknown, the notice for a failed switch is in
    // the chosen language, and its close button is too.
    #[gpui::test]
    fn the_switch_notice_is_in_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Open a window and install without a home.
        let _window = cx.add_empty_window();
        cx.update(|cx| {
            install_with(cx, |_| None);
            crate::test_support::follow_theme(cx);
        });

        // Act: Choose Dawn in English.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The notice and its button are in English.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "The theme can't be switched".to_owned(),
                "The location of the settings file can't be determined because the HOME environment variable isn't set.".to_owned()
            ))
        );
        cx.simulate_prompt_answer("Close");

        // Act: Choose Dawn in Japanese.
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The notice and its button are in Japanese.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "テーマを切り替えられません".to_owned(),
                "環境変数 HOME が無く、設定ファイルの場所を決められません。".to_owned()
            ))
        );
        cx.simulate_prompt_answer("閉じる");
    }

    // Summary: The notice for a settings file that has errors names the setting in the chosen
    // language and keeps the parser's reason as it is.
    #[gpui::test]
    fn the_notices_for_a_file_with_errors_name_the_setting_in_the_chosen_language(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Open a window, and install with a home whose file has a format error.
        cx.executor().allow_parking();
        let _window = cx.add_empty_window();
        let home = tempfile::tempdir().unwrap();
        write_config(home.path(), "theme = \n");
        install_in(cx, home.path());
        let reason = text_with_language("theme = \n", Language::Ja).unwrap_err();

        // Act: Choose Japanese while the screens are in English.
        cx.update(|cx| set_language(Language::Ja, cx));

        // Assert: The notice is in English, names the language, and carries the parser's reason.
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "The language can't be switched");
        assert_eq!(
            detail,
            format!(
                "The language can't be saved because the settings file has errors. Fix the settings file and try again. {reason}"
            )
        );
        cx.simulate_prompt_answer("Close");

        // Act: Choose Dawn in Japanese.
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The notice is in Japanese, names the theme, and carries the parser's reason.
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "テーマを切り替えられません");
        assert_eq!(
            detail,
            format!(
                "設定ファイルに誤りがあるので、テーマを書き込めません。設定ファイルを直してください。{reason}"
            )
        );
        cx.simulate_prompt_answer("閉じる");
    }

    // Summary: The notice for a settings file that cannot be read names the setting in the chosen
    // language and keeps the reason as it is.
    #[gpui::test]
    fn the_notices_for_an_unreadable_file_name_the_setting_in_the_chosen_language(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Open a window, and install with a home whose settings file is a directory.
        cx.executor().allow_parking();
        let _window = cx.add_empty_window();
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(".config/specula/config.toml");
        fs::create_dir_all(&path).unwrap();
        install_in(cx, home.path());
        let reason = fs::read_to_string(&path).unwrap_err().to_string();

        // Act: Choose Japanese while the screens are in English.
        cx.update(|cx| set_language(Language::Ja, cx));

        // Assert: The notice is in English, names the language, and carries the reason.
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "The language can't be switched");
        assert_eq!(
            detail,
            format!(
                "The language can't be saved because the settings file can't be read. {reason}"
            )
        );
        cx.simulate_prompt_answer("Close");

        // Act: Choose Dawn in Japanese.
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The notice is in Japanese, names the theme, and carries the reason.
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "テーマを切り替えられません");
        assert_eq!(
            detail,
            format!("設定ファイルを読めないので、テーマを書き込めません。{reason}")
        );
        cx.simulate_prompt_answer("閉じる");
    }

    // Summary: The notice for a failed write is in the chosen language and names the file.
    #[gpui::test]
    fn the_write_failure_notice_is_in_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Open a window and install with a file in a directory that cannot be written.
        cx.executor().allow_parking();
        let _window = cx.add_empty_window();
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), "theme = \"dusk\"\n");
        install_in(cx, home.path());
        let dir = path.parent().unwrap();
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();

        // Act: Choose Dawn in English, then in Japanese.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));
        let english = cx.pending_prompt().unwrap();
        cx.simulate_prompt_answer("Close");
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));
        let japanese = cx.pending_prompt().unwrap();
        cx.simulate_prompt_answer("閉じる");
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

        // Assert: Both notices name the file, in their own language.
        assert_eq!(english.0, "The settings file can't be written");
        assert!(english.1.starts_with("The theme was switched for now, but it will revert when Specula restarts because the settings file can't be written. “"));
        assert!(english.1.contains(&path.display().to_string()));
        assert_eq!(japanese.0, "設定ファイルを書き込めません");
        assert!(japanese.1.starts_with("テーマは今だけ切り替えましたが、"));
        assert!(japanese.1.contains(&path.display().to_string()));
    }

    // Summary: A settings file that `set_theme` creates is written in the language of the screens,
    // with the explanation of `language`.
    #[gpui::test]
    fn set_theme_creates_the_file_in_the_chosen_language(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has no file, and choose Japanese for the screens.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        install_in(cx, home.path());
        cx.update(|cx| crate::test_support::use_language(cx, Language::Ja));
        let path = home.path().join(".config/specula/config.toml");

        // Act: Choose Dawn.
        cx.update(|cx| set_theme(ThemeName::Dawn, cx));

        // Assert: The file is the Japanese template with the theme line, and explains `language`.
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# Specula の設定。保存するとすぐに反映される。\n# 項目と既定の値：\n\n# テーマ。使えるのは \"dusk\"（夕暮れ）と \"dawn\"（夜明け）。\ntheme = \"dawn\"\n\n# 言語。使えるのは \"en\"（English）と \"ja\"（日本語）。\n# language = \"en\"\n\n# 自動のアップデート確認。true か false。false にすると、Specula は新しい版を自動では確認しない。\n# メニューの「アップデートを確認…」は使える。\n# auto_update = true\n\n# 起動時に前回のウィンドウ・分割・ターミナルのディレクトリを戻す。true か false。false にすると、\n# Specula は保存した配置を読まず、書かず、ウィンドウ 1 つで始まる。\n# restore_session = true\n"
        );
    }
}
