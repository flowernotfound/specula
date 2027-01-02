//! Key bindings, the menu bar, and app-wide actions.

use std::collections::VecDeque;

use gpui::{Action, App, KeyBinding, Menu, MenuItem, OsAction, PromptLevel, WindowHandle, actions};

use crate::texts::{dialogs, menu_for};
use crate::{opening, restoring, shell_command, update_check, update_install};
use file_view::{Redo, Undo};
use settings::{Language, ThemeName};
use sidebar::{file_finder, file_tree, search_panel};
use ui::settings::SettingsGlobal;
use ui::shared_actions::{Copy, Cut, FindInFile, FindNext, FindPrevious, Paste, Save, SelectAll};
use ui::{context_menu, find_bar, notice, shared_actions, text_input};
use workspace::{
    CloseTab, CloseWindow, DEFAULT_TITLE, FocusFileTree, FocusSearch, Minimize, NewTab, NextTab,
    OpenArchitecture, OpenPreviewToSide, OpenSettings, PreviousTab, RestartToUpdate,
    RunningProcess, SplitDown, SplitRight, ToggleFileFinder, TogglePreview, ToggleSidebar,
    Workspace, Zoom,
};

actions!(
    specula,
    [
        About,
        CheckForUpdates,
        InstallShellCommand,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
        NewWindow,
        OpenFolder
    ]
);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = specula, no_json)]
pub struct SetTheme(pub ThemeName);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = specula, no_json)]
pub struct SetLanguage(pub Language);

pub fn register(cx: &mut App) {
    // A binding with no context ties with the deepest context, and the one added later wins.
    cx.bind_keys([KeyBinding::new("cmd-n", NewWindow, None)]);
    shared_actions::bind_keys(cx);
    context_menu::bind_keys(cx);
    workspace::bind_keys(cx);
    search_panel::bind_keys(cx);
    file_finder::bind_keys(cx);
    text_input::bind_keys(cx);
    file_tree::bind_keys(cx);
    find_bar::bind_keys(cx);
    file_view::bind_keys(cx);
    markdown_view::bind_keys(cx);
    architecture_view::bind_keys(cx);
    image_view::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-o", OpenFolder, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.defer(request_quit));
    cx.on_action(|_: &About, cx| cx.defer(show_about));
    cx.on_action(|_: &CheckForUpdates, cx| cx.defer(update_check::check_from_menu));
    cx.on_action(|_: &RestartToUpdate, cx| cx.defer(update_install::restart_to_update));
    cx.on_action(|_: &OpenSettings, cx| cx.defer(opening::open_settings_file));
    cx.on_action(|_: &InstallShellCommand, cx| cx.defer(shell_command::install_from_menu));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &NewWindow, cx| opening::open_folder(None, cx));
    cx.on_action(|_: &OpenFolder, cx| opening::prompt_and_open_folder(cx));
    cx.on_action(|action: &SetTheme, cx| {
        let theme = action.0;
        cx.defer(move |cx| ui::settings::set_theme(theme, cx));
    });
    cx.on_action(|action: &SetLanguage, cx| {
        let language = action.0;
        cx.defer(move |cx| ui::settings::set_language(language, cx));
    });
    cx.observe_global::<SettingsGlobal>(rebuild_menus).detach();
    rebuild_menus(cx);
}

fn rebuild_menus(cx: &mut App) {
    let settings = *ui::settings::current(cx);
    cx.set_menus(menus(settings.theme, settings.language));
}

fn show_about(cx: &mut App) {
    let version = (dialogs(cx).version)(env!("CARGO_PKG_VERSION"));
    notice::show_notice(PromptLevel::Info, DEFAULT_TITLE, &version, cx);
}

pub(crate) fn busy_workspace(cx: &App) -> Option<WindowHandle<Workspace>> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .find(|handle| {
            handle
                .read(cx)
                .is_ok_and(|workspace| workspace.has_foreground_job(cx))
        })
}

pub(crate) fn request_quit(cx: &mut App) {
    request_quit_then(crate::update_install::quit, cx);
}

/// Runs the quit checks like `request_quit`, and calls `finish` instead of quitting once they all
/// pass. A cancelled check never calls `finish`.
pub(crate) fn request_quit_then(finish: fn(&mut App), cx: &mut App) {
    let busy = busy_workspace(cx).map(|handle| handle.window_id());
    let windows = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>())
        .collect();
    // The windows cannot be read once a confirmation is answered (the answer arrives inside an
    // update of a window), so the layout to save is taken now.
    let layout = restoring::snapshot(cx);
    quit_after_confirming(windows, busy, finish, layout, cx);
}

/// Checks each of `windows` in order for unsaved files and (for windows that are `busy`) running
/// processes, and calls `finish` once all checks pass.
fn quit_after_confirming(
    mut windows: VecDeque<WindowHandle<Workspace>>,
    busy: Option<gpui::WindowId>,
    finish: fn(&mut App),
    layout: Option<restore::Session>,
    cx: &mut App,
) {
    while let Some(handle) = windows.pop_front() {
        let Ok(dirty) = handle.read(cx).map(|workspace| workspace.dirty_files(cx)) else {
            continue;
        };
        let process = (Some(handle.window_id()) == busy).then_some(RunningProcess::Quit);
        if dirty.is_empty() && process.is_none() {
            continue;
        }
        let rest = windows.clone();
        let layout_after = layout.clone();
        let asked = handle.update(cx, move |workspace, window, cx| {
            window.activate_window();
            workspace.confirm_close(dirty, process, window, cx, move |_, _, cx| {
                quit_after_confirming(rest, busy, finish, layout_after, cx)
            });
        });
        if asked.is_ok() {
            return;
        }
    }
    if let Some(layout) = layout {
        restoring::save(layout, cx);
    }
    finish(cx);
}

fn menus(current_theme: ThemeName, language: Language) -> Vec<Menu> {
    let texts = menu_for(language);
    vec![
        Menu::new("Specula").items([
            MenuItem::action(texts.about, About),
            MenuItem::action(texts.check_for_updates, CheckForUpdates),
            MenuItem::action(texts.open_settings, OpenSettings),
            MenuItem::action(
                (texts.install_shell_command)(launch::shell_command::COMMAND_NAME),
                InstallShellCommand,
            ),
            MenuItem::separator(),
            MenuItem::action(texts.hide, Hide),
            MenuItem::action(texts.hide_others, HideOthers),
            MenuItem::action(texts.show_all, ShowAll),
            MenuItem::separator(),
            MenuItem::action(texts.quit, Quit),
        ]),
        Menu::new(texts.file).items([
            MenuItem::action(texts.new_window, NewWindow),
            MenuItem::action(texts.open_folder, OpenFolder),
            MenuItem::separator(),
            MenuItem::action(texts.save, Save),
            MenuItem::separator(),
            MenuItem::action(texts.new_tab, NewTab),
            MenuItem::action(texts.close_tab, CloseTab),
            MenuItem::action(texts.close_window, CloseWindow),
        ]),
        Menu::new(texts.edit).items([
            MenuItem::os_action(texts.undo, Undo, OsAction::Undo),
            MenuItem::os_action(texts.redo, Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(texts.cut, Cut, OsAction::Cut),
            MenuItem::os_action(texts.copy, Copy, OsAction::Copy),
            MenuItem::os_action(texts.paste, Paste, OsAction::Paste),
            MenuItem::os_action(texts.select_all, SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action(texts.find, FindInFile),
            MenuItem::action(texts.find_next, FindNext),
            MenuItem::action(texts.find_previous, FindPrevious),
        ]),
        Menu::new(texts.view).items([
            MenuItem::action(texts.toggle_sidebar, ToggleSidebar),
            MenuItem::action(texts.focus_file_tree, FocusFileTree),
            MenuItem::action(texts.search, FocusSearch),
            MenuItem::action(texts.toggle_preview, TogglePreview),
            MenuItem::action(texts.open_preview_to_side, OpenPreviewToSide),
            MenuItem::separator(),
            MenuItem::action(texts.open_architecture, OpenArchitecture),
            MenuItem::separator(),
            MenuItem::action(texts.open_file, ToggleFileFinder),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new(texts.theme).items(ThemeName::ALL.map(|theme| {
                MenuItem::action(
                    match theme {
                        ThemeName::Dusk => texts.theme_dusk,
                        ThemeName::Dawn => texts.theme_dawn,
                    },
                    SetTheme(theme),
                )
                .checked(theme == current_theme)
            }))),
            MenuItem::submenu(Menu::new(texts.language).items(Language::ALL.map(|choice| {
                MenuItem::action(choice.native_name(), SetLanguage(choice))
                    .checked(choice == language)
            }))),
        ]),
        Menu::new(texts.window).items([
            MenuItem::action(texts.minimize, Minimize),
            MenuItem::action(texts.zoom, Zoom),
            MenuItem::separator(),
            MenuItem::action(texts.next_tab, NextTab),
            MenuItem::action(texts.previous_tab, PreviousTab),
            MenuItem::separator(),
            MenuItem::action(texts.split_right, SplitRight),
            MenuItem::action(texts.split_down, SplitDown),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{
        Hsla, OwnedMenuItem, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
    };
    use settings::Settings;

    use crate::test_support::*;
    use ui::test_support::{assert_eventually, install_settings};
    use ui::theme::Theme;

    use super::*;

    fn menu_item_names(menu: &Menu) -> Vec<String> {
        menu.items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, .. } => Some(name.to_string()),
                _ => None,
            })
            .collect()
    }

    // Summary: The product name in the app menu is "Specula" in both languages, and the shell
    // command item keeps the lowercase "specula".
    #[test]
    fn app_menu_uses_the_capitalized_product_name() {
        // Act: Build the menu in English and in Japanese.
        let english = menus(ThemeName::Dusk, Language::En);
        let japanese = menus(ThemeName::Dusk, Language::Ja);

        // Assert: The first heading and the items that contain the product name use "Specula".
        assert_eq!(english[0].name, "Specula");
        assert_eq!(japanese[0].name, "Specula");
        let names = menu_item_names(&english[0]);
        assert!(names.contains(&"About Specula".to_owned()));
        assert!(names.contains(&"Hide Specula".to_owned()));
        assert!(names.contains(&"Quit Specula".to_owned()));
        let names = menu_item_names(&japanese[0]);
        assert!(names.contains(&"Specula について".to_owned()));
        assert!(names.contains(&"Specula を隠す".to_owned()));
        assert!(names.contains(&"Specula を終了".to_owned()));

        // Assert: The shell command item keeps the lowercase command name.
        assert!(names.contains(&"シェルコマンド「specula」をインストール".to_owned()));
        let names = menu_item_names(&english[0]);
        assert!(names.contains(&"Install Shell Command \"specula\"".to_owned()));
    }

    // Summary: In the app menu, the update check item comes right after the About item, and the
    // settings item follows it.
    #[test]
    fn app_menu_has_check_for_updates_after_about() {
        // Act: Build the menu in each language.
        let english = menus(ThemeName::Dusk, Language::En);
        let japanese = menus(ThemeName::Dusk, Language::Ja);

        // Assert: The second item of the first menu is the update check, then the settings.
        assert_eq!(
            menu_item_names(&english[0])[..3],
            ["About Specula", "Check for Updates…", "Settings…"]
        );
        assert_eq!(
            menu_item_names(&japanese[0])[..3],
            ["Specula について", "アップデートを確認…", "設定を開く…"]
        );
    }

    fn named_items(menus: &[Menu]) -> Vec<(String, Vec<String>)> {
        menus
            .iter()
            .map(|menu| (menu.name.to_string(), menu_item_names(menu)))
            .collect()
    }

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    // Summary: The menu names and their items are English for English and Japanese for Japanese,
    // in the same order.
    #[test]
    fn menus_are_written_in_the_chosen_language() {
        // Act: Build the menus in each language.
        let english = named_items(&menus(ThemeName::Dusk, Language::En));
        let japanese = named_items(&menus(ThemeName::Dusk, Language::Ja));

        // Assert: Every name and item matches the expected English wording.
        assert_eq!(
            english,
            [
                (
                    "Specula".to_owned(),
                    strings(&[
                        "About Specula",
                        "Check for Updates…",
                        "Settings…",
                        "Install Shell Command \"specula\"",
                        "Hide Specula",
                        "Hide Others",
                        "Show All",
                        "Quit Specula",
                    ])
                ),
                (
                    "File".to_owned(),
                    strings(&[
                        "New Window",
                        "Open Folder…",
                        "Save",
                        "New Tab",
                        "Close Tab",
                        "Close Window",
                    ])
                ),
                (
                    "Edit".to_owned(),
                    strings(&[
                        "Undo",
                        "Redo",
                        "Cut",
                        "Copy",
                        "Paste",
                        "Select All",
                        "Find",
                        "Find Next",
                        "Find Previous",
                    ])
                ),
                (
                    "View".to_owned(),
                    strings(&[
                        "Toggle Sidebar",
                        "Focus File Tree",
                        "Search",
                        "Toggle Preview and Source",
                        "Open Preview to the Side",
                        "Architecture Diagram",
                        "Open File…",
                    ])
                ),
                (
                    "Window".to_owned(),
                    strings(&[
                        "Minimize",
                        "Zoom",
                        "Show Next Tab",
                        "Show Previous Tab",
                        "Split Right",
                        "Split Down",
                    ])
                ),
            ]
        );

        // Assert: Every name and item matches the expected Japanese wording.
        assert_eq!(
            japanese,
            [
                (
                    "Specula".to_owned(),
                    strings(&[
                        "Specula について",
                        "アップデートを確認…",
                        "設定を開く…",
                        "シェルコマンド「specula」をインストール",
                        "Specula を隠す",
                        "ほかを隠す",
                        "すべてを表示",
                        "Specula を終了",
                    ])
                ),
                (
                    "ファイル".to_owned(),
                    strings(&[
                        "新規ウインドウ",
                        "フォルダを開く…",
                        "保存",
                        "新規タブ",
                        "タブを閉じる",
                        "ウインドウを閉じる",
                    ])
                ),
                (
                    "編集".to_owned(),
                    strings(&[
                        "取り消す",
                        "やり直す",
                        "カット",
                        "コピー",
                        "ペースト",
                        "すべてを選択",
                        "検索",
                        "次を検索",
                        "前を検索",
                    ])
                ),
                (
                    "表示".to_owned(),
                    strings(&[
                        "サイドバーを切り替え",
                        "ファイルツリーにフォーカス",
                        "検索",
                        "プレビューとソースを切り替える",
                        "プレビューを横に開く",
                        "システム構成図",
                        "ファイルを開く…",
                    ])
                ),
                (
                    "ウインドウ".to_owned(),
                    strings(&[
                        "しまう",
                        "拡大／縮小",
                        "次のタブを表示",
                        "前のタブを表示",
                        "右に分割",
                        "下に分割",
                    ])
                ),
            ]
        );
    }

    // Summary: Every menu heading, item, and submenu entry has a non-empty name in each language.
    #[test]
    fn every_menu_name_is_non_empty_in_each_language() {
        for language in Language::ALL {
            // Act: Build the menus and collect every name, including the submenus.
            let mut names = Vec::new();
            for menu in menus(ThemeName::Dusk, language) {
                names.push(menu.name.to_string());
                for item in &menu.items {
                    match item {
                        MenuItem::Action { name, .. } => names.push(name.to_string()),
                        MenuItem::Submenu(submenu) => {
                            names.push(submenu.name.to_string());
                            names.extend(menu_item_names(submenu));
                        }
                        _ => {}
                    }
                }
            }

            // Assert: Nothing is empty, and there are names to check.
            assert!(names.len() > 30, "{language:?}: {names:?}");
            assert!(names.iter().all(|name| !name.is_empty()), "{language:?}");
        }
    }

    fn submenu_entries<A: Action + Clone>(
        cx: &mut TestAppContext,
        menu: &str,
        submenu: &str,
    ) -> Vec<(String, Option<A>, bool)> {
        cx.update(|cx| {
            let menus = cx.get_menus().unwrap();
            let menu = menus.iter().find(|found| found.name == menu).unwrap();
            let Some(OwnedMenuItem::Submenu(found)) = menu.items.iter().find(
                |item| matches!(item, OwnedMenuItem::Submenu(found) if found.name == submenu),
            ) else {
                panic!("{} has no submenu named {submenu}", menu.name);
            };
            found
                .items
                .iter()
                .map(|item| match item {
                    OwnedMenuItem::Action {
                        name,
                        action,
                        checked,
                        ..
                    } => (
                        name.clone(),
                        action.as_any().downcast_ref::<A>().cloned(),
                        *checked,
                    ),
                    _ => panic!("the submenu has an entry that is not an item"),
                })
                .collect()
        })
    }

    fn theme_menu(
        cx: &mut TestAppContext,
        menu: &str,
        submenu: &str,
    ) -> Vec<(String, Option<ThemeName>, bool)> {
        submenu_entries::<SetTheme>(cx, menu, submenu)
            .into_iter()
            .map(|(name, action, checked)| (name, action.map(|set| set.0), checked))
            .collect()
    }

    fn language_menu(
        cx: &mut TestAppContext,
        menu: &str,
        submenu: &str,
    ) -> Vec<(String, Option<Language>, bool)> {
        submenu_entries::<SetLanguage>(cx, menu, submenu)
            .into_iter()
            .map(|(name, action, checked)| (name, action.map(|set| set.0), checked))
            .collect()
    }

    fn menu_names_now(cx: &mut TestAppContext) -> Vec<String> {
        cx.update(|cx| {
            cx.get_menus()
                .unwrap()
                .iter()
                .map(|menu| menu.name.to_string())
                .collect()
        })
    }

    // Summary: The View > Theme menu lists the two themes, checks only the current theme, and moves
    // the check when the theme changes.
    #[gpui::test]
    fn view_menu_checks_only_the_current_theme(cx: &mut TestAppContext) {
        // Arrange: Install the settings with a temporary home, and register the actions and the
        // menu.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            ui::test_support::install_in_home(cx, home.path());
            register(cx);
        });

        // Assert: Dusk and Dawn are listed, and only Dusk is checked.
        let dusk_checked = vec![
            ("Dusk".to_owned(), Some(ThemeName::Dusk), true),
            ("Dawn".to_owned(), Some(ThemeName::Dawn), false),
        ];
        assert_eq!(theme_menu(cx, "View", "Theme"), dusk_checked);

        // Act: Switch to Dawn.
        cx.update(|cx| ui::settings::set_theme(ThemeName::Dawn, cx));

        // Assert: The check moves to Dawn.
        let dawn_checked = vec![
            ("Dusk".to_owned(), Some(ThemeName::Dusk), false),
            ("Dawn".to_owned(), Some(ThemeName::Dawn), true),
        ];
        assert_eq!(theme_menu(cx, "View", "Theme"), dawn_checked);

        // Act: Switch back to Dusk.
        cx.update(|cx| ui::settings::set_theme(ThemeName::Dusk, cx));

        // Assert: The check returns to Dusk.
        assert_eq!(theme_menu(cx, "View", "Theme"), dusk_checked);
    }

    // Summary: With no `language` in the settings file the registered menu is English, and with
    // `language = "ja"` it is Japanese, with the theme names in that language too.
    #[gpui::test]
    fn registered_menu_follows_the_language_of_the_settings(cx: &mut TestAppContext) {
        // Arrange: Install the settings with a home that has no settings file, and register.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            ui::test_support::install_in_home(cx, home.path());
            register(cx);
        });

        // Assert: The headings and the theme names are English.
        assert_eq!(
            menu_names_now(cx),
            ["Specula", "File", "Edit", "View", "Window"]
        );
        assert_eq!(
            theme_menu(cx, "View", "Theme")
                .into_iter()
                .map(|(name, _, _)| name)
                .collect::<Vec<_>>(),
            ["Dusk", "Dawn"]
        );

        // Act: Install again with a home whose settings file says Japanese.
        let (_japanese_home, _config) = install_settings(cx, Some("language = \"ja\"\n"));

        // Assert: The headings and the theme names are Japanese.
        assert_eq!(
            menu_names_now(cx),
            ["Specula", "ファイル", "編集", "表示", "ウインドウ"]
        );
        assert_eq!(
            theme_menu(cx, "表示", "テーマ")
                .into_iter()
                .map(|(name, _, _)| name)
                .collect::<Vec<_>>(),
            ["夕暮れ", "夜明け"]
        );
    }

    // Summary: The View > Language menu lists English then Japanese by their own names, and checks
    // only the current language.
    #[gpui::test]
    fn view_menu_checks_only_the_current_language(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has no settings file, and register.
        cx.executor().allow_parking();
        let home = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            ui::test_support::install_in_home(cx, home.path());
            register(cx);
        });

        // Assert: English and Japanese are listed in that order, and only English is checked.
        assert_eq!(
            language_menu(cx, "View", "Language"),
            vec![
                ("English".to_owned(), Some(Language::En), true),
                ("日本語".to_owned(), Some(Language::Ja), false),
            ]
        );

        // Act: Choose Japanese.
        cx.update(|cx| ui::settings::set_language(Language::Ja, cx));

        // Assert: The menu is rebuilt in Japanese, with the same entries and the check on Japanese.
        assert_eq!(
            language_menu(cx, "表示", "言語"),
            vec![
                ("English".to_owned(), Some(Language::En), false),
                ("日本語".to_owned(), Some(Language::Ja), true),
            ]
        );
    }

    // Summary: Rewriting `language` in the settings file by hand rebuilds the menu in that
    // language, and an unknown value such as `fr` goes back to English.
    #[gpui::test]
    fn editing_the_language_in_the_file_rebuilds_the_menu(cx: &mut TestAppContext) {
        // Arrange: Install with a home that has an English file, and register.
        let (_home, path) = install_settings(cx, Some("language = \"en\"\n"));
        cx.update(register);
        assert_eq!(menu_names_now(cx)[1], "File");

        // Act: Rewrite it to Japanese by hand.
        fs::write(&path, "language = \"ja\"\n").unwrap();

        // Assert: The menu becomes Japanese.
        assert_eventually(cx, "the condition was not met", |cx| {
            menu_names_now(cx)[1] == "ファイル"
        });

        // Act: Rewrite it to an unknown value by hand.
        fs::write(&path, "language = \"fr\"\n").unwrap();

        // Assert: The menu falls back to English.
        assert_eventually(cx, "the condition was not met", |cx| {
            menu_names_now(cx)[1] == "File"
        });
    }

    // Summary: Cmd+Q is bound to the quit action, and the handler for that action is registered.
    #[gpui::test]
    fn cmd_q_is_bound_to_registered_quit_action(cx: &mut TestAppContext) {
        // Arrange: Register the key bindings and the actions.
        cx.update(ui::test_support::install_defaults);
        cx.update(register);

        // Act: Check the keys bound to Quit and whether the Quit handler is available.
        let (keystrokes, available) = cx.update(|cx| {
            let bindings = cx.key_bindings();
            let bindings = bindings.borrow();
            let keystrokes: Vec<(String, bool)> = bindings
                .bindings_for_action(&Quit)
                .map(|binding| {
                    let keystroke = &binding.keystrokes()[0];
                    (keystroke.key().to_owned(), keystroke.modifiers().platform)
                })
                .collect();
            (keystrokes, cx.is_action_available(&Quit))
        });

        // Assert: Only Cmd+Q is bound, and the handler is registered.
        assert_eq!(keystrokes, [("q".to_owned(), true)]);
        assert!(available);
    }

    // Summary: The View menu holds the diagram item between separators, and it sends the action
    // that opens the diagram.
    #[test]
    fn view_menu_opens_the_diagram() {
        // Act: Build the menu.
        let menus = menus(ThemeName::Dusk, Language::En);

        // Assert: Separators surround the item, and it holds the action.
        let items = &menus[3].items;
        let index = items
            .iter()
            .position(|item| {
                matches!(item, MenuItem::Action { name, .. } if name == "Architecture Diagram")
            })
            .unwrap();
        assert!(matches!(items[index - 1], MenuItem::Separator));
        assert!(matches!(items[index + 1], MenuItem::Separator));
        let MenuItem::Action { action, .. } = &items[index] else {
            panic!("not an action");
        };
        assert!(action.partial_eq(&OpenArchitecture));
    }

    // Summary: The About action shows a dialog.
    #[gpui::test]
    fn about_action_shows_dialog(cx: &mut TestAppContext) {
        // Arrange: Open one window and activate it.
        let _fixture = setup(cx);
        open(cx, None);
        activate_first_window(cx);
        let window = cx.windows()[0];

        // Act: Send the About action.
        cx.dispatch_action(window, About);
        cx.run_until_parked();

        // Assert: A dialog with a close button is shown.
        assert!(cx.has_pending_prompt());
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                format!("Version {}", env!("CARGO_PKG_VERSION"))
            ))
        );
        cx.simulate_prompt_answer("Close");
    }

    // Summary: The About dialog is Japanese when the language is Japanese.
    #[gpui::test]
    fn about_dialog_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Open one window with the language set to Japanese.
        let _fixture = setup(cx);
        open(cx, None);
        activate_first_window(cx);
        cx.update(|cx| ui::test_support::use_language(cx, Language::Ja));
        let window = cx.windows()[0];

        // Act: Send the About action.
        cx.dispatch_action(window, About);
        cx.run_until_parked();

        // Assert: The version is written in Japanese and the button is the Japanese one.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                format!("バージョン {}", env!("CARGO_PKG_VERSION"))
            ))
        );
        cx.simulate_prompt_answer("閉じる");
    }

    fn current_settings_theme(cx: &mut TestAppContext) -> ThemeName {
        cx.update(|cx| ui::settings::current(cx).theme)
    }

    fn select_tab(cx: &mut TestAppContext, index: usize) {
        let pane = focused_pane_id(cx);
        let (x, y) = tab_point(cx, pane, index, 0.3);
        click(cx, x, y, 1);
    }

    // Summary: Choosing a theme in the menu switches the open terminal, the file view (including
    // line colors), and the preview colors all to the new theme.
    #[gpui::test]
    fn choosing_a_theme_recolors_every_open_view(cx: &mut TestAppContext) {
        // Arrange: Check that the terminal and file lines are in the Dusk colors.
        let _fixture = open_markdown_window(cx);
        let (_home, _config) = install_settings(cx, None);
        open_pinned_and_loaded(cx, "note.md");
        open_pinned_and_loaded(cx, "plain.txt");
        dispatch(cx, NewTab);
        let dusk = Theme::DUSK;
        let dawn = Theme::DAWN;
        let terminal_colors = |cx: &mut TestAppContext| {
            with_workspace(cx, |workspace, _, cx| {
                tab_terminal(workspace, 2).read(cx).effective_colors()
            })
        };
        let first_run_color = |cx: &mut TestAppContext| {
            with_workspace(cx, |workspace, _, cx| {
                tab_file(workspace, 1).read(cx).line_runs(0)[0].color
            })
        };
        assert_eq!(
            terminal_colors(cx),
            (
                dusk.terminal.default_colors().foreground,
                dusk.terminal.default_colors().background
            )
        );
        select_tab(cx, 1);
        assert_eq!(first_run_color(cx), Hsla::from(dusk.syntax.plain().color));

        // Act: Choose the Dawn item in the menu.
        dispatch(cx, SetTheme(ThemeName::Dawn));

        // Assert: The default terminal foreground and background are the Dawn values.
        assert_eq!(
            terminal_colors(cx),
            (
                dawn.terminal.default_colors().foreground,
                dawn.terminal.default_colors().background
            )
        );

        // Assert: The file view has the Dawn `surface.base` as its background, and the line text
        // colors are the Dawn values.
        assert_all_painted_with(
            &backgrounds_at(cx, "file-view"),
            Hsla::from(dawn.surface.base),
        );
        assert_eq!(first_run_color(cx), Hsla::from(dawn.syntax.plain().color));

        // Act: Switch to the preview tab.
        select_tab(cx, 0);

        // Assert: The preview background is the Dawn `surface.base`.
        assert_all_painted_with(
            &backgrounds_at(cx, "markdown-view"),
            Hsla::from(dawn.surface.base),
        );

        // Act: Choose the Dusk item in the menu.
        dispatch(cx, SetTheme(ThemeName::Dusk));

        // Assert: The preview background returns to Dusk.
        assert_all_painted_with(
            &backgrounds_at(cx, "markdown-view"),
            Hsla::from(dusk.surface.base),
        );
    }

    // Summary: Choosing a theme in the menu rewrites only the `theme` entry of the settings file,
    // and keeps the other lines and comments.
    #[gpui::test]
    fn choosing_a_theme_rewrites_only_the_theme_line(cx: &mut TestAppContext) {
        // Arrange: Open a window with a settings file that has comments and other entries.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(
            cx,
            Some("# 設定\ntheme = \"dusk\" # 好み\ncolour = \"x\"\n"),
        );
        open_active_window(cx, None);

        // Act: Choose the Dawn item in the menu.
        dispatch(cx, SetTheme(ThemeName::Dawn));

        // Assert: Only the value of `theme` changes, and the settings become Dawn.
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# 設定\ntheme = \"dawn\" # 好み\ncolour = \"x\"\n"
        );
        assert_eq!(current_settings_theme(cx), ThemeName::Dawn);
        assert!(!cx.has_pending_prompt());
    }

    // Summary: Choosing a theme in the menu when there is no settings file creates it from the
    // template and writes `theme`.
    #[gpui::test]
    fn choosing_a_theme_creates_a_missing_config_from_the_template(cx: &mut TestAppContext) {
        // Arrange: Open a window with a home that has no settings file.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, None);
        open_active_window(cx, None);
        assert!(!config.exists());

        // Act: Choose the Dawn item in the menu.
        dispatch(cx, SetTheme(ThemeName::Dawn));

        // Assert: A file with the template explanation and a Dawn entry is created, and the
        // settings become Dawn.
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# Settings for Specula. Changes take effect as soon as you save.\n# Settings and their default values:\n\n# Theme: \"dusk\" or \"dawn\".\ntheme = \"dawn\"\n\n# Language: \"en\" (English) or \"ja\" (Japanese).\n# language = \"en\"\n\n# Automatic update check: true or false. When false, Specula does not check for a newer release\n# by itself. The menu item \"Check for Updates…\" still works.\n# auto_update = true\n\n# Restore the previous windows, splits and terminal directories on launch: true or false. When\n# false, Specula neither reads nor writes the saved session and starts with one window.\n# restore_session = true\n"
        );
        assert_eq!(current_settings_theme(cx), ThemeName::Dawn);
    }

    // Summary: Choosing a language in the menu rewrites only the `language` entry of the settings
    // file, and rebuilds the menu in that language.
    #[gpui::test]
    fn choosing_a_language_writes_the_file_and_rebuilds_the_menu(cx: &mut TestAppContext) {
        // Arrange: Open a window with a settings file that has a theme and a comment, and register
        // the menu.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("# 設定\ntheme = \"dawn\" # 好み\n"));
        open_active_window(cx, None);
        assert_eq!(menu_names_now(cx)[1], "File");

        // Act: Choose the Japanese item in the menu.
        dispatch(cx, SetLanguage(Language::Ja));

        // Assert: The `language` line is added, the other lines are kept, the settings have
        // Japanese and the same theme, and the menu is Japanese.
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# 設定\ntheme = \"dawn\" # 好み\nlanguage = \"ja\"\n"
        );
        assert_eq!(
            cx.update(|cx| *ui::settings::current(cx)),
            Settings {
                theme: ThemeName::Dawn,
                language: Language::Ja,
                ..Settings::default()
            }
        );
        assert_eq!(menu_names_now(cx)[1], "ファイル");

        // Act: Choose the English item in the menu.
        dispatch(cx, SetLanguage(Language::En));

        // Assert: The `language` value is rewritten and the menu is English again.
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "# 設定\ntheme = \"dawn\" # 好み\nlanguage = \"en\"\n"
        );
        assert_eq!(menu_names_now(cx)[1], "File");
    }

    // Summary: Choosing a theme in the menu when the settings file has a format error neither
    // rewrites the file nor switches, and shows the reason.
    #[gpui::test]
    fn choosing_a_theme_with_a_broken_config_writes_and_switches_nothing(cx: &mut TestAppContext) {
        // Arrange: Open a window with a settings file that has a format error.
        let _fixture = setup(cx);
        let (_home, config) = install_settings(cx, Some("theme = \n"));
        open_active_window(cx, None);
        assert!(!cx.has_pending_prompt());

        // Act: Choose the Dawn item in the menu.
        dispatch(cx, SetTheme(ThemeName::Dawn));

        // Assert: The file is unchanged, the theme stays Dusk, and a dialog with the reason is
        // shown.
        assert_eq!(fs::read_to_string(&config).unwrap(), "theme = \n");
        assert_eq!(current_settings_theme(cx), ThemeName::Dusk);
        assert_eq!(cx.update(|cx| *Theme::of(cx)), Theme::DUSK);
        assert!(cx.has_pending_prompt());
    }

    // Summary: On quit, if a foreground process is running in any window a confirmation is shown,
    // and cancelling leaves the window open.
    #[gpui::test]
    fn quit_with_foreground_job_asks_first(cx: &mut TestAppContext) {
        // Arrange: Open a tab where sleep runs in the foreground.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);
        wait_for_foreground_job(cx, true);
        assert!(cx.update(|cx| busy_workspace(cx).is_some()));

        // Act: Request quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: A confirmation is shown.
        assert!(cx.has_pending_prompt());

        // Act: Cancel.
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: The window stays open.
        assert_eq!(window_count(cx), 1);
    }

    // Summary: When only prompt-only windows exist, requesting quit shows no confirmation.
    #[gpui::test]
    fn quit_without_foreground_job_does_not_ask(cx: &mut TestAppContext) {
        // Arrange: Open a tab that only waits for input.
        let fixture = setup_with_script(cx, PROMPT_ONLY_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);

        // Act: Request quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: No process runs in the foreground, and no confirmation is shown.
        assert!(cx.update(|cx| busy_workspace(cx).is_none()));
        assert!(!cx.has_pending_prompt());
    }

    // Summary: Requesting quit shows a confirmation for a window with an unsaved file, and
    // cancelling leaves the window open.
    #[gpui::test]
    fn quit_asks_about_dirty_files_and_cancel_keeps_the_window(cx: &mut TestAppContext) {
        // Arrange: Edit one file.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");

        // Act: Request quit and cancel.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: A confirmation with the file name is shown, and after cancelling the window stays
        // open and the file is unchanged.
        assert_eq!(
            cx.pending_prompt().map(|(message, _)| message),
            Some("Do you want to save the changes to “a.txt”?".to_owned())
        );
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(window_count(cx), 1);
        assert_eq!(disk(&path, "a.txt"), ALPHA);
    }

    // Summary: The quit confirmation is Japanese when the language is Japanese.
    #[gpui::test]
    fn quit_prompt_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a tab where sleep runs in the foreground, in Japanese.
        let fixture = setup_with_script(cx, JOB_SCRIPT);
        open_active_window(cx, None);
        started(&fixture, 1);
        wait_for_foreground_job(cx, true);
        cx.update(|cx| ui::test_support::use_language(cx, Language::Ja));

        // Act: Request quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The question is Japanese and the buttons answer by their Japanese labels.
        assert_eq!(
            cx.pending_prompt().map(|(message, _)| message),
            Some("動いているプロセスを終了しますか？".to_owned())
        );
        cx.simulate_prompt_answer("キャンセル");
        cx.run_until_parked();
        assert_eq!(window_count(cx), 1);
    }

    // Summary: Requesting quit and choosing Save writes the file, and no further confirmation is
    // shown.
    #[gpui::test]
    fn quit_saves_dirty_files_when_asked(cx: &mut TestAppContext) {
        // Arrange: Edit one file.
        let _fixture = open_viewer_window(cx);
        let path = with_workspace(cx, |workspace, _, _| workspace.folder.clone().unwrap());
        edit_file_tab(cx, "a.txt");

        // Act: Request quit and choose Save.
        cx.update(request_quit);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Save");

        // Assert: The file is written, and no confirmation is shown any more.
        assert_eventually(cx, "the condition was not met", |_| {
            disk(&path, "a.txt") == ALPHA_EDITED
        });
        assert!(!cx.has_pending_prompt());
    }

    // Summary: Pressing Open on the banner opens the settings file in a tab.
    #[gpui::test]
    fn settings_banner_open_button_opens_the_file(cx: &mut TestAppContext) {
        // Arrange: Open a window after loading settings that have an error.
        let _fixture = setup(cx);
        let (_home, _config) = install_settings(cx, Some("colour = \"x\"\n"));
        open_active_window(cx, None);

        // Act: Press Open.
        let open_button = debug_bounds_of(cx, "settings-banner-open").center();
        click(cx, f32::from(open_button.x), f32::from(open_button.y), 1);

        // Assert: The settings file opens in a tab.
        assert_eventually(cx, "the condition was not met", |cx| {
            all_file_titles(cx) == ["config.toml"]
        });
    }

    // Summary: Cmd+N opens a new window from a terminal, and names a new file in the tree when
    // the tree has the focus.
    #[gpui::test]
    fn cmd_n_names_a_file_only_in_the_file_tree(cx: &mut TestAppContext) {
        // Arrange: Open a window on a folder, with a terminal focused.
        let _fixture = setup(cx);
        let (_dir, root) = project_with_entries();
        open_active_window(cx, Some(&root));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);
        assert!(focused_terminal_has_focus(cx));

        let first = workspace_handle(cx);

        // Act: Press Cmd+N.
        type_keys(cx, "cmd-n");

        // Assert: A second window opens, and the tree has no field.
        assert_eq!(window_count(cx), 2);
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);

        // Act: Go back to the first window, focus the tree, and press Cmd+N.
        activate_window(cx, first);
        cx.dispatch_action(first.into(), FocusFileTree);
        cx.run_until_parked();
        draw_window(cx, first);
        assert!(tree_has_focus_now(cx));
        cx.simulate_keystrokes(first.into(), "cmd-n");
        cx.run_until_parked();

        // Assert: No window opens, and the field is in the selected folder.
        assert_eq!(window_count(cx), 2);
        assert_tree_rows(
            cx,
            &["sub/", "  ", "  deep/", "  inner.txt", "a.txt", "b.txt"],
        );

        // Act: Press Cmd+N again while the field has the focus.
        draw_window(cx, first);
        cx.simulate_keystrokes(first.into(), "cmd-n");
        cx.run_until_parked();

        // Assert: No window opens.
        assert_eq!(window_count(cx), 2);
    }

    // Summary: Cmd+N opens no window while the name field with the focus is scrolled out of sight.
    #[gpui::test]
    fn cmd_n_stays_in_a_name_field_scrolled_out_of_sight(cx: &mut TestAppContext) {
        // Arrange: Name a file above more files than fit in the window, and scroll to the end.
        let _fixture = setup(cx);
        let (_dir, root) = project_with_entries();
        for index in 0..200 {
            std::fs::write(root.join(format!("f{index:03}")), "").unwrap();
        }
        open_active_window(cx, Some(&root));
        assert_eventually(cx, "the files were not listed", |cx| {
            tree_rows(cx).len() > 200
        });
        type_keys(cx, "cmd-shift-e cmd-n");
        send_mouse(
            cx,
            ScrollEvent {
                position: point(px(60.0), px(row_y(2))),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
                ..Default::default()
            },
        );
        let window = cx.windows()[0];
        let visual = VisualTestContext::from_window(window, cx).into_mut();
        assert!(visual.debug_bounds("name-entry-row").is_none());

        // Act: Press Cmd+N.
        type_keys(cx, "cmd-n");

        // Assert: No window opens.
        assert_eq!(window_count(cx), 1);
    }

    // Summary: The registered keys include the ones of the context menu.
    #[gpui::test]
    fn registered_keys_close_the_context_menu_with_escape(cx: &mut TestAppContext) {
        // Arrange: Register through the app and open the menu of the file tree.
        let _fixture = setup(cx);
        let (_dir, root) = project_with_entries();
        open_active_window(cx, Some(&root));
        assert_tree_rows(cx, &["sub/", "a.txt", "b.txt"]);
        let position = gpui::point(gpui::px(60.0), gpui::px(row_y(0)));
        send_mouse(
            cx,
            gpui::MouseDownEvent {
                position,
                button: gpui::MouseButton::Right,
                click_count: 1,
                ..Default::default()
            },
        );
        assert!(!focused_terminal_has_focus(cx));

        // Act: Press Escape.
        type_keys(cx, "escape");

        // Assert: The menu closed and the terminal has the focus again.
        assert!(focused_terminal_has_focus(cx));
    }
}
