//! The Windows service: installing it, removing it, and running it for the service manager.

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(windows)]
use std::sync::atomic::{AtomicU8, Ordering};
#[cfg(windows)]
use std::sync::{Arc, Condvar, Mutex, OnceLock};
#[cfg(windows)]
use std::thread::{self, JoinHandle};
#[cfg(windows)]
use std::time::{Duration, Instant};

#[cfg(windows)]
use super::args::{Asked, What};
#[cfg(windows)]
use super::hand_over;
#[cfg(windows)]
use super::run::Ended;
#[cfg(windows)]
use super::stop::{StopSignal, Wake};
#[cfg(windows)]
use crate::update::replace::Place;
#[cfg(windows)]
use windows_service::Error as ServiceError;
#[cfg(windows)]
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
#[cfg(windows)]
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
#[cfg(windows)]
use windows_service::service_dispatcher;

#[cfg(windows)]
mod install;
#[cfg(all(windows, test))]
pub(crate) use install::is_allowed_name;
#[cfg(windows)]
mod log;

/// What Windows' service manager is told about this service.
#[cfg(windows)]
const SERVICE_NAME: &str = install::SERVICE_NAME;

/// Windows' own reason and code; `ServiceError::Winapi` otherwise only says "IO error in winapi
/// call".
#[cfg(windows)]
fn service_error(error: &ServiceError) -> String {
    match error {
        ServiceError::Winapi(winapi) => winapi.to_string(),
        error => error.to_string(),
    }
}

/// Said when `service-run` is started by hand, not by the service manager.
const MANUAL_SENTENCE: &str = "This is for Windows. Use `service install`.";

/// Said when `service` is given on Linux.
#[cfg(not(windows))]
const LINUX_SENTENCE: &str =
    "On Linux, systemd does this: see llm-mesh-server.service in the archive.";

/// How often a service that is stopping updates its checkpoint.
#[cfg(windows)]
const PROGRESS_EVERY: Duration = Duration::from_secs(5);

/// What the service was told when the service manager started it.
#[cfg(windows)]
#[derive(Clone)]
struct ServiceAsked {
    config_dir: Option<PathBuf>,
    user: Option<String>,
}

#[cfg(windows)]
static SERVICE_ASKED: OnceLock<ServiceAsked> = OnceLock::new();

/// What the service process gives back to Windows when it ends.
#[cfg(windows)]
static SERVICE_RESULT: AtomicU8 = AtomicU8::new(1);

#[cfg(windows)]
windows_service::define_windows_service!(ffi_service_main, service_main);

/// Installs the service. `dir` is the option `--config-dir`.
#[cfg(windows)]
pub fn install(dir: Option<PathBuf>) -> ExitCode {
    match install::install(dir) {
        Ok(message) => {
            say(&message);
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("llm-mesh-server: {message}");
            ExitCode::from(1)
        }
    }
}

/// Installs the service. `dir` is the option `--config-dir`.
#[cfg(not(windows))]
pub fn install(_dir: Option<PathBuf>) -> ExitCode {
    tell_linux()
}

/// Removes the service. `dir` is the option `--config-dir`.
#[cfg(windows)]
pub fn remove(dir: Option<PathBuf>) -> ExitCode {
    match install::remove(dir) {
        Ok(message) => {
            say(&message);
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("llm-mesh-server: {message}");
            ExitCode::from(1)
        }
    }
}

/// Removes the service. `dir` is the option `--config-dir`.
#[cfg(not(windows))]
pub fn remove(_dir: Option<PathBuf>) -> ExitCode {
    tell_linux()
}

/// Runs the service for Windows' service manager. Started by hand, it explains itself.
#[cfg(windows)]
pub fn service_run(asked: Asked) -> ExitCode {
    let user = match asked.what {
        What::ServiceRun { user } => user,
        _ => None,
    };
    let _ = SERVICE_ASKED.set(ServiceAsked { config_dir: asked.config_dir, user });
    match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        Ok(()) => ExitCode::from(SERVICE_RESULT.load(Ordering::SeqCst)),
        Err(ServiceError::Winapi(error))
            if error.raw_os_error()
                == Some(
                    windows_sys::Win32::Foundation::ERROR_FAILED_SERVICE_CONTROLLER_CONNECT as i32,
                ) =>
        {
            eprintln!("llm-mesh-server: {MANUAL_SENTENCE}");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("llm-mesh-server: cannot run as a service: {}", service_error(&error));
            ExitCode::from(1)
        }
    }
}

/// Runs the service for Windows' service manager.
#[cfg(not(windows))]
pub fn service_run(_asked: super::args::Asked) -> ExitCode {
    eprintln!("llm-mesh-server: {MANUAL_SENTENCE}");
    ExitCode::from(2)
}

#[cfg(not(windows))]
fn tell_linux() -> ExitCode {
    eprintln!("llm-mesh-server: {LINUX_SENTENCE}");
    ExitCode::from(1)
}

#[cfg(windows)]
fn say(message: &str) {
    use std::io::Write;

    let mut out = std::io::stdout();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// What the service manager starts after it has registered the handler.
#[cfg(windows)]
fn service_main(_arguments: Vec<std::ffi::OsString>) {
    let asked = SERVICE_ASKED.get().cloned().unwrap_or(ServiceAsked {
        config_dir: None,
        user: None,
    });
    let stop = StopSignal::new();
    let handler_stop = stop.clone();
    let status_handle = match service_control_handler::register(SERVICE_NAME, move |control| {
        handle_control(&handler_stop, control)
    }) {
        Ok(handle) => handle,
        Err(_) => {
            SERVICE_RESULT.store(1, Ordering::SeqCst);
            return;
        }
    };
    // Says that it runs before the update is looked for, which can take minutes.
    if status_handle.set_service_status(running_status()).is_err() {
        SERVICE_RESULT.store(1, Ordering::SeqCst);
        return;
    }
    let program = hand_over::program_path();
    let place = Place::of(program);
    let dir = crate::settings_folder::of(asked.config_dir.clone(), place.program());
    let capture = log::Capture::start(&dir, log::LIMIT);
    let progress = Progress::start(status_handle, stop.clone(), PROGRESS_EVERY);
    let ended = super::run::run_as_service(asked.config_dir, &place, stop, asked.user);
    progress.finish();
    let code = match ended {
        Ended::Well => 0,
        Ended::Failed => 1,
        Ended::HandOver => {
            let _ = hand_over::hand_over(&place, hand_over::How::EndForService);
            1
        }
    };
    // The last state is said after the log is written out.
    if let Some(capture) = capture {
        capture.finish();
    }
    let _ = status_handle.set_service_status(stopped_status(code != 0));
    SERVICE_RESULT.store(code, Ordering::SeqCst);
}

/// The service manager's controls. The handler returns at once: the stop is dealt with by the
/// server's own thread and reported with hints and checkpoints.
#[cfg(windows)]
fn handle_control(stop: &StopSignal, control: ServiceControl) -> ServiceControlHandlerResult {
    match control {
        ServiceControl::Stop | ServiceControl::Shutdown | ServiceControl::Preshutdown => {
            if !stop.is_asked() {
                stop.signal();
            }
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    }
}

/// Reports progress while the service is stopping, until it has ended.
#[cfg(windows)]
struct Progress {
    done: Arc<Finished>,
    wake: Arc<Wake>,
    handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
impl Progress {
    fn start(status: ServiceStatusHandle, stop: StopSignal, every: Duration) -> Self {
        let done = Arc::new(Finished::default());
        let wake = Wake::new();
        stop.register_wake(wake.clone());
        let flag = done.clone();
        let wait = wake.clone();
        let handle = thread::Builder::new()
            .name("service-progress".into())
            .spawn(move || {
                let mut since = wait.generation();
                loop {
                    if flag.is_done() {
                        return;
                    }
                    if stop.is_asked() {
                        break;
                    }
                    since = wait.wait(since, None);
                }
                let mut checkpoint = 0u32;
                loop {
                    if flag.is_done() {
                        return;
                    }
                    checkpoint = checkpoint.saturating_add(1);
                    let _ = status.set_service_status(stop_pending_status(checkpoint));
                    if flag.wait(every) {
                        return;
                    }
                }
            })
            .ok();
        Self { done, wake, handle }
    }

    fn finish(mut self) {
        self.done.set();
        self.wake.notify();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(windows)]
#[derive(Default)]
struct Finished {
    done: Mutex<bool>,
    changed: Condvar,
}

#[cfg(windows)]
impl Finished {
    fn is_done(&self) -> bool {
        *self.done.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn set(&self) {
        *self.done.lock().unwrap_or_else(|poison| poison.into_inner()) = true;
        self.changed.notify_all();
    }

    /// Waits until it is done, or `within` passes. Says whether it is done.
    fn wait(&self, within: Duration) -> bool {
        let until = Instant::now() + within;
        let mut done = self.done.lock().unwrap_or_else(|poison| poison.into_inner());
        loop {
            if *done {
                return true;
            }
            let now = Instant::now();
            if now >= until {
                return false;
            }
            let (next, _) = self
                .changed
                .wait_timeout(done, until - now)
                .unwrap_or_else(|poison| poison.into_inner());
            done = next;
        }
    }
}

#[cfg(windows)]
const CONTROLS: ServiceControlAccept =
    ServiceControlAccept::STOP.union(ServiceControlAccept::PRESHUTDOWN);

#[cfg(windows)]
fn running_status() -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: CONTROLS,
        exit_code: ServiceExitCode::NO_ERROR,
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    }
}

#[cfg(windows)]
fn stop_pending_status(checkpoint: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::StopPending,
        controls_accepted: CONTROLS,
        exit_code: ServiceExitCode::NO_ERROR,
        checkpoint,
        wait_hint: install::SHUTDOWN_WAIT,
        process_id: None,
    }
}

#[cfg(windows)]
fn stopped_status(failed: bool) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: if failed {
            ServiceExitCode::ServiceSpecific(1)
        } else {
            ServiceExitCode::NO_ERROR
        },
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_service_error_says_windows_own_reason_and_code() {
        let error = ServiceError::Winapi(std::io::Error::from_raw_os_error(5));
        let shown = service_error(&error);
        let reason = std::io::Error::from_raw_os_error(5).to_string();
        assert_eq!(shown, reason);
        assert!(shown.contains("(os error 5)"), "{shown}");
        assert!(!shown.contains("IO error in winapi call"), "{shown}");
    }

    #[test]
    fn the_controls_ask_for_a_stop_and_never_cut_answers_off() {
        let stop = StopSignal::new();
        assert!(!stop.is_asked());
        assert!(matches!(
            handle_control(&stop, ServiceControl::Stop),
            ServiceControlHandlerResult::NoError
        ));
        assert!(stop.is_asked());
        assert!(!stop.is_asked_again());
        assert!(matches!(
            handle_control(&stop, ServiceControl::Preshutdown),
            ServiceControlHandlerResult::NoError
        ));
        assert!(!stop.is_asked_again(), "a second control cut the answers off");
        let commanded = StopSignal::new();
        commanded.ask();
        assert!(matches!(
            handle_control(&commanded, ServiceControl::Shutdown),
            ServiceControlHandlerResult::NoError
        ));
        assert!(commanded.is_asked());
        assert!(!commanded.is_asked_again(), "shutdown during a commanded stop cut the answers off");
        let second = StopSignal::new();
        assert!(matches!(
            handle_control(&second, ServiceControl::Shutdown),
            ServiceControlHandlerResult::NoError
        ));
        assert!(second.is_asked());
        assert!(!second.is_asked_again());
        let third = StopSignal::new();
        assert!(matches!(
            handle_control(&third, ServiceControl::Interrogate),
            ServiceControlHandlerResult::NoError
        ));
        assert!(!third.is_asked());
        assert!(matches!(
            handle_control(&third, ServiceControl::Pause),
            ServiceControlHandlerResult::NotImplemented
        ));
    }

    #[test]
    fn the_statuses_accept_stop_and_preshutdown_and_have_a_long_stop_hint() {
        let running = running_status();
        assert_eq!(running.current_state, ServiceState::Running);
        assert_eq!(running.exit_code, ServiceExitCode::NO_ERROR);
        assert!(running.controls_accepted.contains(ServiceControlAccept::STOP));
        assert!(running.controls_accepted.contains(ServiceControlAccept::PRESHUTDOWN));
        assert_eq!(running.wait_hint, Duration::ZERO);

        let pending = stop_pending_status(3);
        assert_eq!(pending.current_state, ServiceState::StopPending);
        assert_eq!(pending.checkpoint, 3);
        assert_eq!(pending.wait_hint, Duration::from_secs(150));

        let well = stopped_status(false);
        assert_eq!(well.current_state, ServiceState::Stopped);
        assert_eq!(well.exit_code, ServiceExitCode::NO_ERROR);
        let failed = stopped_status(true);
        assert!(failed.exit_code != ServiceExitCode::NO_ERROR);
    }
}
