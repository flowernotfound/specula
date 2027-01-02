//! The wording of the architecture diagram in each language.

use gpui::App;
use ui::settings::{Language, language};

pub(crate) struct Texts {
    pub(crate) analyzing: &'static str,
    pub(crate) no_sources: &'static str,
    pub(crate) no_components: &'static str,
    pub(crate) failed: &'static str,

    pub(crate) no_environment: &'static str,
    pub(crate) all_directories: &'static str,
    /// Takes the number of files.
    pub(crate) unreadable: fn(usize) -> String,
    /// Takes the number of files that the list leaves out.
    pub(crate) more_files: fn(usize) -> String,

    pub(crate) zoom_out: &'static str,
    pub(crate) zoom_in: &'static str,
    pub(crate) fit_all: &'static str,

    /// Takes the number of components.
    pub(crate) isolated: fn(usize) -> String,
    pub(crate) dashed_legend: &'static str,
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
    analyzing: "Analyzing…",
    no_sources: "No Terraform files, ECS task definitions or AWS SAM templates were found",
    no_components: "The files have no components to show",
    failed: "Couldn't analyze the folder",

    no_environment: "No environment",
    all_directories: "All Directories",
    unreadable: |count| match count {
        1 => "1 file couldn't be read".to_string(),
        _ => format!("{count} files couldn't be read"),
    },
    more_files: |count| format!("{count} more"),

    zoom_out: "Zoom Out",
    zoom_in: "Zoom In",
    fit_all: "Show All",

    isolated: |count| format!("Components with no dependencies found ({count})"),
    dashed_legend: "Dashed: the only evidence is an IAM policy or a name",
};

const JA: Texts = Texts {
    analyzing: "解析しています…",
    no_sources: "解析できるファイル（Terraform、ECS のタスク定義、SAM のテンプレート）が見つかりませんでした",
    no_components: "対象のファイルはありますが、表示できるコンポーネントがありません",
    failed: "解析できませんでした",

    no_environment: "環境の指定なし",
    all_directories: "すべてのディレクトリ",
    unreadable: |count| format!("読めなかったファイル {count} 件"),
    more_files: |count| format!("ほか {count} 件"),

    zoom_out: "縮小",
    zoom_in: "拡大",
    fit_all: "全体を表示",

    isolated: |count| format!("依存関係が見つからなかったコンポーネント（{count}）"),
    dashed_legend: "破線: IAM ポリシーか名前だけが根拠",
};
