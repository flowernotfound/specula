//! The wording of the terminal view in each language.

use gpui::App;
use ui::settings::{Language, language};

pub struct Texts {
    pub paste_prompt_message: &'static str,
    pub paste_prompt_detail: &'static str,
    pub paste_prompt_confirm: &'static str,
    pub paste_prompt_cancel: &'static str,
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
    paste_prompt_message: "Do you want to paste text that may run as commands?",
    paste_prompt_detail: "Because it contains line breaks, the pasted text may be run as commands.",
    paste_prompt_confirm: "Paste",
    paste_prompt_cancel: "Cancel",
};

pub(crate) const JA: Texts = Texts {
    paste_prompt_message: "コマンドとして実行されうる文字列を貼り付けます",
    paste_prompt_detail: "改行などを含むため、貼り付けた内容がコマンドとして実行される可能性があります。",
    paste_prompt_confirm: "貼り付ける",
    paste_prompt_cancel: "キャンセル",
};
