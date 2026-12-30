//! The app core: one background thread that owns all state, takes commands from the UI,
//! keeps the user's engines, the settings and the networks, and publishes snapshots for the UI to
//! render.

mod activity;
mod engines;
mod lan;
pub(crate) use lan::SavedKey;
mod machines;
mod network;
pub mod state;
#[cfg(test)]
mod tests;
pub(crate) mod updates;

use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use mesh_net::wire::{PeerModel, PeerStatus};

use crate::config::{Config, free_name};
use crate::engines::{EngineControl, EngineId, News};
use crate::network::life::{NodeControl, NodeNews, NodeSink};
use crate::proxy::{
    self, Endpoint, Gate, LanCell, MembersCell, NewsSink, Opened, OwnStatus, PeerNews,
    ServingCell, Sink, Standing,
};
use lan::Lan;
use crate::update::restart::After;
use crate::update::{UpdateControl, UpdateNews, UpdateSink};
use activity::Requests;
pub use engines::AtWork;
use engines::Engines;
use network::Networks;
use state::{
    Command, EndpointState, HasStarted, Notice, RestartCell, Settings, SettingsError, SettingsField,
    SettingsFolder, Snapshot, TimeOfDay, port_sentence,
};
use updates::{Times, UpdateSetup, Updates};

const MIN_PORT: u16 = 1024;

pub struct CoreDeps {
    pub config_path: PathBuf,
    /// Where the settings are kept, and why not beside the program when they are not.
    pub settings_folder: SettingsFolder,
    /// `None` = first run.
    pub config: Option<Config>,
    /// Where an unusable config file was moved to at launch.
    pub config_set_aside: Option<PathBuf>,
    /// Values shown on first run.
    pub defaults: Config,
    /// Opens the port that clients use.
    pub endpoint: Arc<dyn Endpoint>,
    /// Follows the engines that the user uses, and looks for others.
    pub engines: Arc<dyn EngineControl>,
    /// Where that one reads which engines have something to do.
    pub at_work: AtWork,
    /// The file with the keys of engines. Read at once, and written when they change.
    pub keys_path: PathBuf,
    /// Where the endpoint reads which engines there are.
    pub serving: ServingCell,
    /// The file with the key that opens the endpoint to the LAN.
    pub lan_key_path: PathBuf,
    /// Where the endpoint reads which key lets LAN clients in.
    pub lan: LanCell,
    /// What members of the networks are told of this machine.
    pub own: OwnStatus,
    /// Where the endpoint reads whether requests may come in.
    pub gate: Gate,
    /// Where the endpoint reads who can be asked.
    pub members: MembersCell,
    /// The file with the networks. Read at once, and written when they change.
    pub networks_path: PathBuf,
    /// Runs the node while there is a network.
    pub node: Arc<dyn NodeControl>,
    /// The local time of day. Read when a request arrives; must not block.
    pub clock: Arc<dyn Fn() -> TimeOfDay + Send + Sync>,
    /// How often what changes with time alone is looked at.
    pub tick: Duration,
    /// How long quitting waits for the core to stop the endpoint and the node.
    pub shutdown_timeout: Duration,
    /// The update thread, if updates are offered here and it could be started.
    pub update_control: Option<Arc<dyn UpdateControl>>,
    /// Filled when the program was replaced, for `main` to start the new one.
    pub restart: RestartCell,
    /// Set once the new program has said that it has started.
    pub has_started: HasStarted,
    /// How this copy came to run after an update.
    pub after: Option<After>,
    /// The `--config-dir` given, to pass on to the next program after an update.
    pub restart_config_dir: Option<PathBuf>,
    /// The times of the update checks, the wait for answers and the removal of the old program.
    pub update_times: Times,
}

/// What arrives on the core's inbox.
enum Msg {
    Command(Command),
    /// A command whose snapshot is wanted once it has been dealt with.
    Ask { command: Command, reply: mpsc::Sender<Arc<Snapshot>> },
    /// From the proxy, about a generation request.
    Request(proxy::Event),
    /// From who follows the engines.
    Engines(News),
    /// From the network thread, about the node.
    Node(NodeNews),
    /// From the proxy, about a member.
    Peer(PeerNews),
    /// From the thread that looks for and downloads updates.
    Update(UpdateNews),
}

/// The core's message queue, before the core exists. What is sent to it waits for `spawn`.
pub struct Inbox {
    messages: mpsc::Sender<Msg>,
    received: mpsc::Receiver<Msg>,
    /// Is given what its sinks are given, for a test that looks at all of it.
    #[cfg(test)]
    watch: Option<Watch>,
}

#[cfg(test)]
pub type Watch = Arc<dyn Fn(&dyn std::fmt::Debug) + Send + Sync>;

pub fn inbox() -> Inbox {
    let (messages, received) = mpsc::channel();
    Inbox {
        messages,
        received,
        #[cfg(test)]
        watch: None,
    }
}

#[cfg(test)]
impl Inbox {
    pub fn watched(watch: Watch) -> Self {
        Self { watch: Some(watch), ..inbox() }
    }
}

impl Inbox {
    /// Where the proxy reports what becomes of requests. Never blocks, and does nothing once
    /// the core has ended.
    pub fn request_sink(&self) -> Sink {
        self.sink(Msg::Request)
    }

    /// Where what engines say is told. The same holds for it.
    pub fn engine_sink(&self) -> crate::engines::NewsSink {
        self.sink(Msg::Engines)
    }

    /// Where the network thread tells what happens to the node. The same holds for it.
    pub fn node_sink(&self) -> NodeSink {
        self.sink(Msg::Node)
    }

    /// Where the proxy tells what members say. The same holds for it.
    pub fn news_sink(&self) -> NewsSink {
        self.sink(Msg::Peer)
    }

    /// Where the update thread tells what it found and did. The same holds for it.
    pub fn update_sink(&self) -> UpdateSink {
        self.sink(Msg::Update)
    }

    fn sink<T: std::fmt::Debug + 'static>(
        &self,
        as_message: fn(T) -> Msg,
    ) -> Arc<dyn Fn(T) + Send + Sync> {
        let messages = self.messages.clone();
        #[cfg(test)]
        let watch = self.watch.clone();
        Arc::new(move |told| {
            #[cfg(test)]
            if let Some(watch) = &watch {
                watch(&told);
            }
            drop(messages.send(as_message(told)));
        })
    }
}

/// The UI's end of the core. Dropping it shuts the core down, same as `shutdown`.
pub struct CoreHandle {
    /// Puts a command on the core's inbox.
    commands: Box<dyn Fn(Command) + Send + Sync>,
    /// Puts a command on the core's inbox and waits for the snapshot after it.
    ask: Box<dyn Fn(Command) -> Arc<Snapshot> + Send + Sync>,
    latest: Arc<Mutex<Arc<Snapshot>>>,
    /// Disconnects when the core thread has ended, however it ended.
    ended: Mutex<mpsc::Receiver<()>>,
    shutdown_timeout: Duration,
    /// `Shutdown` was already sent.
    shutdown_sent: AtomicBool,
    /// The core thread has ended, normally or by a panic.
    ended_flag: Arc<AtomicBool>,
}

/// Starts the core thread and returns at once. The receiver gets every published snapshot,
/// starting with one made before any engine was asked or the node was started.
pub fn spawn(deps: CoreDeps, inbox: Inbox) -> (CoreHandle, UnboundedReceiver<Arc<Snapshot>>) {
    let Inbox { messages, received, .. } = inbox;
    let (snapshots, receiver) = unbounded();
    let tick = deps.tick;
    let shutdown_timeout = deps.shutdown_timeout;
    let core = Core::new(deps, snapshots);
    let latest = core.latest.clone();
    let (running, ended) = mpsc::channel();
    let ended_flag = Arc::new(AtomicBool::new(false));
    let ended_flag_thread = ended_flag.clone();
    std::thread::Builder::new()
        .name("core".into())
        .spawn(move || {
            struct MarkEnded(Arc<AtomicBool>);
            impl Drop for MarkEnded {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            let _mark = MarkEnded(ended_flag_thread);
            let _running: mpsc::Sender<()> = running; // dropped first, once the core is gone
            core.run(received, tick);
        })
        .expect("the system can start a thread");
    let command_messages = messages.clone();
    let ask_messages = messages;
    let ask_latest = latest.clone();
    let ask_ended = ended_flag.clone();
    // Fails only if the core has already shut down, when there is nothing left to do.
    let commands = Box::new(move |cmd| drop(command_messages.send(Msg::Command(cmd))));
    let ask = Box::new(move |cmd| {
        let (reply, answer) = mpsc::channel();
        if ask_messages.send(Msg::Ask { command: cmd, reply }).is_err() {
            return ask_latest.lock().unwrap_or_else(|poison| poison.into_inner()).clone();
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(snapshot) => return snapshot,
                Err(RecvTimeoutError::Timeout) if !ask_ended.load(Ordering::SeqCst) => {}
                Err(_) => {
                    return ask_latest
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .clone();
                }
            }
        }
    });
    (
        CoreHandle {
            commands,
            ask,
            latest,
            ended: Mutex::new(ended),
            shutdown_timeout,
            shutdown_sent: AtomicBool::new(false),
            ended_flag,
        },
        receiver,
    )
}

impl CoreHandle {
    pub fn send(&self, cmd: Command) {
        (self.commands)(cmd);
    }

    /// Sends `cmd`, and returns the snapshot once the core has dealt with it. If the core has
    /// ended, returns the last snapshot.
    pub fn ask(&self, cmd: Command) -> Arc<Snapshot> {
        (self.ask)(cmd)
    }

    pub fn latest(&self) -> Arc<Snapshot> {
        self.latest.lock().unwrap_or_else(|poison| poison.into_inner()).clone()
    }

    /// Returns once the endpoint and the node are stopped and the core thread has ended, or when
    /// that takes longer than the shutdown timeout.
    pub fn shutdown(&self) {
        if !self.ended_flag.load(Ordering::SeqCst)
            && !self.shutdown_sent.swap(true, Ordering::SeqCst)
        {
            self.send(Command::Shutdown);
        }
        let ended = self.ended.lock().unwrap_or_else(|poison| poison.into_inner());
        if ended.recv_timeout(self.shutdown_timeout) == Err(RecvTimeoutError::Timeout) {
            eprintln!("core: still busy after {:?}, quitting anyway", self.shutdown_timeout);
        }
    }
}

#[cfg(test)]
struct ScriptedState {
    latest: Arc<Mutex<Arc<Snapshot>>>,
    snapshots: Mutex<Option<UnboundedSender<Arc<Snapshot>>>>,
    done: Mutex<Option<mpsc::Sender<()>>>,
    ended: Arc<AtomicBool>,
    commands: Mutex<Vec<Command>>,
    react: Mutex<Box<dyn FnMut(&mut Snapshot, &Command) + Send>>,
}

#[cfg(test)]
pub(crate) struct ScriptedCore {
    state: Arc<ScriptedState>,
}

#[cfg(test)]
impl ScriptedCore {
    /// Replaces the latest snapshot as a core would when something happened without a command.
    pub(crate) fn update(&self, change: impl FnOnce(&mut Snapshot)) {
        let mut next = (**self.state.latest.lock().unwrap_or_else(|e| e.into_inner())).clone();
        change(&mut next);
        scripted_publish(&self.state, next);
    }

    pub(crate) fn commands(&self) -> Vec<Command> {
        self.state.commands.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Ends the core as a panic would: no `Shutdown`, and the snapshot channel closes.
    pub(crate) fn end(&self) {
        self.state.ended.store(true, Ordering::SeqCst);
        *self.state.snapshots.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.state.done.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
fn scripted_publish(state: &ScriptedState, next: Snapshot) -> Arc<Snapshot> {
    let mut latest = state.latest.lock().unwrap_or_else(|e| e.into_inner());
    if **latest == next {
        return latest.clone();
    }
    let snapshot = Arc::new(next);
    *latest = snapshot.clone();
    let sender = state.snapshots.lock().unwrap_or_else(|e| e.into_inner()).clone();
    drop(latest);
    if let Some(sender) = sender {
        let _ = sender.unbounded_send(snapshot.clone());
    }
    snapshot
}

#[cfg(test)]
fn scripted_handle(state: &ScriptedState, command: &Command) {
    state.commands.lock().unwrap_or_else(|e| e.into_inner()).push(command.clone());
    if matches!(command, Command::Shutdown) {
        state.ended.store(true, Ordering::SeqCst);
        *state.snapshots.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *state.done.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return;
    }
    if state.ended.load(Ordering::SeqCst) {
        return;
    }
    let mut next = (**state.latest.lock().unwrap_or_else(|e| e.into_inner())).clone();
    (state.react.lock().unwrap_or_else(|e| e.into_inner()))(&mut next, command);
    scripted_publish(state, next);
}

#[cfg(test)]
fn scripted_ask(state: &ScriptedState, command: &Command) -> Arc<Snapshot> {
    scripted_handle(state, command);
    state.latest.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
impl CoreHandle {
    /// A core that a test drives: `react` changes the snapshot for a command, and `ScriptedCore`
    /// changes it by itself or ends it.
    pub(crate) fn scripted(
        initial: Snapshot,
        react: impl FnMut(&mut Snapshot, &Command) + Send + 'static,
    ) -> (Self, ScriptedCore, UnboundedReceiver<Arc<Snapshot>>) {
        let latest = Arc::new(Mutex::new(Arc::new(initial)));
        let (snapshots, receiver) = unbounded();
        let (done_tx, done) = mpsc::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let state = Arc::new(ScriptedState {
            latest: latest.clone(),
            snapshots: Mutex::new(Some(snapshots)),
            done: Mutex::new(Some(done_tx)),
            ended: ended.clone(),
            commands: Mutex::new(Vec::new()),
            react: Mutex::new(Box::new(react)),
        });
        let send_state = state.clone();
        let ask_state = state.clone();
        let handle = Self {
            commands: Box::new(move |command| scripted_handle(&send_state, &command)),
            ask: Box::new(move |command| scripted_ask(&ask_state, &command)),
            latest,
            ended: Mutex::new(done),
            shutdown_timeout: Duration::from_secs(1),
            shutdown_sent: AtomicBool::new(false),
            ended_flag: ended,
        };
        (handle, ScriptedCore { state }, receiver)
    }
}

#[cfg(all(test, feature = "window"))]
impl CoreHandle {
    /// A handle on no core: `snapshot` is the latest one, and the receiver gets what is sent.
    pub fn recording(snapshot: Snapshot) -> (Self, mpsc::Receiver<Command>) {
        let (commands, sent) = mpsc::channel();
        let commands = Box::new(move |cmd| drop(commands.send(cmd)));
        let latest = Arc::new(Mutex::new(Arc::new(snapshot)));
        let ask_latest = latest.clone();
        let core = Self {
            commands,
            ask: Box::new(move |_| ask_latest.lock().unwrap().clone()),
            latest,
            ended: Mutex::new(mpsc::channel().1), // already disconnected
            shutdown_timeout: Duration::ZERO,
            shutdown_sent: AtomicBool::new(false),
            ended_flag: Arc::new(AtomicBool::new(false)),
        };
        (core, sent)
    }
}

impl Drop for CoreHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Core {
    config_path: PathBuf,
    settings_folder: SettingsFolder,
    config_set_aside: Option<PathBuf>,
    /// The last write of the config file failed.
    save_failed: bool,
    /// The config as it was last written or read from the file.
    saved_config: Option<Config>,
    config: Config,
    first_run: bool,
    endpoint: Arc<dyn Endpoint>,
    /// `Listening` is always on the saved port.
    endpoint_state: EndpointState,
    requests: Requests,
    engines: Engines,
    networks: Networks,
    node: Arc<dyn NodeControl>,
    serving: ServingCell,
    lan: Lan,
    own: OwnStatus,
    gate: Gate,
    clock: Arc<dyn Fn() -> TimeOfDay + Send + Sync>,
    settings_error: Option<SettingsError>,
    /// How many saves were rejected since the launch.
    rejected_saves: u32,
    latest: Arc<Mutex<Arc<Snapshot>>>,
    snapshots: UnboundedSender<Arc<Snapshot>>,
    update: Updates,
}

impl Core {
    fn new(deps: CoreDeps, snapshots: UnboundedSender<Arc<Snapshot>>) -> Self {
        let saved_config = deps.config.clone();
        let first_run = deps.config.is_none();
        let mut config = deps.config.unwrap_or(deps.defaults);
        let port = config.port;
        let mut endpoint_state = match deps.endpoint.open(port) {
            Ok(serve) => {
                serve();
                EndpointState::Listening { port }
            }
            Err(reason) => EndpointState::Unavailable { port, reason },
        };
        let mut lan = Lan::new(deps.lan_key_path, deps.endpoint.clone(), deps.lan.clone());
        if !first_run
            && config.lan
            && matches!(endpoint_state, EndpointState::Listening { .. })
            && let Err(failure) = lan.open(port)
            && let Some(reason) = failure.loopback
        {
            endpoint_state = EndpointState::Unavailable { port, reason };
        }
        let engines = Engines::new(
            &config.engines,
            deps.keys_path,
            port,
            deps.engines,
            deps.serving.clone(),
            deps.at_work,
        );
        config.engines = engines.saved(); // without what cannot be used
        let networks = Networks::new(
            deps.networks_path,
            deps.node.clone(),
            deps.members,
            config.port_mapping,
            &config.display_name,
            !first_run,
        );
        let now = Instant::now();
        let gate = deps.gate.clone();
        let update = Updates::new(UpdateSetup {
            control: deps.update_control,
            gate: deps.gate,
            own: deps.own.clone(),
            restart: deps.restart,
            has_started: deps.has_started,
            first_run,
            look_for_updates: config.look_for_updates,
            failed_update: config.failed_update.clone(),
            after: deps.after,
            restart_config_dir: deps.restart_config_dir,
            times: deps.update_times,
            now,
        });
        let update_view = update.view();
        let first = Arc::new(Snapshot {
            first_run,
            endpoint: endpoint_state.clone(),
            lan: lan.view(config.lan && !first_run),
            engines: engines.entries(),
            found: Vec::new(),
            adding_engine: false,
            engine_error: None,
            settings: settings_of(&config),
            settings_error: None,
            rejected_saves: 0,
            settings_folder: deps.settings_folder.clone(),
            notices: notices(None, &deps.config_set_aside)
                .chain(engines.notices())
                .chain(networks.notices())
                .collect(),
            activity: Default::default(),
            network: networks.view(config.sharing, now),
            update: update_view,
        });
        let _ = snapshots.unbounded_send(first.clone());
        Self {
            config_path: deps.config_path,
            settings_folder: deps.settings_folder,
            config_set_aside: deps.config_set_aside,
            save_failed: false,
            saved_config,
            config,
            first_run,
            endpoint: deps.endpoint,
            endpoint_state,
            requests: Requests::default(),
            engines,
            networks,
            node: deps.node,
            serving: deps.serving,
            lan,
            own: deps.own,
            gate,
            clock: deps.clock,
            settings_error: None,
            rejected_saves: 0,
            latest: Arc::new(Mutex::new(first)),
            snapshots,
            update,
        }
    }

    /// The loop: handles messages as they come, and looks at the time every `tick` however many
    /// there are. Progress of a request is published with the tick, everything else at once.
    fn run(mut self, inbox: mpsc::Receiver<Msg>, tick: Duration) {
        self.engines.begin();
        if !self.first_run {
            self.networks.turn_on();
        }
        self.sync_update_config();
        self.publish();
        let mut next_tick = Instant::now() + tick;
        loop {
            let mut publish = true;
            let mut answer = None;
            match inbox.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Ok(Msg::Command(Command::Shutdown)) => return self.shut_down(),
                Ok(Msg::Ask { command: Command::Shutdown, .. }) => return self.shut_down(),
                Ok(Msg::Command(cmd)) => self.handle(cmd),
                Ok(Msg::Ask { command, reply }) => {
                    self.handle(command);
                    answer = Some(reply);
                }
                Ok(Msg::Request(event)) => {
                    publish = !matches!(event.kind, proxy::EventKind::Progress { .. });
                    let name_of = |peer| self.networks.name_of(peer);
                    self.requests.apply(event, || (self.clock)(), name_of);
                }
                Ok(Msg::Engines(news)) => {
                    self.engines.hear(news);
                    self.keep_engines();
                }
                Ok(Msg::Node(news)) => self.networks.node_said(news, Instant::now()),
                Ok(Msg::Peer(news)) => self.networks.member_said(news),
                Ok(Msg::Update(news)) => self.update.hear(news, Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                // Cannot happen: the handle has a sender, and says `Shutdown` before it goes.
                Err(RecvTimeoutError::Disconnected) => return self.shut_down(),
            }
            if Instant::now() >= next_tick {
                let now = Instant::now();
                self.engines.wait_no_longer(now);
                self.keep_engines();
                self.networks.save_names_if_due(now);
                let swap = self.update.tick(now);
                if swap {
                    self.publish();
                    self.update.swap();
                }
                next_tick = now + tick;
                publish = true;
            }
            if self.sync_update_config() {
                publish = true;
            }
            if publish {
                self.publish();
            }
            if let Some(reply) = answer {
                let snapshot = self.latest.lock().unwrap().clone();
                let _ = reply.send(snapshot);
            }
        }
    }

    /// The download first, which costs no time. Then the endpoint: with it every request ends, those
    /// of members included.
    fn shut_down(mut self) {
        self.update.stop();
        self.endpoint.stop();
        self.networks.finish_names(Instant::now());
        let ended_well = self.node.stop();
        self.update.shut_down(ended_well);
    }

    fn reject_save(&mut self, error: SettingsError) {
        self.settings_error = Some(error);
        self.rejected_saves += 1;
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::CompleteFirstRun { display_name } => self.complete_first_run(&display_name),
            Command::UseEngine { address } => {
                self.change_engines(|engines| engines.use_found(&address));
            }
            Command::AddEngine { address, key } => self.change_engines(|engines| {
                engines.add(address.reveal(), key.reveal());
            }),
            Command::RemoveEngine { id } => self.change_engines(|engines| engines.remove(id)),
            Command::SetEngineKey { id, key } => {
                self.change_engines(|engines| engines.set_key(id, key.reveal()));
            }
            Command::ShowEngines(is_shown) => self.engines.show(is_shown),
            Command::ClearEngineError => self.engines.clear_error(),
            Command::CancelAddingEngine => self.engines.cancel_adding(),
            Command::SaveSettings(settings) => self.save_settings(settings),
            Command::ClearSettingsError => self.settings_error = None,
            Command::CreateNetwork { name } => self.networks.create(&name),
            Command::JoinNetwork { name, text } => self.networks.join(&name, &text),
            Command::LeaveNetwork { id } => self.networks.leave(id, Instant::now()),
            Command::ChooseNetwork { id } => self.networks.choose(id),
            Command::ShowInvitation { id } => self.networks.invite_to(id),
            Command::CloseInvitation => self.networks.close_invitation(),
            Command::ClearJoinError => self.networks.clear_join_error(),
            Command::SetSharing(sharing) => {
                self.config.sharing = sharing;
                self.save();
            }
            Command::SetLan(on) => self.set_lan(on),
            Command::NewLanKey => self.new_lan_key(),
            Command::FinishUp => self.finish_up(),
            Command::RetryNetwork => self.networks.retry(Instant::now()),
            Command::CheckForUpdate => self.update.check(),
            Command::InstallUpdate => self.update.install(),
            Command::CancelUpdate => self.update.cancel(),
            Command::DismissUpdate => self.update.dismiss(),
            Command::Shutdown => unreachable!("the loop ends on Shutdown"),
        }
    }

    /// Opens or closes the LAN. The switch is written after the port is open; if it cannot be
    /// written, the LAN is closed again.
    fn set_lan(&mut self, on: bool) {
        if self.first_run {
            return;
        }
        let port = self.config.port;
        if on {
            let opened = if self.lan.is_on() {
                Ok(())
            } else {
                match self.lan.open(port) {
                    Ok(()) => Ok(()),
                    Err(failure) => {
                        if let Some(reason) = failure.loopback {
                            self.endpoint_state = EndpointState::Unavailable { port, reason };
                        }
                        Err(failure)
                    }
                }
            };
            if opened.is_ok() && !self.config.lan {
                self.config.lan = true;
                self.save();
                if self.save_failed {
                    self.config.lan = false;
                    self.close_lan();
                }
            }
        } else {
            self.close_lan();
            if self.config.lan {
                self.config.lan = false;
                self.save();
            }
        }
    }

    /// Closes the LAN, and remembers that the endpoint is gone if 127.0.0.1 cannot be put back.
    fn close_lan(&mut self) {
        let port = self.config.port;
        if let Err(reason) = self.lan.close() {
            self.endpoint_state = EndpointState::Unavailable { port, reason };
        }
    }

    fn new_lan_key(&mut self) {
        if !self.first_run {
            self.lan.replace_key();
        }
    }

    fn finish_up(&mut self) {
        self.update.finish_up();
        self.own.set_leaving(true);
        self.gate.close();
    }

    /// Writes `failed_update` when the update state changed it. Says whether it did.
    fn sync_update_config(&mut self) -> bool {
        if self.update.take_dirty() {
            self.config.failed_update =
                self.update.failed_update().map(|version| version.to_string());
            self.save();
            true
        } else {
            false
        }
    }

    /// Not during first run: there is no settings file yet to keep them in.
    fn change_engines(&mut self, change: impl FnOnce(&mut Engines)) {
        if !self.first_run {
            change(&mut self.engines);
            self.keep_engines();
        }
    }

    /// Writes the engines into the settings, if they are not there as they are now.
    fn keep_engines(&mut self) {
        let engines = self.engines.saved();
        if self.config.engines != engines {
            self.config.engines = engines;
            self.save();
        }
    }

    fn complete_first_run(&mut self, display_name: &str) {
        let name = display_name.trim();
        if !self.first_run || name.is_empty() {
            return;
        }
        self.config.display_name = name.into();
        self.networks.set_own_name(name);
        self.first_run = false;
        self.save();
        self.networks.turn_on();
        self.update.first_run_over(Instant::now());
    }

    /// Rejects `new` or applies it.
    fn save_settings(&mut self, new: Settings) {
        match validate(&new).and_then(|()| self.listener_for(&new)) {
            Ok(listener) => {
                self.apply_settings(new, listener);
                self.settings_error = None;
            }
            Err(error) => self.reject_save(error),
        }
    }

    /// Opens the port of `new`, to be served on once `new` is applied. `None` if it is the
    /// one being served, or if it is the saved one and still cannot be opened: that is no
    /// reason to reject the rest.
    fn listener_for(&mut self, new: &Settings) -> Result<Option<Opened>, SettingsError> {
        let port = new.port;
        if self.endpoint_state == (EndpointState::Listening { port }) {
            return Ok(None);
        }
        match self.endpoint.open(port) {
            Ok(listener) => Ok(Some(listener)),
            Err(reason) if port == self.config.port => {
                self.endpoint_state = EndpointState::Unavailable { port, reason };
                Ok(None)
            }
            Err(reason) => {
                let message = port_sentence(port, reason);
                Err(SettingsError { field: SettingsField::Port, message })
            }
        }
    }

    /// Takes over and saves `new`, and serves on `listener`, which is on its port.
    fn apply_settings(&mut self, new: Settings, listener: Option<Opened>) {
        if let Some(serve) = listener {
            serve();
            self.endpoint_state = EndpointState::Listening { port: new.port };
            if !self.first_run
                && self.config.lan
                && let Err(failure) = self.lan.open(new.port)
                && let Some(reason) = failure.loopback
            {
                self.endpoint_state = EndpointState::Unavailable { port: new.port, reason };
            }
        }
        self.config.display_name = new.display_name.trim().into();
        self.config.port = new.port;
        self.engines.set_own_port(new.port);
        self.config.port_mapping = new.port_mapping;
        self.config.look_for_updates = new.look_for_updates;
        self.update.set_look_for_updates(new.look_for_updates);
        self.save();
        self.networks.set_own_name(&self.config.display_name);
        self.networks.set_port_mapping(self.config.port_mapping);
    }

    /// Writes the config file. After a failure, which is noticed, the change stays in memory.
    /// Writes nothing during first run, because an existing file means first run is over.
    fn save(&mut self) {
        if self.first_run {
            return;
        }
        if self.saved_config.as_ref() == Some(&self.config) {
            self.save_failed = false;
            return;
        }
        let saved = self
            .make_way()
            .and_then(|()| self.config.save_to(&self.config_path))
            .inspect_err(|e| eprintln!("core: cannot save {}: {e}", self.config_path.display()));
        self.save_failed = saved.is_err();
        if saved.is_ok() {
            self.saved_config = Some(self.config.clone());
        }
    }

    /// Moves the unusable config file away if that failed at launch: it must not be written over.
    fn make_way(&mut self) -> io::Result<()> {
        if self.config_set_aside.as_ref() != Some(&self.config_path) {
            return Ok(());
        }
        let bad = free_name(&self.config_path);
        self.config_set_aside = match fs::rename(&self.config_path, &bad) {
            Ok(()) => Some(bad),
            Err(e) if e.kind() == ErrorKind::NotFound => None, // somebody took it away
            Err(e) => return Err(e),
        };
        Ok(())
    }

    /// Reads no disk: it runs after every message, and a drive can stop answering.
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            first_run: self.first_run,
            endpoint: self.endpoint_state.clone(),
            lan: self.lan.view(self.config.lan && !self.first_run),
            engines: self.engines.entries(),
            found: self.engines.found(),
            adding_engine: self.engines.is_adding(),
            engine_error: self.engines.error(),
            settings: settings_of(&self.config),
            settings_error: self.settings_error.clone(),
            rejected_saves: self.rejected_saves,
            settings_folder: self.settings_folder.clone(),
            notices: notices(
                self.save_failed.then_some(&self.config_path),
                &self.config_set_aside,
            )
            .chain(self.engines.notices())
            .chain(self.networks.notices())
            .collect(),
            activity: self.requests.activity(),
            network: self.networks.view(self.config.sharing, Instant::now()),
            update: self.update.view(),
        }
    }

    /// What members are told: nothing about the networks this machine is in.
    fn own_status(&self) -> PeerStatus {
        let activity = self.requests.activity();
        PeerStatus {
            name: self.config.display_name.clone(),
            sharing: self.config.sharing,
            models: if self.config.sharing { self.offered() } else { Vec::new() },
            running: activity.engine_running,
            waiting: activity.engine_waiting,
        }
    }

    /// Each model that members can ask for, with the figures of the engine that would answer.
    fn offered(&self) -> Vec<PeerModel> {
        let standing = |engine: EngineId| match self.requests.at(engine) {
            (0, 0) => Standing::Free,
            _ => Standing::Busy,
        };
        let models = proxy::offered(&self.serving.get(), &standing).into_iter().map(|own| {
            let (running, waiting) = self.requests.at(own.engine);
            let tokens_per_sec = self.requests.average_of(&own.name);
            PeerModel { name: own.name, running, waiting, tokens_per_sec }
        });
        models.collect()
    }

    /// Publishes the current state, to members, to who follows the engines and to the UI, if it
    /// differs from the last published one.
    fn publish(&self) {
        self.engines.set_at_work(|engine| self.requests.at(engine) != (0, 0));
        self.own.set(self.own_status());
        let snapshot = self.snapshot();
        let mut latest = self.latest.lock().unwrap();
        if **latest == snapshot {
            return;
        }
        *latest = Arc::new(snapshot);
        // Fails only when the UI is gone, which is not an error.
        let _ = self.snapshots.unbounded_send(latest.clone());
    }
}

/// Checks what can be told without opening the port.
fn validate(new: &Settings) -> Result<(), SettingsError> {
    let reject = |field, message: &str| Err(SettingsError { field, message: message.into() });
    if new.display_name.trim().is_empty() {
        return reject(SettingsField::DisplayName, "Enter a display name");
    }
    if new.port < MIN_PORT {
        return reject(SettingsField::Port, "Enter a port between 1024 and 65535");
    }
    Ok(())
}

/// What to tell the user about the config file: where it could not be written, and where the
/// unusable one found at launch is.
fn notices(
    not_saved: Option<&PathBuf>,
    set_aside: &Option<PathBuf>,
) -> impl Iterator<Item = Notice> + use<> {
    let not_saved = not_saved.map(|path| Notice::SettingsNotSaved { path: path.clone() });
    let set_aside =
        set_aside.as_ref().map(|path| Notice::SettingsSetAside { kept_as: path.clone() });
    not_saved.into_iter().chain(set_aside)
}

fn settings_of(config: &Config) -> Settings {
    Settings {
        display_name: config.display_name.clone(),
        port: config.port,
        port_mapping: config.port_mapping,
        look_for_updates: config.look_for_updates,
    }
}
