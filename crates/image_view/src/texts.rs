//! The wording of the image view in each language.

use gpui::App;
use ui::settings::{Language, language};

pub(crate) struct Texts {
    pub(crate) loading: &'static str,
    pub(crate) failed: &'static str,
    pub(crate) unsupported_format: &'static str,
    /// Put after the name of a file that was deleted.
    pub(crate) deleted_suffix: &'static str,
}

pub(crate) fn texts_for(language: Language) -> &'static Texts {
    match language {
        Language::En => &EN,
        Language::Ja => &JA,
    }
}

pub(crate) fn texts(cx: &App) -> &'static Texts {
    texts_for(language(cx))
}

const EN: Texts = Texts {
    loading: "Loading…",
    failed: "Couldn't load the image",
    unsupported_format: "This isn't a supported image format.",
    deleted_suffix: " (Deleted)",
};

const JA: Texts = Texts {
    loading: "読み込み中…",
    failed: "画像を読み込めません",
    unsupported_format: "対応している画像の形式ではありません",
    deleted_suffix: "（削除）",
};
