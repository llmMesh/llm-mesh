//! The app's name, in one place.
//! The crate name in `Cargo.toml` and the action namespace in `ui/app.rs` cannot read these.

/// Shown to the user: window title and sidebar.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const DISPLAY: &str = "LLM Mesh";
/// The per-user folder on Windows.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const DIR_WINDOWS: &str = "LLM Mesh";
/// The per-user folder on other systems.
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub const DIR_UNIX: &str = "llm-mesh";
/// The environment variable that replaces the per-user folder.
pub const CONFIG_DIR_ENV: &str = "LLM_MESH_CONFIG_DIR";
