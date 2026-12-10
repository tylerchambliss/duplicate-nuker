#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accessibility;
mod app;
mod platform;

use std::process::ExitCode;

fn main() -> ExitCode {
    // If command-line arguments are supplied, delegate to the CLI runner.
    if std::env::args_os().len() > 1 {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
        return duplicate_nuker_cli::run_from_env();
    }

    duplicate_nuker_core::logging::init_logging(false);
    app::run_gui();
    ExitCode::SUCCESS
}
