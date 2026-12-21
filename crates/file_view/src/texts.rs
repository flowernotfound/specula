//! The wording of the file view in each language.

use gpui::App;
use ui::settings::{Language, language};

pub struct Texts {
    /// Takes the name of the file.
    pub overwrite_prompt: fn(&str) -> String,
    pub overwrite: &'static str,
    pub discard_edits: &'static str,
    pub cancel: &'static str,
    pub conflict_save_detail: &'static str,
    pub conflict_bar_message: &'static str,
    pub reload: &'static str,
    pub keep_edits: &'static str,

    /// Put after the name of a file that was deleted.
    pub deleted_suffix: &'static str,
    pub binary: &'static str,
    pub too_large: &'static str,
    /// Takes the reason.
    pub cannot_read: fn(&str) -> String,

    /// Takes the name of the file.
    pub cannot_save_title: fn(&str) -> String,
    pub not_utf8: &'static str,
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

pub(crate) const EN: Texts = Texts {
    overwrite_prompt: |name| {
        format!(
            "“{name}” has been changed on disk since you started editing it. Do you want to overwrite it?"
        )
    },
    overwrite: "Overwrite",
    discard_edits: "Discard Edits",
    cancel: "Cancel",
    conflict_save_detail: "Some files have been changed on disk. Saving will overwrite them.",
    conflict_bar_message: "This file has been changed on disk.",
    reload: "Reload (Discard Edits)",
    keep_edits: "Keep Edits",

    deleted_suffix: " (Deleted)",
    binary: "This file is binary and can't be displayed.",
    too_large: "This file is too large to display (up to 20 MB).",
    cannot_read: |reason| format!("Can't read the file: {reason}"),

    cannot_save_title: |name| format!("“{name}” can't be saved"),
    not_utf8: "Files that aren't UTF-8 can't be saved.",
};

pub(crate) const JA: Texts = Texts {
    overwrite_prompt: |name| {
        format!("『{name}』は、編集を始めてからディスク上で変更されました。上書きしますか？")
    },
    overwrite: "上書き",
    discard_edits: "編集を捨てる",
    cancel: "キャンセル",
    conflict_save_detail: "ディスク上で変更されたファイルがあります。保存すると上書きします。",
    conflict_bar_message: "このファイルはディスク上で変更されました。",
    reload: "読み直す（編集を捨てる）",
    keep_edits: "編集を残す",

    deleted_suffix: "（削除）",
    binary: "バイナリのファイルのため表示しません",
    too_large: "ファイルが大きすぎるため表示しません（20MB まで）",
    cannot_read: |reason| format!("ファイルを読めません: {reason}"),

    cannot_save_title: |name| format!("『{name}』を保存できません"),
    not_utf8: "UTF-8 でないファイルは保存できません",
};
