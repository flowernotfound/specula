//! Checks `latest.json` for a newer release, by itself at startup and every `CHECK_INTERVAL` and
//! from the menu, and reports the result in the title bar and as a notice.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use futures::AsyncReadExt as _;
use gpui::http_client::{AsyncBody, HttpClient};
use gpui::{App, Global, PromptLevel, Task};
use launch::app_bundle::current_executable;
use update::{Check, MANIFEST_URL, ManifestError, Release, Version, compare, parse_manifest};

use crate::texts::{DialogTexts, dialogs};
use crate::update_install::{installable_target, offer};
use ui::notice::show_notice;
use ui::update::{UpdateState, set_state};
use workspace::DEFAULT_TITLE;

const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug)]
enum FetchError {
    Network(String),
    Status(u16),
    Manifest(ManifestError),
    CurrentVersion(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Network(message) => write!(f, "{message}"),
            FetchError::Status(code) => write!(f, "the server answered with status {code}"),
            FetchError::Manifest(error) => write!(f, "{error}"),
            FetchError::CurrentVersion(text) => {
                write!(f, "the version of this app \"{text}\" is unreadable")
            }
        }
    }
}

async fn fetch(client: Arc<dyn HttpClient>) -> Result<Release, FetchError> {
    let response = client
        .get(MANIFEST_URL, AsyncBody::empty(), true)
        .await
        .map_err(|error| FetchError::Network(format!("{error:#}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(FetchError::Status(status.as_u16()));
    }
    let mut body = Vec::new();
    response
        .into_body()
        .read_to_end(&mut body)
        .await
        .map_err(|error| FetchError::Network(error.to_string()))?;
    parse_manifest(&body).map_err(FetchError::Manifest)
}

/// Puts the result of a check in the shared state, and starts installing a newer release. Once an
/// install is running or done, the state is left alone.
fn apply(check: &Check, cx: &mut App) {
    if ui::update::state(cx).is_installing_or_ready() {
        return;
    }
    match check {
        Check::UpToDate => set_state(UpdateState::Idle, cx),
        Check::Available(release) => offer(release.clone(), cx),
    }
}

/// Fetches the manifest, compares it with `current`, and puts the result in the shared state.
fn check_now(current: &str, cx: &mut App) -> Task<Result<Check, FetchError>> {
    let client = cx.http_client();
    let current = current.to_owned();
    cx.spawn(async move |cx| {
        let current = Version::parse(&current).ok_or(FetchError::CurrentVersion(current))?;
        let check = compare(current, fetch(client).await?);
        cx.update(|cx| apply(&check, cx));
        Ok(check)
    })
}

#[derive(Debug, PartialEq)]
struct Notice {
    level: PromptLevel,
    message: String,
    detail: String,
}

/// `installing` is whether the new version is going to be downloaded and installed.
fn describe(
    result: &Result<Check, FetchError>,
    current: &str,
    installing: bool,
    texts: &DialogTexts,
) -> Notice {
    let (level, detail) = match result {
        Ok(Check::UpToDate) => (PromptLevel::Info, (texts.up_to_date)(current)),
        Ok(Check::Available(release)) => {
            let wording = if installing {
                texts.update_available_installing
            } else {
                texts.update_available
            };
            (
                PromptLevel::Info,
                wording(&release.version.to_string(), current),
            )
        }
        Err(error) => (
            PromptLevel::Warning,
            (texts.update_check_failed)(&error.to_string()),
        ),
    };
    Notice {
        level,
        message: DEFAULT_TITLE.to_owned(),
        detail,
    }
}

#[derive(Default)]
struct CheckRunning(bool);

impl Global for CheckRunning {}

/// Checks now and shows the result as a notice. A second call while one is running does nothing.
pub fn check_from_menu(cx: &mut App) {
    check_from_menu_with(CURRENT_VERSION, cx);
}

pub(crate) fn check_from_menu_with(current: &'static str, cx: &mut App) {
    if cx.default_global::<CheckRunning>().0 {
        return;
    }
    let pending = match ui::update::state(cx) {
        UpdateState::Downloading { version } => {
            Some((dialogs(cx).update_downloading, version.clone()))
        }
        UpdateState::Ready { version } => Some((dialogs(cx).update_ready, version.clone())),
        _ => None,
    };
    if let Some((wording, version)) = pending {
        show_notice(PromptLevel::Info, DEFAULT_TITLE, &wording(&version), cx);
        return;
    }
    cx.default_global::<CheckRunning>().0 = true;
    let task = check_now(current, cx);
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            cx.default_global::<CheckRunning>().0 = false;
            if let Err(error) = &result {
                log::warn!("could not check for updates: {error}");
            }
            let installing = installable_target(cx).is_some();
            let notice = describe(&result, current, installing, dialogs(cx));
            show_notice(notice.level, &notice.message, &notice.detail, cx);
        });
    })
    .detach();
}

fn launched_from_bundle() -> bool {
    current_executable().is_ok_and(|current| current.bundle.is_some())
}

/// Starts the check at startup and then every `CHECK_INTERVAL`, when launched from an .app. Every round
/// reads `auto_update` again, and a failed check is only logged.
pub fn start_auto_check(cx: &mut App) {
    start_auto_check_with(launched_from_bundle(), CURRENT_VERSION, CHECK_INTERVAL, cx);
}

pub(crate) fn start_auto_check_with(
    from_bundle: bool,
    current: &'static str,
    interval: Duration,
    cx: &mut App,
) {
    if !from_bundle {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            let wanted = cx.update(|cx| {
                ui::settings::current(cx).auto_update
                    && !ui::update::state(cx).is_installing_or_ready()
            });
            if wanted {
                let task = cx.update(|cx| check_now(current, cx));
                if let Err(error) = task.await {
                    log::warn!("could not check for updates: {error}");
                }
            }
            cx.background_executor().timer(interval).await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gpui::TestAppContext;
    use gpui::http_client::{FakeHttpClient, RedirectPolicy, Response};

    use super::*;
    use crate::actions::CheckForUpdates;
    use crate::test_support::{dispatch, open_active_window, setup};
    use crate::texts::{DIALOGS_EN, DIALOGS_JA};
    use ui::test_support::{use_auto_update, use_language};

    const THIS_VERSION: &str = "0.0.9";
    const AUTO_INTERVAL: Duration = Duration::from_secs(60);

    fn manifest(version: &str) -> Vec<u8> {
        format!(
            r#"{{"version":"{version}","notes_url":"https://example.test/notes/{version}","platforms":{{"darwin-aarch64":{{"url":"https://example.test/{version}.dmg","signature":"sig"}}}}}}"#
        )
        .into_bytes()
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Seen {
        url: String,
        redirect: Option<RedirectPolicy>,
    }

    #[derive(Clone)]
    struct FakeWeb {
        seen: Arc<Mutex<Vec<Seen>>>,
        answer: Arc<Mutex<(u16, Vec<u8>)>>,
    }

    impl FakeWeb {
        fn requests(&self) -> usize {
            self.seen.lock().unwrap().len()
        }

        fn answer_with(&self, status: u16, body: Vec<u8>) {
            *self.answer.lock().unwrap() = (status, body);
        }
    }

    fn install_web(cx: &mut TestAppContext, status: u16, body: Vec<u8>) -> FakeWeb {
        let web = FakeWeb {
            seen: Arc::default(),
            answer: Arc::new(Mutex::new((status, body))),
        };
        let client = FakeHttpClient::create({
            let web = web.clone();
            move |request| {
                web.seen.lock().unwrap().push(Seen {
                    url: request.uri().to_string(),
                    redirect: request.extensions().get::<RedirectPolicy>().cloned(),
                });
                let (status, body) = web.answer.lock().unwrap().clone();
                async move {
                    Ok(Response::builder()
                        .status(status)
                        .body(AsyncBody::from(body))
                        .unwrap())
                }
            }
        });
        cx.update(|cx| cx.set_http_client(client));
        web
    }

    fn check_from_menu_as_old_app(cx: &mut TestAppContext) {
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();
    }

    fn advance(cx: &mut TestAppContext, by: Duration) {
        cx.executor().advance_clock(by);
        cx.run_until_parked();
    }

    fn update_state(cx: &mut TestAppContext) -> UpdateState {
        cx.update(|cx| ui::update::state(cx).clone())
    }

    fn available(version: &str) -> UpdateState {
        UpdateState::Available {
            version: version.to_owned(),
            notes_url: format!("https://example.test/notes/{version}"),
        }
    }

    // Summary: The request for the manifest goes to the manifest URL and follows redirects.
    #[gpui::test]
    fn the_request_follows_redirects(cx: &mut TestAppContext) {
        // Arrange: Open a window and answer every request with a manifest.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest("0.1.0"));

        // Act: Choose the menu item.
        check_from_menu_as_old_app(cx);

        // Assert: One request went to the manifest URL with `RedirectPolicy::FollowAll`.
        assert_eq!(
            *web.seen.lock().unwrap(),
            [Seen {
                url:
                    "https://github.com/flowernotfound/specula/releases/latest/download/latest.json"
                        .to_owned(),
                redirect: Some(RedirectPolicy::FollowAll),
            }]
        );
    }

    // Summary: The menu item shows "available" for a newer manifest version, and "latest" for the
    // same or an older one.
    #[gpui::test]
    fn the_menu_reports_a_newer_the_same_and_an_older_version(cx: &mut TestAppContext) {
        // Arrange: Open a window. This app is 0.0.9.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest("0.1.0"));

        // Act: Choose the menu item when the manifest is newer.
        check_from_menu_as_old_app(cx);

        // Assert: The notice says that 0.1.0 is available.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                "Specula 0.1.0 is available (you have 0.0.9).".to_owned()
            ))
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Choose it when the manifest has the same version.
        web.answer_with(200, manifest("0.0.9"));
        check_from_menu_as_old_app(cx);

        // Assert: The notice says that this version is the latest.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                "Specula 0.0.9 is the latest version.".to_owned()
            ))
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Choose it when the manifest is older.
        web.answer_with(200, manifest("0.0.8"));
        check_from_menu_as_old_app(cx);

        // Assert: The notice says that this version is the latest.
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some("Specula 0.0.9 is the latest version.".to_owned())
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: The menu item shows "could not check" for a status other than 2xx, an unreadable
    // body, and an unreadable version of the app, and does not change the title bar state.
    #[gpui::test]
    fn the_menu_reports_a_failed_check(cx: &mut TestAppContext) {
        // Arrange: Open a window and make a newer release known.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest("0.1.0"));
        check_from_menu_as_old_app(cx);
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert_eq!(update_state(cx), available("0.1.0"));

        // Act: Choose the menu item when the server answers 404 with a valid manifest.
        web.answer_with(404, manifest("0.1.0"));
        check_from_menu_as_old_app(cx);

        // Assert: The notice says that the check failed with the status.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                "Could not check for updates: the server answered with status 404".to_owned()
            ))
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Choose it when the body is not JSON.
        web.answer_with(200, b"<html>".to_vec());
        check_from_menu_as_old_app(cx);

        // Assert: The notice says that the check failed with the JSON error.
        let (_, detail) = cx.pending_prompt().unwrap();
        assert!(
            detail.starts_with("Could not check for updates: the manifest is not valid JSON"),
            "{detail}"
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Choose it when this app's own version is unreadable.
        web.answer_with(200, manifest("0.1.0"));
        cx.update(|cx| check_from_menu_with("v1", cx));
        cx.run_until_parked();

        // Assert: The notice says that the version is unreadable.
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some(
                "Could not check for updates: the version of this app \"v1\" is unreadable"
                    .to_owned()
            )
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Assert: The failures left the earlier state of the title bar as it was.
        assert_eq!(update_state(cx), available("0.1.0"));
    }

    // Summary: A check updates the title bar state: available for a newer release, and idle once
    // the latest release is not newer.
    #[gpui::test]
    fn a_check_sets_the_state_of_the_title_bar(cx: &mut TestAppContext) {
        // Arrange: Open a window and answer with a newer release.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest("0.1.0"));

        // Act: Choose the menu item.
        check_from_menu_as_old_app(cx);

        // Assert: The state carries the version and the notes URL.
        assert_eq!(update_state(cx), available("0.1.0"));
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Choose it again after the latest release is the same as this app.
        web.answer_with(200, manifest("0.0.9"));
        check_from_menu_as_old_app(cx);

        // Assert: The state is idle.
        assert_eq!(update_state(cx), UpdateState::Idle);
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: A second menu choice while a check runs sends no request and shows no second
    // notice.
    #[gpui::test]
    fn a_second_menu_choice_while_running_is_ignored(cx: &mut TestAppContext) {
        // Arrange: Open a window and hold the answer back until a gate opens.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let (gate, wait) = async_channel::bounded::<()>(1);
        let requests = Arc::new(Mutex::new(0usize));
        let client = FakeHttpClient::create({
            let requests = requests.clone();
            move |_| {
                *requests.lock().unwrap() += 1;
                let wait = wait.clone();
                async move {
                    wait.recv().await.ok();
                    Ok(Response::builder()
                        .status(200)
                        .body(AsyncBody::from(manifest("0.1.0")))
                        .unwrap())
                }
            }
        });
        cx.update(|cx| cx.set_http_client(client));

        // Act: Choose the menu item twice before the answer comes.
        check_from_menu_as_old_app(cx);
        check_from_menu_as_old_app(cx);

        // Assert: One request was sent, and no notice is shown yet.
        assert_eq!(*requests.lock().unwrap(), 1);
        assert_eq!(cx.pending_prompt(), None);

        // Act: Let the answer through.
        gate.try_send(()).unwrap();
        cx.run_until_parked();

        // Assert: One notice is shown.
        assert!(cx.pending_prompt().is_some());
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
        assert_eq!(cx.pending_prompt(), None);

        // Act: Choose the menu item again.
        gate.try_send(()).unwrap();
        check_from_menu_as_old_app(cx);

        // Assert: A new check ran after the first one finished.
        assert_eq!(*requests.lock().unwrap(), 2);
        assert!(cx.pending_prompt().is_some());
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: The notices follow the language of the settings.
    #[gpui::test]
    fn the_notices_follow_the_language(cx: &mut TestAppContext) {
        // Arrange: Open a window, answer with a newer release, and switch to Japanese.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        install_web(cx, 200, manifest("0.1.0"));
        cx.update(|cx| use_language(cx, ui::settings::Language::Ja));

        // Act: Choose the menu item.
        check_from_menu_as_old_app(cx);

        // Assert: The notice is Japanese.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                "Specula 0.1.0 が出ています（お使いの版は 0.0.9）。".to_owned()
            ))
        );
        cx.simulate_prompt_answer("閉じる");
        cx.run_until_parked();
    }

    // Summary: `describe` words an available release, an up-to-date result and a failed check in
    // each language.
    #[test]
    fn describe_words_each_result_in_each_language() {
        // Arrange: A newer release, an up-to-date result, and a failed check with status 500.
        let release = Release {
            version: Version::parse("0.1.0").unwrap(),
            notes_url: "notes".to_owned(),
            download_url: "download".to_owned(),
            signature: "signature".to_owned(),
        };
        let available = Ok(Check::Available(release));
        let latest = Ok(Check::UpToDate);
        let failed = Err(FetchError::Status(500));

        // Act & Assert: The English wording and the levels.
        let notice = describe(&available, "0.0.9", false, &DIALOGS_EN);
        assert_eq!(
            (notice.level, notice.detail.as_str()),
            (
                PromptLevel::Info,
                "Specula 0.1.0 is available (you have 0.0.9)."
            )
        );
        let notice = describe(&latest, "0.0.9", false, &DIALOGS_EN);
        assert_eq!(
            (notice.level, notice.detail.as_str()),
            (PromptLevel::Info, "Specula 0.0.9 is the latest version.")
        );
        let notice = describe(&failed, "0.0.9", false, &DIALOGS_EN);
        assert_eq!(
            (notice.level, notice.detail.as_str()),
            (
                PromptLevel::Warning,
                "Could not check for updates: the server answered with status 500"
            )
        );

        // Act & Assert: The Japanese wording.
        assert_eq!(
            describe(&available, "0.0.9", false, &DIALOGS_JA).detail,
            "Specula 0.1.0 が出ています（お使いの版は 0.0.9）。"
        );
        assert_eq!(
            describe(&latest, "0.0.9", false, &DIALOGS_JA).detail,
            "Specula 0.0.9 は最新です。"
        );
        assert_eq!(
            describe(&failed, "0.0.9", false, &DIALOGS_JA).detail,
            "アップデートを確認できませんでした: the server answered with status 500"
        );
    }

    // Summary: The notices of an install that will run, and of one that is downloading or ready,
    // are worded in each language.
    #[test]
    fn install_notices_are_worded_in_each_language() {
        // Arrange: A newer release.
        let release = Release {
            version: Version::parse("0.1.0").unwrap(),
            notes_url: "notes".to_owned(),
            download_url: "download".to_owned(),
            signature: "signature".to_owned(),
        };
        let available = Ok(Check::Available(release));

        // Act & Assert: The Japanese notice says that it downloads, and the other two states have
        // their own wording.
        assert_eq!(
            describe(&available, "0.0.9", true, &DIALOGS_JA).detail,
            "Specula 0.1.0 が出ています（お使いの版は 0.0.9）。ダウンロードして、終わったらタイトルバーで再起動できます。"
        );
        assert_eq!(
            (DIALOGS_JA.update_downloading)("0.1.0"),
            "Specula 0.1.0 をダウンロードしています。"
        );
        assert_eq!(
            (DIALOGS_JA.update_ready)("0.1.0"),
            "Specula 0.1.0 の準備ができています。タイトルバーから再起動してください。"
        );
        assert_eq!(
            (DIALOGS_JA.restart_failed)("x"),
            "再起動できませんでした: x"
        );
    }

    // Summary: The automatic check runs at startup and every interval, and not when the app is
    // not launched from an .app.
    #[gpui::test]
    fn the_auto_check_runs_only_from_an_app_bundle_at_startup_and_every_interval(
        cx: &mut TestAppContext,
    ) {
        // Arrange: Open a window and answer with a newer release.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest("0.1.0"));

        // Act: Start the automatic check as a binary outside an .app, and let the interval pass.
        cx.update(|cx| start_auto_check_with(false, THIS_VERSION, AUTO_INTERVAL, cx));
        cx.run_until_parked();
        advance(cx, AUTO_INTERVAL);
        advance(cx, AUTO_INTERVAL);

        // Assert: No request was sent and the state did not change.
        assert_eq!(web.requests(), 0);
        assert_eq!(update_state(cx), UpdateState::Idle);

        // Act: Start it as an .app.
        cx.update(|cx| start_auto_check_with(true, THIS_VERSION, AUTO_INTERVAL, cx));
        cx.run_until_parked();

        // Assert: The check ran at startup and set the state.
        assert_eq!(web.requests(), 1);
        assert_eq!(update_state(cx), available("0.1.0"));

        // Act: Let less than the interval pass, then the rest of it.
        advance(cx, AUTO_INTERVAL - Duration::from_secs(1));
        assert_eq!(web.requests(), 1);
        advance(cx, Duration::from_secs(1));

        // Assert: The second check ran only after the whole interval.
        assert_eq!(web.requests(), 2);

        // Act: Let another interval pass.
        advance(cx, AUTO_INTERVAL);

        // Assert: The checks go on every interval, and a notice is never shown.
        assert_eq!(web.requests(), 3);
        assert_eq!(cx.pending_prompt(), None);
    }

    // Summary: The automatic check reads `auto_update` before every round, so turning it off stops
    // the next rounds and turning it on starts them again.
    #[gpui::test]
    fn the_auto_check_reads_the_setting_before_every_round(cx: &mut TestAppContext) {
        // Arrange: Open a window, answer with a newer release, and start the automatic check.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest("0.1.0"));
        cx.update(|cx| start_auto_check_with(true, THIS_VERSION, AUTO_INTERVAL, cx));
        cx.run_until_parked();
        assert_eq!(web.requests(), 1);

        // Act: Turn the setting off and let two intervals pass.
        cx.update(|cx| use_auto_update(cx, false));
        advance(cx, AUTO_INTERVAL);
        advance(cx, AUTO_INTERVAL);

        // Assert: No request was sent in those rounds.
        assert_eq!(web.requests(), 1);

        // Act: Turn the setting on and let the next interval pass.
        cx.update(|cx| use_auto_update(cx, true));
        advance(cx, AUTO_INTERVAL);

        // Assert: The loop is still alive and checks again.
        assert_eq!(web.requests(), 2);
    }

    // Summary: A failed automatic check shows nothing on the screen, and the loop goes on.
    #[gpui::test]
    fn a_failed_auto_check_shows_nothing(cx: &mut TestAppContext) {
        // Arrange: Open a window and answer every request with status 404.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 404, Vec::new());

        // Act: Start the automatic check and let two intervals pass.
        cx.update(|cx| start_auto_check_with(true, THIS_VERSION, AUTO_INTERVAL, cx));
        cx.run_until_parked();
        advance(cx, AUTO_INTERVAL);
        advance(cx, AUTO_INTERVAL);

        // Assert: Three checks failed, and neither a notice nor an update state appeared.
        assert_eq!(web.requests(), 3);
        assert_eq!(cx.pending_prompt(), None);
        assert_eq!(update_state(cx), UpdateState::Idle);
    }

    // Summary: The "Check for Updates…" action runs the check against this app's own version.
    #[gpui::test]
    fn the_menu_action_compares_with_the_version_of_this_app(cx: &mut TestAppContext) {
        // Arrange: Open a window and answer with this app's own version.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let web = install_web(cx, 200, manifest(CURRENT_VERSION));

        // Act: Dispatch the action of the menu item.
        dispatch(cx, CheckForUpdates);

        // Assert: The notice says that this version is the latest.
        assert_eq!(
            cx.pending_prompt(),
            Some((
                "Specula".to_owned(),
                format!("Specula {CURRENT_VERSION} is the latest version.")
            ))
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Dispatch it again after a much newer release appeared.
        web.answer_with(200, manifest("999.0.0"));
        dispatch(cx, CheckForUpdates);

        // Assert: The notice says that 999.0.0 is available, with this app's version.
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some(format!(
                "Specula 999.0.0 is available (you have {CURRENT_VERSION})."
            ))
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }
}
