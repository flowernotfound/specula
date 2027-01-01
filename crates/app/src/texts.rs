//! The wording of the menu bar and of the dialogs of the application in each language.

use gpui::App;
use settings::Language;

pub struct MenuTexts {
    pub about: &'static str,
    pub check_for_updates: &'static str,
    pub open_settings: &'static str,
    /// Takes the name of the command.
    pub install_shell_command: fn(&str) -> String,
    pub hide: &'static str,
    pub hide_others: &'static str,
    pub show_all: &'static str,
    pub quit: &'static str,

    pub file: &'static str,
    pub new_window: &'static str,
    pub open_folder: &'static str,
    pub save: &'static str,
    pub new_tab: &'static str,
    pub close_tab: &'static str,
    pub close_window: &'static str,

    pub edit: &'static str,
    pub undo: &'static str,
    pub redo: &'static str,
    pub cut: &'static str,
    pub copy: &'static str,
    pub paste: &'static str,
    pub select_all: &'static str,
    pub find: &'static str,
    pub find_next: &'static str,
    pub find_previous: &'static str,

    pub view: &'static str,
    pub toggle_sidebar: &'static str,
    pub focus_file_tree: &'static str,
    pub search: &'static str,
    pub toggle_preview: &'static str,
    pub open_preview_to_side: &'static str,
    pub open_architecture: &'static str,
    pub open_file: &'static str,
    pub theme: &'static str,
    pub language: &'static str,
    pub theme_dusk: &'static str,
    pub theme_dawn: &'static str,

    pub window: &'static str,
    pub minimize: &'static str,
    pub zoom: &'static str,
    pub next_tab: &'static str,
    pub previous_tab: &'static str,
    pub split_right: &'static str,
    pub split_down: &'static str,
}

/// The sentences of the dialogs that the application itself shows.
pub struct DialogTexts {
    /// Takes the version.
    pub version: fn(&str) -> String,
    /// The label of the button of the panel that chooses a folder.
    pub open_folder_button: &'static str,
    pub cannot_open_settings: &'static str,
    pub no_home_detail: &'static str,
    pub cannot_create_settings: &'static str,
    /// Takes the path and the error.
    pub cannot_create_settings_detail: fn(&str, &str) -> String,

    pub already_installed: &'static str,
    /// Takes the location of the link.
    pub already_installed_detail: fn(&str) -> String,
    /// Takes the name of the command.
    pub installed: fn(&str) -> String,
    /// Takes the name of the command.
    pub installed_detail: fn(&str) -> String,
    pub cannot_install: &'static str,
    /// Takes the location of the link.
    pub not_a_symlink_detail: fn(&str) -> String,
    pub not_in_bundle_detail: &'static str,
    pub install_failed: &'static str,
    /// Takes the error.
    pub executable_unknown_detail: fn(&str) -> String,

    /// Takes the version of this app.
    pub up_to_date: fn(&str) -> String,
    /// Takes the new version and the version of this app.
    pub update_available: fn(&str, &str) -> String,
    /// Takes the new version and the version of this app. Used when the new version is going to
    /// be downloaded.
    pub update_available_installing: fn(&str, &str) -> String,
    /// Takes the version being downloaded.
    pub update_downloading: fn(&str) -> String,
    /// Takes the version that is ready.
    pub update_ready: fn(&str) -> String,
    /// Takes the reason.
    pub update_check_failed: fn(&str) -> String,
    /// Takes the reason.
    pub restart_failed: fn(&str) -> String,
}

pub fn dialogs_for(language: Language) -> &'static DialogTexts {
    match language {
        Language::En => &DIALOGS_EN,
        Language::Ja => &DIALOGS_JA,
    }
}

pub(crate) fn dialogs(cx: &App) -> &'static DialogTexts {
    dialogs_for(ui::settings::language(cx))
}

pub(crate) const DIALOGS_EN: DialogTexts = DialogTexts {
    version: |version| format!("Version {version}"),
    open_folder_button: "Open",
    cannot_open_settings: "The settings file can't be opened",
    no_home_detail: "The location of the settings file can't be determined because the HOME environment variable isn't set.",
    cannot_create_settings: "The settings file can't be created",
    cannot_create_settings_detail: |path, error| format!("“{path}”: {error}"),

    already_installed: "Already Installed",
    already_installed_detail: |link| format!("“{link}” points to this copy of Specula."),
    installed: |command| format!("Shell Command “{command}” Installed"),
    installed_detail: |command| {
        format!("Type “{command} <path>” in a terminal to open that path in Specula.")
    },
    cannot_install: "Can't Install",
    not_a_symlink_detail: |link| {
        format!("“{link}” is a file that isn't a symbolic link. Check it and delete it manually.")
    },
    not_in_bundle_detail: "This works only when Specula is launched from its .app.",
    install_failed: "Installation Failed",
    executable_unknown_detail: |error| {
        format!("The location of the executable can't be determined: {error}")
    },

    up_to_date: |version| format!("Specula {version} is the latest version."),
    update_available: |new, current| format!("Specula {new} is available (you have {current})."),
    update_available_installing: |new, current| {
        format!(
            "Specula {new} is available (you have {current}). It downloads in the background, and when it is ready you can restart from the title bar."
        )
    },
    update_downloading: |version| format!("Specula {version} is downloading."),
    update_ready: |version| {
        format!("Specula {version} is ready. Restart from the title bar to use it.")
    },
    update_check_failed: |reason| format!("Could not check for updates: {reason}"),
    restart_failed: |reason| format!("Could not restart: {reason}"),
};

pub(crate) const DIALOGS_JA: DialogTexts = DialogTexts {
    version: |version| format!("バージョン {version}"),
    open_folder_button: "開く",
    cannot_open_settings: "設定ファイルを開けません",
    no_home_detail: "環境変数 HOME が無く、設定ファイルの場所を決められません。",
    cannot_create_settings: "設定ファイルを作れません",
    cannot_create_settings_detail: |path, error| format!("「{path}」：{error}"),

    already_installed: "インストール済みです",
    already_installed_detail: |link| format!("「{link}」は今の Specula を指しています。"),
    installed: |command| format!("シェルコマンド「{command}」をインストールしました"),
    installed_detail: |command| {
        format!("ターミナルで「{command} <パス>」と打つと、Specula で開きます。")
    },
    cannot_install: "インストールできません",
    not_a_symlink_detail: |link| {
        format!("「{link}」に、symlink でないファイルがあります。確かめて、手で消してください。")
    },
    not_in_bundle_detail: "「.app」から起動したときだけ使えます。",
    install_failed: "インストールに失敗しました",
    executable_unknown_detail: |error| format!("実行ファイルの場所を取得できませんでした: {error}"),

    up_to_date: |version| format!("Specula {version} は最新です。"),
    update_available: |new, current| {
        format!("Specula {new} が出ています（お使いの版は {current}）。")
    },
    update_available_installing: |new, current| {
        format!(
            "Specula {new} が出ています（お使いの版は {current}）。自動でダウンロードし、完了したらタイトルバーから再起動できます。"
        )
    },
    update_downloading: |version| format!("Specula {version} をダウンロードしています。"),
    update_ready: |version| {
        format!("Specula {version} の準備ができています。タイトルバーから再起動してください。")
    },
    update_check_failed: |reason| format!("アップデートを確認できませんでした: {reason}"),
    restart_failed: |reason| format!("再起動できませんでした：{reason}"),
};

pub(crate) struct ToastTexts {
    /// Takes the version that is ready.
    pub update_ready: fn(&str) -> String,
    /// Takes the version that this launch was updated to.
    pub updated: fn(&str) -> String,
    pub release_notes: &'static str,
}

pub(crate) fn toasts(cx: &App) -> &'static ToastTexts {
    match ui::settings::language(cx) {
        Language::En => &TOASTS_EN,
        Language::Ja => &TOASTS_JA,
    }
}

const TOASTS_EN: ToastTexts = ToastTexts {
    update_ready: |version| format!("Specula {version} is ready"),
    updated: |version| format!("Updated to Specula {version}"),
    release_notes: "Release notes",
};

const TOASTS_JA: ToastTexts = ToastTexts {
    update_ready: |version| format!("Specula {version} の準備ができました"),
    updated: |version| format!("Specula {version} に更新しました"),
    release_notes: "リリースノート",
};

pub fn menu_for(language: Language) -> &'static MenuTexts {
    match language {
        Language::En => &EN,
        Language::Ja => &JA,
    }
}

const EN: MenuTexts = MenuTexts {
    about: "About Specula",
    check_for_updates: "Check for Updates…",
    open_settings: "Settings…",
    install_shell_command: |command| format!("Install Shell Command \"{command}\""),
    hide: "Hide Specula",
    hide_others: "Hide Others",
    show_all: "Show All",
    quit: "Quit Specula",

    file: "File",
    new_window: "New Window",
    open_folder: "Open Folder…",
    save: "Save",
    new_tab: "New Tab",
    close_tab: "Close Tab",
    close_window: "Close Window",

    edit: "Edit",
    undo: "Undo",
    redo: "Redo",
    cut: "Cut",
    copy: "Copy",
    paste: "Paste",
    select_all: "Select All",
    find: "Find",
    find_next: "Find Next",
    find_previous: "Find Previous",

    view: "View",
    toggle_sidebar: "Toggle Sidebar",
    focus_file_tree: "Focus File Tree",
    search: "Search",
    toggle_preview: "Toggle Preview and Source",
    open_preview_to_side: "Open Preview to the Side",
    open_architecture: "Architecture Diagram",
    open_file: "Open File…",
    theme: "Theme",
    language: "Language",
    theme_dusk: "Dusk",
    theme_dawn: "Dawn",

    window: "Window",
    minimize: "Minimize",
    zoom: "Zoom",
    next_tab: "Show Next Tab",
    previous_tab: "Show Previous Tab",
    split_right: "Split Right",
    split_down: "Split Down",
};

const JA: MenuTexts = MenuTexts {
    about: "Specula について",
    check_for_updates: "アップデートを確認…",
    open_settings: "設定を開く…",
    install_shell_command: |command| format!("シェルコマンド「{command}」をインストール"),
    hide: "Specula を隠す",
    hide_others: "ほかを隠す",
    show_all: "すべてを表示",
    quit: "Specula を終了",

    file: "ファイル",
    new_window: "新規ウインドウ",
    open_folder: "フォルダを開く…",
    save: "保存",
    new_tab: "新規タブ",
    close_tab: "タブを閉じる",
    close_window: "ウインドウを閉じる",

    edit: "編集",
    undo: "取り消す",
    redo: "やり直す",
    cut: "カット",
    copy: "コピー",
    paste: "ペースト",
    select_all: "すべてを選択",
    find: "検索",
    find_next: "次を検索",
    find_previous: "前を検索",

    view: "表示",
    toggle_sidebar: "サイドバーを切り替え",
    focus_file_tree: "ファイルツリーにフォーカス",
    search: "検索",
    toggle_preview: "プレビューとソースを切り替える",
    open_preview_to_side: "プレビューを横に開く",
    open_architecture: "システム構成図",
    open_file: "ファイルを開く…",
    theme: "テーマ",
    language: "言語",
    theme_dusk: "夕暮れ",
    theme_dawn: "夜明け",

    window: "ウインドウ",
    minimize: "しまう",
    zoom: "拡大／縮小",
    next_tab: "次のタブを表示",
    previous_tab: "前のタブを表示",
    split_right: "右に分割",
    split_down: "下に分割",
};
