//! The wording of the sidebar in each language.

use gpui::App;
use ui::settings::{Language, language};

pub struct Texts {
    pub finder_placeholder: &'static str,
    pub finder_no_match: &'static str,
    pub finder_no_recent: &'static str,
    pub finder_loading: &'static str,

    /// Shown in place of the entries of a folder that could not be read.
    pub tree_unreadable: &'static str,
    pub tree_new_file: &'static str,
    pub tree_new_folder: &'static str,
    pub tree_rename: &'static str,
    pub tree_move_to_trash: &'static str,
    pub tree_file_name_placeholder: &'static str,
    pub tree_folder_name_placeholder: &'static str,
    pub tree_name_blank: &'static str,
    pub tree_name_invalid: &'static str,
    pub tree_name_exists: &'static str,
    pub tree_name_whitespace: &'static str,
    pub tree_copy_path: &'static str,
    pub tree_copy_relative_path: &'static str,
    pub tree_reveal_in_finder: &'static str,
    pub tree_open_in_terminal: &'static str,

    pub search_placeholder: &'static str,
    pub search_searching: &'static str,
    pub search_no_result: &'static str,
    /// Takes the summary of the results that were found.
    pub search_truncated: fn(&str) -> String,
    pub search_invalid_regex: &'static str,
    /// Takes the number of matches and the number of files.
    pub search_summary: fn(usize, usize) -> String,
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

fn plural(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

pub(crate) const EN: Texts = Texts {
    finder_placeholder: "Search files by name (path:line to go to a line)",
    finder_no_match: "No matching files",
    finder_no_recent: "No recent files",
    finder_loading: "Loading the file list…",

    tree_unreadable: "Can't read",
    tree_new_file: "New File",
    tree_new_folder: "New Folder",
    tree_rename: "Rename",
    tree_move_to_trash: "Move to Trash",
    tree_file_name_placeholder: "File name",
    tree_folder_name_placeholder: "Folder name",
    tree_name_blank: "The name can't be only spaces",
    tree_name_invalid: "This name can't be used",
    tree_name_exists: "A file or folder with this name already exists",
    tree_name_whitespace: "The name starts or ends with a space",
    tree_copy_path: "Copy Path",
    tree_copy_relative_path: "Copy Relative Path",
    tree_reveal_in_finder: "Reveal in Finder",
    tree_open_in_terminal: "Open in Terminal",

    search_placeholder: "Search",
    search_searching: "Searching…",
    search_no_result: "No results",
    search_truncated: |summary| format!("Too many results, showing only some ({summary})"),
    search_invalid_regex: "The regular expression isn't valid",
    search_summary: |matches, files| {
        format!(
            "{matches} {} in {files} {}",
            plural(matches, "result", "results"),
            plural(files, "file", "files")
        )
    },
};

pub(crate) const JA: Texts = Texts {
    finder_placeholder: "ファイル名で検索（path:行 で行へ移動）",
    finder_no_match: "一致するファイルがありません",
    finder_no_recent: "最近開いたファイルはありません",
    finder_loading: "ファイルの一覧を読み込み中…",

    tree_unreadable: "読めません",
    tree_new_file: "新しいファイル",
    tree_new_folder: "新しいフォルダ",
    tree_rename: "名前を変更",
    tree_move_to_trash: "ゴミ箱に入れる",
    tree_file_name_placeholder: "ファイル名",
    tree_folder_name_placeholder: "フォルダ名",
    tree_name_blank: "名前が空白だけです",
    tree_name_invalid: "この名前は使えません",
    tree_name_exists: "同じ名前のファイルかフォルダがあります",
    tree_name_whitespace: "名前の前後に空白があります",
    tree_copy_path: "パスをコピー",
    tree_copy_relative_path: "相対パスをコピー",
    tree_reveal_in_finder: "Finder で表示",
    tree_open_in_terminal: "ターミナルで開く",

    search_placeholder: "検索",
    search_searching: "検索中…",
    search_no_result: "結果がありません",
    search_truncated: |summary| format!("結果が多いため、一部だけを出しています（{summary}）"),
    search_invalid_regex: "正規表現が正しくありません",
    search_summary: |matches, files| format!("{matches} 件の結果（{files} 個のファイル）"),
};
