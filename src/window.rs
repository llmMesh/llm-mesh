//! The window's program.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use crate::config::{self, Config};
use crate::core::state::{HasStarted, RestartCell};
use crate::instance::{self, Start};
use crate::machine::{self, Outside, StartUpdate};
use crate::{clock, core, network, ui, update};

/// The ports that engines have by default: Ollama, LM Studio, llama.cpp and PolyStrata, KoboldCpp,
/// vLLM, Jan, GPT4All, text-generation-webui.
const USUAL_PORTS: [u16; 8] = [11434, 1234, 8080, 5001, 8000, 1337, 4891, 5000];
/// How long a copy that is closing may take: it stops its endpoint and its node.
const CLOSING_WITHIN: Duration = Duration::from_secs(10);

/// Runs the app with its window.
pub fn run() {
    // Before everything else: a self-check reads and makes nothing.
    let after = match update::restart::asked(std::env::args_os()) {
        update::restart::Asked::SelfCheck => {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{}", update::Version::running());
            let _ = out.flush();
            return;
        }
        update::restart::Asked::Run(after) => after,
    };
    let config_dir = config::config_dir();
    // Kept until the window and the core are gone: the next copy then finds the port and the
    // networks free.
    let instance = match instance::start(
        &config_dir,
        |id| instance::show_window(&config_dir, id),
        CLOSING_WITHIN,
    ) {
        Start::First(instance) => instance,
        Start::Shown => {
            update::restart::Started::new().say();
            return;
        }
        Start::ServerRuns => {
            #[cfg(windows)]
            say_server_runs();
            #[cfg(target_os = "linux")]
            ui::server_in_use();
            return;
        }
    };
    let restart = RestartCell::default();
    let has_started = HasStarted::default();
    let start_update: Option<StartUpdate> = if update::release::IS_OFFERED {
        let start: StartUpdate = Box::new(|sink: update::UpdateSink| {
            let place = update::replace::Place::of(std::env::current_exe()?);
            update::start(place, sink)
                .map(|control| Arc::new(control) as Arc<dyn update::UpdateControl>)
        });
        Some(start)
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let requests = instance.as_ref().map(|instance| instance.listen());
    let outside = Outside {
        config_dir,
        defaults: Config::defaults(),
        engine_ports: USUAL_PORTS.into(),
        start_node: Box::new(network::life::on_public_net),
        start_update,
        after,
        restart: restart.clone(),
        has_started: has_started.clone(),
        gate: Default::default(),
        clock: Arc::new(clock::local_time),
    };
    let (core, updates) = machine::start(outside, core::inbox());

    gpui_platform::application()
        .with_assets(gpui_kit_assets::Assets)
        .run(|cx| {
            ui::theme::install(cx);
            let started = move || {
                has_started.set();
                update::restart::Started::new().say();
            };
            #[cfg(target_os = "linux")]
            ui::open(cx, core, updates, started, requests);
            #[cfg(not(target_os = "linux"))]
            ui::open(cx, core, updates, started);
        });
    // Once the window and its core are gone: release the port, the networks and the settings folder
    // first, then start the new program that the update put in place.
    let restart = {
        let mut cell = restart.lock().unwrap_or_else(|e| e.into_inner());
        cell.take()
    };
    drop(instance);
    if let Some(restart) = restart {
        restart.go();
    }
}

/// Says that a server has the settings folder, in a message box.
#[cfg(windows)]
fn say_server_runs() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONINFORMATION, MB_OK, MessageBoxW,
    };

    let wide = |text: &str| -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    };
    let text = wide(instance::SERVER_IN_USE);
    let caption = wide(crate::app_name::DISPLAY);
    // SAFETY: both strings are NUL-terminated and live until the call returns; no window owner is
    // given, so the box is not tied to one.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}
