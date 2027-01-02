//! The wording of the architecture diagram in each language.

use architecture::{Kind, Language as ProgramLanguage, Role};
use gpui::App;
use ui::settings::{Language, language};

pub(crate) struct Texts {
    pub(crate) analyzing: &'static str,
    pub(crate) no_sources: &'static str,
    pub(crate) no_components: &'static str,
    pub(crate) failed: &'static str,

    pub(crate) code: &'static str,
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

    /// The second line of a program.
    pub(crate) program: fn(ProgramLanguage, Role) -> String,
    /// The second line of what programs use.
    pub(crate) kind: fn(Kind) -> &'static str,
}

fn language_name(language: ProgramLanguage) -> &'static str {
    match language {
        ProgramLanguage::Go => "Go",
    }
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
    no_sources: "No Go code, Terraform files, ECS task definitions or AWS SAM templates were found",
    no_components: "The files have no components to show",
    failed: "Couldn't analyze the folder",

    code: "Code",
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

    program: |language, role| {
        let role = match role {
            Role::LambdaFunction => "Lambda function",
            Role::Server => "Server",
            Role::Program => "Program",
        };
        format!("{} · {role}", language_name(language))
    },
    kind: |kind| match kind {
        Kind::Function => "Function",
        Kind::Container => "Container",
        Kind::Server => "Server",
        Kind::Database => "Database",
        Kind::Cache => "Cache",
        Kind::Search => "Search",
        Kind::Storage => "Storage",
        Kind::Queue => "Queue",
        Kind::Topic => "Topic",
        Kind::Stream => "Stream",
        Kind::Broker => "Message broker",
        Kind::Event => "Events",
        Kind::Workflow => "Workflow",
        Kind::Api => "API",
        Kind::LoadBalancer => "Load balancer",
        Kind::Cdn => "CDN",
        Kind::Auth => "Authentication",
        Kind::Email => "Email",
        Kind::DataProcessing => "Data processing",
        Kind::Ai => "AI",
        Kind::CloudService => "Cloud service",
        Kind::ExternalService => "External service",
        Kind::Program => "Program",
    },
};

const JA: Texts = Texts {
    analyzing: "解析しています…",
    no_sources: "解析できるファイル（Go のコード、Terraform、ECS のタスク定義、SAM のテンプレート）が見つかりませんでした",
    no_components: "対象のファイルはありますが、表示できるコンポーネントがありません",
    failed: "解析できませんでした",

    code: "コード",
    no_environment: "環境の指定なし",
    all_directories: "すべてのディレクトリ",
    unreadable: |count| format!("読めなかったファイル {count} 件"),
    more_files: |count| format!("ほか {count} 件"),

    zoom_out: "縮小",
    zoom_in: "拡大",
    fit_all: "全体を表示",

    isolated: |count| format!("依存関係が見つからなかったコンポーネント（{count}）"),
    dashed_legend: "破線: IAM ポリシーか名前だけが根拠",

    program: |language, role| {
        let role = match role {
            Role::LambdaFunction => "関数（Lambda）",
            Role::Server => "サーバー",
            Role::Program => "プログラム",
        };
        format!("{} · {role}", language_name(language))
    },
    kind: |kind| match kind {
        Kind::Function => "関数",
        Kind::Container => "コンテナ",
        Kind::Server => "サーバー",
        Kind::Database => "データベース",
        Kind::Cache => "キャッシュ",
        Kind::Search => "検索",
        Kind::Storage => "ストレージ",
        Kind::Queue => "キュー",
        Kind::Topic => "トピック",
        Kind::Stream => "ストリーム",
        Kind::Broker => "メッセージブローカー",
        Kind::Event => "イベント",
        Kind::Workflow => "ワークフロー",
        Kind::Api => "API",
        Kind::LoadBalancer => "ロードバランサー",
        Kind::Cdn => "CDN",
        Kind::Auth => "認証",
        Kind::Email => "メール",
        Kind::DataProcessing => "データ処理",
        Kind::Ai => "AI",
        Kind::CloudService => "クラウドのサービス",
        Kind::ExternalService => "外部サービス",
        Kind::Program => "プログラム",
    },
};
