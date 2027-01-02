//! The wording of the image view in each language.

use gpui::App;
use ui::settings::{Language, language};

pub(crate) struct Texts {
    pub(crate) loading: &'static str,
    pub(crate) failed: &'static str,
    pub(crate) unsupported_format: &'static str,
    pub(crate) deleted_suffix: &'static str,
    pub(crate) failed_pdf: &'static str,
    pub(crate) unreadable_pdf: &'static str,
    pub(crate) encrypted_pdf: &'static str,
    /// Takes the number of the current page (1-based) and the number of pages.
    pub(crate) page_position: fn(usize, usize) -> String,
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
    failed_pdf: "Couldn't load the PDF",
    unreadable_pdf: "This file is damaged, has no pages, or isn't a PDF.",
    encrypted_pdf: "This PDF is protected by a password.",
    page_position: |page, count| format!("Page {page} of {count}"),
};

const JA: Texts = Texts {
    loading: "読み込み中…",
    failed: "画像を読み込めません",
    unsupported_format: "対応している画像の形式ではありません",
    deleted_suffix: "（削除）",
    failed_pdf: "PDF を読み込めません",
    unreadable_pdf: "ファイルが壊れているか、ページが無いか、PDF ではありません",
    encrypted_pdf: "パスワードで保護された PDF です",
    page_position: |page, count| format!("{page} / {count} ページ"),
};
