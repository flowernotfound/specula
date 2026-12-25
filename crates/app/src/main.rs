//! The specula executable (startup, multiple windows and the opening flow, quitting, the menu, and
//! app-wide key bindings).

mod actions;
mod opening;
mod restoring;
mod shell_command;
mod single_instance;
#[cfg(test)]
mod test_support;
mod texts;
mod update_check;
mod update_install;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use gpui::App;

use launch::app_bundle::{LaunchPlan, current_executable, open_bundle, parent_pid, plan_launch};
use launch::args::parse_args;
use launch::command::{COMMAND_ENV, parse_command};
use launch::exit_after::{EXIT_AFTER_ENV, parse_exit_after};
use launch::perf_env::{LAUNCH_NS_ENV, PERF_LOG_ENV};
use launch::single_instance::{
    REPLY_TIMEOUT, Role, default_socket_path, hand_off, retry_may_help, role_for_launch, serve,
};
use single_instance::receive_requests;
use ui::perf::{Perf, parse_launch_ns};
use workspace::Launch;

fn read_env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

fn remove_socket_on_quit(path: PathBuf, cx: &mut App) {
    cx.on_app_quit(move |_| {
        let _ = std::fs::remove_file(&path);
        std::future::ready(())
    })
    .detach();
}

/// Only when `rust_log` has no directive for `usvg`, `usvg` lets through `error` and above.
fn quiet_usvg_logs(builder: &mut env_logger::Builder, rust_log: Option<&str>) {
    let specified = rust_log.is_some_and(|directives| {
        directives
            .split(',')
            .filter_map(|directive| directive.split('=').next())
            .any(|module| module.trim() == "usvg" || module.trim().starts_with("usvg::"))
    });
    if !specified {
        builder.filter_module("usvg", log::LevelFilter::Error);
    }
}

fn main() -> ExitCode {
    // SAFETY: Called at the start of main, before any other thread is spawned.
    unsafe { locale::ensure_lang() };
    let perf_started = read_env(PERF_LOG_ENV).is_some().then(Instant::now);
    let mut logger =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"));
    quiet_usvg_logs(&mut logger, read_env("RUST_LOG").as_deref());
    if perf_started.is_some() {
        ui::perf::allow_perf_logs(&mut logger);
    }
    logger.init();

    let exit_after = match parse_exit_after(read_env(EXIT_AFTER_ENV).as_deref()) {
        Ok(exit_after) => exit_after,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let command = match parse_command(read_env(COMMAND_ENV).as_deref()) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let command = match read_env("HOME") {
        Some(home) => command.with_shell_integration(home.as_ref(), std::env::var_os("ZDOTDIR")),
        None => {
            log::warn!("cannot use the zsh integration because HOME is not set");
            command
        }
    };

    let target = match std::env::current_dir()
        .map_err(|error| format!("cannot read the current directory: {error}"))
        .and_then(|base| parse_args(std::env::args_os().skip(1), &base).map_err(|e| e.to_string()))
    {
        Ok(target) => target,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    let perf = match perf_started
        .map(|started| {
            parse_launch_ns(read_env(LAUNCH_NS_ENV).as_deref())
                .map(|launch_ns| Perf::new(started, launch_ns))
        })
        .transpose()
    {
        Ok(perf) => perf,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    let persist = restoring::persists(perf.is_some(), exit_after.is_some());

    let mut incoming = None;
    let mut socket_path = None;
    match read_env("HOME").map(|home| default_socket_path(home.as_ref())) {
        None => log::warn!("cannot prevent a second launch because HOME is not set"),
        Some(path) => match role_for_launch(|name| read_env(name).is_some(), &path) {
            Ok(None) => {}
            Ok(Some(Role::Handoff(stream))) => {
                return match hand_off(stream, target.as_ref(), REPLY_TIMEOUT) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        let hint = if retry_may_help(&error) {
                            "run the command again"
                        } else {
                            "check the path"
                        };
                        eprintln!("error: cannot hand off to the running Specula: {error}");
                        eprintln!("hint: {hint}");
                        ExitCode::FAILURE
                    }
                };
            }
            Ok(Some(Role::Listener(listener))) => {
                let bundle = current_executable().ok().and_then(|current| current.bundle);
                if let LaunchPlan::OpenBundle(bundle) = plan_launch(bundle, parent_pid()) {
                    drop(listener);
                    return match open_bundle(&bundle, target.as_ref()) {
                        Ok(()) => ExitCode::SUCCESS,
                        Err(error) => {
                            eprintln!("error: cannot start Specula.app: {error}");
                            ExitCode::FAILURE
                        }
                    };
                }
                let (sender, receiver) = async_channel::unbounded();
                serve(listener, sender);
                incoming = Some(receiver);
                socket_path = Some(path);
            }
            Err(error) => log::warn!(
                "cannot create a listener at {}, so a second launch is not prevented: {error}",
                path.display()
            ),
        },
    }

    let app = gpui_platform::application().with_assets(ui::assets::Assets);
    app.on_reopen(opening::open_empty_window_if_none);
    app.run(move |cx: &mut App| {
        cx.set_http_client(std::sync::Arc::new(specula_http::ReqwestClient::new()));
        ui::settings::install(cx);
        ui::theme::install(cx);
        cx.set_global(Launch {
            command,
            home: read_env("HOME").map(Into::into),
            perf,
            reveal: launch::finder::reveal,
            trash: launch::finder::trash,
        });
        actions::register(cx);
        opening::install_notice_window_opener(cx);
        update_check::start_auto_check(cx);
        restoring::open_initial_windows(target, persist, cx);
        if let Some(incoming) = incoming {
            receive_requests(incoming, cx);
        }
        if let Some(path) = socket_path {
            remove_socket_on_quit(path, cx);
        }

        cx.spawn(async move |cx| {
            if let Some(exit_after) = exit_after {
                cx.background_executor().timer(exit_after).await;
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passes(logger: &env_logger::Logger, target: &str, level: log::Level) -> bool {
        logger.matches(
            &log::Record::builder()
                .target(target)
                .level(level)
                .args(format_args!(""))
                .build(),
        )
    }

    fn logger_with(rust_log: &str) -> env_logger::Logger {
        let mut builder = env_logger::Builder::new();
        builder.parse_filters(rust_log);
        quiet_usvg_logs(&mut builder, Some(rust_log));
        builder.build()
    }

    // Summary: When `RUST_LOG` has no usvg directive, usvg warn logs are blocked even at level
    // warn, while usvg error logs and other warn logs pass.
    #[test]
    fn usvg_warnings_are_dropped() {
        // Act: Build a logger at level warn.
        let logger = logger_with("warn");

        // Assert: The usvg warn is blocked, and the usvg error and the app warn pass.
        assert!(!passes(&logger, "usvg::parser", log::Level::Warn));
        assert!(passes(&logger, "usvg::parser", log::Level::Error));
        assert!(passes(&logger, "app", log::Level::Warn));
    }

    // Summary: When `RUST_LOG` has a usvg directive, usvg warn logs pass as specified.
    #[test]
    fn a_usvg_directive_in_rust_log_wins() {
        // Act: Build a logger with usvg at warn.
        let logger = logger_with("error,usvg=warn");

        // Assert: The usvg warn passes, and the app warn does not.
        assert!(passes(&logger, "usvg::parser", log::Level::Warn));
        assert!(!passes(&logger, "app", log::Level::Warn));
    }
}
