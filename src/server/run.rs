//! The server's own run: the settings folder, the core, the control channel, the retries and the
//! stop.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use futures::StreamExt;

use super::answer::{Stage, Steering};
use super::control;
use super::stop::StopSignal;
use super::texts;
use super::update;
use crate::config::Config;
use crate::core::state::{
    Command, EndpointState, HasStarted, NodeState, RestartCell, Snapshot, port_sentence,
};
use crate::core::{self, CoreHandle};
use crate::instance;
use crate::machine::{self, Outside, StartUpdate, USUAL_PORTS};
use crate::network;
use crate::proxy::Gate;
use crate::settings_folder as folder;
use crate::update::replace::Place;
use crate::update::Version;

/// How long the server runs before an update is confirmed.
pub(super) const CONFIRM_WITHIN: Duration = Duration::from_secs(60);

/// How long the log thread has to finish after the core ends.
const LOGGER_WAIT: Duration = Duration::from_secs(2);

/// How often the LAN is tried again when it is asked for but closed.
///
/// On Linux the wide listener cannot be opened beside 127.0.0.1, so each try has to close the
/// loopback listener for a moment. It is tried every five minutes instead of every 30 seconds.
#[cfg(not(windows))]
const LAN_RETRY: Duration = Duration::from_secs(300);
/// On Windows the wide listener comes beside 127.0.0.1 without closing it.
#[cfg(windows)]
const LAN_RETRY: Duration = Duration::from_secs(30);

/// How long a stop waits for answers in progress, and how often the others are tried.
#[derive(Clone, Copy)]
pub struct Rhythm {
    pub stop_wait: Duration,
    pub endpoint_every: Duration,
    pub lan_every: Duration,
    pub node_every: Duration,
}

impl Rhythm {
    pub const REAL: Rhythm = Rhythm {
        stop_wait: Duration::from_secs(120),
        endpoint_every: Duration::from_secs(30),
        lan_every: LAN_RETRY,
        node_every: Duration::from_secs(60),
    };
}

/// How the server ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Well,
    Failed,
    HandOver,
}

/// The retries that keep the server useful when the port or the node is not ready.
pub struct Retries {
    endpoint: Option<Instant>,
    lan: Option<Instant>,
    node: Option<Instant>,
}

impl Retries {
    pub fn new(_now: Instant, _rhythm: &Rhythm) -> Self {
        Self { endpoint: None, lan: None, node: None }
    }

    /// The commands that are due now, if their reason is still there in the snapshot. A trouble
    /// seen for the first time is tried one interval later; one that was tried is tried again one
    /// interval after that try.
    pub fn due(&mut self, snapshot: &Snapshot, now: Instant, rhythm: &Rhythm) -> Vec<Command> {
        let mut commands = Vec::new();
        if endpoint_trouble(snapshot) {
            let due = match self.endpoint {
                Some(due) => due,
                None => {
                    let due = now + rhythm.endpoint_every;
                    self.endpoint = Some(due);
                    due
                }
            };
            if now >= due {
                commands.push(Command::SaveSettings(snapshot.settings.clone()));
                self.endpoint = Some(now + rhythm.endpoint_every);
            }
        } else {
            self.endpoint = None;
        }
        if lan_trouble(snapshot) {
            let due = match self.lan {
                Some(due) => due,
                None => {
                    let due = now + rhythm.lan_every;
                    self.lan = Some(due);
                    due
                }
            };
            if now >= due {
                commands.push(Command::SetLan(true));
                self.lan = Some(now + rhythm.lan_every);
            }
        } else {
            self.lan = None;
        }
        if node_trouble(snapshot) {
            let due = match self.node {
                Some(due) => due,
                None => {
                    let due = now + rhythm.node_every;
                    self.node = Some(due);
                    due
                }
            };
            if now >= due {
                commands.push(Command::RetryNetwork);
                self.node = Some(now + rhythm.node_every);
            }
        } else {
            self.node = None;
        }
        commands
    }

    /// One retry has just been tried: the next is one interval after this try.
    pub fn tried(&mut self, command: &Command, now: Instant, rhythm: &Rhythm) {
        match command {
            Command::SaveSettings(_) => self.endpoint = Some(now + rhythm.endpoint_every),
            Command::SetLan(true) => self.lan = Some(now + rhythm.lan_every),
            Command::RetryNetwork => self.node = Some(now + rhythm.node_every),
            _ => {}
        }
    }

    /// When something is due next, if anything is waiting to be tried.
    pub fn next(&self, snapshot: &Snapshot) -> Option<Instant> {
        let mut times = Vec::new();
        if endpoint_trouble(snapshot) {
            if let Some(due) = self.endpoint {
                times.push(due);
            }
        }
        if lan_trouble(snapshot) {
            if let Some(due) = self.lan {
                times.push(due);
            }
        }
        if node_trouble(snapshot) {
            if let Some(due) = self.node {
                times.push(due);
            }
        }
        times.into_iter().min()
    }
}

fn endpoint_trouble(snapshot: &Snapshot) -> bool {
    matches!(snapshot.endpoint, EndpointState::Unavailable { .. })
}

fn lan_trouble(snapshot: &Snapshot) -> bool {
    snapshot.lan.wanted
        && !snapshot.lan.on
        && matches!(snapshot.endpoint, EndpointState::Listening { .. })
}

fn node_trouble(snapshot: &Snapshot) -> bool {
    matches!(snapshot.network.node, NodeState::Failed(_))
}

/// Runs the server until it is stopped.
pub fn run(asked_dir: Option<PathBuf>, place: &Place, stop: StopSignal) -> Ended {
    run_with(update::Source::real(), asked_dir, place, stop)
}

/// Runs the server as a Windows service, with the SID of who installed it for the control channel.
#[cfg(windows)]
pub(super) fn run_as_service(
    asked_dir: Option<PathBuf>,
    place: &Place,
    stop: StopSignal,
    user: Option<String>,
) -> Ended {
    run_service_with(update::Source::real(), asked_dir, place, stop, user)
}

pub(super) fn run_with(
    source: update::Source,
    asked_dir: Option<PathBuf>,
    place: &Place,
    stop: StopSignal,
) -> Ended {
    run_service_with(source, asked_dir, place, stop, None)
}

fn run_service_with(
    source: update::Source,
    asked_dir: Option<PathBuf>,
    place: &Place,
    stop: StopSignal,
    user: Option<String>,
) -> Ended {
    let dir = folder::of(asked_dir, place.program());
    if let Err(why) = folder::prepare(&dir) {
        eprintln!("llm-mesh-server: {why}");
        return Ended::Failed;
    }
    let instance = match instance::start_server(&dir, super::SERVER_WAIT) {
        Ok(instance) => instance,
        Err(holder) => {
            eprintln!("llm-mesh-server: {}", holder.sentence(&dir));
            return Ended::Failed;
        }
    };
    let gate = Gate::default();
    let steering = Steering::new(stop.clone(), gate.clone());
    let (looks, failed) = update::settings(&dir);
    let stage = if update::will_check(looks, &source) {
        "looking for a new version"
    } else {
        "preparing the server"
    };
    steering.set_stage(Stage::Starting(stage));
    let listening = match control::listen(&dir, user.as_deref(), steering.clone()) {
        Ok(listening) => listening,
        Err(e) => {
            eprintln!("llm-mesh-server: cannot listen for commands: {e}");
            return Ended::Failed;
        }
    };
    let _ending = Ending(steering.clone());
    super::log(format_args!(
        "server: version {}, settings in {}",
        Version::running(),
        dir.display()
    ));
    let begun = update::begin(place, &dir);
    if matches!(begun, update::Begin::HandOver) {
        return end_hand_over(&steering, listening, instance, &stop);
    }
    if stop.is_asked() {
        return Ended::Well;
    }
    if let Err(why) = folder::make_ready(&dir) {
        eprintln!("llm-mesh-server: {why}");
        return Ended::Failed;
    }
    let after = match begun {
        update::Begin::HandOver => unreachable!(),
        update::Begin::Go(after) => after,
        update::Begin::Check => match update::look_and_install(
            place, &dir, looks, failed, &stop, &source,
        ) {
            update::Next::HandOver => {
                return end_hand_over(&steering, listening, instance, &stop);
            }
            update::Next::Go(after) => after,
        },
    };
    if stop.is_asked() {
        return Ended::Well;
    }
    let name = computer_name();
    let defaults = Config { display_name: name.clone(), ..Config::defaults() };
    let start_update: Option<StartUpdate> = if update::may_check(&source) {
        let place = place.clone();
        let start: StartUpdate = Box::new(move |sink| {
            crate::update::start(place.clone(), sink, crate::update::Program::Server)
                .map(|control| Arc::new(control) as Arc<dyn crate::update::UpdateControl>)
        });
        Some(start)
    } else {
        None
    };
    let has_started = HasStarted::default();
    let outside = Outside {
        config_dir: dir.clone(),
        settings_fallback: None,
        restart_config_dir: None,
        defaults,
        engine_ports: USUAL_PORTS.into(),
        start_node: Box::new(network::life::on_public_net),
        start_update,
        after,
        restart: RestartCell::default(),
        has_started: has_started.clone(),
        gate: gate.clone(),
        clock: Arc::new(crate::clock::local_time),
    };
    let (core_handle, updates) = machine::start(outside, core::inbox());
    let core = Arc::new(core_handle);
    steering.attach(core.clone());
    let logger = spawn_logger(updates, steering.clone());
    let _ = core.ask(Command::CompleteFirstRun { display_name: name });
    steering.set_stage(Stage::Running);
    let confirmer = Confirm::start(&dir, place, &has_started, CONFIRM_WITHIN);
    let ended = serve(&core, &steering, &stop, &gate, Rhythm::REAL);
    match ended {
        Ended::Well => confirmer.confirm_now(&dir, place, &has_started),
        _ => confirmer.cancel(),
    }
    drop(listening);
    logger.wait(LOGGER_WAIT);
    drop(steering);
    drop(instance);
    ended
}

/// Ends the clients that wait in `stop` however this start ends, after the control channel is open.
struct Ending(Arc<Steering>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.mark_ended();
    }
}

/// Finishes a start that is about to hand over. The clients that wait in `stop` are ended, the
/// control channel and the settings lock are closed, and only then is a late stop looked at.
pub(super) fn end_hand_over(
    steering: &Steering,
    listening: control::Listening,
    instance: instance::Instance,
    stop: &StopSignal,
) -> Ended {
    steering.mark_ended();
    drop(listening);
    drop(instance);
    after_update_ended(stop)
}

/// After the swap or going back: a stop in the meantime ends this copy well, without a hand-over.
pub(super) fn after_update_ended(stop: &StopSignal) -> Ended {
    if stop.is_asked() {
        super::log(format_args!("server: stopped before the hand-over"));
        Ended::Well
    } else {
        Ended::HandOver
    }
}

/// Removes the note of an update once the server has run for a while, or at an orderly stop.
pub(super) struct Confirm {
    done: Arc<AtomicBool>,
    cancel: Option<mpsc::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Confirm {
    pub(super) fn start(dir: &Path, place: &Place, has_started: &HasStarted, within: Duration) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let (cancel, canceled) = mpsc::channel();
        let flag = done.clone();
        let dir = dir.to_path_buf();
        let place = place.clone();
        let has_started = has_started.clone();
        let spawned = thread::Builder::new().name("server-confirm".into()).spawn(move || {
            if !matches!(canceled.recv_timeout(within), Err(RecvTimeoutError::Timeout)) {
                return;
            }
            if flag.swap(true, Ordering::SeqCst) {
                return;
            }
            update::confirm(&dir, &place);
            has_started.set();
        });
        match spawned {
            Ok(handle) => Self { done, cancel: Some(cancel), handle: Some(handle) },
            Err(error) => {
                super::log(format_args!("server: cannot start the timer that confirms the update: {error}"));
                Self { done, cancel: None, handle: None }
            }
        }
    }

    pub(super) fn confirm_now(mut self, dir: &Path, place: &Place, has_started: &HasStarted) {
        if !self.done.swap(true, Ordering::SeqCst) {
            update::confirm(dir, place);
            has_started.set();
        }
        self.finish();
    }

    pub(super) fn cancel(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        self.cancel.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Serves commands and keeps the endpoint, the LAN and the node tried until the stop.
pub fn serve(
    core: &Arc<CoreHandle>,
    steering: &Arc<Steering>,
    stop: &StopSignal,
    gate: &Gate,
    rhythm: Rhythm,
) -> Ended {
    let mut retries = Retries::new(Instant::now(), &rhythm);
    loop {
        let since = steering.wake_now();
        if steering.core_ended() {
            steering.set_stage(Stage::Stopping);
            super::log(format_args!("server: the core ended by itself"));
            steering.mark_ended();
            return Ended::Failed;
        }
        if stop.is_asked() {
            break;
        }
        let snapshot = core.latest();
        let now = Instant::now();
        let due = retries.due(&snapshot, now, &rhythm);
        if !due.is_empty() {
            let _held = steering.change_lock();
            if stop.is_asked() {
                continue;
            }
            if steering.core_ended() {
                continue;
            }
            let fresh = core.latest();
            for command in due {
                match &command {
                    Command::SaveSettings(_) => {
                        if matches!(fresh.endpoint, EndpointState::Unavailable { .. }) {
                            let _ = core.ask(Command::SaveSettings(fresh.settings.clone()));
                            retries.tried(&command, Instant::now(), &rhythm);
                        }
                    }
                    Command::SetLan(true) => {
                        if fresh.lan.wanted
                            && !fresh.lan.on
                            && matches!(fresh.endpoint, EndpointState::Listening { .. })
                        {
                            let _ = core.ask(Command::SetLan(true));
                            retries.tried(&command, Instant::now(), &rhythm);
                        }
                    }
                    Command::RetryNetwork => {
                        if matches!(fresh.network.node, NodeState::Failed(_)) {
                            let _ = core.ask(Command::RetryNetwork);
                            retries.tried(&command, Instant::now(), &rhythm);
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        let wait = match retries.next(&snapshot) {
            Some(at) => Some(at.saturating_duration_since(Instant::now())),
            None => None,
        };
        if wait == Some(Duration::ZERO) {
            continue;
        }
        steering.wait_change(since, wait);
    }
    stop_server(core, steering, stop, gate, rhythm)
}

fn stop_server(
    core: &Arc<CoreHandle>,
    steering: &Arc<Steering>,
    stop: &StopSignal,
    gate: &Gate,
    rhythm: Rhythm,
) -> Ended {
    steering.set_stage(Stage::Stopping);
    super::log(format_args!("server: stopping"));
    let _ = core.ask(Command::FinishUp);
    let deadline = Instant::now() + rhythm.stop_wait;
    let mut core_ended = false;
    let cut_off = loop {
        let left = gate.in_progress();
        if left == 0 || stop.is_asked_again() {
            break left;
        }
        if steering.core_ended() {
            core_ended = true;
            break left;
        }
        let now = Instant::now();
        if now >= deadline {
            break left;
        }
        let pause = (deadline - now).min(Duration::from_millis(50));
        if stop.wait_again(pause) {
            break gate.in_progress();
        }
    };
    let core_ended = core_ended || steering.core_ended();
    if core_ended {
        super::log(format_args!("server: the core ended by itself"));
    }
    core.shutdown();
    if cut_off == 0 {
        super::log(format_args!("server: stopped"));
    } else if cut_off == 1 {
        super::log(format_args!("server: stopped, 1 answer was cut off"));
    } else {
        super::log(format_args!("server: stopped, {cut_off} answers were cut off"));
    }
    steering.mark_ended();
    if core_ended { Ended::Failed } else { Ended::Well }
}

pub(super) struct Logger {
    handle: Option<JoinHandle<()>>,
    done: mpsc::Receiver<()>,
}

impl Logger {
    pub(super) fn wait(mut self, within: Duration) {
        if !matches!(self.done.recv_timeout(within), Err(RecvTimeoutError::Timeout)) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

pub(super) fn spawn_logger(
    mut updates: UnboundedReceiver<Arc<Snapshot>>,
    steering: Arc<Steering>,
) -> Logger {
    let (done_tx, done_rx) = mpsc::channel();
    let thread_done = done_tx.clone();
    let spawned = thread::Builder::new().name("server-log".into()).spawn(move || {
        let mut last_endpoint: Option<EndpointState> = None;
        let mut last_lan: Option<(bool, bool, Option<crate::core::state::LanProblem>)> = None;
        let mut last_node: Option<NodeState> = None;
        let mut last_update: Option<String> = None;
        let mut said_available: Vec<Version> = Vec::new();
        while let Some(snapshot) = futures::executor::block_on(updates.next()) {
            steering.snapshot_seen();
            if last_endpoint.as_ref() != Some(&snapshot.endpoint) {
                let line = match &snapshot.endpoint {
                    EndpointState::Listening { port } => {
                        format!("server: endpoint http://127.0.0.1:{port}/v1")
                    }
                    EndpointState::Unavailable { port, reason } => {
                        format!("server: endpoint closed: {}", port_sentence(*port, *reason))
                    }
                };
                super::log(format_args!("{line}"));
                last_endpoint = Some(snapshot.endpoint.clone());
            }
            let lan = (snapshot.lan.wanted, snapshot.lan.on, snapshot.lan.problem);
            if last_lan != Some(lan) {
                if snapshot.lan.on {
                    super::log(format_args!("server: LAN is open"));
                } else if snapshot.lan.wanted {
                    super::log(format_args!(
                        "server: LAN is asked for, but closed: {}",
                        texts::lan_closed_reason(&snapshot)
                    ));
                } else {
                    super::log(format_args!("server: LAN is off"));
                }
                last_lan = Some(lan);
            }
            if last_node != Some(snapshot.network.node) {
                super::log(format_args!(
                    "{}",
                    texts::node_line(snapshot.network.node, snapshot.network.sharing)
                ));
                last_node = Some(snapshot.network.node);
            }
            let update = snapshot.update.as_ref().and_then(texts::update_text);
            let installable = snapshot.update.as_ref().and_then(texts::installable);
            if update != last_update {
                if let Some(text) = &update {
                    let already_said =
                        installable.is_some_and(|version| said_available.contains(&version));
                    if !already_said {
                        super::log(format_args!("update: {text}"));
                        if let Some(version) = installable {
                            said_available.push(version);
                        }
                    }
                }
                last_update = update;
            }
        }
        steering.snapshots_ended();
        let _ = thread_done.send(());
    });
    match spawned {
        Ok(handle) => Logger { handle: Some(handle), done: done_rx },
        Err(e) => {
            eprintln!("server: cannot start the log: {e}");
            drop(done_tx);
            Logger { handle: None, done: done_rx }
        }
    }
}

/// What the first run is called: this computer's name, else `server`.
pub fn computer_name() -> String {
    choose_name(std::env::var("COMPUTERNAME").ok(), host_name())
}

pub fn choose_name(env: Option<String>, host: Option<String>) -> String {
    let clean = |text: Option<String>| {
        text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())
    };
    clean(env).or_else(|| clean(host)).unwrap_or_else(|| "server".to_owned())
}

fn host_name() -> Option<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{
            ComputerNameNetBIOS, GetComputerNameExW,
        };

        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        // SAFETY: the buffer is writable and `length` is its size in wide characters.
        let made =
            unsafe { GetComputerNameExW(ComputerNameNetBIOS, buffer.as_mut_ptr(), &mut length) };
        if made == 0 {
            None
        } else {
            Some(String::from_utf16_lossy(&buffer[..length as usize]))
        }
    }
    #[cfg(unix)]
    {
        let mut buffer = [0 as libc::c_char; 256];
        // SAFETY: the buffer is writable and its length is given.
        let made = unsafe { libc::gethostname(buffer.as_mut_ptr(), buffer.len()) };
        if made != 0 {
            return None;
        }
        let bytes: Vec<u8> = buffer
            .iter()
            .take_while(|byte| **byte != 0)
            .map(|byte| *byte as u8)
            .collect();
        String::from_utf8(bytes).ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}
