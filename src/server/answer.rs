//! The server's side of a command: the core is asked, and a client gets its words and its code.

use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use mesh_net::NetworkId;

use super::args::Switch;
use super::control::{Answer, Reply, Request, Secret};
use super::stop::{StopSignal, Wake};
use super::texts;
use crate::core::state::{
    Command, EngineError, JoinError, LanProblem, MOST_ENGINES, MOST_NETWORKS, Notice, Settings,
    Snapshot, port_sentence,
};
use crate::core::CoreHandle;
use crate::network::invitation::Hidden;
use crate::proxy::Gate;

/// How long a `stop` command waits for the core to end.
const STOP_ANSWER_WAIT: Duration = Duration::from_secs(140);
/// Said when a command cannot get the change lock before its deadline.
const BUSY: &str = "The server is busy with another command. Try again.";

/// How long the commands wait, and how often they look again while waiting.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// From a request's arrival to its answer.
    pub request: Duration,
    /// How long `create` and `invite` wait for this server's address.
    pub invite: Duration,
    /// How long `engine list` looks for engines.
    pub engine_look: Duration,
    /// How long `engine add` waits for an engine's name to be looked up.
    pub add_engine: Duration,
    /// How long a wait between two looks at a snapshot.
    pub poll: Duration,
}

impl Waits {
    pub const REAL: Waits = Waits {
        request: Duration::from_secs(28),
        invite: Duration::from_secs(20),
        engine_look: Duration::from_secs(3),
        add_engine: Duration::from_secs(5),
        poll: Duration::from_millis(50),
    };
}

/// What stage the server is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Starting(&'static str),
    Running,
    Stopping,
}

/// What the server's commands read and change.
pub struct Steering {
    stage: Mutex<Stage>,
    core: Mutex<Option<Arc<CoreHandle>>>,
    changes: Mutex<()>,
    stop: StopSignal,
    gate: Gate,
    ended: (Mutex<bool>, Condvar),
    waits: Waits,
    wake: Arc<Wake>,
    core_ended: AtomicBool,
}

impl Steering {
    pub fn new(stop: StopSignal, gate: Gate) -> Arc<Self> {
        Self::with_waits(stop, gate, Waits::REAL)
    }

    /// The same, with the times that tests can make short.
    pub fn with_waits(stop: StopSignal, gate: Gate, waits: Waits) -> Arc<Self> {
        let wake = Wake::new();
        stop.register_wake(wake.clone());
        Arc::new(Self {
            stage: Mutex::new(Stage::Starting("preparing the server")),
            core: Mutex::new(None),
            changes: Mutex::new(()),
            stop,
            gate,
            ended: (Mutex::new(false), Condvar::new()),
            waits,
            wake,
            core_ended: AtomicBool::new(false),
        })
    }

    /// A snapshot was published by the core.
    pub(crate) fn snapshot_seen(&self) {
        self.wake.notify();
    }

    /// The core's snapshots ended: its thread has gone.
    pub(crate) fn snapshots_ended(&self) {
        self.core_ended.store(true, Ordering::SeqCst);
        self.wake.notify();
    }

    pub(crate) fn core_ended(&self) -> bool {
        self.core_ended.load(Ordering::SeqCst)
    }

    pub(crate) fn wake_now(&self) -> u64 {
        self.wake.generation()
    }

    pub(crate) fn wait_change(&self, since: u64, within: Option<Duration>) -> u64 {
        self.wake.wait(since, within)
    }

    pub fn attach(&self, core: Arc<CoreHandle>) {
        *self.core.lock().unwrap_or_else(|e| e.into_inner()) = Some(core);
    }

    pub fn set_stage(&self, stage: Stage) {
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = stage;
    }

    pub fn stage(&self) -> Stage {
        *self.stage.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wakes the clients that wait in `stop`.
    pub fn mark_ended(&self) {
        let (done, changed) = &self.ended;
        *done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        changed.notify_all();
    }

    /// The lock that holds one change at a time. `status` and `stop` do not take it.
    pub fn change_lock(&self) -> MutexGuard<'_, ()> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the change lock, or gives up at `deadline`.
    fn lock_until(&self, deadline: Instant) -> Option<MutexGuard<'_, ()>> {
        loop {
            match self.changes.try_lock() {
                Ok(guard) => return (Instant::now() < deadline).then_some(guard),
                Err(TryLockError::Poisoned(poison)) => {
                    let guard = poison.into_inner();
                    return (Instant::now() < deadline).then_some(guard);
                }
                Err(TryLockError::WouldBlock) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return None;
                    }
                    thread::sleep(left.min(self.waits.poll));
                }
            }
        }
    }

    fn wait_ended(&self, within: Duration) -> bool {
        let until = Instant::now() + within;
        let (done, changed) = &self.ended;
        let mut ended = done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if *ended {
                return true;
            }
            let now = Instant::now();
            if now >= until {
                return false;
            }
            let (next, _) = changed
                .wait_timeout(ended, until - now)
                .unwrap_or_else(|e| e.into_inner());
            ended = next;
        }
    }

    fn core(&self) -> Option<Arc<CoreHandle>> {
        self.core.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn latest(&self) -> Option<Arc<Snapshot>> {
        self.core().map(|core| core.latest())
    }

    fn stop_reply(&self) -> Reply {
        self.stop.ask();
        if self.wait_ended(STOP_ANSWER_WAIT) {
            ok(String::new())
        } else {
            failed("The server did not stop in time.")
        }
    }

    /// Runs a request that changes something, one at a time, within its deadline.
    fn change(&self, request: Request, deadline: Instant) -> Reply {
        let Some(core) = self.core() else {
            return failed("The server is stopping.");
        };
        match self.stage() {
            Stage::Starting(_) => return failed("The server is still starting. Try again in a moment."),
            Stage::Stopping => return failed("The server is stopping."),
            Stage::Running => {}
        }
        let Some(_held) = self.lock_until(deadline) else {
            return failed(BUSY);
        };
        match self.stage() {
            Stage::Running => handle_change(self, &core, request, deadline),
            Stage::Starting(_) => failed("The server is still starting. Try again in a moment."),
            Stage::Stopping => failed("The server is stopping."),
        }
    }
}

impl Answer for Steering {
    fn answer(&self, request: Request) -> Reply {
        let deadline = Instant::now() + self.waits.request;
        match self.stage() {
            Stage::Starting(what) => match request {
                Request::Status => ok(format!("Starting: {what}")),
                Request::Stop => self.stop_reply(),
                _ => failed("The server is still starting. Try again in a moment."),
            },
            Stage::Stopping => match request {
                Request::Status => {
                    let left = self.gate.in_progress();
                    let word = if left == 1 { "request" } else { "requests" };
                    ok(format!("Stopping: {left} {word} left"))
                }
                Request::Stop => self.stop_reply(),
                _ => failed("The server is stopping."),
            },
            Stage::Running => match request {
                Request::Status => match self.latest() {
                    Some(snapshot) => ok(texts::status(&snapshot)),
                    None => failed("The server is not running."),
                },
                Request::Stop => self.stop_reply(),
                Request::Networks => match self.latest() {
                    Some(snapshot) => ok(texts::networks(&snapshot)),
                    None => failed("The server is not running."),
                },
                request => self.change(request, deadline),
            },
        }
    }
}

fn handle_change(
    steer: &Steering,
    core: &Arc<CoreHandle>,
    request: Request,
    deadline: Instant,
) -> Reply {
    match request {
        Request::Status | Request::Stop | Request::Networks => {
            unreachable!("not a change")
        }
        Request::Create { name } => {
            let command = Command::CreateNetwork { name: Hidden::new(name.reveal()) };
            let snapshot = core.ask(command);
            if let Some(error) = &snapshot.network.join_error {
                return failed(join_sentence(error));
            }
            if let Some(why) = networks_not_saved(&snapshot) {
                return failed(why);
            }
            let Some(invitation) = snapshot.network.invitation.as_ref() else {
                return failed("The invitation could not be opened.");
            };
            let id = invitation.id;
            invitation_reply(steer, core, snapshot, id, deadline)
        }
        Request::Join { name, text } => {
            let name = name.unwrap_or_else(|| Secret::new(""));
            let command = Command::JoinNetwork {
                name: Hidden::new(name.reveal()),
                text: Hidden::new(text.reveal()),
            };
            let snapshot = core.ask(command);
            if let Some(error) = &snapshot.network.join_error {
                return failed(join_sentence(error));
            }
            if let Some(why) = networks_not_saved(&snapshot) {
                return failed(why);
            }
            ok(String::new())
        }
        Request::Leave { name } => {
            let snapshot = core.latest();
            let id = match resolve_network(&snapshot, name.reveal()) {
                Ok(id) => id,
                Err(why) => return failed(why),
            };
            let snapshot = core.ask(Command::LeaveNetwork { id });
            if let Some(error) = &snapshot.network.join_error {
                return failed(join_sentence(error));
            }
            if let Some(why) = networks_not_saved(&snapshot) {
                return failed(why);
            }
            ok(String::new())
        }
        Request::Invite { name } => {
            let snapshot = core.latest();
            let id = match resolve_network(&snapshot, name.reveal()) {
                Ok(id) => id,
                Err(why) => return failed(why),
            };
            let snapshot = core.ask(Command::ShowInvitation { id });
            if snapshot.network.invitation.as_ref().is_none_or(|open| open.id != id) {
                return failed("The invitation could not be opened.");
            }
            invitation_reply(steer, core, snapshot, id, deadline)
        }
        Request::Engines => {
            let _ = core.ask(Command::ShowEngines(true));
            let until = deadline.min(Instant::now() + steer.waits.engine_look);
            while !steer.stop.is_asked() {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() || steer.stop.wait(left) {
                    break;
                }
            }
            let snapshot = core.ask(Command::ShowEngines(false));
            ok(texts::engines(&snapshot))
        }
        Request::AddEngine { address, key } => {
            let command = Command::AddEngine {
                address: Hidden::new(address.reveal()),
                key: Hidden::new(key.as_ref().map(Secret::reveal).unwrap_or("")),
            };
            let mut snapshot = core.ask(command);
            let until = deadline.min(Instant::now() + steer.waits.add_engine);
            while snapshot.adding_engine && !steer.stop.is_asked() {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() || steer.stop.wait(left.min(steer.waits.poll)) {
                    break;
                }
                snapshot = core.latest();
            }
            if snapshot.adding_engine {
                let _ = core.ask(Command::CancelAddingEngine);
                return failed("The engine's name could not be looked up in time.");
            }
            if let Some(error) = snapshot.engine_error {
                return failed(engine_sentence(error));
            }
            if let Some(why) = engine_keys_not_saved(&snapshot) {
                return failed(why);
            }
            ok(String::new())
        }
        Request::RemoveEngine { address } => {
            let snapshot = core.latest();
            let Some(engine) = snapshot.engines.iter().find(|one| one.address == address.reveal())
            else {
                return failed("No engine uses that address.");
            };
            let id = engine.id;
            let snapshot = core.ask(Command::RemoveEngine { id });
            if let Some(why) = engine_keys_not_saved(&snapshot) {
                return failed(why);
            }
            ok(String::new())
        }
        Request::EngineKey { address, key } => {
            let snapshot = core.latest();
            let Some(engine) = snapshot.engines.iter().find(|one| one.address == address.reveal())
            else {
                return failed("No engine uses that address.");
            };
            let id = engine.id;
            let command = Command::SetEngineKey {
                id,
                key: Hidden::new(key.as_ref().map(Secret::reveal).unwrap_or("")),
            };
            let snapshot = core.ask(command);
            if let Some(error) = snapshot.engine_error {
                return failed(engine_sentence(error));
            }
            if let Some(why) = engine_keys_not_saved(&snapshot) {
                return failed(why);
            }
            ok(String::new())
        }
        Request::SetName(name) => {
            let mut settings: Settings = core.latest().settings.clone();
            settings.display_name = name.reveal().to_owned();
            save_settings(core, settings)
        }
        Request::SetPort(port) => {
            let mut settings: Settings = core.latest().settings.clone();
            settings.port = port;
            let reply = save_settings(core, settings);
            if reply.code != 0 {
                return reply;
            }
            let snapshot = core.latest();
            if snapshot.lan.wanted && !snapshot.lan.on {
                let reason = texts::lan_closed_reason(&snapshot);
                let reason = reason.trim_end_matches('.');
                return Reply {
                    code: 0,
                    out: String::new(),
                    err: ended(format!("The LAN is closed: {reason}. It is tried again.")),
                };
            }
            reply
        }
        Request::SetSwitch(switch, on) => match switch {
            Switch::Sharing => {
                let snapshot = core.ask(Command::SetSharing(on));
                if let Some(why) = settings_not_saved(&snapshot) {
                    return failed(why);
                }
                ok(String::new())
            }
            Switch::RouterPort => {
                let mut settings = core.latest().settings.clone();
                settings.port_mapping = on;
                save_settings(core, settings)
            }
            Switch::Overflow => {
                let mut settings = core.latest().settings.clone();
                settings.overflow = on;
                save_settings(core, settings)
            }
            Switch::Updates => {
                let mut settings = core.latest().settings.clone();
                settings.look_for_updates = on;
                save_settings(core, settings)
            }
        },
        Request::Lan(true) => {
            let snapshot = core.ask(Command::SetLan(true));
            if !snapshot.lan.on {
                if let Some(problem) = snapshot.lan.problem {
                    return failed(lan_sentence(&snapshot, problem));
                }
                if let Some(why) = settings_not_saved(&snapshot) {
                    return failed(why);
                }
                return failed("The LAN could not be opened.");
            }
            if let Some(why) = settings_not_saved(&snapshot) {
                return failed(why);
            }
            let Some(key) = snapshot.lan.key.as_ref() else {
                return failed("The LAN key is not there.");
            };
            let port = snapshot.settings.port;
            let out = format!(
                "{}\n{}\nThe computer's firewall may have to let port {port} in.",
                lan_address(port),
                key.reveal(),
            );
            ok(out)
        }
        Request::Lan(false) => {
            let snapshot = core.ask(Command::SetLan(false));
            if let Some(why) = settings_not_saved(&snapshot) {
                return failed(why);
            }
            ok(String::new())
        }
        Request::LanKey => match core.latest().lan.key.as_ref() {
            Some(key) => ok(key.reveal().to_owned()),
            None => failed("There is no LAN key yet. Run `lan on`."),
        },
        Request::NewLanKey => {
            let snapshot = core.ask(Command::NewLanKey);
            if snapshot.lan.problem == Some(LanProblem::KeyNotSaved) {
                return failed(lan_sentence(&snapshot, LanProblem::KeyNotSaved));
            }
            match snapshot.lan.key.as_ref() {
                Some(key) => ok(key.reveal().to_owned()),
                None => failed("There is no LAN key yet. Run `lan on`."),
            }
        }
    }
}

fn save_settings(core: &CoreHandle, settings: Settings) -> Reply {
    let snapshot = core.ask(Command::SaveSettings(settings));
    if let Some(error) = &snapshot.settings_error {
        return failed(error.message.clone());
    }
    if let Some(why) = settings_not_saved(&snapshot) {
        return failed(why);
    }
    ok(String::new())
}

fn invitation_reply(
    steer: &Steering,
    core: &CoreHandle,
    snapshot: Arc<Snapshot>,
    invited: NetworkId,
    deadline: Instant,
) -> Reply {
    let until = deadline.min(Instant::now() + steer.waits.invite);
    let mut latest = snapshot;
    let (text, warning) = loop {
        match latest.network.invitation.as_ref().filter(|open| open.id == invited) {
            Some(invitation) if invitation.way.is_some() => {
                break (invitation.text.reveal().to_owned(), None);
            }
            Some(invitation) if Instant::now() >= until => {
                break (
                    invitation.text.reveal().to_owned(),
                    Some(
                        "The invitation works, but it does not say where this server is. \
                         `network invite` gives a better one later."
                            .to_owned(),
                    ),
                );
            }
            Some(_) => {}
            None => {
                let _ = core.ask(Command::CloseInvitation);
                return failed("The invitation could not be opened.");
            }
        }
        if steer.stop.is_asked() {
            let _ = core.ask(Command::CloseInvitation);
            return failed("The server is stopping.");
        }
        let left = until.saturating_duration_since(Instant::now());
        let pause = left.min(steer.waits.poll);
        if !pause.is_zero() && steer.stop.wait(pause) {
            continue;
        }
        latest = core.latest();
    };
    let _ = core.ask(Command::CloseInvitation);
    match warning {
        Some(warning) => Reply { code: 0, out: ended(text), err: ended(warning) },
        None => ok(text),
    }
}

fn resolve_network(snapshot: &Snapshot, typed: &str) -> Result<NetworkId, String> {
    let networks = &snapshot.network.networks;
    let typed = typed.trim();
    if let Some(number) = typed.strip_prefix('#') {
        let Ok(at) = number.parse::<usize>() else {
            return Err("There is no network with that number.".to_owned());
        };
        return networks
            .get(at.wrapping_sub(1))
            .filter(|_| at > 0)
            .map(|network| network.id)
            .ok_or_else(|| "There is no network with that number.".to_owned());
    }
    let mut found = networks.iter().filter(|network| network.name == typed);
    let Some(first) = found.next() else {
        return Err("There is no network with that name.".to_owned());
    };
    if found.next().is_some() {
        return Err(
            "There is more than one network with that name. Use its number from `network list`."
                .to_owned(),
        );
    }
    Ok(first.id)
}

fn join_sentence(error: &JoinError) -> String {
    match error {
        JoinError::Name(reason) => (*reason).to_owned(),
        JoinError::Code(reason) => reason.clone(),
        JoinError::TooMany => format!(
            "This machine is in {MOST_NETWORKS} networks, the most it can be in. Leave one first."
        ),
        JoinError::InUse => "Another copy of this app is using your networks.".to_owned(),
    }
}

fn engine_sentence(error: EngineError) -> String {
    match error {
        EngineError::NotAnAddress => "That isn't an address".to_owned(),
        EngineError::NotAtHome => {
            "Only engines on this computer or your home network".to_owned()
        }
        EngineError::OwnAddress => "That is this server's own address".to_owned(),
        EngineError::AlreadyUsed => "This engine is already in the list".to_owned(),
        EngineError::TooMany => format!("You can use up to {MOST_ENGINES} engines"),
        EngineError::NotAKey => "That can't be a key".to_owned(),
    }
}

fn lan_sentence(snapshot: &Snapshot, problem: LanProblem) -> String {
    match problem {
        LanProblem::Port(reason) => port_sentence(snapshot.settings.port, reason),
        LanProblem::KeyNotSaved => "The LAN key could not be saved.".to_owned(),
    }
}

fn settings_not_saved(snapshot: &Snapshot) -> Option<String> {
    snapshot.notices.iter().find_map(|notice| match notice {
        Notice::SettingsNotSaved { path } => {
            Some(format!("Settings could not be saved to {}.", path.display()))
        }
        _ => None,
    })
}

fn networks_not_saved(snapshot: &Snapshot) -> Option<String> {
    snapshot.notices.iter().find_map(|notice| match notice {
        Notice::NetworksNotSaved { path } => {
            Some(format!("Your networks could not be saved to {}.", path.display()))
        }
        _ => None,
    })
}

fn engine_keys_not_saved(snapshot: &Snapshot) -> Option<String> {
    snapshot
        .notices
        .iter()
        .find(|notice| matches!(notice, Notice::EngineKeysNotSaved))
        .map(|_| "Your engine keys could not be saved.".to_owned())
}

fn lan_address(port: u16) -> String {
    let ip = UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("192.0.2.1:80")?;
            socket.local_addr().map(|address| address.ip())
        })
        .ok();
    lan_address_for(ip, port)
}

pub(super) fn lan_address_for(ip: Option<IpAddr>, port: u16) -> String {
    match ip {
        Some(ip) if !ip.is_loopback() && !ip.is_unspecified() => format!("http://{ip}:{port}/v1"),
        _ => format!(
            "This computer's address on the LAN is not known now; the port is {port}."
        ),
    }
}

fn ended(text: String) -> String {
    if text.is_empty() || text.ends_with('\n') {
        text
    } else {
        format!("{text}\n")
    }
}

fn ok(out: impl Into<String>) -> Reply {
    Reply { code: 0, out: ended(out.into()), err: String::new() }
}

fn failed(error: impl Into<String>) -> Reply {
    Reply { code: 1, out: String::new(), err: ended(error.into()) }
}
