//! The window: renders the core's snapshots and sends it commands.

mod app;
#[cfg(target_os = "linux")]
mod no_window;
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
