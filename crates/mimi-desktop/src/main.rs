// A window, not a console program: on Windows no terminal opens next to it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;

use mimi_desktop::Mimi;

/// What the log shows unless `RUST_LOG` says otherwise: the window is where the user
/// looks, so the terminal keeps to what went wrong. The graphics stack warns about
/// every capability it probes for and does not find, which is not something wrong.
const LOG_LEVEL: &str = "warn,wgpu_hal=error,wgpu_core=error,iced_wgpu=error";

fn main() -> iced::Result {
    // The same `.env` and variables as the `mimi` command.
    let _ = dotenvy::dotenv();
    mimi_cli::init_logging(0, Some(LOG_LEVEL), false);

    // `mimi-desktop What is a mutex?` opens the window with that question asked.
    let words: Vec<String> = std::env::args().skip(1).collect();
    let opening = (!words.is_empty()).then(|| words.join(" "));

    mimi_desktop::run(Arc::new(Mimi::from_env()), opening)
}
