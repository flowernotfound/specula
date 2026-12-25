//! Launch arguments, environment variables, `.app` detection, the second-launch handoff, command
//! installation, showing files in Finder, and moving them to the Trash (independent of GPUI).

pub mod app_bundle;
pub mod args;
pub mod command;
pub mod exit_after;
pub mod finder;
pub mod perf_env;
pub mod shell_command;
pub mod single_instance;
