//! Downloads a newer release, verifies its signature, swaps it in over the running .app, and
//! restarts into it when the user asks.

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
use update::{Release, Version};

use crate::actions::request_quit_then;
use crate::texts::dialogs;
use ui::notice::show_notice;
use ui::update::{UpdateState, set_state, state};
use workspace::DEFAULT_TITLE;

const MAX_DMG_BYTES: u64 = 200 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const DMG_NAME: &str = "Specula.dmg";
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
            Ok(()) => set_state(UpdateState::Ready { version }, cx),
            Err(error) => {
                log::warn!("could not install the update {version}: {error}");
                cx.default_global::<FailedInstall>().0 = Some(failed_version);
                set_state(UpdateState::Available { version, notes_url }, cx);
            }
        });
    })
    .detach();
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

    use gpui::TestAppContext;
    use gpui::http_client::{FakeHttpClient, RequestTimeout, Response};

    use super::*;
    use crate::actions::request_quit;
    use crate::test_support::{dispatch, open_active_window, open_viewer_window, setup};
    use crate::update_check::{check_from_menu_with, start_auto_check_with};
    use workspace::RestartToUpdate;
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

    /// Everything the flow did outside the process, and the answers the hooks give.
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
}
