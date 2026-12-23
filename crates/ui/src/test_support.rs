use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ::settings::{Language, Settings};
use gpui::{App, AppContext as _, ClipboardItem, Entity, TestAppContext, VisualTestContext};
use tempfile::TempDir;

use crate::settings;
use crate::theme::Theme;

pub trait Parkable {
    fn park(&mut self);
}

impl Parkable for TestAppContext {
    fn park(&mut self) {
        self.run_until_parked();
    }
}

impl Parkable for VisualTestContext {
    fn park(&mut self) {
        self.run_until_parked();
    }
}

pub fn assert_eventually<C: Parkable>(
    cx: &mut C,
    what: &str,
    mut condition: impl FnMut(&mut C) -> bool,
) {
    test_wait::assert_eventually(what, || {
        cx.park();
        condition(cx)
    });
}

pub fn assert_eventually_in<T: 'static>(
    entity: &Entity<T>,
    cx: &mut VisualTestContext,
    what: &str,
    condition: impl Fn(&T) -> bool,
) {
    assert_eventually(cx, what, |cx| {
        entity.read_with(cx, |value, _| condition(value))
    });
}

pub fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

pub fn draw_frame(cx: &mut TestAppContext) {
    for _ in 0..2 {
        if let Some(window) = cx.windows().first().copied() {
            cx.update_window(window, |_, window, _| window.refresh())
                .unwrap();
        }
        cx.run_until_parked();
    }
}

pub fn advance_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.simulate_next_frame(cx));
}

pub fn advance(cx: &mut VisualTestContext, by: Duration) {
    cx.executor().advance_clock(by);
    cx.run_until_parked();
}

pub fn is_drawn(cx: &mut VisualTestContext, selector: String) -> bool {
    cx.debug_bounds(Box::leak(selector.into_boxed_str()))
        .is_some()
}

pub fn is_drawn_in_first_window(cx: &mut TestAppContext, selector: String) -> bool {
    draw_frame(cx);
    let window = cx.windows()[0];
    let visual = VisualTestContext::from_window(window, cx).into_mut();
    is_drawn(visual, selector)
}

pub fn clipboard_text(cx: &VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

pub fn set_clipboard(cx: &mut VisualTestContext, text: &str) {
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned())));
}

pub fn project<C: AsRef<str>>(entries: &[(&str, C)]) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    for (name, content) in entries {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content.as_ref()).unwrap();
    }
    (dir, root)
}

pub(crate) fn install_default_settings(cx: &mut App) {
    settings::set_current(Settings::default(), cx);
}

pub fn install_defaults(cx: &mut App) {
    install_default_settings(cx);
    follow_theme(cx);
}

/// Switches the language of the screens to `language`, as the settings do when the file changes.
/// Needs the settings to be installed (`install_defaults`).
pub fn use_language(cx: &mut App, language: Language) {
    settings::set_current(
        Settings {
            language,
            ..*settings::current(cx)
        },
        cx,
    );
    cx.refresh_windows();
}

/// Switches `auto_update` of the settings, as the settings do when the file changes. Needs the
/// settings to be installed (`install_defaults`).
pub fn use_auto_update(cx: &mut App, auto_update: bool) {
    settings::set_current(
        Settings {
            auto_update,
            ..*settings::current(cx)
        },
        cx,
    );
}

/// Switches `restore_session` of the settings, as the settings do when the file changes. Needs
/// the settings to be installed (`install_defaults`).
pub fn use_restore_session(cx: &mut App, restore_session: bool) {
    settings::set_current(
        Settings {
            restore_session,
            ..*settings::current(cx)
        },
        cx,
    );
}

pub fn install_in_home(cx: &mut App, home: &Path) {
    settings::install_with(cx, |name| {
        (name == "HOME").then(|| home.as_os_str().to_owned())
    });
}

pub fn follow_theme(cx: &mut App) {
    if !cx.has_global::<Theme>() {
        cx.set_global(Theme::named(settings::current(cx).theme));
        crate::theme::follow_settings(cx);
    }
}

pub(crate) fn write_config(home: &Path, text: &str) -> PathBuf {
    let path = home.join(".config/specula/config.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

pub(crate) fn install_in(cx: &mut TestAppContext, home: &Path) {
    cx.update(|cx| {
        install_in_home(cx, home);
        follow_theme(cx);
    });
}

pub fn install_settings(cx: &mut TestAppContext, config: Option<&str>) -> (TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    if let Some(config) = config {
        write_config(&root, config);
    }
    cx.executor().allow_parking();
    install_in(cx, &root);
    let path = root.join(".config/specula/config.toml");
    (home, path)
}
