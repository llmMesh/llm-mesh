//! The app's modules, shared by the window's program and the server's.

// The server does not use the shared modules before its own code is written; until then the
// only entry that reaches them is the window's.
#![cfg_attr(not(feature = "window"), allow(dead_code))]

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
