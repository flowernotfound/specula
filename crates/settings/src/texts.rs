//! The wording of the settings file template and the language names in each language.

pub(crate) const TEMPLATE_EN: &str = "\
# Settings for Specula. Changes take effect as soon as you save.
# Settings and their default values:

# Theme: \"dusk\" or \"dawn\".
# theme = \"dusk\"

# Language: \"en\" (English) or \"ja\" (Japanese).
# language = \"en\"

# Automatic update check: true or false. When false, Specula does not check for a newer release
# by itself. The menu item \"Check for Updates…\" still works.
# auto_update = true

# Restore the previous windows, splits and terminal directories on launch: true or false. When
# false, Specula neither reads nor writes the saved session and starts with one window.
# restore_session = true
";

pub(crate) const TEMPLATE_JA: &str = "\
# Specula の設定。保存するとすぐに反映される。
# 項目と既定の値：

# テーマ。使えるのは \"dusk\"（夕暮れ）と \"dawn\"（夜明け）。
# theme = \"dusk\"

# 言語。使えるのは \"en\"（English）と \"ja\"（日本語）。
# language = \"en\"

# 自動のアップデート確認。true か false。false にすると、Specula は新しい版を自動では確認しない。
# メニューの「アップデートを確認…」は使える。
# auto_update = true

# 起動時に前回のウィンドウ・分割・ターミナルのディレクトリを戻す。true か false。false にすると、
# Specula は保存した配置を読まず、書かず、ウィンドウ 1 つで始まる。
# restore_session = true
";

pub(crate) const NATIVE_NAME_EN: &str = "English";
pub(crate) const NATIVE_NAME_JA: &str = "日本語";
