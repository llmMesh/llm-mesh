// A release build opens no console window; a debug build keeps one for its messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    llm_mesh_app::run_window();
}
