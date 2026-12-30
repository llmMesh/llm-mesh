//! The data the app core shares with the UI: snapshots going out, commands coming in.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mesh_net::{NetworkId, PeerId};

use crate::engines::EngineId;
use crate::network::invitation::Hidden;
use crate::update::restart::Restart;
use crate::update::{UpdateProblem, Version};
pub use crate::network::life::NodeProblem;
pub use crate::proxy::PortProblem;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub display_name: String,
    pub port: u16,
    /// Whether to ask the router to open a port.
    pub port_mapping: bool,
    /// Whether to ask GitHub for a newer release once a day.
    pub look_for_updates: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EndpointState {
    Listening { port: u16 },
    /// `port` is the saved one, and could not be opened.
    Unavailable { port: u16, reason: PortProblem },
}

/// Why the LAN is not open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LanProblem {
    Port(PortProblem),
    /// The key could not be written to its file, so it is not used.
    KeyNotSaved,
}

/// Whether the endpoint listens on the LAN, and its key.
#[derive(Clone, Debug, PartialEq)]
pub struct LanView {
    /// Whether the saved settings say that the LAN is to be on.
    pub wanted: bool,
    /// Whether the wide listener is open now.
    pub on: bool,
    pub key: Option<Hidden>,
    pub problem: Option<LanProblem>,
}

/// What is wrong with a port, for the user.
pub fn port_sentence(port: u16, reason: PortProblem) -> String {
    match reason {
        PortProblem::InUse => format!("Port {port} is in use"),
        PortProblem::NotAllowed => format!("Port {port} can't be opened here"),
        PortProblem::Other => format!("Port {port} can't be opened"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineRunning {
    Running,
    /// Or it has yet to answer for the first time.
    NotRunning,
    /// `refused_keys`: how many of those that it was given it has refused, since it is in the list.
    NeedsKey { refused_keys: u32 },
}

/// How many engines can be used. Each is asked every few seconds.
pub const MOST_ENGINES: usize = 16;

/// Why the last engine was not added, or the last key not taken. Repeats neither.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineError {
    NotAnAddress,
    /// It leads out of the home network.
    NotAtHome,
    /// The app itself is there.
    OwnAddress,
    AlreadyUsed,
    /// [`MOST_ENGINES`] are in the list already.
    TooMany,
    NotAKey,
}

/// How a model of an engine stands. Only one that is `Loaded` is offered to networks, if this
/// machine answers for any.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModelShown {
    Loaded,
    NotLoaded,
    /// The engine does not say whether it is loaded.
    OnlyForYou,
    Embeddings,
}

/// An engine that the user uses.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineEntry {
    pub id: EngineId,
    pub name: String,
    pub address: String,
    pub running: EngineRunning,
    /// By name, in the engine's order. None unless it is running.
    pub models: Vec<(String, ModelShown)>,
}

/// An engine that was found on this computer and is not used.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundEngine {
    pub address: String,
    pub name: String,
    /// How many it lists.
    pub models: usize,
}

/// A local time of day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Where a generation request stands, or how it ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RequestState {
    /// For its turn with an engine here.
    Queued,
    /// Sent to a member, which has not begun to answer. Its place in line there is not known.
    Waiting,
    Generating,
    Done,
    /// The client went away.
    Cancelled,
    /// By the endpoint itself.
    Refused { status: u16 },
    /// The engine answered with an error, or could not be reached.
    Failed { status: u16 },
    /// The answer started and broke off.
    CutOff,
}

/// What another machine is called.
#[derive(Clone, Debug, PartialEq)]
pub struct MachineName {
    /// Fit to be shown.
    pub name: String,
    /// The end of `name`, if it takes that to tell this machine from another one.
    pub mark: Option<String>,
}

#[cfg(test)]
impl From<&str> for MachineName {
    fn from(name: &str) -> Self {
        Self { name: name.into(), mark: None }
    }
}

/// Whose request it is.
#[derive(Clone, Debug, PartialEq)]
pub enum AskedBy {
    /// A program on this machine.
    You,
    /// What the member was called when it asked.
    Machine(MachineName),
}

/// Which machine answers a request.
#[derive(Clone, Debug, PartialEq)]
pub enum ServedBy {
    ThisMachine,
    /// What the member was called when it was asked.
    Machine(MachineName),
}

/// A generation request that reached the endpoint, or that a member sent.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestRow {
    pub id: u64,
    /// When it arrived.
    pub at: TimeOfDay,
    /// The name served if it was served or waited, as asked if it was refused; `None` if none
    /// was known.
    pub model: Option<String>,
    pub asked_by: AskedBy,
    /// Who answers it, or is to. `None` if nobody did: it was refused, or ended before its turn or
    /// an answer came.
    pub served_by: Option<ServedBy>,
    /// The members that can have read it, beside the one in `served_by`, in the order they got it.
    pub also_sent_to: Vec<MachineName>,
    pub state: RequestState,
    /// Produced so far, or in all once it has ended. `None` while not known.
    pub tokens: Option<u32>,
    /// Whether `tokens` and `tokens_per_sec` are the engine's own figures.
    pub tokens_exact: bool,
    pub tokens_per_sec: Option<f32>,
    /// From its arrival to its end, once it has ended.
    pub duration: Option<Duration>,
}

/// What the endpoint is doing, and what it did since the launch.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Activity {
    /// How many requests are with an engine here, or with a member, its answer begun or not.
    pub in_flight: u32,
    /// How many wait for their turn with an engine here.
    pub queued: u32,
    /// How many are with an engine here, those of members included.
    pub engine_running: u32,
    /// How many wait for one, those of members included.
    pub engine_waiting: u32,
    /// The mean of the speeds in `recent`, weighted by generation time, over the `Done` rows that
    /// this machine served and whose exact speed and generation time are known. `None` if there are
    /// none.
    pub average_tokens_per_sec: Option<f32>,
    /// The newest first, at most 200. Shared between snapshots until a row changes.
    pub recent: Arc<[RequestRow]>,
}

/// A network this machine is in.
#[derive(Clone, Debug, PartialEq)]
pub struct NetworkName {
    pub id: NetworkId,
    /// What its owner calls it on this machine.
    pub name: String,
}

/// How the node is doing, through which this machine meets the others.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum NodeState {
    /// There is no network to be in, or it is first run.
    #[default]
    Off,
    Starting,
    /// It enters the public network, or looks for the members of the network chosen for the first
    /// time.
    Looking,
    Online,
    /// It has tried, and nobody on the internet can be reached. Machines on the LAN can.
    NoInternet,
    /// Stays so until something is done about it.
    Failed(NodeProblem),
}

/// What a machine is doing, as far as it can be told from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineState {
    /// It has a model ready.
    Ready,
    /// The same, with a request running.
    Answering,
    NoModel,
    NotSharing,
    /// There is no direct connection yet, or no word from it.
    Connecting,
    /// The last try to connect directly failed.
    NoDirectLink,
    /// It is connected, and has not said anything for too long.
    NotResponding,
    Offline,
    /// Its app speaks an older version of the protocols than this one does.
    OlderVersion,
    /// Its app speaks a newer version of the protocols than this one does.
    NewerVersion,
}

/// How a machine is connected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LinkShown {
    Nothing,
    Relayed,
    /// `lan`: without the internet. `rtt_ms`: how long a message takes there and back, once that
    /// has been measured.
    Direct { lan: bool, rtt_ms: Option<u32> },
}

/// Another machine, which has proved to be in a network with this one.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub peer: PeerId,
    /// Fit to be shown. No other machine here has the same.
    pub name: String,
    /// The end of `name`, if it takes that to tell this machine from another one.
    pub mark: Option<String>,
    /// Those that both are in, in the order of [`NetworkView::networks`].
    pub networks: Vec<NetworkId>,
    pub state: MachineState,
    /// The models it has ready, each once, by name and fit to be shown. This and the next three are
    /// what it last said, and nothing while `state` does not come from that.
    pub models: Vec<String>,
    /// Requests with its engines.
    pub running: u32,
    /// Requests that wait for them.
    pub waiting: u32,
    /// The average over those of its models that have a speed.
    pub tokens_per_sec: Option<f32>,
    pub link: LinkShown,
}

/// What lets another machine into a network.
#[derive(Clone, Debug, PartialEq)]
pub struct Invitation {
    pub id: NetworkId,
    /// The network's.
    pub name: String,
    /// To be copied and sent.
    pub text: Hidden,
    /// To be shown.
    pub code: Hidden,
    /// The same, for where this machine is. It is in `text` too, as it stands here. `None` while that is
    /// not known.
    pub way: Option<Hidden>,
}

/// How many networks this machine can be in. Each costs lookups on the public network.
pub const MOST_NETWORKS: usize = 8;

/// Why the last network was not created or joined.
#[derive(Clone, Debug, PartialEq)]
pub enum JoinError {
    /// What is wrong with its name.
    Name(&'static str),
    /// What is wrong with its code. Does not repeat it.
    Code(String),
    /// This machine is in [`MOST_NETWORKS`] already.
    TooMany,
    /// Another copy has the settings folder and the networks in it.
    InUse,
}

/// The networks this machine is in, and who else is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetworkView {
    /// In the order joined.
    pub networks: Vec<NetworkName>,
    /// The one that is shown. `None` only if there is none.
    pub chosen: Option<NetworkId>,
    pub node: NodeState,
    /// Whether this machine answers for others.
    pub sharing: bool,
    /// Those of all networks, by name. This machine is not among them.
    pub machines: Vec<Machine>,
    /// There while it is to be seen. Nothing else in a snapshot has a code in it.
    pub invitation: Option<Invitation>,
    pub join_error: Option<JoinError>,
}

/// Something about the files with settings and networks that the user should know.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// The last write failed.
    SettingsNotSaved { path: PathBuf },
    /// The file found at launch was unusable.
    SettingsSetAside { kept_as: PathBuf },
    /// The networks were not written to this file: that failed, or it is not as this copy of the
    /// app left it.
    NetworksNotSaved { path: PathBuf },
    /// The file with the networks was unusable, and is kept at `path`.
    NetworksSetAside { path: PathBuf },
    /// The same of the file with the keys of the engines.
    EngineKeysNotSaved,
    EngineKeysSetAside { path: PathBuf },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsField {
    DisplayName,
    Port,
}

#[cfg(all(test, feature = "window"))]
impl SettingsField {
    pub const ALL: [SettingsField; 2] = [SettingsField::DisplayName, SettingsField::Port];
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsError {
    pub field: SettingsField,
    pub message: String,
}

/// What is known of a newer release, and the line above the pages about it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UpdateView {
    pub running: Version,
    pub known: KnownRelease,
    pub line: Option<UpdateLine>,
    /// Whether Settings offers *Update* now.
    pub can_update: bool,
    /// Why the available version is not offered, if it is not.
    pub not_offered: Option<NotOffered>,
}

/// Why a version that is known is not offered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NotOffered {
    /// Updates are off.
    UpdatesOff,
    /// This version failed to start here before.
    FailedHere,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KnownRelease {
    NotAsked,
    Asking,
    UpToDate,
    Available(Version),
    CouldNotAsk,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdateLine {
    Found { version: Version },
    Downloading { version: Version, percent: u8 },
    Waiting { version: Version },
    Restarting,
    Failed { version: Version, why: UpdateProblem },
    Updated { version: Version },
}

/// Where the settings are kept, and why they are not beside the program, if they are not.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsFolder {
    pub path: PathBuf,
    /// Why the folder beside the program could not be used, when the per-user folder is.
    pub fallback: Option<String>,
}

/// A restart that waits for the window and the core of this copy to end.
pub type RestartCell = Arc<Mutex<Option<Restart>>>;

/// Whether the new program has said that it has started.
#[derive(Clone, Default)]
pub struct HasStarted(Arc<AtomicBool>);

impl HasStarted {
    /// Sets it: the new program has said its word.
    #[cfg_attr(not(feature = "window"), allow(dead_code))]
    pub fn set(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether it has been set.
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub first_run: bool,
    pub endpoint: EndpointState,
    pub lan: LanView,
    /// Those of the user, in the order in which they were added.
    pub engines: Vec<EngineEntry>,
    pub found: Vec<FoundEngine>,
    /// An engine is added as soon as it is known where its name leads. That takes 3 s at most.
    pub adding_engine: bool,
    /// Why the last engine was not added, or the last key not taken.
    pub engine_error: Option<EngineError>,
    /// Last saved values.
    pub settings: Settings,
    /// From the last save, if it was rejected and not cleared since.
    pub settings_error: Option<SettingsError>,
    /// How many saves were rejected since the launch. Tells a rejection from the one before it that
    /// has the same words.
    pub rejected_saves: u32,
    pub settings_folder: SettingsFolder,
    pub notices: Vec<Notice>,
    pub activity: Activity,
    pub network: NetworkView,
    /// `None` where updates are not offered.
    pub update: Option<UpdateView>,
}

#[cfg(test)]
impl Snapshot {
    /// A running app on port 4010 that uses no engine and is in no network.
    pub fn for_tests() -> Self {
        Self {
            first_run: false,
            endpoint: EndpointState::Listening { port: 4010 },
            lan: LanView { wanted: false, on: false, key: None, problem: None },
            engines: Vec::new(),
            found: Vec::new(),
            adding_engine: false,
            engine_error: None,
            settings: Settings {
                display_name: "Ada".into(),
                port: 4010,
                port_mapping: true,
                look_for_updates: true,
            },
            settings_error: None,
            rejected_saves: 0,
            settings_folder: SettingsFolder { path: PathBuf::from("D:/cfg"), fallback: None },
            notices: Vec::new(),
            activity: Activity::default(),
            network: NetworkView { sharing: true, ..Default::default() },
            update: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(feature = "window"), allow(dead_code))]
pub enum Command {
    CompleteFirstRun { display_name: String },
    /// Uses an engine in `found`. Like the next three it does nothing during first run.
    UseEngine { address: String },
    /// `key` is empty if the engine asks for none.
    AddEngine { address: Hidden, key: Hidden },
    /// Forgets it and its key. The engine goes on.
    RemoveEngine { id: EngineId },
    /// An empty `key` takes away the one that there is.
    SetEngineKey { id: EngineId, key: Hidden },
    /// Whether the page with the engines is on the screen, for others are looked for while it is.
    ShowEngines(bool),
    /// What was rejected is being edited. An engine whose name is being looked up is still added.
    ClearEngineError,
    /// The user no longer wants what was typed last. If its name is still being looked up, nothing
    /// is added.
    CancelAddingEngine,
    SaveSettings(Settings),
    /// The field that was rejected is being edited.
    ClearSettingsError,
    /// Makes a network, goes to it and opens its invitation. Like the next three it does nothing
    /// while another copy of the app has the networks, and during first run.
    CreateNetwork { name: Hidden },
    /// `text` is an invitation or a bare code. Without a `name` the one in the invitation is taken.
    /// Goes to the network if this machine is in it already.
    JoinNetwork { name: Hidden, text: Hidden },
    LeaveNetwork { id: NetworkId },
    ChooseNetwork { id: NetworkId },
    /// Has the invitation to a network in the snapshot until it is closed.
    ShowInvitation { id: NetworkId },
    CloseInvitation,
    /// What was rejected is being edited.
    ClearJoinError,
    /// Whether this machine answers for its networks.
    SetSharing(bool),
    /// Opens the endpoint to the LAN, or closes it. Off keeps the key.
    #[allow(dead_code)] // the server sends it
    SetLan(bool),
    /// Replaces the key that opens the LAN, and the old one stops at once.
    #[allow(dead_code)] // the server sends it
    NewLanKey,
    /// No more requests are let in: those in progress may finish. A waiting update is cancelled.
    #[allow(dead_code)] // the server sends it
    FinishUp,
    /// Starts the node again after it has failed.
    RetryNetwork,
    /// Asks GitHub for a newer release now, also with the switch off.
    CheckForUpdate,
    /// Fetches and installs the release that is known.
    InstallUpdate,
    /// Drops what is being downloaded or waits to be installed.
    CancelUpdate,
    /// Hides the line of what is found, failed or updated until a newer version is found.
    DismissUpdate,
    Shutdown,
}
