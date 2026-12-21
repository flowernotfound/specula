//! Actions handled by multiple modules, and the functions that bind their keys.

use gpui::{App, KeyBinding, actions};

actions!(
    specula,
    [
        Copy,
        Cut,
        Paste,
        SelectAll,
        FindInFile,
        FindNext,
        FindPrevious,
        DismissFind,
        Save,
        ToggleCaseSensitive,
        ToggleWholeWord,
        ToggleRegex
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", Copy, None),
        KeyBinding::new("cmd-x", Cut, None),
        KeyBinding::new("cmd-v", Paste, None),
        KeyBinding::new("cmd-a", SelectAll, None),
    ]);
}

/// Binds the toggles of the search options (case sensitivity, whole word, regular expression)
/// within `context`.
pub fn bind_search_option_keys(context: &'static str, cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-alt-c", ToggleCaseSensitive, Some(context)),
        KeyBinding::new("cmd-alt-w", ToggleWholeWord, Some(context)),
        KeyBinding::new("cmd-alt-r", ToggleRegex, Some(context)),
    ]);
}
