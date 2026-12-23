//! Values, parsing, and rewriting of the hand-written settings file `config.toml` (independent of
//! GPUI).

mod texts;

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use toml_edit::{Document, DocumentMut, Item, Key, Value};

use texts::{NATIVE_NAME_EN, NATIVE_NAME_JA, TEMPLATE_EN, TEMPLATE_JA};

const APP_DIR: &str = "specula";
pub const CONFIG_FILE: &str = "config.toml";
const THEME_KEY: &str = "theme";
const LANGUAGE_KEY: &str = "language";
const AUTO_UPDATE_KEY: &str = "auto_update";
const RESTORE_SESSION_KEY: &str = "restore_session";
const COMMENTED_THEME_LINE: &str = "# theme = \"dusk\"\n";
const COMMENTED_LANGUAGE_LINE: &str = "# language = \"en\"\n";

fn template(language: Language) -> &'static str {
    match language {
        Language::En => TEMPLATE_EN,
        Language::Ja => TEMPLATE_JA,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub theme: ThemeName,
    pub language: Language,
    /// Whether the app checks for a newer release by itself.
    pub auto_update: bool,
    /// Whether the app brings back the previous windows on launch and saves them while it runs.
    pub restore_session: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeName::default(),
            language: Language::default(),
            auto_update: true,
            restore_session: true,
        }
    }
}

/// A setting that takes one of a fixed set of names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Theme,
    Language,
}

impl Setting {
    /// The key in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Setting::Theme => THEME_KEY,
            Setting::Language => LANGUAGE_KEY,
        }
    }
}

trait Choice: Copy + 'static {
    const SETTING: Setting;
    const VARIANTS: &'static [Self];

    fn key(self) -> &'static str;

    fn from_name(name: &str) -> Option<Self> {
        Self::VARIANTS
            .iter()
            .copied()
            .find(|value| value.key() == name)
    }

    fn all_keys() -> Vec<&'static str> {
        Self::VARIANTS.iter().map(|value| value.key()).collect()
    }
}

macro_rules! impl_choice {
    ($type:ident, $setting:expr) => {
        impl Choice for $type {
            const SETTING: Setting = $setting;
            const VARIANTS: &'static [$type] = &$type::ALL;

            fn key(self) -> &'static str {
                $type::key(self)
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    En,
    Ja,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::En, Language::Ja];

    /// The value in the settings file (ISO 639-1).
    pub fn key(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Ja => "ja",
        }
    }

    /// The language's name in that language.
    pub fn native_name(self) -> &'static str {
        match self {
            Language::En => NATIVE_NAME_EN,
            Language::Ja => NATIVE_NAME_JA,
        }
    }
}

impl_choice!(Language, Setting::Language);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeName {
    #[default]
    Dusk,
    Dawn,
}

impl ThemeName {
    pub const ALL: [ThemeName; 2] = [ThemeName::Dusk, ThemeName::Dawn];

    pub fn key(self) -> &'static str {
        match self {
            ThemeName::Dusk => "dusk",
            ThemeName::Dawn => "dawn",
        }
    }
}

impl_choice!(ThemeName, Setting::Theme);

/// What is wrong with the settings file. The screens turn it into a sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsErrorKind {
    /// The value of `setting` is not a string.
    NotAString { setting: Setting },
    /// The value of the setting with the key `key` is not true or false.
    NotABoolean { key: &'static str },
    /// The value of `setting` is a string that is not one of `allowed`.
    UnknownValue {
        setting: Setting,
        value: String,
        allowed: Vec<&'static str>,
    },
    /// The file is not valid TOML. `message` is the parser's own (English) message.
    Syntax { message: String },
    /// The file has a key that is not a setting.
    UnknownKey { name: String },
    /// The file exists but could not be read. `reason` is the operating system's message.
    Unreadable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsError {
    /// The line number (1-based). `None` for errors whose location is unknown.
    pub line: Option<usize>,
    pub kind: SettingsErrorKind,
}

impl SettingsError {
    pub fn new(line: Option<usize>, kind: SettingsErrorKind) -> SettingsError {
        SettingsError { line, kind }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Loaded {
    /// `None` on a format error.
    pub settings: Option<Settings>,
    pub errors: Vec<SettingsError>,
}

fn line_at(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text.as_bytes()[..end]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}

fn error_at(text: &str, key: &Key, item: &Item, kind: SettingsErrorKind) -> SettingsError {
    let span = key.span().or_else(|| item.span());
    SettingsError::new(span.map(|span| line_at(text, span.start)), kind)
}

/// Reads `item` into `target`, or pushes an error and leaves `target` as it is.
fn read_choice<T: Choice>(
    text: &str,
    key: &Key,
    item: &Item,
    target: &mut T,
    errors: &mut Vec<SettingsError>,
) {
    let setting = T::SETTING;
    match item.as_str() {
        None => errors.push(error_at(
            text,
            key,
            item,
            SettingsErrorKind::NotAString { setting },
        )),
        Some(value) => match T::from_name(value) {
            Some(parsed) => *target = parsed,
            None => errors.push(error_at(
                text,
                key,
                item,
                SettingsErrorKind::UnknownValue {
                    setting,
                    value: value.to_owned(),
                    allowed: T::all_keys(),
                },
            )),
        },
    }
}

fn read_bool(
    text: &str,
    name: &'static str,
    key: &Key,
    item: &Item,
    target: &mut bool,
    errors: &mut Vec<SettingsError>,
) {
    match item.as_bool() {
        Some(value) => *target = value,
        None => errors.push(error_at(
            text,
            key,
            item,
            SettingsErrorKind::NotABoolean { key: name },
        )),
    }
}

pub fn parse(text: &str) -> Loaded {
    let document = match Document::parse(text) {
        Ok(document) => document,
        Err(error) => {
            return Loaded {
                settings: None,
                errors: vec![SettingsError::new(
                    error.span().map(|span| line_at(text, span.start)),
                    SettingsErrorKind::Syntax {
                        message: error.message().to_owned(),
                    },
                )],
            };
        }
    };
    let mut settings = Settings::default();
    let mut errors = Vec::new();
    let table = document.as_table();
    for (name, item) in table.iter() {
        let Some((key, _)) = table.get_key_value(name) else {
            continue;
        };
        match name {
            THEME_KEY => read_choice(text, key, item, &mut settings.theme, &mut errors),
            LANGUAGE_KEY => read_choice(text, key, item, &mut settings.language, &mut errors),
            AUTO_UPDATE_KEY => read_bool(
                text,
                AUTO_UPDATE_KEY,
                key,
                item,
                &mut settings.auto_update,
                &mut errors,
            ),
            RESTORE_SESSION_KEY => read_bool(
                text,
                RESTORE_SESSION_KEY,
                key,
                item,
                &mut settings.restore_session,
                &mut errors,
            ),
            _ => errors.push(error_at(
                text,
                key,
                item,
                SettingsErrorKind::UnknownKey {
                    name: name.to_owned(),
                },
            )),
        }
    }
    Loaded {
        settings: Some(settings),
        errors,
    }
}

/// Placed under `XDG_CONFIG_HOME` when it is a non-empty absolute path, otherwise under `.config`
/// in `HOME`. Returns `None` when neither `HOME` nor `XDG_CONFIG_HOME` is usable.
pub fn config_path(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let base = env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;
    Some(base.join(APP_DIR).join(CONFIG_FILE))
}

/// Returns the text with only the `theme` of `text` rewritten; other lines, comments, and ordering
/// are kept. Returns the reason as `Err` when `text` cannot be read as TOML.
pub fn text_with_theme(text: &str, theme: ThemeName) -> Result<String, String> {
    text_with_value(text, THEME_KEY, theme.key())
}

/// Returns the text with only the `language` of `text` rewritten, like `text_with_theme`.
pub fn text_with_language(text: &str, language: Language) -> Result<String, String> {
    text_with_value(text, LANGUAGE_KEY, language.key())
}

fn text_with_value(text: &str, setting: &str, name: &str) -> Result<String, String> {
    let mut document = text
        .parse::<DocumentMut>()
        .map_err(|error| error.message().to_owned())?;
    let mut value = Value::from(name);
    match document.get_mut(setting) {
        Some(Item::Value(old)) => {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        _ => {
            document.insert(setting, Item::Value(value));
        }
    }
    Ok(document.to_string())
}

/// The body of a new settings file that sets `theme` and leaves everything else at its default.
/// The explanation is written in `language`.
pub fn new_config_text(theme: ThemeName, language: Language) -> String {
    template(language).replace(
        COMMENTED_THEME_LINE,
        &format!("{THEME_KEY} = \"{}\"\n", theme.key()),
    )
}

/// The body of a new settings file that sets `language` and leaves everything else at its default.
/// The explanation is written in `language`.
pub fn new_config_text_with_language(language: Language) -> String {
    template(language).replace(
        COMMENTED_LANGUAGE_LINE,
        &format!("{LANGUAGE_KEY} = \"{}\"\n", language.key()),
    )
}

/// If `path` is a symbolic link, replaces the link target. The original file's permissions are
/// carried over.
pub fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let dir = target
        .parent()
        .ok_or_else(|| io::Error::other("the settings file has no parent directory"))?;
    fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(".{CONFIG_FILE}.{}.tmp", std::process::id()));
    let result = fs::write(&temporary, text)
        .and_then(|()| match fs::metadata(&target) {
            Ok(existing) => fs::set_permissions(&temporary, existing.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&temporary, &target));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Creates the settings file with the template written in `language`, unless it exists.
pub fn ensure_file(path: &Path, language: Language) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(template(language).as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: `auto_update` is true by default, and the template, whose `auto_update = true` line
    // is commented out, parses to the defaults.
    #[test]
    fn auto_update_is_on_by_default() {
        // Act & Assert: The default settings and an empty file turn it on.
        assert!(Settings::default().auto_update);
        assert!(parse("").settings.unwrap().auto_update);
        assert!(Settings::default().restore_session);
        assert!(parse("").settings.unwrap().restore_session);

        // Act & Assert: Both templates mention the key, and leave it commented out.
        for template in [TEMPLATE_EN, TEMPLATE_JA] {
            assert!(template.contains("\n# auto_update = true\n"));
            assert_eq!(parse(template).settings, Some(Settings::default()));
        }
    }

    // Summary: `parse` returns the settings and the error messages with lines (1-based) for each
    // input, and returns all errors when there are several.
    #[test]
    fn parse_returns_settings_and_errors_with_lines() {
        // Arrange: Build a table of inputs and expectations (settings is `Some`, or the list of
        // errors).
        let dusk = Some(Settings::default());
        let cases: Vec<(&str, Option<Settings>, Vec<SettingsError>)> = vec![
            ("", dusk, vec![]),
            ("# only a comment\n\n", dusk, vec![]),
            ("theme = \"dusk\"\n", dusk, vec![]),
            (
                "theme = \"dawn\"\n",
                Some(Settings {
                    theme: ThemeName::Dawn,
                    ..Settings::default()
                }),
                vec![],
            ),
            ("language = \"en\"\n", dusk, vec![]),
            ("auto_update = true\n", dusk, vec![]),
            (
                "auto_update = false\n",
                Some(Settings {
                    auto_update: false,
                    ..Settings::default()
                }),
                vec![],
            ),
            (
                "\nauto_update = \"false\"\n",
                dusk,
                vec![SettingsError::new(
                    Some(2),
                    SettingsErrorKind::NotABoolean { key: "auto_update" },
                )],
            ),
            (
                "auto_update = 0\n",
                dusk,
                vec![SettingsError::new(
                    Some(1),
                    SettingsErrorKind::NotABoolean { key: "auto_update" },
                )],
            ),
            ("restore_session = true\n", dusk, vec![]),
            (
                "restore_session = false\n",
                Some(Settings {
                    restore_session: false,
                    ..Settings::default()
                }),
                vec![],
            ),
            (
                "restore_session = 1\n",
                dusk,
                vec![SettingsError::new(
                    Some(1),
                    SettingsErrorKind::NotABoolean {
                        key: "restore_session",
                    },
                )],
            ),
            (
                "language = \"ja\"\ntheme = \"dawn\"\n",
                Some(Settings {
                    theme: ThemeName::Dawn,
                    language: Language::Ja,
                    ..Settings::default()
                }),
                vec![],
            ),
            (
                "\nlanguage = \"fr\"\n",
                dusk,
                vec![SettingsError::new(
                    Some(2),
                    SettingsErrorKind::UnknownValue {
                        setting: Setting::Language,
                        value: "fr".to_owned(),
                        allowed: vec!["en", "ja"],
                    },
                )],
            ),
            (
                "language = 3\n",
                dusk,
                vec![SettingsError::new(
                    Some(1),
                    SettingsErrorKind::NotAString {
                        setting: Setting::Language,
                    },
                )],
            ),
            (
                "language = \"fr\"\ntheme = \"dawn\"\n",
                Some(Settings {
                    theme: ThemeName::Dawn,
                    ..Settings::default()
                }),
                vec![SettingsError::new(
                    Some(1),
                    SettingsErrorKind::UnknownValue {
                        setting: Setting::Language,
                        value: "fr".to_owned(),
                        allowed: vec!["en", "ja"],
                    },
                )],
            ),
            (
                "\ntheme = \"nope\"\n",
                dusk,
                vec![SettingsError::new(
                    Some(2),
                    SettingsErrorKind::UnknownValue {
                        setting: Setting::Theme,
                        value: "nope".to_owned(),
                        allowed: vec!["dusk", "dawn"],
                    },
                )],
            ),
            (
                "theme = 3\n",
                dusk,
                vec![SettingsError::new(
                    Some(1),
                    SettingsErrorKind::NotAString {
                        setting: Setting::Theme,
                    },
                )],
            ),
            (
                "# line 1\n# line 2\ncolour = \"x\"\n",
                dusk,
                vec![SettingsError::new(
                    Some(3),
                    SettingsErrorKind::UnknownKey {
                        name: "colour".to_owned(),
                    },
                )],
            ),
            (
                "# a\r\ncolour = \"x\"\r\n",
                dusk,
                vec![SettingsError::new(
                    Some(2),
                    SettingsErrorKind::UnknownKey {
                        name: "colour".to_owned(),
                    },
                )],
            ),
            (
                "colour = \"x\"\ntheme = \"nope\"\n",
                dusk,
                vec![
                    SettingsError::new(
                        Some(1),
                        SettingsErrorKind::UnknownKey {
                            name: "colour".to_owned(),
                        },
                    ),
                    SettingsError::new(
                        Some(2),
                        SettingsErrorKind::UnknownValue {
                            setting: Setting::Theme,
                            value: "nope".to_owned(),
                            allowed: vec!["dusk", "dawn"],
                        },
                    ),
                ],
            ),
        ];

        for (text, settings, errors) in cases {
            // Act: Parse.
            let loaded = parse(text);

            // Assert: It matches the table.
            assert_eq!(loaded, Loaded { settings, errors }, "input: {text:?}");
        }

        // Act: Parse a format error.
        let loaded = parse("\n\ntheme = \n");

        // Assert: There are no settings and exactly one error, at line 3 (1-based), of the
        // format-error kind.
        assert_eq!(loaded.settings, None);
        assert_eq!(loaded.errors.len(), 1);
        assert_eq!(loaded.errors[0].line, Some(3));
        assert!(matches!(
            loaded.errors[0].kind,
            SettingsErrorKind::Syntax { .. }
        ));
    }

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    // Summary: `config_path` uses `XDG_CONFIG_HOME` when it is a non-empty absolute path, and uses
    // `.config` under `HOME` when it is empty, relative, or unset.
    #[test]
    fn config_path_prefers_an_absolute_xdg_config_home() {
        // Act: Resolve the location for each combination of environment values.
        let xdg = config_path(env_of(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")]));
        let empty = config_path(env_of(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")]));
        let relative = config_path(env_of(&[("XDG_CONFIG_HOME", "rel"), ("HOME", "/h")]));
        let unset = config_path(env_of(&[("HOME", "/h")]));
        let nothing = config_path(env_of(&[]));

        // Assert: Only an absolute XDG path is used as the base; if neither is usable, no location
        // is determined.
        assert_eq!(xdg, Some(PathBuf::from("/x/specula/config.toml")));
        let home = Some(PathBuf::from("/h/.config/specula/config.toml"));
        assert_eq!(empty, home);
        assert_eq!(relative, home);
        assert_eq!(unset, home);
        assert_eq!(nothing, None);
    }

    // Summary: Each theme has a config-file name, all of them are listed, and a theme can be looked
    // up from its name.
    #[test]
    fn theme_names_have_keys() {
        // Act: List the names of all themes.
        let keys = ThemeName::ALL.map(ThemeName::key);

        // Assert: The names are in the order dusk then dawn, and the original theme can be looked
        // up from the name.
        assert_eq!(keys, ["dusk", "dawn"]);
        for theme in ThemeName::ALL {
            assert_eq!(ThemeName::from_name(theme.key()), Some(theme));
        }
    }

    // Summary: Each language has a config-file name and a name in its own language, English comes
    // first and is the default, and a language can be looked up from its name.
    #[test]
    fn languages_have_keys_and_native_names() {
        // Act: List the pairs for all languages.
        let pairs = Language::ALL.map(|language| (language.key(), language.native_name()));

        // Assert: The pairs are in the order English then Japanese, the default is English, and the
        // original language can be looked up from the name.
        assert_eq!(pairs, [("en", "English"), ("ja", "日本語")]);
        assert_eq!(Language::default(), Language::En);
        for language in Language::ALL {
            assert_eq!(Language::from_name(language.key()), Some(language));
        }
        assert_eq!(Language::from_name("fr"), None);
    }

    // Summary: `text_with_language` rewrites only the value of `language`, keeps other lines and
    // comments (including `theme`), appends `language` when missing, and returns `Err` on a format
    // error.
    #[test]
    fn text_with_language_changes_only_the_language_value() {
        // Arrange: Build a table of inputs and expectations.
        let cases = [
            (
                "# 見出し\nlanguage = \"en\" # 好み\ntheme = \"dawn\"\n",
                Language::Ja,
                "# 見出し\nlanguage = \"ja\" # 好み\ntheme = \"dawn\"\n",
            ),
            ("language = \"nope\"\n", Language::En, "language = \"en\"\n"),
            (
                "theme = \"dawn\"\n",
                Language::Ja,
                "theme = \"dawn\"\nlanguage = \"ja\"\n",
            ),
            ("", Language::Ja, "language = \"ja\"\n"),
        ];

        for (text, language, expected) in cases {
            // Act: Rewrite.
            let written = text_with_language(text, language);

            // Assert: It matches the table.
            assert_eq!(written.as_deref(), Ok(expected), "input: {text:?}");
        }

        // Act: Rewrite a format error.
        let broken = text_with_language("language = \n", Language::Ja);

        // Assert: It is an error.
        assert!(broken.is_err());
    }

    // Summary: The body for a new settings file with a language is the template in that language
    // with the `language` line set, and reading it back gives that language and the default theme.
    #[test]
    fn new_config_text_with_language_is_the_template_with_the_language_line() {
        // Act: Build the body with each language.
        let english = new_config_text_with_language(Language::En);
        let japanese = new_config_text_with_language(Language::Ja);

        // Assert: Each body is the template of its language with the line set, and reads without
        // errors.
        assert_eq!(
            english,
            "# Settings for Specula. Changes take effect as soon as you save.\n# Settings and their default values:\n\n# Theme: \"dusk\" or \"dawn\".\n# theme = \"dusk\"\n\n# Language: \"en\" (English) or \"ja\" (Japanese).\nlanguage = \"en\"\n\n# Automatic update check: true or false. When false, Specula does not check for a newer release\n# by itself. The menu item \"Check for Updates…\" still works.\n# auto_update = true\n\n# Restore the previous windows, splits and terminal directories on launch: true or false. When\n# false, Specula neither reads nor writes the saved session and starts with one window.\n# restore_session = true\n"
        );
        assert_eq!(
            parse(&english),
            Loaded {
                settings: Some(Settings {
                    language: Language::En,
                    ..Settings::default()
                }),
                errors: vec![],
            }
        );
        assert_eq!(
            japanese,
            "# Specula の設定。保存するとすぐに反映される。\n# 項目と既定の値：\n\n# テーマ。使えるのは \"dusk\"（夕暮れ）と \"dawn\"（夜明け）。\n# theme = \"dusk\"\n\n# 言語。使えるのは \"en\"（English）と \"ja\"（日本語）。\nlanguage = \"ja\"\n\n# 自動のアップデート確認。true か false。false にすると、Specula は新しい版を自動では確認しない。\n# メニューの「アップデートを確認…」は使える。\n# auto_update = true\n\n# 起動時に前回のウィンドウ・分割・ターミナルのディレクトリを戻す。true か false。false にすると、\n# Specula は保存した配置を読まず、書かず、ウィンドウ 1 つで始まる。\n# restore_session = true\n"
        );
        assert_eq!(
            parse(&japanese),
            Loaded {
                settings: Some(Settings {
                    language: Language::Ja,
                    ..Settings::default()
                }),
                errors: vec![],
            }
        );
    }

    // Summary: `text_with_theme` rewrites only the value of `theme`, keeps other lines, comments,
    // and trailing comments, appends `theme` at the end of the root when missing, and returns `Err`
    // on a format error.
    #[test]
    fn text_with_theme_changes_only_the_theme_value() {
        // Arrange: Build a table of inputs and expectations.
        let cases = [
            (
                "# 見出し\ntheme = \"dusk\" # 好み\nother = 1\n",
                ThemeName::Dawn,
                "# 見出し\ntheme = \"dawn\" # 好み\nother = 1\n",
            ),
            ("theme = \"nope\"\n", ThemeName::Dusk, "theme = \"dusk\"\n"),
            (
                "# c\nother = 1\n",
                ThemeName::Dawn,
                "# c\nother = 1\ntheme = \"dawn\"\n",
            ),
            (
                "[a]\nx = 1\n",
                ThemeName::Dawn,
                "theme = \"dawn\"\n[a]\nx = 1\n",
            ),
            ("", ThemeName::Dawn, "theme = \"dawn\"\n"),
        ];

        for (text, theme, expected) in cases {
            // Act: Rewrite.
            let written = text_with_theme(text, theme);

            // Assert: It matches the table.
            assert_eq!(written.as_deref(), Ok(expected), "input: {text:?}");
        }

        // Act: Rewrite a format error.
        let broken = text_with_theme("theme = \n", ThemeName::Dawn);

        // Assert: It is an error.
        assert!(broken.is_err());
    }

    // Summary: The body for a missing settings file is the template in the given language with the
    // `theme` line set, explains `language`, and reading it back gives the chosen theme.
    #[test]
    fn new_config_text_is_the_template_with_the_theme_line() {
        // Act: Build the body with dawn in each language.
        let english = new_config_text(ThemeName::Dawn, Language::En);
        let japanese = new_config_text(ThemeName::Dawn, Language::Ja);

        // Assert: Each body matches its template in full with the dawn line, mentions `language`
        // with the values that can be used, and reads without errors.
        assert_eq!(
            english,
            "# Settings for Specula. Changes take effect as soon as you save.\n# Settings and their default values:\n\n# Theme: \"dusk\" or \"dawn\".\ntheme = \"dawn\"\n\n# Language: \"en\" (English) or \"ja\" (Japanese).\n# language = \"en\"\n\n# Automatic update check: true or false. When false, Specula does not check for a newer release\n# by itself. The menu item \"Check for Updates…\" still works.\n# auto_update = true\n\n# Restore the previous windows, splits and terminal directories on launch: true or false. When\n# false, Specula neither reads nor writes the saved session and starts with one window.\n# restore_session = true\n"
        );
        assert_eq!(
            japanese,
            "# Specula の設定。保存するとすぐに反映される。\n# 項目と既定の値：\n\n# テーマ。使えるのは \"dusk\"（夕暮れ）と \"dawn\"（夜明け）。\ntheme = \"dawn\"\n\n# 言語。使えるのは \"en\"（English）と \"ja\"（日本語）。\n# language = \"en\"\n\n# 自動のアップデート確認。true か false。false にすると、Specula は新しい版を自動では確認しない。\n# メニューの「アップデートを確認…」は使える。\n# auto_update = true\n\n# 起動時に前回のウィンドウ・分割・ターミナルのディレクトリを戻す。true か false。false にすると、\n# Specula は保存した配置を読まず、書かず、ウィンドウ 1 つで始まる。\n# restore_session = true\n"
        );
        for text in [english, japanese] {
            assert_eq!(
                parse(&text),
                Loaded {
                    settings: Some(Settings {
                        theme: ThemeName::Dawn,
                        ..Settings::default()
                    }),
                    errors: vec![],
                }
            );
        }
    }

    // Summary: `ensure_file` creates a missing file with the template in the given language and
    // leaves an existing file as it is.
    #[test]
    fn ensure_file_writes_the_template_in_the_language_once() {
        // Arrange: Build a path in a directory that does not exist yet.
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("specula").join(CONFIG_FILE);

        // Act: Create the file in Japanese, then ask again in English.
        ensure_file(&path, Language::Ja).unwrap();
        ensure_file(&path, Language::En).unwrap();

        // Assert: The file is still the Japanese template.
        assert_eq!(fs::read_to_string(&path).unwrap(), TEMPLATE_JA);
    }
}
