//! The core, with an endpoint, a node and a follower that are none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use mesh_net::wire::PeerStatus;
use mesh_net::{InviteCode, NetworkId, Way};

use super::state::*;
use super::updates::Times;
use super::{AtWork, CoreDeps, CoreHandle, Inbox, inbox, spawn};
use crate::config::{Config, Loaded};
use crate::engines::{
    Address, Engine as EngineToFollow, EngineControl, EngineId, Key, Kind, Listed,
    Loaded as ModelLoaded, LookupId,
};
use crate::network::life::{Membership, NodeControl};
use crate::proxy::{
    self, Asker, Endpoint, EventKind, Gate, LanCell, LanOpenFailure, MayLeave, MembersCell,
    Opened, Outcome, OwnStatus, ServedEngine, Server, ServingCell, Sink,
};

mod engines;
mod lan;
mod network;
mod updates;

/// What the core did with the endpoint.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    /// Tried to open the port, whatever came of it.
    Open(u16),
    Serve(u16),
    /// Closed the listener on this port without ever serving on it.
    CloseUnused(u16),
    /// Tried to open the wide listener on this port.
    OpenLan(u16),
    CloseLan,
    Stop,
}

/// An endpoint that opens no port.
#[derive(Default)]
struct FakeEndpoint {
    /// The ports that cannot be opened.
    blocked: Mutex<HashMap<u16, PortProblem>>,
    /// The ports whose LAN listener cannot be opened.
    lan_blocked: Mutex<HashMap<u16, PortProblem>>,
    /// Why putting 127.0.0.1 back fails, if it does.
    loopback_blocked: Mutex<Option<PortProblem>>,
    did: Arc<Mutex<Vec<Did>>>,
    /// Called when the wide listener is tried, before the result is known.
    opening_lan: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl FakeEndpoint {
    fn blocking(port: u16, problem: PortProblem) -> Self {
        let endpoint = Self::default();
        endpoint.block(port, problem);
        endpoint
    }

    fn block(&self, port: u16, problem: PortProblem) {
        self.blocked.lock().unwrap().insert(port, problem);
    }

    fn free(&self, port: u16) {
        self.blocked.lock().unwrap().remove(&port);
    }

    fn block_lan(&self, port: u16, problem: PortProblem) {
        self.lan_blocked.lock().unwrap().insert(port, problem);
    }

    fn free_lan(&self, port: u16) {
        self.lan_blocked.lock().unwrap().remove(&port);
    }

    fn block_loopback(&self, problem: PortProblem) {
        *self.loopback_blocked.lock().unwrap() = Some(problem);
    }

    fn free_loopback(&self) {
        *self.loopback_blocked.lock().unwrap() = None;
    }

    fn when_opening_lan(&self, observer: impl Fn() + Send + Sync + 'static) {
        *self.opening_lan.lock().unwrap() = Some(Box::new(observer));
    }

    fn did(&self) -> Vec<Did> {
        self.did.lock().unwrap().clone()
    }
}

impl Endpoint for FakeEndpoint {
    fn open(&self, port: u16) -> Result<Opened, PortProblem> {
        self.did.lock().unwrap().push(Did::Open(port));
        if let Some(problem) = self.blocked.lock().unwrap().get(&port) {
            return Err(*problem);
        }
        let listener = FakeListener { port, did: self.did.clone(), served: false };
        Ok(Box::new(move || listener.serve()))
    }

    fn open_lan(&self, port: u16) -> Result<(), LanOpenFailure> {
        self.did.lock().unwrap().push(Did::OpenLan(port));
        if let Some(observer) = self.opening_lan.lock().unwrap().as_ref() {
            observer();
        }
        match self.lan_blocked.lock().unwrap().get(&port) {
            Some(problem) => Err(LanOpenFailure {
                lan: *problem,
                loopback: *self.loopback_blocked.lock().unwrap(),
            }),
            None => Ok(()),
        }
    }

    fn close_lan(&self) -> Result<(), PortProblem> {
        self.did.lock().unwrap().push(Did::CloseLan);
        match *self.loopback_blocked.lock().unwrap() {
            Some(problem) => Err(problem),
            None => Ok(()),
        }
    }

    fn stop(&self) {
        self.did.lock().unwrap().push(Did::Stop);
    }
}

struct FakeListener {
    port: u16,
    did: Arc<Mutex<Vec<Did>>>,
    served: bool,
}

impl FakeListener {
    fn serve(mut self) {
        self.served = true;
        self.did.lock().unwrap().push(Did::Serve(self.port));
    }
}

impl Drop for FakeListener {
    fn drop(&mut self) {
        if !self.served {
            self.did.lock().unwrap().push(Did::CloseUnused(self.port));
        }
    }
}

/// What the core asked of the node.
#[derive(Clone, Debug, PartialEq)]
enum Asked {
    /// The networks to be in, in order, and whether to ask the router for a port.
    Run(Vec<NetworkId>, bool),
    Stop,
}

/// A node that is none. The test says what happens to it, through the inbox's sinks.
struct FakeNode {
    asked: Mutex<Vec<Asked>>,
    /// Of the networks that it was last asked to be in.
    inviters: Mutex<Vec<Option<Way>>>,
    /// While a test holds this, stopping the node blocks.
    stop_gate: Mutex<()>,
    /// What `stop` says of whether the node ended in time.
    ends_well: Mutex<bool>,
}

impl Default for FakeNode {
    fn default() -> Self {
        Self {
            asked: Mutex::new(Vec::new()),
            inviters: Mutex::new(Vec::new()),
            stop_gate: Mutex::new(()),
            ends_well: Mutex::new(true),
        }
    }
}

impl FakeNode {
    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}

impl NodeControl for FakeNode {
    fn run(&self, networks: Vec<Membership>, port_mapping: bool) {
        let ids = networks.iter().map(|network| network.code.network_id()).collect();
        self.asked.lock().unwrap().push(Asked::Run(ids, port_mapping));
        *self.inviters.lock().unwrap() = networks.into_iter().map(|one| one.inviter).collect();
    }

    fn stop(&self) -> bool {
        self.asked.lock().unwrap().push(Asked::Stop);
        let _open = self.stop_gate.lock();
        *self.ends_well.lock().unwrap()
    }
}

/// What the core told the follower to do.
#[derive(Clone, Debug, PartialEq)]
enum Order {
    Follow(Vec<EngineToFollow>),
    Trace(LookupId, Address),
    OwnPort(u16),
    Look { always: bool },
    StopLooking,
}

/// A follower that asks nobody. The test says what engines answer, through the inbox's sink.
#[derive(Default)]
struct FakeFollower {
    orders: Mutex<Vec<Order>>,
}

impl FakeFollower {
    /// What came since the last call.
    fn take(&self) -> Vec<Order> {
        std::mem::take(&mut self.orders.lock().unwrap())
    }

    fn note(&self, order: Order) {
        self.orders.lock().unwrap().push(order);
    }
}

impl EngineControl for FakeFollower {
    fn follow(&self, engines: Vec<EngineToFollow>) {
        self.note(Order::Follow(engines));
    }

    fn trace(&self, lookup: LookupId, address: Address) {
        self.note(Order::Trace(lookup, address));
    }

    fn set_own_port(&self, port: u16) {
        self.note(Order::OwnPort(port));
    }

    fn look(&self, always: bool) {
        self.note(Order::Look { always });
    }

    fn stop_looking(&self) {
        self.note(Order::StopLooking);
    }
}

type Updates = UnboundedReceiver<Arc<Snapshot>>;

/// What the clock of every test core says.
const ARRIVAL: TimeOfDay = TimeOfDay { hour: 9, minute: 41, second: 7 };

fn harness(setup: impl FnOnce(&mut CoreDeps, &Path)) -> (CoreHandle, tempfile::TempDir) {
    let (h, temp, _) = harness_in(inbox(), setup);
    (h, temp)
}

/// `harness` on this inbox, for a test that plays the proxy, and with the snapshot channel.
fn harness_in(
    inbox: Inbox,
    setup: impl FnOnce(&mut CoreDeps, &Path),
) -> (CoreHandle, tempfile::TempDir, Updates) {
    harness_in_at(tempfile::tempdir().unwrap(), inbox, setup)
}

/// `harness_in` with a folder that the caller can start another core in.
fn harness_in_at(
    temp: tempfile::TempDir,
    inbox: Inbox,
    setup: impl FnOnce(&mut CoreDeps, &Path),
) -> (CoreHandle, tempfile::TempDir, Updates) {
    let config = Config {
        display_name: "Tester".into(),
        port: 4010,
        sharing: true,
        port_mapping: true,
        overflow: false,
        look_for_updates: true,
        failed_update: None,
        engines: Vec::new(),
        lan: false,
    };
    let mut deps = CoreDeps {
        config_path: config_path(&temp),
        config: Some(config.clone()),
        config_set_aside: None,
        defaults: config,
        endpoint: Arc::new(FakeEndpoint::default()),
        engines: Arc::new(FakeFollower::default()),
        at_work: AtWork::default(),
        keys_path: temp.path().join("engine-keys.json"),
        lan_key_path: temp.path().join("lan-key.json"),
        serving: ServingCell::default(),
        own: OwnStatus::new(PeerStatus {
            name: String::new(),
            sharing: false,
            models: Vec::new(),
            running: 0,
            waiting: 0,
        }),
        gate: Gate::default(),
        lan: LanCell::default(),
        may_leave: MayLeave::default(),
        members: MembersCell::default(),
        networks_path: networks_path(&temp),
        node: Arc::new(FakeNode::default()),
        clock: Arc::new(|| ARRIVAL),
        tick: Duration::from_millis(5),
        shutdown_timeout: Duration::from_secs(5),
        update_control: None,
        restart: RestartCell::default(),
        has_started: HasStarted::default(),
        after: None,
        update_times: Times {
            first_check: Duration::from_secs(3600),
            check_every: Duration::from_secs(3600),
            after_failure: Duration::from_secs(3600),
            wait: Duration::from_secs(3600),
            old_every: Duration::from_secs(3600),
        },
    };
    setup(&mut deps, temp.path());
    let (handle, updates) = spawn(deps, inbox);
    (handle, temp, updates)
}

/// How long a test waits for something that should happen at once: a hang is a failure.
const PATIENCE: Duration = Duration::from_secs(20);

fn wait(h: &CoreHandle, what: &str, f: impl Fn(&Snapshot) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !f(&h.latest()) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}: {:?}", h.latest());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Returns once every command sent so far has been handled, by sending a save that is always
/// rejected. The error stays.
fn settle(h: &CoreHandle) {
    let before = h.latest().rejected_saves;
    let settings = Settings { display_name: String::new(), ..h.latest().settings.clone() };
    h.send(Command::SaveSettings(settings));
    wait(h, "the rejected save", |s| s.rejected_saves > before);
}

/// Returns once the core has handled every message that was on its inbox, and published what
/// came of it. Not for a test that looks at rejected saves: this is one, whose error is cleared.
fn round_trip(h: &CoreHandle) {
    settle(h);
    h.send(Command::ClearSettingsError);
    wait(h, "the error to go", |s| s.settings_error.is_none());
}

fn config_path(temp: &tempfile::TempDir) -> PathBuf {
    temp.path().join("config.json")
}

fn networks_path(temp: &tempfile::TempDir) -> PathBuf {
    temp.path().join("networks.json")
}

/// The config file as it is on the disk.
fn saved_config(temp: &tempfile::TempDir) -> Config {
    match Config::load_from(&config_path(temp)) {
        Loaded::Config(config) => config,
        other => panic!("no config file: {other:?}"),
    }
}

/// The channel keeps every snapshot, so none can be missed.
#[test]
fn no_snapshot_is_published_twice() {
    let (h, _temp, mut updates) = harness_in(inbox(), |_, _| {});
    for port in [5000, 5000, 5001] {
        save_port(&h, port);
        h.send(Command::ShowEngines(true));
        h.send(Command::ClearSettingsError);
    }
    wait(&h, "the last port", |s| s.settings.port == 5001);
    round_trip(&h);
    let seen: Vec<_> = std::iter::from_fn(|| updates.try_recv().ok()).collect();
    assert!(seen.iter().any(|s| s.settings.port == 5000), "the first save is missing");
    assert!(seen.windows(2).all(|two| two[0] != two[1]), "published an unchanged snapshot");
}

/// The proxy reads it before the first snapshot is there, and after each save.
#[test]
fn the_proxy_is_told_whether_requests_may_leave() {
    for at_launch in [false, true] {
        let mut cell = None;
        let (h, temp) = harness(|deps, _| {
            deps.config.as_mut().unwrap().overflow = at_launch;
            cell = Some(deps.may_leave.clone());
        });
        let cell = cell.unwrap();
        assert_eq!((cell.get(), h.latest().settings.overflow), (at_launch, at_launch));
        for overflow in [!at_launch, at_launch] {
            let settings = Settings { overflow, ..h.latest().settings.clone() };
            h.send(Command::SaveSettings(settings));
            round_trip(&h);
            assert_eq!((cell.get(), h.latest().settings.overflow), (overflow, overflow));
            assert_eq!(saved_config(&temp).overflow, overflow);
        }
        // One that is rejected changes nothing.
        let settings =
            Settings { overflow: !at_launch, port: 1, ..h.latest().settings.clone() };
        h.send(Command::SaveSettings(settings));
        wait(&h, "the rejected save", |s| s.settings_error.is_some());
        assert_eq!((cell.get(), saved_config(&temp).overflow), (at_launch, at_launch));
        // What is saved for another reason keeps it.
        h.send(Command::SetSharing(false));
        round_trip(&h);
        let saved = saved_config(&temp);
        assert_eq!((saved.sharing, saved.overflow), (false, at_launch));
    }
}

#[test]
fn a_member_s_help_is_not_asked_for_in_first_run() {
    let mut cell = None;
    let (h, temp) = harness(|deps, _| {
        deps.config = None;
        cell = Some(deps.may_leave.clone());
    });
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    round_trip(&h);
    assert!(!cell.unwrap().get() && !saved_config(&temp).overflow);
}

#[test]
fn first_run_completes_and_writes_the_config() {
    let (h, temp) = harness(|deps, _| deps.config = None);
    assert!(h.latest().first_run);
    assert_eq!(h.latest().settings.display_name, "Tester"); // from the defaults
    h.send(Command::CompleteFirstRun { display_name: "  Ada ".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    assert_eq!(h.latest().settings.display_name, "Ada");
    let saved = saved_config(&temp);
    assert_eq!((saved.display_name.as_str(), saved.port), ("Ada", 4010));

    let (h, temp) = harness(|deps, _| deps.config = None);
    h.send(Command::CompleteFirstRun { display_name: "   ".into() });
    settle(&h);
    assert!(h.latest().first_run);
    assert!(!config_path(&temp).exists());
}

#[test]
fn a_failed_write_shows_a_notice_until_a_write_succeeds() {
    let (h, temp) = harness(|deps, temp| {
        // A file where the config folder should be makes every save fail.
        std::fs::write(temp.join("blocked"), b"").unwrap();
        deps.config_path = temp.join("blocked/config.json");
        deps.config = None;
    });
    let blocked = temp.path().join("blocked");
    let not_saved = [Notice::SettingsNotSaved { path: blocked.join("config.json") }];
    assert_eq!(h.latest().notices, []);
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    assert_eq!(h.latest().notices, not_saved, "after first run");

    std::fs::remove_file(&blocked).unwrap();
    h.send(Command::SetSharing(false));
    wait(&h, "a successful write", |s| s.notices.is_empty());
    assert!(!h.latest().network.sharing);

    std::fs::remove_dir_all(&blocked).unwrap();
    std::fs::write(&blocked, b"").unwrap();
    h.send(Command::SaveSettings(Settings { port: 5000, ..h.latest().settings.clone() }));
    wait(&h, "the save", |s| s.settings.port == 5000);
    assert_eq!(h.latest().notices, not_saved, "after a save");
    settle(&h);
    assert_eq!(h.latest().notices, not_saved, "a rejected save writes nothing");
}

#[test]
fn a_set_aside_file_is_noticed_during_first_run_and_after() {
    let (h, _temp) = harness(|deps, _| {
        deps.config = None;
        deps.config_set_aside = Some("config.json.bad".into());
    });
    let set_aside = [Notice::SettingsSetAside { kept_as: "config.json.bad".into() }];
    assert_eq!((h.latest().first_run, h.latest().notices.as_slice()), (true, &set_aside[..]));
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    assert_eq!(h.latest().notices, set_aside);
    settle(&h);
    assert_eq!(h.latest().notices, set_aside);
}

/// Puts an unusable settings file in the folder that could not be renamed at launch.
fn leave_unusable(deps: &mut CoreDeps, _: &Path) {
    std::fs::write(&deps.config_path, "{ not json").unwrap();
    deps.config = None;
    deps.config_set_aside = Some(deps.config_path.clone());
}

#[test]
fn saving_the_same_settings_again_writes_no_config() {
    let (h, temp) = harness(|_, _| {});
    round_trip(&h);
    let path = config_path(&temp);
    if path.exists() {
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::create_dir(&path).unwrap();
    h.send(Command::SaveSettings(h.latest().settings.clone()));
    round_trip(&h);
    assert!(h.latest().notices.is_empty(), "the unchanged config was written again");
}

#[test]
fn an_unusable_file_that_was_not_moved_at_launch_is_moved_before_a_write() {
    let (h, temp) = harness(leave_unusable);
    let (path, kept_as) = (config_path(&temp), temp.path().join("config.json.bad"));
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    assert_eq!(std::fs::read_to_string(&kept_as).unwrap(), "{ not json");
    assert!(matches!(Config::load_from(&path), Loaded::Config(c) if c.display_name == "Ada"));
    assert_eq!(h.latest().notices, [Notice::SettingsSetAside { kept_as: kept_as.clone() }]);

    h.send(Command::SetSharing(false));
    wait(&h, "a second write", |s| !s.network.sharing);
    assert_eq!(std::fs::read_to_string(&kept_as).unwrap(), "{ not json");
    assert!(!temp.path().join("config.json.bad2").exists(), "only the unusable one is moved");
}

#[test]
fn an_unusable_file_that_is_gone_is_no_longer_said_to_be_kept() {
    let (h, temp) = harness(leave_unusable);
    std::fs::remove_file(config_path(&temp)).unwrap();
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    assert_eq!(h.latest().notices, []);
    assert!(matches!(Config::load_from(&config_path(&temp)), Loaded::Config(_)));
}

#[cfg(windows)]
#[test]
fn an_unusable_file_that_cannot_be_moved_is_not_written_over() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ_AND_WRITE: u32 = 3;
    let (h, temp) = harness(leave_unusable);
    let path = config_path(&temp);
    let mut options = std::fs::File::options();
    let held = options.read(true).share_mode(FILE_SHARE_READ_AND_WRITE).open(&path).unwrap();
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    let notices = [
        Notice::SettingsNotSaved { path: path.clone() },
        Notice::SettingsSetAside { kept_as: path.clone() },
    ];
    assert_eq!(h.latest().notices, notices);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");

    drop(held);
    h.send(Command::SetSharing(false));
    wait(&h, "a write that succeeds", |s| s.notices.len() == 1);
    let kept_as = temp.path().join("config.json.bad");
    assert_eq!(std::fs::read_to_string(&kept_as).unwrap(), "{ not json");
    assert_eq!(h.latest().notices, [Notice::SettingsSetAside { kept_as }]);
    assert!(matches!(Config::load_from(&path), Loaded::Config(c) if !c.sharing));
}

#[test]
fn save_settings_rejects_each_bad_field_with_its_message() {
    let (h, temp) = harness(|_, _| {});
    let good = h.latest().settings.clone();
    let rejects = |settings: Settings, field: SettingsField, message: &str| {
        h.send(Command::SaveSettings(settings));
        let error = Some(SettingsError { field, message: message.into() });
        wait(&h, message, |s| s.settings_error == error);
        assert_eq!(h.latest().settings, good);
    };
    rejects(
        Settings { display_name: "  ".into(), ..good.clone() },
        SettingsField::DisplayName,
        "Enter a display name",
    );
    rejects(
        Settings { port: 1023, ..good.clone() },
        SettingsField::Port,
        "Enter a port between 1024 and 65535",
    );
    assert!(!config_path(&temp).exists(), "a rejected save must not reach the disk");
}

fn listening(port: u16) -> EndpointState {
    EndpointState::Listening { port }
}

fn port_refused(message: &str) -> Option<SettingsError> {
    Some(SettingsError { field: SettingsField::Port, message: message.into() })
}

/// `harness` on this endpoint.
fn harness_on(
    endpoint: FakeEndpoint,
    setup: impl FnOnce(&mut CoreDeps, &Path),
) -> (CoreHandle, Arc<FakeEndpoint>, tempfile::TempDir) {
    let endpoint = Arc::new(endpoint);
    let (h, temp) = harness(|deps, temp| {
        deps.endpoint = endpoint.clone();
        setup(deps, temp);
    });
    (h, endpoint, temp)
}

fn save_port(h: &CoreHandle, port: u16) {
    h.send(Command::SaveSettings(Settings { port, ..h.latest().settings.clone() }));
}

#[test]
fn the_saved_port_is_opened_at_launch() {
    let (h, e, _temp) = harness_on(FakeEndpoint::default(), |deps, _| {
        deps.config.as_mut().unwrap().port = 4321;
    });
    assert_eq!(h.latest().endpoint, listening(4321));
    assert_eq!(e.did(), [Did::Open(4321), Did::Serve(4321)]);
}

#[test]
fn a_port_that_cannot_be_opened_is_reported_with_its_reason() {
    for reason in [PortProblem::InUse, PortProblem::NotAllowed, PortProblem::Other] {
        let endpoint = FakeEndpoint::blocking(4010, reason);
        let (h, e, _temp) = harness_on(endpoint, |_, _| {});
        assert_eq!(h.latest().endpoint, EndpointState::Unavailable { port: 4010, reason });
        assert_eq!(e.did(), [Did::Open(4010)]);
    }
}

#[test]
fn first_run_opens_the_default_port() {
    let (h, e, _temp) = harness_on(FakeEndpoint::default(), |deps, _| {
        deps.config = None;
        deps.defaults.port = 4444;
    });
    assert_eq!(h.latest().endpoint, listening(4444));
    assert_eq!(e.did(), [Did::Open(4444), Did::Serve(4444)]);
}

#[test]
fn a_new_port_serves_as_soon_as_it_is_saved() {
    let (h, e, temp) = harness_on(FakeEndpoint::default(), |_, _| {});
    save_port(&h, 5000);
    wait(&h, "the new port", |s| s.settings.port == 5000);
    assert_eq!(h.latest().endpoint, listening(5000));
    assert_eq!(saved_config(&temp).port, 5000);
    assert_eq!(e.did()[2..], [Did::Open(5000), Did::Serve(5000)]);

    save_port(&h, 4010);
    wait(&h, "the first port", |s| s.settings.port == 4010);
    assert_eq!(h.latest().endpoint, listening(4010));
    assert_eq!(e.did()[4..], [Did::Open(4010), Did::Serve(4010)]);
}

#[test]
fn a_port_that_cannot_be_opened_rejects_the_save() {
    let endpoint = FakeEndpoint::blocking(5000, PortProblem::InUse);
    let (h, e, temp) = harness_on(endpoint, |_, _| {});
    let before = h.latest().settings.clone();
    for (reason, message) in [
        (PortProblem::InUse, "Port 5000 is in use"),
        (PortProblem::NotAllowed, "Port 5000 can't be opened here"),
        (PortProblem::Other, "Port 5000 can't be opened"),
    ] {
        e.block(5000, reason);
        h.send(Command::SaveSettings(Settings {
            display_name: "Bea".into(),
            port: 5000,
            ..before.clone()
        }));
        wait(&h, message, |s| s.settings_error == port_refused(message));
        assert_eq!(h.latest().settings, before);
        assert_eq!(h.latest().endpoint, listening(4010));
    }
    assert!(!config_path(&temp).exists(), "a rejected save must not reach the disk");
    assert!(!e.did().contains(&Did::Serve(5000)));
}

#[test]
fn another_blocked_port_rejects_the_save_while_there_is_no_endpoint() {
    let endpoint = FakeEndpoint::blocking(4010, PortProblem::InUse);
    let (h, e, _temp) = harness_on(endpoint, |_, _| {});
    e.block(5000, PortProblem::NotAllowed);
    save_port(&h, 5000);
    let refused = port_refused("Port 5000 can't be opened here");
    wait(&h, "the refusal", |s| s.settings_error == refused);
    assert_eq!(h.latest().settings.port, 4010);
    let unchanged = EndpointState::Unavailable { port: 4010, reason: PortProblem::InUse };
    assert_eq!(h.latest().endpoint, unchanged);

    e.free(5000);
    save_port(&h, 5000);
    wait(&h, "the new port", |s| s.endpoint == listening(5000));
    assert_eq!(h.latest().settings_error, None);
}

#[test]
fn saving_the_same_port_opens_nothing() {
    let (h, e, _temp) = harness_on(FakeEndpoint::default(), |_, _| {});
    let settings = Settings { display_name: "Bea".into(), ..h.latest().settings.clone() };
    h.send(Command::SaveSettings(settings));
    wait(&h, "the save", |s| s.settings.display_name == "Bea");
    assert_eq!(e.did(), [Did::Open(4010), Did::Serve(4010)]);
    assert_eq!(h.latest().endpoint, listening(4010));
}

#[test]
fn a_save_tries_a_blocked_port_again() {
    let endpoint = FakeEndpoint::blocking(4010, PortProblem::InUse);
    let (h, e, _temp) = harness_on(endpoint, |_, _| {});
    e.free(4010);
    h.send(Command::SaveSettings(h.latest().settings.clone()));
    wait(&h, "the endpoint", |s| s.endpoint == listening(4010));
    assert_eq!(e.did(), [Did::Open(4010), Did::Open(4010), Did::Serve(4010)]);
}

#[test]
fn a_save_goes_through_although_its_unchanged_port_is_still_blocked() {
    let endpoint = FakeEndpoint::blocking(4010, PortProblem::InUse);
    let (h, e, temp) = harness_on(endpoint, |_, _| {});
    e.block(4010, PortProblem::NotAllowed);
    let settings = Settings { display_name: "Bea".into(), ..h.latest().settings.clone() };
    h.send(Command::SaveSettings(settings));
    wait(&h, "the save", |s| s.settings.display_name == "Bea");
    let still = EndpointState::Unavailable { port: 4010, reason: PortProblem::NotAllowed };
    assert_eq!(h.latest().endpoint, still, "not the reason of the latest try");
    assert_eq!(h.latest().settings_error, None);
    assert_eq!(saved_config(&temp).display_name, "Bea");
    assert_eq!(e.did(), [Did::Open(4010), Did::Open(4010)]);
}

#[test]
fn failed_config_write_keeps_the_change_in_memory() {
    let (h, _temp) = harness(|deps, temp| {
        // A file where the config folder should be makes every save fail.
        std::fs::write(temp.join("blocked"), b"").unwrap();
        deps.config_path = temp.join("blocked/config.json");
        deps.config = None;
    });
    h.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    wait(&h, "first run to complete", |s| !s.first_run);
    let settings = Settings { display_name: " Bea ".into(), ..h.latest().settings.clone() };
    h.send(Command::SaveSettings(settings));
    wait(&h, "the new name", |s| s.settings.display_name == "Bea");
    assert_eq!(h.latest().settings_error, None);
}

/// The user presses *Save* again without having changed anything.
#[test]
fn a_save_rejected_with_the_same_words_is_told_from_the_one_before() {
    let (h, _temp) = harness(|_, _| {});
    let before = h.latest().settings.clone();
    assert_eq!(h.latest().rejected_saves, 0);
    let refused = Settings { port: 1, ..before.clone() };
    for count in [1, 2] {
        h.send(Command::SaveSettings(refused.clone()));
        wait(&h, "the rejection", |s| s.rejected_saves == count);
        assert_eq!(h.latest().settings_error.as_ref().unwrap().field, SettingsField::Port);
    }
    h.send(Command::ClearSettingsError);
    wait(&h, "the error to go", |s| s.settings_error.is_none());
    assert_eq!((h.latest().rejected_saves, &h.latest().settings), (2, &before));
    // One that is accepted takes the error away too, and does not count.
    h.send(Command::SaveSettings(refused));
    save_port(&h, 5000);
    wait(&h, "the save", |s| s.settings.port == 5000);
    assert_eq!((h.latest().rejected_saves, &h.latest().settings_error), (3, &None));
}

#[test]
fn quitting_stops_the_endpoint_and_then_the_node_and_waits_for_both() {
    for is_dropped in [false, true] {
        let node = Arc::new(FakeNode::default());
        let (h, e, _temp) = harness_on(FakeEndpoint::default(), |deps, _| {
            deps.node = node.clone();
        });
        let closed = node.stop_gate.lock().unwrap();
        let (done, returned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if is_dropped { drop(h) } else { h.shutdown() }
            let _ = done.send(());
        });
        let deadline = Instant::now() + PATIENCE;
        while node.asked().last() != Some(&Asked::Stop) {
            assert!(Instant::now() < deadline, "the node was not stopped: {:?}", node.asked());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(e.did(), [Did::Open(4010), Did::Serve(4010), Did::Stop]);
        assert!(returned.try_recv().is_err(), "it does not wait for the node");
        drop(closed);
        returned.recv_timeout(PATIENCE).expect("it returns");
        assert_eq!((e.did().len(), node.asked()), (3, vec![Asked::Stop]));
    }
}

/// Reports that `kind` happened to request `id`, as the proxy does.
fn tell(proxy: &Sink, id: u64, kind: EventKind) {
    proxy(proxy::Event { id, at: Instant::now(), kind });
}

fn queued() -> EventKind {
    let server = Server::Here(EngineId(1));
    EventKind::Queued { model: "a".into(), asker: Asker::You, server }
}

fn refused() -> EventKind {
    EventKind::Refused { model: None, status: 429, asker: Asker::You }
}

/// The states of the requests, newest first.
fn request_states(s: &Snapshot) -> Vec<RequestState> {
    s.activity.recent.iter().map(|row| row.state).collect()
}

#[test]
fn a_request_event_reaches_the_snapshot_at_once() {
    let inbox = inbox();
    let proxy = inbox.request_sink();
    // No tick comes to publish anything.
    let (h, _temp, _updates) = harness_in(inbox, |deps, _| {
        deps.tick = Duration::from_secs(3600);
    });
    assert_eq!(h.latest().activity, Activity::default());

    tell(&proxy, 1, queued());
    wait(&h, "the arrival", |s| request_states(s) == [RequestState::Queued]);
    let activity = h.latest().activity.clone();
    assert_eq!((activity.in_flight, activity.queued), (0, 1));
    assert_eq!(activity.recent[0].at, ARRIVAL);

    tell(&proxy, 1, EventKind::Started);
    wait(&h, "the start", |s| request_states(s) == [RequestState::Generating]);
    let activity = h.latest().activity.clone();
    assert_eq!((activity.in_flight, activity.queued), (1, 0));

    tell(&proxy, 1, EventKind::Ended { outcome: Outcome::Done, figures: None });
    wait(&h, "the end", |s| request_states(s) == [RequestState::Done]);
    assert_eq!(h.latest().activity.in_flight, 0);

    tell(&proxy, 2, refused());
    wait(&h, "the refusal", |s| {
        request_states(s) == [RequestState::Refused { status: 429 }, RequestState::Done]
    });
}

#[test]
fn progress_waits_for_the_tick() {
    let generating = |tick| {
        let inbox = inbox();
        let proxy = inbox.request_sink();
        let (h, temp, updates) = harness_in(inbox, |deps, _| deps.tick = tick);
        tell(&proxy, 1, queued());
        tell(&proxy, 1, EventKind::Started);
        wait(&h, "the start", |s| s.activity.in_flight == 1);
        (h, proxy, temp, updates)
    };
    let tokens = |s: &Snapshot| s.activity.recent.last().and_then(|row| row.tokens);

    // No tick: only the refusal publishes, and the progress before it goes along.
    let (h, proxy, _temp, mut updates) = generating(Duration::from_secs(3600));
    while updates.try_recv().is_ok() {}
    tell(&proxy, 1, EventKind::Progress { tokens: 5 });
    tell(&proxy, 1, EventKind::Progress { tokens: 9 });
    tell(&proxy, 2, refused());
    wait(&h, "the refusal", |s| s.activity.recent.len() == 2);
    let seen: Vec<_> = std::iter::from_fn(|| updates.try_recv().ok()).collect();
    assert_eq!(seen.len(), 1, "progress was published by itself");
    assert_eq!(tokens(&seen[0]), Some(9));

    // With ticks and nothing else, it is published.
    let (h, proxy, _temp, _updates) = generating(Duration::from_millis(5));
    tell(&proxy, 1, EventKind::Progress { tokens: 5 });
    wait(&h, "the progress", |s| tokens(s) == Some(5));
}

/// A core that looks at the time only when nothing came for a tick would not get there.
#[test]
fn the_tick_comes_while_messages_keep_arriving() {
    let inbox = inbox();
    let proxy = inbox.request_sink();
    let (h, _temp, _updates) = harness_in(inbox, |deps, _| {
        deps.tick = Duration::from_millis(200);
    });
    tell(&proxy, 1, queued());
    tell(&proxy, 1, EventKind::Started);
    let begun = Instant::now();
    while h.latest().activity.recent.first().is_none_or(|row| row.tokens.is_none()) {
        assert!(begun.elapsed() < PATIENCE, "no tick came: {:?}", h.latest().activity);
        tell(&proxy, 1, EventKind::Progress { tokens: 5 });
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn events_sent_before_the_core_runs_are_not_lost() {
    let inbox = inbox();
    let proxy = inbox.request_sink();
    tell(&proxy, 1, queued());
    tell(&proxy, 2, queued());
    tell(&proxy, 1, EventKind::Started);
    let (h, _temp, _updates) = harness_in(inbox, |_, _| {});
    wait(&h, "the events", |s| {
        request_states(s) == [RequestState::Queued, RequestState::Generating]
    });
    assert_eq!((h.latest().activity.in_flight, h.latest().activity.queued), (1, 1));
}

#[test]
fn an_event_after_the_core_has_ended_is_dropped() {
    let inbox = inbox();
    let proxy = inbox.request_sink();
    let (h, _temp, _updates) = harness_in(inbox, |_, _| {});
    h.shutdown();
    tell(&proxy, 1, queued());
}

#[test]
fn the_rows_are_shared_until_one_changes() {
    let inbox = inbox();
    let proxy = inbox.request_sink();
    let (h, _temp, _updates) = harness_in(inbox, |_, _| {});
    tell(&proxy, 1, queued());
    wait(&h, "the arrival", |s| s.activity.queued == 1);
    let before = h.latest();

    h.send(Command::SetSharing(false));
    wait(&h, "another change", |s| !s.network.sharing);
    let after = h.latest();
    assert!(Arc::ptr_eq(&before.activity.recent, &after.activity.recent));

    tell(&proxy, 1, EventKind::Started);
    wait(&h, "the start", |s| s.activity.in_flight == 1);
    assert!(!Arc::ptr_eq(&before.activity.recent, &h.latest().activity.recent));
    assert_eq!(request_states(&before), [RequestState::Queued]);
}
