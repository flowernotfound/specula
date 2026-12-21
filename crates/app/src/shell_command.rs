//! Starts installing the shell command `specula` from the menu, and reports the result as a notice.

use std::path::Path;

use gpui::{App, Global, PromptLevel};
use launch::app_bundle::current_executable;
use launch::shell_command::{
    COMMAND_NAME, INSTALL_DIR, InstallError, Outcome, install, run_osascript,
};

use crate::texts::{DialogTexts, dialogs};
use ui::notice::show_notice;

#[derive(Debug, PartialEq)]
struct Notice {
    level: PromptLevel,
    message: String,
    detail: String,
}

fn notice(level: PromptLevel, message: impl Into<String>, detail: impl Into<String>) -> Notice {
    Notice {
        level,
        message: message.into(),
        detail: detail.into(),
    }
}

fn describe(
    result: Result<Outcome, InstallError>,
    link: &Path,
    texts: &DialogTexts,
) -> Option<Notice> {
    let link_text = link.display().to_string();
    Some(match result {
        Ok(Outcome::Cancelled) => return None,
        Ok(Outcome::AlreadyInstalled) => notice(
            PromptLevel::Info,
            texts.already_installed,
            (texts.already_installed_detail)(&link_text),
        ),
        Ok(Outcome::Installed) => notice(
            PromptLevel::Info,
            (texts.installed)(COMMAND_NAME),
            (texts.installed_detail)(COMMAND_NAME),
        ),
        Err(InstallError::NotASymlink(path)) => notice(
            PromptLevel::Warning,
            texts.cannot_install,
            (texts.not_a_symlink_detail)(&path.display().to_string()),
        ),
        Err(InstallError::Io(error)) => notice(
            PromptLevel::Critical,
            texts.install_failed,
            error.to_string(),
        ),
        Err(InstallError::Elevation(message)) => {
            notice(PromptLevel::Critical, texts.install_failed, message)
        }
    })
}

fn show(notice: Notice, cx: &mut App) {
    show_notice(notice.level, &notice.message, &notice.detail, cx);
}

#[derive(Default)]
struct InstallRunning(bool);

impl Global for InstallRunning {}

pub fn install_from_menu(cx: &mut App) {
    if cx.default_global::<InstallRunning>().0 {
        return;
    }
    let link = Path::new(INSTALL_DIR).join(COMMAND_NAME);
    let current = match current_executable() {
        Ok(current) => current,
        Err(error) => {
            return show(
                notice(
                    PromptLevel::Critical,
                    dialogs(cx).install_failed,
                    (dialogs(cx).executable_unknown_detail)(&error.to_string()),
                ),
                cx,
            );
        }
    };
    if current.bundle.is_none() {
        return show(
            notice(
                PromptLevel::Warning,
                dialogs(cx).cannot_install,
                dialogs(cx).not_in_bundle_detail,
            ),
            cx,
        );
    }
    cx.default_global::<InstallRunning>().0 = true;
    cx.spawn(async move |cx| {
        let result = {
            let (link, executable) = (link.clone(), current.path);
            cx.background_executor()
                .spawn(async move { install(&link, &executable, run_osascript) })
                .await
        };
        cx.update(|cx| {
            cx.default_global::<InstallRunning>().0 = false;
            if let Some(notice) = describe(result, &link, dialogs(cx)) {
                show(notice, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::io;

    use gpui::TestAppContext;

    use super::*;
    use crate::test_support::{open_active_window, setup};
    use crate::texts::{DIALOGS_EN, DIALOGS_JA};

    // Summary: The notice that the menu item shows when the app is not launched from its .app
    // follows the language of the settings.
    #[gpui::test]
    fn installing_from_the_menu_outside_the_bundle_follows_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a window. The test binary is not in an .app.
        let _fixture = setup(cx);
        open_active_window(cx, None);

        // Act: Choose the menu item in English.
        cx.update(install_from_menu);

        // Assert: The notice is English.
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "Can't Install");
        assert_eq!(
            detail,
            "This works only when Specula is launched from its .app."
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Choose it again in Japanese.
        cx.update(|cx| ui::test_support::use_language(cx, ui::settings::Language::Ja));
        cx.update(install_from_menu);

        // Assert: The notice is Japanese.
        let (message, detail) = cx.pending_prompt().unwrap();
        assert_eq!(message, "インストールできません");
        assert_eq!(detail, "「.app」から起動したときだけ使えます。");
        cx.simulate_prompt_answer("閉じる");
        cx.run_until_parked();
    }

    // Summary: Nothing is reported when authorization is cancelled, and the result is reported
    // otherwise.
    #[test]
    fn describe_stays_silent_only_for_cancellation() {
        let link = Path::new("/usr/local/bin/specula");

        // Act & Assert: A cancellation gives `None`.
        assert_eq!(describe(Ok(Outcome::Cancelled), link, &DIALOGS_EN), None);

        // Act & Assert: `AlreadyInstalled` and `Installed` are reported as `Info`.
        for outcome in [Outcome::AlreadyInstalled, Outcome::Installed] {
            assert_eq!(
                describe(Ok(outcome), link, &DIALOGS_EN).unwrap().level,
                PromptLevel::Info
            );
        }

        // Act & Assert: A regular file is reported as `Warning`.
        let foreign = describe(
            Err(InstallError::NotASymlink(link.to_path_buf())),
            link,
            &DIALOGS_EN,
        );
        assert_eq!(foreign.unwrap().level, PromptLevel::Warning);

        // Act & Assert: An authorization failure and `Io` are reported as `Critical`.
        let failed = describe(
            Err(InstallError::Elevation("x".to_owned())),
            link,
            &DIALOGS_EN,
        );
        assert_eq!(failed.unwrap().level, PromptLevel::Critical);
        let io = describe(
            Err(InstallError::Io(io::Error::other("x"))),
            link,
            &DIALOGS_EN,
        );
        assert_eq!(io.unwrap().level, PromptLevel::Critical);
    }

    // Summary: The notice text contains the product name "Specula" and the command name "specula".
    #[test]
    fn describe_names_the_product_and_the_command() {
        let link = Path::new("/usr/local/bin/specula");

        // Act: Turn `Installed` into the notice text.
        let installed = describe(Ok(Outcome::Installed), link, &DIALOGS_EN).unwrap();

        // Assert: The title is the command name, and the detail is the usage command and the
        // product name.
        assert_eq!(installed.message, "Shell Command “specula” Installed");
        assert_eq!(
            installed.detail,
            "Type “specula <path>” in a terminal to open that path in Specula."
        );

        // Act: Turn `AlreadyInstalled` into the notice text.
        let already = describe(Ok(Outcome::AlreadyInstalled), link, &DIALOGS_EN).unwrap();

        // Assert: The detail contains the link location and the product name.
        assert_eq!(
            already.detail,
            "“/usr/local/bin/specula” points to this copy of Specula."
        );
    }

    // Summary: The notices of the installation are Japanese when the language is Japanese.
    #[test]
    fn describe_speaks_japanese() {
        let link = Path::new("/usr/local/bin/specula");

        // Act: Turn each outcome into a notice in Japanese.
        let installed = describe(Ok(Outcome::Installed), link, &DIALOGS_JA).unwrap();
        let already = describe(Ok(Outcome::AlreadyInstalled), link, &DIALOGS_JA).unwrap();
        let foreign = describe(
            Err(InstallError::NotASymlink(link.to_path_buf())),
            link,
            &DIALOGS_JA,
        )
        .unwrap();
        let failed = describe(
            Err(InstallError::Elevation("x".to_owned())),
            link,
            &DIALOGS_JA,
        )
        .unwrap();

        // Assert: The wording is the Japanese one.
        assert_eq!(
            installed.message,
            "シェルコマンド「specula」をインストールしました"
        );
        assert_eq!(
            installed.detail,
            "ターミナルで「specula <パス>」と打つと、Specula で開きます。"
        );
        assert_eq!(already.message, "インストール済みです");
        assert_eq!(foreign.message, "インストールできません");
        assert_eq!(failed.message, "インストールに失敗しました");
    }

    // Summary: The notices of a failed installation are English when the language is English.
    #[test]
    fn describe_speaks_english_for_failures() {
        let link = Path::new("/usr/local/bin/specula");

        // Act: Turn a regular file in the way and a failure into notices in English.
        let foreign = describe(
            Err(InstallError::NotASymlink(link.to_path_buf())),
            link,
            &DIALOGS_EN,
        )
        .unwrap();
        let failed = describe(
            Err(InstallError::Elevation("x".to_owned())),
            link,
            &DIALOGS_EN,
        )
        .unwrap();

        // Assert: The wording is the English one.
        assert_eq!(foreign.message, "Can't Install");
        assert_eq!(
            foreign.detail,
            "“/usr/local/bin/specula” is a file that isn't a symbolic link. Check it and delete it manually."
        );
        assert_eq!(failed.message, "Installation Failed");
    }
}
