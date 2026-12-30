//! The window: renders the core's snapshots and sends it commands.

mod app;
#[cfg(target_os = "linux")]
mod no_window;
#[cfg(target_os = "linux")]
pub(crate) use no_window::{server_in_use, settings_problem};
mod pages;
mod present;
#[cfg(target_os = "linux")]
mod raise;
mod shell;
#[cfg(test)]
mod tests;
pub mod theme;
mod update;
mod widgets;

pub use app::open;
