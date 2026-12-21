//! Fixes the missing `LANG` environment variable when the .app is launched from Finder, by filling
//! it in from the macOS language settings.

use std::ffi::OsStr;

const FALLBACK_LANG: &str = "en_US.UTF-8";

/// When `LANG` is unset or empty, sets the environment to a value built from the macOS language
/// settings.
///
/// Uses `en_US.UTF-8` when no value could be built or the built value is unusable. Does nothing if
/// `LANG` is already set. Does nothing on platforms other than macOS.
///
/// # Safety
///
/// Modifies the process environment, so call it before spawning any other thread.
pub unsafe fn ensure_lang() {
    let current = std::env::var_os("LANG");
    let Some(lang) = resolve_lang(current.as_deref(), system_lang, is_usable_locale) else {
        return;
    };
    // SAFETY: The caller invokes this before spawning any other thread (the contract of this
    // function).
    unsafe { std::env::set_var("LANG", lang) };
}

/// Decides the `LANG` value to set in the environment. Returns `None` when nothing should be set
/// (including when it is already set).
///
/// `current` is the present `LANG`. Unset (`None`) and the empty string are treated as not set.
/// `system` is a value built from the macOS language settings, and is called only when `current` is
/// unset or empty.
pub fn resolve_lang(
    current: Option<&OsStr>,
    system: impl FnOnce() -> Option<String>,
    is_usable: impl Fn(&str) -> bool,
) -> Option<String> {
    if current.is_some_and(|value| !value.is_empty()) {
        return None;
    }
    let lang = system()
        .filter(|value| is_usable(value))
        .unwrap_or_else(|| FALLBACK_LANG.to_owned());
    Some(lang)
}

pub fn format_lang(language: &str, region: &str) -> String {
    format!("{language}_{region}.UTF-8")
}

/// Extracts the leading language subtag (`ja`, `zh`) from a language tag such as `ja-JP` or
/// `zh-Hans-JP`.
fn language_subtag(tag: &str) -> Option<&str> {
    tag.split(['-', '_'])
        .next()
        .filter(|language| !language.is_empty())
}

#[cfg(target_os = "macos")]
fn system_lang() -> Option<String> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::NSLocale;

    // If the app is not localized to Japanese, the language of `currentLocale` drifts to the
    // development language, so the language is taken from the first entry of the language
    // preferences, which localization does not affect.

    autoreleasepool(|_| {
        let locale = NSLocale::currentLocale();
        let preferred = NSLocale::preferredLanguages().iter().next()?.to_string();
        let language = language_subtag(&preferred)?.to_owned();
        let region = locale.regionCode()?.to_string();
        if region.is_empty() {
            return None;
        }
        Some(format_lang(&language, &region))
    })
}

#[cfg(not(target_os = "macos"))]
fn system_lang() -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn is_usable_locale(name: &str) -> bool {
    let Ok(name) = std::ffi::CString::new(name) else {
        return false;
    };
    // SAFETY: `name` is a valid NUL-terminated C string and `base` is NULL (create a new locale).
    let locale = unsafe { libc::newlocale(libc::LC_ALL_MASK, name.as_ptr(), std::ptr::null_mut()) };
    if locale.is_null() {
        return false;
    }
    // SAFETY: `locale` is a not-yet-freed locale returned by `newlocale`.
    unsafe { libc::freelocale(locale) };
    true
}

#[cfg(not(target_os = "macos"))]
fn is_usable_locale(_name: &str) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system_ja() -> Option<String> {
        Some("ja_JP.UTF-8".to_owned())
    }

    fn always_usable(_: &str) -> bool {
        true
    }

    // Summary: When LANG is unset, it returns the value built from the system language settings.
    #[test]
    fn unset_lang_gets_system_value() {
        // Act & Assert: Passing unset returns the system value.
        assert_eq!(
            resolve_lang(None, system_ja, always_usable),
            Some("ja_JP.UTF-8".to_owned())
        );
    }

    // Summary: When LANG is empty, it returns the system value, the same as when unset.
    #[test]
    fn empty_lang_gets_system_value() {
        // Act & Assert: Passing the empty string returns the system value.
        assert_eq!(
            resolve_lang(Some(OsStr::new("")), system_ja, always_usable),
            Some("ja_JP.UTF-8".to_owned())
        );
    }

    // Summary: When LANG is already set, it sets nothing and does not query the system value.
    #[test]
    fn set_lang_is_left_alone() {
        // Act: Pass an already-set value; querying the system value would fail the test.
        let result = resolve_lang(
            Some(OsStr::new("C.UTF-8")),
            || panic!("queried the system although the value was already set"),
            always_usable,
        );

        // Assert: There is no value to set.
        assert_eq!(result, None);
    }

    // Summary: A LANG value that is not UTF-8 still counts as set, so nothing is set.
    #[cfg(unix)]
    #[test]
    fn non_utf8_lang_is_left_alone() {
        use std::os::unix::ffi::OsStrExt;

        // Act: Pass a non-UTF-8 value; querying the system value would fail the test.
        let result = resolve_lang(
            Some(OsStr::from_bytes(b"ja_JP.\xff")),
            || panic!("queried the system although the value was already set"),
            always_usable,
        );

        // Assert: There is no value to set.
        assert_eq!(result, None);
    }

    // Summary: When the locale of the built value is unusable, it falls back to en_US.UTF-8.
    #[test]
    fn unusable_system_value_falls_back() {
        // Act & Assert: Passing an unusable verdict returns en_US.UTF-8.
        assert_eq!(
            resolve_lang(None, system_ja, |_| false),
            Some("en_US.UTF-8".to_owned())
        );
    }

    // Summary: It also falls back to en_US.UTF-8 when no value can be built from the system.
    #[test]
    fn missing_system_value_falls_back() {
        // Act & Assert: With no system value, en_US.UTF-8 is returned.
        assert_eq!(
            resolve_lang(None, || None, always_usable),
            Some("en_US.UTF-8".to_owned())
        );
    }

    // Summary: It extracts the leading language subtag from a language tag (BCP 47).
    #[test]
    fn language_subtag_is_the_part_before_the_first_separator() {
        // Act & Assert: Only the language subtag remains even with a region or script attached, and
        // an empty tag gives None.
        assert_eq!(language_subtag("ja-JP"), Some("ja"));
        assert_eq!(language_subtag("zh-Hans-JP"), Some("zh"));
        assert_eq!(language_subtag("en"), Some("en"));
        assert_eq!(language_subtag(""), None);
    }

    // Summary: It builds a value of the form ja_JP.UTF-8 from a language and a region code.
    #[test]
    fn format_lang_joins_language_and_region() {
        // Act & Assert: Passing ja and JP gives ja_JP.UTF-8.
        assert_eq!(format_lang("ja", "JP"), "ja_JP.UTF-8");
    }

    // Summary: `is_usable_locale` accepts an existing locale name and rejects a nonexistent one.
    #[cfg(target_os = "macos")]
    #[test]
    fn usable_locale_check_distinguishes_existing_names() {
        // Act: Judge an existing name and a nonexistent name.
        let existing = is_usable_locale("en_US.UTF-8");
        let missing = is_usable_locale("xx_XX.UTF-8");

        // Assert: Only the existing name is usable.
        assert!(existing);
        assert!(!missing);
    }
}
