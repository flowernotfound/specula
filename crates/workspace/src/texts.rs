//! The wording of the window in each language.

use gpui::App;
use settings::{Language, SettingsErrorKind};
use ui::settings::language;

pub struct Texts {
    pub no_tabs_message: &'static str,
    pub banner_open: &'static str,
    pub close_tab_tooltip: &'static str,
    pub new_tab_tooltip: &'static str,
    /// Takes the first error, the place of the first error (empty when unknown), and the
    /// remainder (empty when there is no other error).
    pub banner: fn(&str, &str, &str) -> String,
    /// Takes the line number.
    pub banner_place: fn(usize) -> String,
    /// Takes the number of the other errors.
    pub banner_rest: fn(usize) -> String,
    pub settings_syntax: fn(&str) -> String,
    /// Takes the key of the setting.
    pub settings_not_a_string: fn(&str) -> String,
    /// Takes the key of the setting.
    pub settings_not_a_boolean: fn(&str) -> String,
    /// Takes the key of the setting, what it is called, the value that was written, and the
    /// values that can be used.
    pub settings_unknown_value: fn(&str, &str, &str, &[&str]) -> String,
    /// Takes the name of the key.
    pub settings_unknown_key: fn(&str) -> String,
    /// Takes the reason.
    pub settings_unreadable: fn(&str) -> String,

    /// Takes the version.
    pub update_available: fn(&str) -> String,
    /// Takes the version.
    pub update_downloading: fn(&str) -> String,
    pub update_restart: &'static str,

    pub files_label: &'static str,
    pub search_label: &'static str,
    /// Takes the label of the button and its shortcut.
    pub sidebar_tooltip: fn(&str, &str) -> String,

    pub failed_tab_title: &'static str,
    pub architecture_tab_title: &'static str,
    /// Takes the name of the file.
    pub side_preview_title: fn(&str) -> String,
    /// Takes the detail.
    pub screen_reader_failure: fn(&str) -> String,
    /// Takes the detail.
    pub command_failure: fn(&str) -> String,

    pub close_window_prompt: &'static str,
    pub close_tab_prompt: &'static str,
    pub quit_prompt: &'static str,
    pub close_prompt_detail: &'static str,
    pub close_prompt_confirm: &'static str,
    pub cancel: &'static str,
    /// Takes the name of the file.
    pub save_prompt_one: fn(&str) -> String,
    /// Takes the number of files.
    pub save_prompt_many: fn(usize) -> String,
    pub save_prompt_detail: &'static str,
    pub save: &'static str,
    pub save_all: &'static str,
    pub discard: &'static str,

    /// Takes the name of the file or folder.
    pub trash_prompt: fn(&str) -> String,
    /// Takes the number of files with unsaved changes.
    pub trash_prompt_unsaved: fn(usize) -> String,
    pub trash_prompt_confirm: &'static str,
    /// Takes the name of the file or folder.
    pub trash_failure: fn(&str) -> String,
}

pub fn texts_for(language: Language) -> &'static Texts {
    match language {
        Language::En => &EN,
        Language::Ja => &JA,
    }
}

pub(crate) fn texts(cx: &App) -> &'static Texts {
    texts_for(language(cx))
}

/// The sentence for one error of the settings file in `language`. The keys, the values and the
/// parser's own message are shown as they are.
pub fn settings_error(language: Language, kind: &SettingsErrorKind) -> String {
    let texts = texts_for(language);
    match kind {
        SettingsErrorKind::NotAString { setting } => (texts.settings_not_a_string)(setting.key()),
        SettingsErrorKind::NotABoolean { key } => (texts.settings_not_a_boolean)(key),
        SettingsErrorKind::UnknownValue {
            setting,
            value,
            allowed,
        } => (texts.settings_unknown_value)(
            setting.key(),
            ui::texts::texts_for(language).noun(*setting),
            value,
            allowed,
        ),
        SettingsErrorKind::Syntax { message } => (texts.settings_syntax)(message),
        SettingsErrorKind::UnknownKey { name } => (texts.settings_unknown_key)(name),
        SettingsErrorKind::Unreadable { reason } => (texts.settings_unreadable)(reason),
    }
}

fn quoted(values: &[&str], separator: &str) -> String {
    values
        .iter()
        .map(|value| format!("\"{value}\""))
        .collect::<Vec<_>>()
        .join(separator)
}

pub(crate) const EN: Texts = Texts {
    no_tabs_message: "Press ⌘T to open a new terminal",
    banner_open: "Open",
    close_tab_tooltip: "Close (⌘W)",
    new_tab_tooltip: "New Tab (⌘T)",
    banner: |first, place, rest| format!("The settings file has errors: {first}{place}{rest}"),
    banner_place: |line| format!(" (line {line})"),
    banner_rest: |others| format!(" and {others} more"),
    settings_syntax: |message| format!("syntax error: {message}"),
    settings_not_a_string: |setting| format!("{setting}: write it as a string"),
    settings_not_a_boolean: |setting| format!("{setting}: write it as true or false"),
    settings_unknown_value: |setting, noun, value, allowed| {
        format!(
            "{setting}: unknown {noun} \"{value}\". Use {}",
            quoted(allowed, " or ")
        )
    },
    settings_unknown_key: |name| format!("unknown setting \"{name}\""),
    settings_unreadable: |reason| format!("can't read the settings file: {reason}"),

    update_available: |version| format!("Update available: {version}"),
    update_downloading: |version| format!("Downloading {version}…"),
    update_restart: "Restart to update",

    files_label: "Files",
    search_label: "Search",
    sidebar_tooltip: |label, shortcut| format!("{label} ({shortcut})"),

    failed_tab_title: "Failed to Start",
    architecture_tab_title: "Architecture Diagram",
    side_preview_title: |name| format!("Preview: {name}"),
    screen_reader_failure: |detail| format!("Couldn't prepare to read the screen: {detail}"),
    command_failure: |detail| format!("Couldn't start the command: {detail}"),

    close_window_prompt: "Do you want to end the process running in this window?",
    close_tab_prompt: "Do you want to end the process running in this tab?",
    quit_prompt: "Do you want to end the running process?",
    close_prompt_detail: "Closing will also end the running process.",
    close_prompt_confirm: "End Process",
    cancel: "Cancel",
    save_prompt_one: |name| format!("Do you want to save the changes to “{name}”?"),
    save_prompt_many: |count| format!("Do you want to save the changes to {count} files?"),
    save_prompt_detail: "Your changes will be lost if you don't save them.",
    save: "Save",
    save_all: "Save All",
    discard: "Don't Save",

    trash_prompt: |name| format!("Do you want to move “{name}” to the Trash?"),
    trash_prompt_unsaved: |count| match count {
        1 => "1 file with unsaved changes is included.".to_owned(),
        count => format!("{count} files with unsaved changes are included."),
    },
    trash_prompt_confirm: "Move to Trash",
    trash_failure: |name| format!("Couldn't move “{name}” to the Trash"),
};

pub(crate) const JA: Texts = Texts {
    no_tabs_message: "Cmd+T で新しいターミナルを開く",
    banner_open: "開く",
    close_tab_tooltip: "閉じる（⌘W）",
    new_tab_tooltip: "新しいタブ（⌘T）",
    banner: |first, place, rest| format!("設定ファイルに誤りがあります：{first}{place}{rest}"),
    banner_place: |line| format!("（{line} 行目）"),
    banner_rest: |others| format!(" ほか {others} 件"),
    settings_syntax: |message| format!("書式の誤り：{message}"),
    settings_not_a_string: |setting| format!("{setting}：文字列で書く"),
    settings_not_a_boolean: |setting| format!("{setting}：true か false で書く"),
    settings_unknown_value: |setting, noun, value, allowed| {
        format!(
            "{setting}：知らない{noun}「{value}」。使えるのは {}",
            quoted(allowed, "・")
        )
    },
    settings_unknown_key: |name| format!("知らない項目「{name}」"),
    settings_unreadable: |reason| format!("設定ファイルを読めない：{reason}"),

    update_available: |version| format!("アップデートあり：{version}"),
    update_downloading: |version| format!("{version} をダウンロード中…"),
    update_restart: "再起動して更新",

    files_label: "ファイル",
    search_label: "検索",
    sidebar_tooltip: |label, shortcut| format!("{label}（{shortcut}）"),

    failed_tab_title: "起動に失敗",
    architecture_tab_title: "システム構成図",
    side_preview_title: |name| format!("プレビュー: {name}"),
    screen_reader_failure: |detail| format!("画面の読み出しを用意できませんでした: {detail}"),
    command_failure: |detail| format!("コマンドを起動できませんでした: {detail}"),

    close_window_prompt: "このウィンドウで動いているプロセスを終了しますか？",
    close_tab_prompt: "このタブで動いているプロセスを終了しますか？",
    quit_prompt: "動いているプロセスを終了しますか？",
    close_prompt_detail: "閉じると、動いているプロセスも終わります。",
    close_prompt_confirm: "終了する",
    cancel: "キャンセル",
    save_prompt_one: |name| format!("『{name}』への変更を保存しますか？"),
    save_prompt_many: |count| format!("{count} 個のファイルへの変更を保存しますか？"),
    save_prompt_detail: "保存しないと、変更は失われます。",
    save: "保存",
    save_all: "すべて保存",
    discard: "保存しない",

    trash_prompt: |name| format!("{name} をゴミ箱に入れますか？"),
    trash_prompt_unsaved: |count| format!("未保存の変更があるファイルが {count} 件含まれます。"),
    trash_prompt_confirm: "ゴミ箱に入れる",
    trash_failure: |name| format!("{name} をゴミ箱に入れられませんでした"),
};
