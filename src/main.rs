// A release build opens no console window; a debug build keeps one for its messages.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_name;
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
#[allow(dead_code)] // parked, no milestone
mod tunnel;
mod ui;
mod update;
#[cfg(test)]
mod whole_machines;

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use config::Config;
use core::state::{HasStarted, RestartCell, TimeOfDay};
use instance::Start;
use machine::{Outside, StartUpdate};

/// The ports that engines have by default: Ollama, LM Studio, llama.cpp and PolyStrata, KoboldCpp,
/// vLLM, Jan, GPT4All, text-generation-webui.
const USUAL_PORTS: [u16; 8] = [11434, 1234, 8080, 5001, 8000, 1337, 4891, 5000];
/// How long a copy that is closing may take: it stops its endpoint and its node.
const CLOSING_WITHIN: Duration = Duration::from_secs(10);

fn main() {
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
        clock: Arc::new(local_time),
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

/// The time of day on this machine, in its time zone.
#[cfg(windows)]
fn local_time() -> TimeOfDay {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

    let mut now = SYSTEMTIME::default();
    // SAFETY: the pointer is to a `SYSTEMTIME` that can be written. The call cannot fail.
    unsafe { GetLocalTime(&mut now) };
    TimeOfDay { hour: now.wHour as u8, minute: now.wMinute as u8, second: now.wSecond as u8 }
}

/// The time of day on this machine, in its time zone.
#[cfg(target_os = "linux")]
fn local_time() -> TimeOfDay {
    // SAFETY: `time` accepts null and then only returns the time.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    // SAFETY: `tm` is plain data, for which all zeros is a valid value.
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live values of the types the call expects.
    unsafe { libc::localtime_r(&now, &mut local) };
    TimeOfDay { hour: local.tm_hour as u8, minute: local.tm_min as u8, second: local.tm_sec as u8 }
}
