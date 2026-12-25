//! The wording of the screens in `ui` in each language.

use std::path::Path;

use gpui::App;
use settings::{Language, Setting};

pub struct Texts {
    pub close_notice: &'static str,
    /// The name of the button that closes a toast.
    pub close_toast: &'static str,

    pub find_placeholder: &'static str,
    pub find_no_result: &'static str,

    pub case_sensitive: &'static str,
    pub whole_word: &'static str,
    pub regex: &'static str,
    pub case_sensitive_tooltip: &'static str,
    pub whole_word_tooltip: &'static str,
    pub regex_tooltip: &'static str,

    pub theme_noun: &'static str,
    pub language_noun: &'static str,
    /// Takes the noun of the setting.
    pub cannot_switch_title: fn(&str) -> String,
    pub no_home_detail: &'static str,
    /// Takes the noun of the setting and the reason.
    pub cannot_read_detail: fn(&str, &str) -> String,
    /// Takes the noun of the setting and the reason.
    pub has_errors_detail: fn(&str, &str) -> String,
    pub cannot_write_title: &'static str,
    /// Takes the noun of the setting, the settings file, and the reason.
    pub cannot_write_detail: fn(&str, &Path, &str) -> String,
}

pub fn texts_for(language: Language) -> &'static Texts {
    match language {
        Language::En => &EN,
        Language::Ja => &JA,
    }
}

pub fn texts(cx: &App) -> &'static Texts {
    texts_for(crate::settings::language(cx))
}

impl Texts {
    /// What the setting is called in a sentence.
    pub fn noun(&self, setting: Setting) -> &'static str {
        match setting {
            Setting::Theme => self.theme_noun,
            Setting::Language => self.language_noun,
        }
    }
}

const EN: Texts = Texts {
    close_notice: "Close",
    close_toast: "Close",

    find_placeholder: "Find",
    find_no_result: "No results",

    case_sensitive: "Match Case",
    whole_word: "Match Whole Word",
    regex: "Use Regular Expression",
    case_sensitive_tooltip: "Match Case (⌥⌘C)",
    whole_word_tooltip: "Match Whole Word (⌥⌘W)",
    regex_tooltip: "Use Regular Expression (⌥⌘R)",

    theme_noun: "theme",
    language_noun: "language",
    cannot_switch_title: |noun| format!("The {noun} can't be switched"),
    no_home_detail: "The location of the settings file can't be determined because the HOME environment variable isn't set.",
    cannot_read_detail: |noun, reason| {
        format!("The {noun} can't be saved because the settings file can't be read. {reason}")
    },
    has_errors_detail: |noun, reason| {
        format!(
            "The {noun} can't be saved because the settings file has errors. Fix the settings file and try again. {reason}"
        )
    },
    cannot_write_title: "The settings file can't be written",
    cannot_write_detail: |noun, path, error| {
        format!(
            "The {noun} was switched for now, but it will revert when Specula restarts because the settings file can't be written. “{}”: {error}",
            path.display()
        )
    },
};

const JA: Texts = Texts {
    close_notice: "閉じる",
    close_toast: "閉じる",

    find_placeholder: "検索",
    find_no_result: "結果なし",

    case_sensitive: "大文字と小文字を区別",
    whole_word: "単語単位",
    regex: "正規表現",
    case_sensitive_tooltip: "大文字と小文字を区別（⌥⌘C）",
    whole_word_tooltip: "単語単位（⌥⌘W）",
    regex_tooltip: "正規表現（⌥⌘R）",

    theme_noun: "テーマ",
    language_noun: "言語",
    cannot_switch_title: |noun| format!("{noun}を切り替えられません"),
    no_home_detail: "環境変数 HOME が無く、設定ファイルの場所を決められません。",
    cannot_read_detail: |noun, reason| {
        format!("設定ファイルを読めないので、{noun}を書き込めません。{reason}")
    },
    has_errors_detail: |noun, reason| {
        format!(
            "設定ファイルに誤りがあるので、{noun}を書き込めません。設定ファイルを直してください。{reason}"
        )
    },
    cannot_write_title: "設定ファイルを書き込めません",
    cannot_write_detail: |noun, path, error| {
        format!(
            "{noun}は今だけ切り替えましたが、設定ファイルに書き込めないので、起動し直すと元に戻ります。「{}」：{error}",
            path.display()
        )
    },
};
