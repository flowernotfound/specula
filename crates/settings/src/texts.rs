//! The wording of the settings file template and the language names in each language.

pub(crate) const TEMPLATE_EN: &str = "\
# Settings for Specula. Changes take effect as soon as you save.
# Settings and their default values:

# Theme: \"dusk\" or \"dawn\".
# theme = \"dusk\"

# Language: \"en\" (English) or \"ja\" (Japanese).
# language = \"en\"
";

pub(crate) const TEMPLATE_JA: &str = "\
# Specula の設定。保存するとすぐに反映される。
# 項目と既定の値：

# テーマ。使えるのは \"dusk\"（夕暮れ）と \"dawn\"（夜明け）。
# theme = \"dusk\"

# 言語。使えるのは \"en\"（English）と \"ja\"（日本語）。
# language = \"en\"
";

pub(crate) const NATIVE_NAME_EN: &str = "English";
pub(crate) const NATIVE_NAME_JA: &str = "日本語";
