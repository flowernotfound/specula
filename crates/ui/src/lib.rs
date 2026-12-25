//! Infrastructure shared by the screens: theme, assets, input components, the settings Global,
//! notices, toasts, and performance measurement.

pub mod assets;
pub mod context_menu;
pub mod find_bar;
pub mod input_frame;
pub mod mono_font;
pub mod notice;
pub mod overlay;
pub mod perf;
pub mod search_options;
pub mod settings;
pub mod shared_actions;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod text_input;
pub mod texts;
pub mod theme;
pub mod toast;
pub mod tooltip;
pub mod update;
