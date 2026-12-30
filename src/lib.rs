//! The app's modules, shared by the window's program and the server's.

mod app_name;
mod clock;
mod config;
mod core;
#[allow(dead_code)] // parked, no milestone
mod daemon;
mod engines;
mod file_lock;
mod instance;
mod machine;
mod names;
mod network;
mod private_file;
mod proxy;
mod run_out;
mod server;
mod settings_folder;
#[cfg(windows)]
mod rights;
#[allow(dead_code)] // parked, no milestone
mod tunnel;
#[cfg(feature = "window")]
mod ui;
mod update;
#[cfg(feature = "window")]
mod window;
#[cfg(test)]
mod whole_machines;

/// Runs the app with its window.
#[cfg(feature = "window")]
pub fn run_window() {
    window::run();
}

/// Runs the server's program.
pub fn run_server() -> std::process::ExitCode {
    server::run()
}
