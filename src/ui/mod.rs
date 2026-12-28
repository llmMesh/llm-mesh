//! The window: renders the core's snapshots and sends it commands.

mod app;
mod pages;
mod present;
mod shell;
#[cfg(test)]
mod tests;
pub mod theme;
mod widgets;

pub use app::open;
