//! Downloads a newer release, verifies its signature, swaps it in over the running .app, restarts
//! into it when the user asks, and tells the user about it on the next launch.

use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use futures::AsyncReadExt as _;
use gpui::http_client::{
    AsyncBody, HttpClient, HttpRequestExt as _, Method, RedirectPolicy, Request,
};
use gpui::{App, BackgroundExecutor, Global, PromptLevel};
use launch::app_bundle::current_executable;
use specula_http::MaxBodyBytes;
use update::{Release, Updated, Version};

use crate::actions::request_quit_then;
use crate::texts::{dialogs, toasts};
use ui::notice::show_notice;
use ui::toast::{Toast, ToastButton, ToastId};
use ui::update::{UpdateState, set_state, state};
use workspace::{DEFAULT_TITLE, Launch, RestartToUpdate, restart_to_update_label};

const MAX_DMG_BYTES: u64 = 200 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const DMG_NAME: &str = "Specula.dmg";
const READY_TOAST: ToastId = ToastId("update-ready");
const UPDATED_TOAST: ToastId = ToastId("updated");
const THIS_BUILD: &str = env!("CARGO_PKG_VERSION");
const RESTARTER_SCRIPT: &str =
    r#"while kill -0 "$1" 2>/dev/null; do sleep 0.1; done; exec open "$2""#;

type Verify = dyn Fn(&Path, &str, Version) -> Result<(), String> + Send + Sync;
type Install = dyn Fn(&Path, &Path, &Path) -> Result<(), String> + Send + Sync;
type CanInstall = dyn Fn(&Path) -> bool + Send + Sync;
type Restart = dyn Fn(u32, &Path) -> io::Result<()> + Send + Sync;
type Quit = dyn Fn(&App) + Send + Sync;

/// What the install flow touches outside the process.
#[derive(Clone)]
pub(crate) struct Hooks {
    /// The running .app, or `None` when launched outside one.
    pub target_app: Option<PathBuf>,
    pub can_install_into: Arc<CanInstall>,
    pub verify: Arc<Verify>,
    pub install: Arc<Install>,
    pub restart: Arc<Restart>,
    pub quit: Arc<Quit>,
}

impl Default for Hooks {
    fn default() -> Self {
        Hooks {
            target_app: current_executable().ok().and_then(|current| current.bundle),
            can_install_into: Arc::new(update::can_install_into),
            verify: Arc::new(|file, signature, version| {
                update::verify(file, signature, version).map_err(|error| error.to_string())
            }),
            install: Arc::new(|dmg, target, work_dir| {
                update::install(dmg, target, work_dir).map_err(|error| error.to_string())
            }),
            restart: Arc::new(spawn_restarter),
            quit: Arc::new(|cx| cx.quit()),
        }
    }
}

impl Global for Hooks {}

fn hooks(cx: &mut App) -> Hooks {
    cx.default_global::<Hooks>().clone()
}

/// Quits the app through the quit hook.
pub(crate) fn quit(cx: &mut App) {
    (hooks(cx).quit)(cx);
}

/// The version whose install failed in this run, so that later checks do not download it again.
#[derive(Default)]
struct FailedInstall(Option<Version>);

impl Global for FailedInstall {}

/// The .app that a release would replace, when this process runs from one whose directory can be
/// written.
pub(crate) fn installable_target(cx: &mut App) -> Option<PathBuf> {
    let hooks = hooks(cx);
    hooks
        .target_app
        .clone()
        .filter(|target| (hooks.can_install_into)(target))
}

fn restarter_command(pid: u32, bundle: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", RESTARTER_SCRIPT, "specula-restart"])
        .arg(pid.to_string())
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
}

fn spawn_restarter(pid: u32, bundle: &Path) -> io::Result<()> {
    restarter_command(pid, bundle).spawn().map(drop)
}

/// Starts the install of `release` in the background when this app runs from a writable .app and
/// that release did not fail to install in this run, and otherwise leaves the state at
/// `Available`.
pub(crate) fn offer(release: Release, cx: &mut App) {
    let version = release.version.to_string();
    let already_failed = cx.default_global::<FailedInstall>().0 == Some(release.version);
    let target = installable_target(cx).filter(|_| !already_failed);
    let Some(target) = target else {
        set_state(
            UpdateState::Available {
                version,
                notes_url: release.notes_url,
            },
            cx,
        );
        return;
    };
    set_state(
        UpdateState::Downloading {
            version: version.clone(),
        },
        cx,
    );
    let client = cx.http_client();
    let hooks = hooks(cx);
    let executor = cx.background_executor().clone();
    let notes_url = release.notes_url.clone();
    let failed_version = release.version;
    cx.spawn(async move |cx| {
        let result = fetch_and_install(client, hooks, release, target, executor).await;
        cx.update(|cx| match result {
            Ok(()) => {
                leave_marker(&version, &notes_url, cx);
                show_ready_toast(&version, notes_url.clone(), cx);
                set_state(UpdateState::Ready { version, notes_url }, cx);
            }
            Err(error) => {
                log::warn!("could not install the update {version}: {error}");
                cx.default_global::<FailedInstall>().0 = Some(failed_version);
                set_state(UpdateState::Available { version, notes_url }, cx);
            }
        });
    })
    .detach();
}

fn marker_path(cx: &App) -> Option<PathBuf> {
    let home = cx.try_global::<Launch>()?.home.as_deref()?;
    Some(update::updated_marker_path(home))
}

fn leave_marker(version: &str, notes_url: &str, cx: &App) {
    let Some(path) = marker_path(cx) else {
        return;
    };
    let updated = Updated {
        version: version.to_owned(),
        notes_url: notes_url.to_owned(),
    };
    if let Err(error) = update::write_updated_marker(&path, &updated) {
        log::warn!("cannot write {}: {error}", path.display());
    }
}

pub(crate) fn announce_update(cx: &mut App) {
    let Some(path) = marker_path(cx) else {
        return;
    };
    let marker = update::read_updated_marker(&path);
    if let Err(error) = &marker {
        if error.kind() == io::ErrorKind::NotFound {
            return;
        }
        log::warn!("ignoring {}: {error}", path.display());
    }
    if let Err(error) = std::fs::remove_file(&path) {
        log::warn!("cannot remove {}: {error}", path.display());
    }
    if let Ok(updated) = marker
        && updated.version == THIS_BUILD
    {
        show_updated_toast(updated, cx);
    }
}

fn release_notes_button(notes_url: String) -> ToastButton {
    ToastButton::new(
        |cx| toasts(cx).release_notes,
        move |_, cx| cx.open_url(&notes_url),
    )
}

fn show_updated_toast(updated: Updated, cx: &mut App) {
    let Updated { version, notes_url } = updated;
    ui::toast::show(
        Toast {
            id: UPDATED_TOAST,
            message: Box::new(move |cx| (toasts(cx).updated)(&version).into()),
            buttons: vec![release_notes_button(notes_url)],
        },
        cx,
    );
}

fn show_ready_toast(version: &str, notes_url: String, cx: &mut App) {
    let version = version.to_owned();
    let restart = ToastButton::primary(restart_to_update_label, |window, cx| {
        window.dispatch_action(Box::new(RestartToUpdate), cx)
    });
    let release_notes = release_notes_button(notes_url);
    ui::toast::show(
        Toast {
            id: READY_TOAST,
            message: Box::new(move |cx| (toasts(cx).update_ready)(&version).into()),
            buttons: vec![restart, release_notes],
        },
        cx,
    );
}

async fn fetch_and_install(
    client: Arc<dyn HttpClient>,
    hooks: Hooks,
    release: Release,
    target: PathBuf,
    executor: BackgroundExecutor,
) -> Result<(), String> {
    let bytes = download(client.as_ref(), &release.download_url).await?;
    executor
        .spawn(async move {
            let work_dir = tempfile::Builder::new()
                .prefix("specula-update-")
                .tempdir()
                .map_err(|error| format!("could not make a working directory: {error}"))?;
            let dmg = work_dir.path().join(DMG_NAME);
            std::fs::write(&dmg, &bytes)
                .map_err(|error| format!("could not write the download: {error}"))?;
            drop(bytes);
            (hooks.verify)(&dmg, &release.signature, release.version)
                .map_err(|error| format!("the signature check failed: {error}"))?;
            (hooks.install)(&dmg, &target, work_dir.path())
                .map_err(|error| format!("could not install: {error}"))
        })
        .await
}

async fn download(client: &dyn HttpClient, url: &str) -> Result<Vec<u8>, String> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .follow_redirects(RedirectPolicy::FollowAll)
        .timeout(DOWNLOAD_TIMEOUT)
        .extension(MaxBodyBytes(MAX_DMG_BYTES))
        .body(AsyncBody::empty())
        .map_err(|error| format!("bad download URL {url}: {error}"))?;
    let response = client
        .send(request)
        .await
        .map_err(|error| format!("could not download {url}: {error:#}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the server answered {url} with status {status}"));
    }
    let mut body = Vec::new();
    response
        .into_body()
        .read_to_end(&mut body)
        .await
        .map_err(|error| format!("could not read the download: {error}"))?;
    Ok(body)
}

/// Quits after the usual checks for unsaved work, and starts a process that opens the .app again
/// once this one has exited. Does nothing unless an update is ready.
pub(crate) fn restart_to_update(cx: &mut App) {
    if matches!(state(cx), UpdateState::Ready { .. }) {
        request_quit_then(restart, cx);
    }
}

fn restart(cx: &mut App) {
    let hooks = hooks(cx);
    let Some(bundle) = hooks.target_app.as_deref() else {
        return;
    };
    match (hooks.restart)(std::process::id(), bundle) {
        Ok(()) => (hooks.quit)(cx),
        Err(error) => {
            log::error!("could not start the restart helper: {error}");
            let detail = (dialogs(cx).restart_failed)(&error.to_string());
            show_notice(PromptLevel::Warning, DEFAULT_TITLE, &detail, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use gpui::http_client::{FakeHttpClient, RequestTimeout, Response};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use ui::settings::Language;
    use ui::test_support::{
        assert_eventually, draw, draw_frame, is_drawn, use_language, use_restore_session,
    };

    use super::*;
    use crate::actions::request_quit;
    use crate::restoring::open_initial_windows;
    use crate::test_support::{
        Fixture, capture_warnings_of_this_thread, dispatch, focused_terminal_has_focus, open,
        open_active_window, open_viewer_window, setup, setup_with_script, type_keys, warnings,
    };
    use crate::update_check::{check_from_menu_with, start_auto_check_with};
    use workspace::test_support::edit_file_tab;

    const THIS_VERSION: &str = "0.0.9";
    const AUTO_INTERVAL: Duration = Duration::from_secs(60);
    const DMG_BODY: &[u8] = b"pretend this is a disk image";
    const DMG_URL: &str = "https://example.test/0.1.0.dmg";
    const TARGET: &str = "/Applications/Specula.app";

    #[derive(Clone, Debug, PartialEq)]
    struct Seen {
        url: String,
        redirect: Option<RedirectPolicy>,
        max_body: Option<MaxBodyBytes>,
        timeout: Option<RequestTimeout>,
    }

    #[derive(Debug, PartialEq)]
    struct InstallCall {
        dmg_content: Vec<u8>,
        target: PathBuf,
        work_dir: PathBuf,
    }

    /// The calls made through the HTTP client and the hooks, and the answers they give.
    struct Fake {
        requests: Mutex<Vec<Seen>>,
        verifies: Mutex<Vec<(Vec<u8>, String, Version)>>,
        installs: Mutex<Vec<InstallCall>>,
        restarts: Mutex<Vec<(u32, PathBuf)>>,
        quits: AtomicUsize,
        writable: AtomicBool,
        verify_ok: AtomicBool,
        install_ok: AtomicBool,
        restart_ok: AtomicBool,
        dmg_status: Mutex<u16>,
        gate: Mutex<Option<async_channel::Receiver<()>>>,
        manifest_gate: Mutex<Option<async_channel::Receiver<()>>>,
    }

    impl Fake {
        fn new() -> Arc<Fake> {
            Arc::new(Fake {
                requests: Mutex::default(),
                verifies: Mutex::default(),
                installs: Mutex::default(),
                restarts: Mutex::default(),
                quits: AtomicUsize::new(0),
                writable: AtomicBool::new(true),
                verify_ok: AtomicBool::new(true),
                install_ok: AtomicBool::new(true),
                restart_ok: AtomicBool::new(true),
                dmg_status: Mutex::new(200),
                gate: Mutex::new(None),
                manifest_gate: Mutex::new(None),
            })
        }

        fn hold_the_download(&self) -> async_channel::Sender<()> {
            let (sender, receiver) = async_channel::bounded(1);
            *self.gate.lock().unwrap() = Some(receiver);
            sender
        }

        fn hold_the_manifest(&self) -> async_channel::Sender<()> {
            let (sender, receiver) = async_channel::bounded(2);
            *self.manifest_gate.lock().unwrap() = Some(receiver);
            sender
        }

        fn requests(&self) -> usize {
            self.requests.lock().unwrap().len()
        }

        fn hooks(self: &Arc<Self>, target: Option<&str>) -> Hooks {
            let fake = self.clone();
            let can_install = {
                let fake = self.clone();
                Arc::new(move |_: &Path| fake.writable.load(Ordering::SeqCst))
            };
            let verify = {
                let fake = self.clone();
                Arc::new(move |file: &Path, signature: &str, version: Version| {
                    let content = std::fs::read(file).map_err(|error| error.to_string())?;
                    fake.verifies
                        .lock()
                        .unwrap()
                        .push((content, signature.to_owned(), version));
                    if fake.verify_ok.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        Err("the signature does not match".to_owned())
                    }
                })
            };
            let install = {
                let fake = self.clone();
                Arc::new(move |dmg: &Path, target: &Path, work_dir: &Path| {
                    let dmg_content = std::fs::read(dmg).map_err(|error| error.to_string())?;
                    fake.installs.lock().unwrap().push(InstallCall {
                        dmg_content,
                        target: target.to_owned(),
                        work_dir: work_dir.to_owned(),
                    });
                    if fake.install_ok.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        Err("the disk is full".to_owned())
                    }
                })
            };
            let restart = {
                let fake = self.clone();
                Arc::new(move |pid: u32, bundle: &Path| {
                    fake.restarts.lock().unwrap().push((pid, bundle.to_owned()));
                    if fake.restart_ok.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        Err(io::Error::other("no shell"))
                    }
                })
            };
            Hooks {
                target_app: target.map(PathBuf::from),
                can_install_into: can_install,
                verify,
                install,
                restart,
                quit: Arc::new(move |_| {
                    fake.quits.fetch_add(1, Ordering::SeqCst);
                }),
            }
        }
    }

    fn manifest(version: &str) -> Vec<u8> {
        format!(
            r#"{{"version":"{version}","notes_url":"https://example.test/notes/{version}","platforms":{{"darwin-aarch64":{{"url":"https://example.test/{version}.dmg","signature":"sig"}}}}}}"#
        )
        .into_bytes()
    }

    fn install_fake(cx: &mut TestAppContext, fake: &Arc<Fake>, target: Option<&str>) {
        let client = FakeHttpClient::create({
            let fake = fake.clone();
            move |request| {
                let url = request.uri().to_string();
                fake.requests.lock().unwrap().push(Seen {
                    url: url.clone(),
                    redirect: request.extensions().get::<RedirectPolicy>().cloned(),
                    max_body: request.extensions().get::<MaxBodyBytes>().copied(),
                    timeout: request.extensions().get::<RequestTimeout>().copied(),
                });
                let fake = fake.clone();
                async move {
                    let (status, body) = if url == DMG_URL {
                        let gate = fake.gate.lock().unwrap().clone();
                        if let Some(gate) = gate {
                            gate.recv().await.ok();
                        }
                        (*fake.dmg_status.lock().unwrap(), DMG_BODY.to_vec())
                    } else {
                        let gate = fake.manifest_gate.lock().unwrap().clone();
                        if let Some(gate) = gate {
                            gate.recv().await.ok();
                        }
                        (200, manifest("0.1.0"))
                    };
                    Ok(Response::builder()
                        .status(status)
                        .body(AsyncBody::from(body))
                        .unwrap())
                }
            }
        });
        let hooks = fake.hooks(target);
        cx.update(|cx| {
            cx.set_http_client(client);
            cx.set_global(hooks);
        });
    }

    fn update_state(cx: &mut TestAppContext) -> UpdateState {
        cx.update(|cx| state(cx).clone())
    }

    fn downloading(version: &str) -> UpdateState {
        UpdateState::Downloading {
            version: version.to_owned(),
        }
    }

    fn ready(version: &str) -> UpdateState {
        UpdateState::Ready {
            version: version.to_owned(),
            notes_url: format!("https://example.test/notes/{version}"),
        }
    }

    fn available(version: &str) -> UpdateState {
        UpdateState::Available {
            version: version.to_owned(),
            notes_url: format!("https://example.test/notes/{version}"),
        }
    }

    fn start_auto(cx: &mut TestAppContext) {
        cx.update(|cx| start_auto_check_with(true, THIS_VERSION, AUTO_INTERVAL, cx));
        cx.run_until_parked();
    }

    fn advance(cx: &mut TestAppContext, by: Duration) {
        cx.executor().advance_clock(by);
        cx.run_until_parked();
    }

    // Summary: A newer release is downloaded with the long limit, verified, installed over the
    // running app from a working directory that is removed afterwards, and then the state is
    // ready.
    #[gpui::test]
    fn a_newer_release_is_downloaded_verified_installed_and_ready(cx: &mut TestAppContext) {
        // Arrange: Run from a writable .app, and hold the download back.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        let release_download = fake.hold_the_download();

        // Act: Start the automatic check.
        start_auto(cx);

        // Assert: The disk image is being downloaded and nothing else has run.
        assert_eq!(update_state(cx), downloading("0.1.0"));
        assert!(fake.verifies.lock().unwrap().is_empty());
        assert!(fake.installs.lock().unwrap().is_empty());

        // Act: Let the download finish.
        release_download.try_send(()).unwrap();
        cx.run_until_parked();

        // Assert: The state is ready, and the disk image request had the redirect policy, the long
        // limit and the long deadline.
        assert_eq!(update_state(cx), ready("0.1.0"));
        let requests = fake.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1],
            Seen {
                url: DMG_URL.to_owned(),
                redirect: Some(RedirectPolicy::FollowAll),
                max_body: Some(MaxBodyBytes(200 * 1024 * 1024)),
                timeout: Some(RequestTimeout(DOWNLOAD_TIMEOUT)),
            }
        );

        // Assert: The file was verified with the signature and the version of the manifest, then
        // installed over the running app, and the working directory is gone.
        assert_eq!(
            *fake.verifies.lock().unwrap(),
            [(
                DMG_BODY.to_vec(),
                "sig".to_owned(),
                Version::parse("0.1.0").unwrap()
            )]
        );
        let installs = fake.installs.lock().unwrap();
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].dmg_content, DMG_BODY);
        assert_eq!(installs[0].target, Path::new(TARGET));
        assert!(!installs[0].work_dir.exists());
        assert_eq!(cx.pending_prompt(), None);
    }

    fn assert_stays_available(cx: &mut TestAppContext, fake: &Arc<Fake>, installs: usize) {
        assert_eq!(update_state(cx), available("0.1.0"));
        assert_eq!(fake.installs.lock().unwrap().len(), installs);
        assert_eq!(cx.pending_prompt(), None);
    }

    // Summary: A build that is not an .app is only told about the release: nothing is downloaded.
    #[gpui::test]
    fn a_build_outside_an_app_downloads_nothing(cx: &mut TestAppContext) {
        // Arrange: No .app.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, None);

        // Act: Check.
        start_auto(cx);

        // Assert: Only the manifest was requested, and the state is `Available`.
        assert_eq!(fake.requests(), 1);
        assert_stays_available(cx, &fake, 0);
    }

    // Summary: An .app whose directory cannot be written is not downloaded for.
    #[gpui::test]
    fn an_app_in_a_read_only_directory_downloads_nothing(cx: &mut TestAppContext) {
        // Arrange: A target that cannot be written.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.writable.store(false, Ordering::SeqCst);

        // Act: Check.
        start_auto(cx);

        // Assert: Only the manifest was requested, and the state is `Available`.
        assert_eq!(fake.requests(), 1);
        assert_stays_available(cx, &fake, 0);
    }

    // Summary: A signature that does not match leaves the state at `Available` and installs
    // nothing.
    #[gpui::test]
    fn a_bad_signature_installs_nothing(cx: &mut TestAppContext) {
        // Arrange: A verification that fails.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.verify_ok.store(false, Ordering::SeqCst);

        // Act: Check.
        start_auto(cx);

        // Assert: The file was verified once, nothing was installed, and the state is `Available`.
        assert_eq!(fake.verifies.lock().unwrap().len(), 1);
        assert_stays_available(cx, &fake, 0);
    }

    // Summary: A failed install returns the state to `Available` without a dialog.
    #[gpui::test]
    fn a_failed_install_returns_to_available(cx: &mut TestAppContext) {
        // Arrange: An install that fails.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.install_ok.store(false, Ordering::SeqCst);

        // Act: Check.
        start_auto(cx);

        // Assert: The install was tried once, and the state is `Available`.
        assert_stays_available(cx, &fake, 1);
    }

    // Summary: A release whose install failed is not downloaded again by later checks in the same
    // run, and stays available.
    #[gpui::test]
    fn a_release_that_failed_to_install_is_not_downloaded_again(cx: &mut TestAppContext) {
        // Arrange: An install that fails, and a first check that tried it.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.install_ok.store(false, Ordering::SeqCst);
        start_auto(cx);
        assert_eq!(fake.requests(), 2);
        assert_stays_available(cx, &fake, 1);

        // Act: Let two intervals pass, and choose the menu item.
        advance(cx, AUTO_INTERVAL);
        advance(cx, AUTO_INTERVAL);
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();

        // Assert: Only the manifest was requested by those three checks, nothing was installed
        // again, and the release is still available.
        assert_eq!(fake.requests(), 5);
        assert_eq!(fake.installs.lock().unwrap().len(), 1);
        assert_eq!(update_state(cx), available("0.1.0"));
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: When two checks are in flight and both find the release, only one download starts.
    #[gpui::test]
    fn two_checks_in_flight_start_one_download(cx: &mut TestAppContext) {
        // Arrange: Hold the manifest back, and start an automatic check and a menu check.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        let release_manifest = fake.hold_the_manifest();
        start_auto(cx);
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();
        assert_eq!(fake.requests(), 2);

        // Act: Answer both manifests.
        release_manifest.try_send(()).unwrap();
        release_manifest.try_send(()).unwrap();
        cx.run_until_parked();

        // Assert: One disk image was requested and installed, and the state is ready.
        assert_eq!(fake.requests(), 3);
        assert_eq!(fake.installs.lock().unwrap().len(), 1);
        assert_eq!(update_state(cx), ready("0.1.0"));
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: A download that the server refuses verifies and installs nothing.
    #[gpui::test]
    fn a_refused_download_installs_nothing(cx: &mut TestAppContext) {
        // Arrange: The server answers the disk image with 404.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        *fake.dmg_status.lock().unwrap() = 404;

        // Act: Check.
        start_auto(cx);

        // Assert: Nothing was verified or installed, and the state is `Available`.
        assert!(fake.verifies.lock().unwrap().is_empty());
        assert_stays_available(cx, &fake, 0);
    }

    // Summary: While the download runs and once the update is ready, a later check sends no
    // request, and the menu says where things stand.
    #[gpui::test]
    fn no_check_downloads_again_while_downloading_or_ready(cx: &mut TestAppContext) {
        // Arrange: Run from a writable .app, and hold the download back.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        let release_download = fake.hold_the_download();
        start_auto(cx);
        assert_eq!(update_state(cx), downloading("0.1.0"));
        assert_eq!(fake.requests(), 2);

        // Act: Let two intervals pass, and choose the menu item.
        advance(cx, AUTO_INTERVAL);
        advance(cx, AUTO_INTERVAL);
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();

        // Assert: No request was sent, and the notice says that it is downloading.
        assert_eq!(fake.requests(), 2);
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some("Specula 0.1.0 is downloading.".to_owned())
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Act: Finish the download, let two intervals pass, and choose the menu item.
        release_download.try_send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(update_state(cx), ready("0.1.0"));
        advance(cx, AUTO_INTERVAL);
        advance(cx, AUTO_INTERVAL);
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();

        // Assert: Still two requests, one install, the state is ready, and the notice says to
        // restart.
        assert_eq!(fake.requests(), 2);
        assert_eq!(fake.installs.lock().unwrap().len(), 1);
        assert_eq!(update_state(cx), ready("0.1.0"));
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some("Specula 0.1.0 is ready. Restart from the title bar to use it.".to_owned())
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: The menu item says that the new version downloads when it will, and only says that
    // it is available when it will not.
    #[gpui::test]
    fn the_menu_wording_depends_on_whether_the_update_installs(cx: &mut TestAppContext) {
        // Arrange: Run outside an .app.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, None);

        // Act: Choose the menu item.
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();

        // Assert: The notice only says that it is available.
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some("Specula 0.1.0 is available (you have 0.0.9).".to_owned())
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();

        // Arrange: Run from a writable .app.
        cx.update(|cx| set_state(UpdateState::Idle, cx));
        install_fake(cx, &fake, Some(TARGET));

        // Act: Choose the menu item.
        cx.update(|cx| check_from_menu_with(THIS_VERSION, cx));
        cx.run_until_parked();

        // Assert: The notice says that it downloads and can be restarted from the title bar.
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some("Specula 0.1.0 is available (you have 0.0.9). It downloads in the background, and when it is ready you can restart from the title bar.".to_owned())
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: Restarting starts the helper with this process's id and the .app, and then quits.
    #[gpui::test]
    fn restart_starts_the_helper_and_quits(cx: &mut TestAppContext) {
        // Arrange: An update that is ready.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        cx.update(|cx| set_state(ready("0.1.0"), cx));

        // Act: Dispatch the action of the title bar button.
        dispatch(cx, RestartToUpdate);
        cx.run_until_parked();

        // Assert: One helper was started for this process and the .app, and the app quit once.
        assert_eq!(
            *fake.restarts.lock().unwrap(),
            [(std::process::id(), PathBuf::from(TARGET))]
        );
        assert_eq!(fake.quits.load(Ordering::SeqCst), 1);
    }

    // Summary: Restarting does nothing unless an update is ready.
    #[gpui::test]
    fn restart_does_nothing_before_the_update_is_ready(cx: &mut TestAppContext) {
        // Arrange: A window that runs from a writable .app.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));

        // Act: Dispatch the action in each of the states idle, available and downloading.
        for state in [UpdateState::Idle, available("0.1.0"), downloading("0.1.0")] {
            cx.update(|cx| set_state(state, cx));
            dispatch(cx, RestartToUpdate);
            cx.run_until_parked();
        }

        // Assert: No helper was started, and the app did not quit.
        assert!(fake.restarts.lock().unwrap().is_empty());
        assert_eq!(fake.quits.load(Ordering::SeqCst), 0);
    }

    // Summary: When the helper cannot be started, the app stays open and shows a notice.
    #[gpui::test]
    fn a_failed_restart_keeps_the_app_open(cx: &mut TestAppContext) {
        // Arrange: An update that is ready, and a helper that fails to start.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.restart_ok.store(false, Ordering::SeqCst);
        cx.update(|cx| set_state(ready("0.1.0"), cx));

        // Act: Dispatch the action.
        dispatch(cx, RestartToUpdate);
        cx.run_until_parked();

        // Assert: The app did not quit, and a notice gives the reason.
        assert_eq!(fake.quits.load(Ordering::SeqCst), 0);
        assert_eq!(
            cx.pending_prompt().map(|(_, detail)| detail),
            Some("Could not restart: no shell".to_owned())
        );
        cx.simulate_prompt_answer("Close");
        cx.run_until_parked();
    }

    // Summary: Restarting asks about unsaved files first, and starts the helper only after the
    // user discards them, not when the user cancels.
    #[gpui::test]
    fn restart_follows_the_unsaved_files_prompt(cx: &mut TestAppContext) {
        // Arrange: A window with an unsaved file and an update that is ready.
        let _fixture = open_viewer_window(cx);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        cx.update(|cx| set_state(ready("0.1.0"), cx));
        edit_file_tab(cx, "a.txt");

        // Act: Dispatch the action.
        dispatch(cx, RestartToUpdate);
        cx.run_until_parked();

        // Assert: A prompt is shown and nothing was started.
        assert!(cx.has_pending_prompt());
        assert!(fake.restarts.lock().unwrap().is_empty());

        // Act: Cancel.
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();

        // Assert: Nothing was started.
        assert!(fake.restarts.lock().unwrap().is_empty());
        assert_eq!(fake.quits.load(Ordering::SeqCst), 0);

        // Act: Dispatch it again and choose to discard.
        dispatch(cx, RestartToUpdate);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();

        // Assert: The helper was started and the app quit.
        assert_eq!(fake.restarts.lock().unwrap().len(), 1);
        assert_eq!(fake.quits.load(Ordering::SeqCst), 1);
    }

    // Summary: A plain quit quits without starting the helper when nothing is left to confirm.
    #[gpui::test]
    fn a_plain_quit_does_not_start_the_helper(cx: &mut TestAppContext) {
        // Arrange: An update that is ready.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        cx.update(|cx| set_state(ready("0.1.0"), cx));

        // Act: Request a plain quit.
        cx.update(request_quit);
        cx.run_until_parked();

        // Assert: The app quit once, and no helper was started.
        assert_eq!(fake.quits.load(Ordering::SeqCst), 1);
        assert!(fake.restarts.lock().unwrap().is_empty());
    }

    // Summary: The helper command runs a fixed script through `/bin/sh` and passes the pid and the
    // bundle path to it as positional arguments.
    #[test]
    fn the_helper_command_passes_the_pid_and_the_bundle_as_arguments() {
        // Act: Build the command for a bundle whose path has a quote and a space.
        let command = restarter_command(4242, Path::new("/Apps/My \"App\".app"));

        // Assert: A shell runs the fixed script with the pid and the path as arguments.
        assert_eq!(command.get_program(), "/bin/sh");
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-c",
                RESTARTER_SCRIPT,
                "specula-restart",
                "4242",
                "/Apps/My \"App\".app"
            ]
        );
    }

    // Summary: The helper opens the .app only after the process it waits for has exited.
    #[test]
    fn the_helper_opens_the_bundle_only_after_the_pid_exits() {
        // Arrange: A fake `open` that records its argument and whether the watched process is
        // still alive, a fake `sleep` that records each poll of the helper, and a process to wait
        // for that exits when its input closes.
        let dir = tempfile::TempDir::new().unwrap();
        let open_log = dir.path().join("open.log");
        let sleep_log = dir.path().join("sleep.log");
        write_script(
            &dir.path().join("open"),
            &format!(
                "if kill -0 \"$WATCHED\" 2>/dev/null; then state=alive; else state=gone; fi\necho \"$state $1\" > '{}'",
                open_log.display()
            ),
        );
        write_script(
            &dir.path().join("sleep"),
            &format!(
                "echo poll >> '{}'\nexec /bin/sleep \"$@\"",
                sleep_log.display()
            ),
        );
        let mut watched = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
        let pid = watched.id();
        let path = format!("{}:/bin:/usr/bin", dir.path().display());

        // Act: Start the helper and wait until it has polled while the process is alive.
        let mut helper = restarter_command(pid, Path::new("/Apps/Specula.app"))
            .env("PATH", path)
            .env("WATCHED", pid.to_string())
            .spawn()
            .unwrap();
        test_wait::assert_eventually("the helper polled the process", || sleep_log.exists());

        // Assert: Nothing was opened while the process was alive.
        assert!(!open_log.exists());

        // Act: Let the watched process exit.
        drop(watched.stdin.take());
        watched.wait().unwrap();
        helper.wait().unwrap();

        // Assert: `open` ran after the process was gone, with the bundle path.
        assert_eq!(
            std::fs::read_to_string(&open_log).unwrap(),
            "gone /Apps/Specula.app\n"
        );
    }

    fn write_script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }

    const TOAST: &str = "toast-update-ready";
    const RESTART_BUTTON: &str = "toast-update-ready-button:Restart to update";
    const NOTES_BUTTON: &str = "toast-update-ready-button:Release notes";
    const CLOSE_BUTTON: &str = "toast-update-ready-close";
    const RECORD_INPUT_SCRIPT: &str = r#"stty raw -echo; echo ready >> "$LOG"; exec cat >> "$LOG""#;

    fn visual(cx: &mut TestAppContext, window: usize) -> &mut VisualTestContext {
        let handle = cx.windows()[window];
        let visual = VisualTestContext::from_window(handle, cx).into_mut();
        draw(visual);
        visual
    }

    fn drawn_in(cx: &mut TestAppContext, window: usize, selector: &str) -> bool {
        is_drawn(visual(cx, window), selector.to_owned())
    }

    fn click_in(cx: &mut TestAppContext, window: usize, selector: &'static str) {
        let visual = visual(cx, window);
        let center = visual.debug_bounds(selector).unwrap().center();
        visual.simulate_click(center, Modifiers::none());
        visual.run_until_parked();
    }

    fn open_two_windows_with_an_update_ready(cx: &mut TestAppContext) -> (Fixture, Arc<Fake>) {
        let fixture = setup(cx);
        open(cx, None);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        start_auto(cx);
        assert_eq!(update_state(cx), ready("0.1.0"));
        (fixture, fake)
    }

    fn assert_every_window_draws_the_ready_toast(
        cx: &mut TestAppContext,
        language: Language,
        labels: [&str; 3],
    ) {
        let _fixture = setup(cx);
        open(cx, None);
        open_active_window(cx, None);
        cx.update(|cx| use_language(cx, language));
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));

        start_auto(cx);

        let [message, restart, notes] = labels;
        for window in 0..2 {
            for selector in [
                format!("{TOAST}-message:{message}"),
                format!("{TOAST}-button:{restart}"),
                format!("{TOAST}-button:{notes}"),
                CLOSE_BUTTON.to_owned(),
            ] {
                assert!(drawn_in(cx, window, &selector), "{window}: {selector}");
            }
        }
    }

    // Summary: Once the update is installed, every window draws a toast with the version, the two
    // buttons and the close button.
    #[gpui::test]
    fn a_ready_update_shows_a_toast_in_every_window(cx: &mut TestAppContext) {
        // Act & Assert: The English toast.
        assert_every_window_draws_the_ready_toast(
            cx,
            Language::En,
            [
                "Specula 0.1.0 is ready",
                "Restart to update",
                "Release notes",
            ],
        );
    }

    // Summary: The message and the buttons of the toast are Japanese when the language is Japanese.
    #[gpui::test]
    fn the_ready_toast_follows_the_language(cx: &mut TestAppContext) {
        // Act & Assert: The Japanese toast.
        assert_every_window_draws_the_ready_toast(
            cx,
            Language::Ja,
            [
                "Specula 0.1.0 の準備ができました",
                "再起動して更新",
                "リリースノート",
            ],
        );
    }

    // Summary: A toast that is up is drawn in Japanese once the language is switched.
    #[gpui::test]
    fn the_ready_toast_follows_a_language_switch(cx: &mut TestAppContext) {
        // Arrange: Two windows showing the toast in English.
        let (_fixture, _fake) = open_two_windows_with_an_update_ready(cx);
        assert!(drawn_in(cx, 0, RESTART_BUTTON));

        // Act: Switch to Japanese.
        cx.update(|cx| use_language(cx, Language::Ja));

        // Assert: The message and both buttons are Japanese in both windows.
        for window in 0..2 {
            for selector in [
                "toast-update-ready-message:Specula 0.1.0 の準備ができました",
                "toast-update-ready-button:再起動して更新",
                "toast-update-ready-button:リリースノート",
            ] {
                assert!(drawn_in(cx, window, selector), "{window}: {selector}");
            }
        }
    }

    // Summary: The toast stays up as time passes.
    #[gpui::test]
    fn the_ready_toast_does_not_go_away_on_its_own(cx: &mut TestAppContext) {
        // Arrange: Two windows showing the toast.
        let (_fixture, _fake) = open_two_windows_with_an_update_ready(cx);

        // Act: Let ten minutes pass.
        advance(cx, Duration::from_secs(600));

        // Assert: The toast is drawn.
        assert!(drawn_in(cx, 0, TOAST));
    }

    // Summary: With an unsaved edit, the restart button of the toast asks about it and does not
    // restart.
    #[gpui::test]
    fn the_restart_button_of_the_toast_asks_about_unsaved_edits(cx: &mut TestAppContext) {
        // Arrange: A ready update and an edited file.
        let _fixture = open_viewer_window(cx);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        start_auto(cx);
        edit_file_tab(cx, "a.txt");
        assert!(!cx.has_pending_prompt());

        // Act: Press the button.
        click_in(cx, 0, RESTART_BUTTON);

        // Assert: A prompt is up, and nothing was restarted or quit.
        assert!(cx.has_pending_prompt());
        assert!(fake.restarts.lock().unwrap().is_empty());
        assert_eq!(fake.quits.load(Ordering::SeqCst), 0);
    }

    // Summary: The restart button of the toast starts the helper, quits, and removes the toast from
    // every window.
    #[gpui::test]
    fn the_restart_button_of_the_toast_restarts(cx: &mut TestAppContext) {
        // Arrange: Two windows showing the toast.
        let (_fixture, fake) = open_two_windows_with_an_update_ready(cx);

        // Act: Press the button in the second window.
        click_in(cx, 1, RESTART_BUTTON);

        // Assert: One helper was started, the app quit once, and no URL was opened.
        assert_eq!(
            *fake.restarts.lock().unwrap(),
            [(std::process::id(), PathBuf::from(TARGET))]
        );
        assert_eq!(fake.quits.load(Ordering::SeqCst), 1);
        assert_eq!(cx.opened_url(), None);

        // Assert: Neither window draws the toast.
        assert!(!drawn_in(cx, 0, TOAST));
        assert!(!drawn_in(cx, 1, TOAST));
    }

    // Summary: The release-notes button opens the notes of the installed release and removes the
    // toast from every window, without restarting.
    #[gpui::test]
    fn the_release_notes_button_of_the_toast_opens_the_notes(cx: &mut TestAppContext) {
        // Arrange: Two windows showing the toast.
        let (_fixture, fake) = open_two_windows_with_an_update_ready(cx);
        assert_eq!(cx.opened_url(), None);

        // Act: Press the button.
        click_in(cx, 0, NOTES_BUTTON);

        // Assert: The notes URL was opened, and no helper was started.
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://example.test/notes/0.1.0")
        );
        assert!(fake.restarts.lock().unwrap().is_empty());

        // Assert: Neither window draws the toast.
        assert!(!drawn_in(cx, 0, TOAST));
        assert!(!drawn_in(cx, 1, TOAST));
    }

    // Summary: A window opened later draws the toast, and closing the toast in one window removes it from
    // all of them while the title-bar button stays.
    #[gpui::test]
    fn closing_the_toast_removes_it_from_every_window(cx: &mut TestAppContext) {
        // Arrange: Two windows showing the toast.
        let (_fixture, fake) = open_two_windows_with_an_update_ready(cx);

        // Act: Open a third window.
        open(cx, None);

        // Assert: All three windows draw the toast.
        for window in 0..3 {
            assert!(drawn_in(cx, window, TOAST), "{window}");
        }

        // Act: Press the close button in the second window.
        click_in(cx, 1, CLOSE_BUTTON);

        // Assert: No window draws the toast, and every window keeps the title-bar button.
        for window in 0..3 {
            assert!(!drawn_in(cx, window, TOAST), "{window}");
            assert!(drawn_in(cx, window, "title-bar-update"), "{window}");
        }

        // Assert: Nothing was restarted or opened, and the state is still ready.
        assert!(fake.restarts.lock().unwrap().is_empty());
        assert_eq!(cx.opened_url(), None);
        assert_eq!(update_state(cx), ready("0.1.0"));
    }

    // Summary: The toast takes no focus, so keys reach the focused terminal while it is up, after a
    // click on its message and after it is closed.
    #[gpui::test]
    fn the_toast_leaves_focus_and_key_input_to_the_terminal(cx: &mut TestAppContext) {
        // Arrange: A terminal that records its input, and a download that is held back.
        let fixture = setup_with_script(cx, RECORD_INPUT_SCRIPT);
        open_active_window(cx, None);
        let log = || std::fs::read_to_string(&fixture.log).unwrap_or_default();
        assert_eventually(cx, "the shell did not start", |_| log() == "ready\n");
        draw_frame(cx);
        assert!(focused_terminal_has_focus(cx));
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        let release_download = fake.hold_the_download();
        start_auto(cx);

        // Act: Finish the download, and type.
        release_download.try_send(()).unwrap();
        cx.run_until_parked();
        assert!(drawn_in(cx, 0, TOAST));
        type_keys(cx, "a");

        // Assert: The terminal keeps the focus and receives the key.
        assert!(focused_terminal_has_focus(cx));
        assert_eventually(cx, "the key did not arrive", |_| log() == "ready\na");

        // Act: Click the message of the toast, and type.
        click_in(cx, 0, "toast-update-ready-message:Specula 0.1.0 is ready");
        type_keys(cx, "b");

        // Assert: The terminal keeps the focus and receives the key.
        assert!(focused_terminal_has_focus(cx));
        assert_eventually(cx, "the key did not arrive", |_| log() == "ready\nab");

        // Act: Close the toast, and type.
        click_in(cx, 0, CLOSE_BUTTON);
        type_keys(cx, "c");

        // Assert: The toast is gone, and the terminal keeps the focus and receives the key.
        assert!(!drawn_in(cx, 0, TOAST));
        assert!(focused_terminal_has_focus(cx));
        assert_eventually(cx, "the key did not arrive", |_| log() == "ready\nabc");
    }

    // Summary: No toast is drawn while nothing was checked, while the release downloads, or after
    // its install failed and it is only available.
    #[gpui::test]
    fn no_toast_before_the_update_is_ready(cx: &mut TestAppContext) {
        // Arrange: A window, a download that is held back, and an install that fails.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.install_ok.store(false, Ordering::SeqCst);
        let release_download = fake.hold_the_download();

        // Act & Assert: Idle.
        assert_eq!(update_state(cx), UpdateState::Idle);
        assert!(!drawn_in(cx, 0, TOAST));

        // Act: Start the automatic check.
        start_auto(cx);

        // Assert: Downloading draws no toast.
        assert_eq!(update_state(cx), downloading("0.1.0"));
        assert!(!drawn_in(cx, 0, TOAST));

        // Act: Let the download finish and the install fail.
        release_download.try_send(()).unwrap();
        cx.run_until_parked();

        // Assert: Available draws no toast.
        assert_eq!(update_state(cx), available("0.1.0"));
        assert!(!drawn_in(cx, 0, TOAST));
    }

    // Summary: A build that cannot install the release draws no toast.
    #[gpui::test]
    fn no_toast_when_the_release_cannot_be_installed(cx: &mut TestAppContext) {
        // Arrange: A window of a build that is not an .app.
        let _fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, None);

        // Act: Check.
        start_auto(cx);

        // Assert: The release is available and no toast is drawn.
        assert_eq!(update_state(cx), available("0.1.0"));
        assert!(!drawn_in(cx, 0, TOAST));
    }

    const UPDATED: &str = "toast-updated";
    const UPDATED_NOTES_BUTTON: &str = "toast-updated-button:Release notes";
    const MARKER_NOTES_URL: &str = "https://example.test/notes/marker";

    fn marker_file(fixture: &Fixture) -> PathBuf {
        fixture
            .home
            .path()
            .join("Library/Application Support/specula/updated.json")
    }

    fn put_marker(fixture: &Fixture, content: &str) {
        let path = marker_file(fixture);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn marker_for(version: &str) -> String {
        format!(r#"{{"version":"{version}","notes_url":"{MARKER_NOTES_URL}"}}"#)
    }

    fn launch(cx: &mut TestAppContext, persist: bool) {
        cx.update(|cx| open_initial_windows(None, persist, cx));
        cx.run_until_parked();
    }

    fn launch_two_windows_after_an_update(cx: &mut TestAppContext) -> Fixture {
        let fixture = setup(cx);
        put_marker(&fixture, &marker_for(env!("CARGO_PKG_VERSION")));
        launch(cx, true);
        open(cx, None);
        fixture
    }

    // Summary: An installed update leaves the new version and the URL of its release notes in the
    // marker.
    #[gpui::test]
    fn an_installed_update_leaves_a_marker(cx: &mut TestAppContext) {
        // Arrange: Run from a writable .app.
        let fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));

        // Act: Check.
        start_auto(cx);

        // Assert: The update is ready, and the marker holds its version and notes URL.
        assert_eq!(update_state(cx), ready("0.1.0"));
        assert_eq!(
            std::fs::read_to_string(marker_file(&fixture)).unwrap(),
            r#"{"version":"0.1.0","notes_url":"https://example.test/notes/0.1.0"}"#
        );
    }

    // Summary: An install that fails leaves no marker.
    #[gpui::test]
    fn a_failed_install_leaves_no_marker(cx: &mut TestAppContext) {
        // Arrange: An install that fails.
        let fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        fake.install_ok.store(false, Ordering::SeqCst);

        // Act: Check.
        start_auto(cx);

        // Assert: The install was tried, and there is no marker.
        assert_eq!(fake.installs.lock().unwrap().len(), 1);
        assert!(!marker_file(&fixture).exists());
    }

    // Summary: A marker that cannot be written is logged, and the update still gets ready with its
    // toast.
    #[gpui::test]
    fn a_marker_that_cannot_be_written_does_not_stop_the_update(cx: &mut TestAppContext) {
        // Arrange: A file where the directory of the marker would be.
        let fixture = setup(cx);
        open_active_window(cx, None);
        let directory = marker_file(&fixture).parent().unwrap().to_owned();
        std::fs::create_dir_all(directory.parent().unwrap()).unwrap();
        std::fs::write(&directory, "in the way").unwrap();
        let fake = Fake::new();
        install_fake(cx, &fake, Some(TARGET));
        capture_warnings_of_this_thread();

        // Act: Check.
        start_auto(cx);

        // Assert: The update is ready with its toast, and the failed write was logged.
        assert_eq!(update_state(cx), ready("0.1.0"));
        assert!(drawn_in(cx, 0, TOAST));
        assert_eq!(
            warnings()
                .iter()
                .filter(|warning| warning.contains("updated.json"))
                .count(),
            1
        );
    }

    fn assert_every_window_draws_the_updated_toast(
        cx: &mut TestAppContext,
        language: Language,
        message: &str,
        notes: &str,
    ) {
        let fixture = setup(cx);
        cx.update(|cx| use_language(cx, language));
        put_marker(&fixture, &marker_for(env!("CARGO_PKG_VERSION")));

        launch(cx, true);
        open(cx, None);

        let version = env!("CARGO_PKG_VERSION");
        for window in 0..2 {
            for selector in [
                format!("{UPDATED}-message:{}", message.replace("VERSION", version)),
                format!("{UPDATED}-button:{notes}"),
                format!("{UPDATED}-close"),
            ] {
                assert!(drawn_in(cx, window, &selector), "{window}: {selector}");
            }
        }
        assert!(!marker_file(&fixture).exists());
    }

    // Summary: A launch of the version in the marker draws a toast with the version, the
    // release-notes button and the close button in every window, and removes the marker.
    #[gpui::test]
    fn a_launch_after_an_update_shows_a_toast_in_every_window(cx: &mut TestAppContext) {
        // Act & Assert: The English toast.
        assert_every_window_draws_the_updated_toast(
            cx,
            Language::En,
            "Updated to Specula VERSION",
            "Release notes",
        );
    }

    // Summary: The toast after an update is Japanese when the language is Japanese.
    #[gpui::test]
    fn the_updated_toast_follows_the_language(cx: &mut TestAppContext) {
        // Act & Assert: The Japanese toast.
        assert_every_window_draws_the_updated_toast(
            cx,
            Language::Ja,
            "Specula VERSION に更新しました",
            "リリースノート",
        );
    }

    // Summary: With `restore_session` off, a launch after an update still shows the toast.
    #[gpui::test]
    fn the_updated_toast_does_not_depend_on_restoring_the_session(cx: &mut TestAppContext) {
        // Arrange: A marker, and restoring switched off.
        let fixture = setup(cx);
        cx.update(|cx| use_restore_session(cx, false));
        put_marker(&fixture, &marker_for(env!("CARGO_PKG_VERSION")));

        // Act: Launch.
        launch(cx, true);

        // Assert: The toast is drawn.
        assert!(drawn_in(cx, 0, UPDATED));
    }

    // Summary: A launch that restores saved windows draws the toast in each of them.
    #[gpui::test]
    fn the_updated_toast_is_in_every_restored_window(cx: &mut TestAppContext) {
        // Arrange: A marker, and a session of two windows without folders.
        let fixture = setup(cx);
        let window = || restore::Window {
            folder: None,
            bounds: None,
            root: restore::Node::Pane(restore::Pane {
                tabs: Vec::new(),
                active: 0,
            }),
            focused: 0,
        };
        let session = restore::Session {
            windows: vec![window(), window()],
        };
        let home = fixture.home.path().canonicalize().unwrap();
        restore::write(&restore::session_path(&home), &session).unwrap();
        put_marker(&fixture, &marker_for(env!("CARGO_PKG_VERSION")));

        // Act: Launch.
        launch(cx, true);

        // Assert: Both windows draw the toast.
        assert_eq!(cx.windows().len(), 2);
        for window in 0..2 {
            assert!(drawn_in(cx, window, UPDATED), "{window}");
        }
    }

    // Summary: The release-notes button of the toast after an update opens the URL of the marker
    // and removes the toast from every window.
    #[gpui::test]
    fn the_release_notes_button_after_an_update_opens_the_notes(cx: &mut TestAppContext) {
        // Arrange: Two windows showing the toast.
        let _fixture = launch_two_windows_after_an_update(cx);
        assert!(drawn_in(cx, 1, UPDATED));
        assert_eq!(cx.opened_url(), None);

        // Act: Press the button.
        click_in(cx, 0, UPDATED_NOTES_BUTTON);

        // Assert: The URL of the marker was opened, and neither window draws the toast.
        assert_eq!(cx.opened_url().as_deref(), Some(MARKER_NOTES_URL));
        assert!(!drawn_in(cx, 0, UPDATED));
        assert!(!drawn_in(cx, 1, UPDATED));
    }

    fn assert_a_launch_removes_without_a_toast(
        cx: &mut TestAppContext,
        content: &str,
        logged: usize,
    ) {
        let fixture = setup(cx);
        put_marker(&fixture, content);
        capture_warnings_of_this_thread();

        launch(cx, true);

        assert!(!drawn_in(cx, 0, UPDATED), "{content}");
        assert!(!marker_file(&fixture).exists(), "{content}");
        let about_the_marker = warnings()
            .iter()
            .filter(|warning| warning.contains("updated.json"))
            .count();
        assert_eq!(about_the_marker, logged, "{content}");
    }

    // Summary: A marker of an older version is removed without a toast.
    #[gpui::test]
    fn a_marker_of_an_older_version_shows_nothing(cx: &mut TestAppContext) {
        // Act & Assert: A version below this build.
        assert_a_launch_removes_without_a_toast(cx, &marker_for("0.0.1"), 0);
    }

    // Summary: A marker of a newer version is removed without a toast.
    #[gpui::test]
    fn a_marker_of_a_newer_version_shows_nothing(cx: &mut TestAppContext) {
        // Act & Assert: A version above this build.
        assert_a_launch_removes_without_a_toast(cx, &marker_for("999.0.0"), 0);
    }

    // Summary: A broken marker is logged and removed without a toast.
    #[gpui::test]
    fn a_broken_marker_shows_nothing(cx: &mut TestAppContext) {
        // Act & Assert: A marker that is cut off.
        assert_a_launch_removes_without_a_toast(cx, r#"{"version":"#, 1);
    }

    // Summary: Without a marker, a launch draws no toast and logs nothing about it.
    #[gpui::test]
    fn a_launch_without_a_marker_shows_nothing(cx: &mut TestAppContext) {
        // Arrange: No marker.
        let fixture = setup(cx);
        capture_warnings_of_this_thread();

        // Act: Launch.
        launch(cx, true);

        // Assert: No toast, no marker, and no warning about it.
        assert!(!drawn_in(cx, 0, UPDATED));
        assert!(!marker_file(&fixture).exists());
        assert!(
            !warnings()
                .iter()
                .any(|warning| warning.contains("updated.json"))
        );
    }

    // Summary: A launch that does not persist leaves the marker as it is and draws no toast.
    #[gpui::test]
    fn a_launch_that_does_not_persist_leaves_the_marker(cx: &mut TestAppContext) {
        // Arrange: A marker of this version.
        let fixture = setup(cx);
        let content = marker_for(env!("CARGO_PKG_VERSION"));
        put_marker(&fixture, &content);

        // Act: Launch without persisting.
        launch(cx, false);

        // Assert: No toast, and the marker is unchanged.
        assert!(!drawn_in(cx, 0, UPDATED));
        assert_eq!(
            std::fs::read_to_string(marker_file(&fixture)).unwrap(),
            content
        );
    }

    // Summary: A release that this app cannot install leaves no marker.
    #[gpui::test]
    fn an_update_that_is_only_available_leaves_no_marker(cx: &mut TestAppContext) {
        // Arrange: Not run from a .app that can be written.
        let fixture = setup(cx);
        open_active_window(cx, None);
        let fake = Fake::new();
        install_fake(cx, &fake, None);

        // Act: Check.
        start_auto(cx);

        // Assert: The release is only available, and there is no marker.
        assert_eq!(update_state(cx), available("0.1.0"));
        assert!(!marker_file(&fixture).exists());
    }

    // Summary: A marker that cannot be removed is logged, and the toast is still drawn.
    #[gpui::test]
    fn a_marker_that_cannot_be_removed_still_shows_the_toast(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;

        // Arrange: A marker in a directory that cannot be written.
        let fixture = setup(cx);
        put_marker(&fixture, &marker_for(env!("CARGO_PKG_VERSION")));
        let directory = marker_file(&fixture).parent().unwrap().to_owned();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o555)).unwrap();
        capture_warnings_of_this_thread();

        // Act: Launch.
        launch(cx, true);
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Assert: The toast is drawn, and the failed removal was logged.
        assert!(drawn_in(cx, 0, UPDATED));
        let about_the_marker = warnings()
            .iter()
            .filter(|warning| warning.contains("updated.json"))
            .count();
        assert_eq!(about_the_marker, 1);
    }

    // Summary: The toast after an update that is up follows a switch of the language.
    #[gpui::test]
    fn the_updated_toast_follows_a_language_switch(cx: &mut TestAppContext) {
        // Arrange: The English toast.
        let _fixture = launch_two_windows_after_an_update(cx);
        assert!(drawn_in(cx, 0, UPDATED_NOTES_BUTTON));

        // Act: Switch to Japanese.
        cx.update(|cx| use_language(cx, Language::Ja));

        // Assert: The message and the button are Japanese.
        let message = format!(
            "{UPDATED}-message:Specula {} に更新しました",
            env!("CARGO_PKG_VERSION")
        );
        assert!(drawn_in(cx, 0, &message));
        assert!(drawn_in(cx, 0, "toast-updated-button:リリースノート"));
    }
}
