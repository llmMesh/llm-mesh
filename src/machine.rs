//! One whole machine but for its window: the core, the proxy and the node, tied to each other. The
//! app starts one; the tests of [`crate::whole_machines`] start several.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::mpsc::UnboundedReceiver;
use mesh_net::wire::PeerStatus;

use crate::config::{Config, Loaded};
use crate::core::state::{HasStarted, RestartCell, SettingsFolder, Snapshot, TimeOfDay};
use crate::core::updates::Times;
use crate::core::{self, AtWork, CoreDeps, CoreHandle, Inbox};
use crate::engines::{self, Address, Engine, EngineControl, Leads, LookupId, News};
use crate::network::life::{
    Membership, NodeControl, NodeNews, NodeProblem, NodeSink, StartNode, node_control,
};
use crate::proxy::{
    self, Endpoint, Gate, LanCell, Limits, MembersCell, Opened, OwnStatus, PortProblem,
    ServingCell, Wiring,
};
use crate::update::restart::After;
use crate::update::{UpdateControl, UpdateSink};

/// The ports that engines have by default: Ollama, LM Studio, llama.cpp and PolyStrata, KoboldCpp,
/// vLLM, Jan, GPT4All, text-generation-webui.
pub const USUAL_PORTS: [u16; 8] = [11434, 1234, 8080, 5001, 8000, 1337, 4891, 5000];
const CORE_TICK: Duration = Duration::from_millis(200);
/// A second more than the node may take to end, so that it is not cut off at the very end of that.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(6);

/// Starts the update thread.
pub type StartUpdate =
    Box<dyn FnOnce(UpdateSink) -> std::io::Result<Arc<dyn UpdateControl>> + Send>;

/// What a machine is started with. The rest is the same for all.
pub struct Outside {
    /// The settings folder.
    pub config_dir: PathBuf,
    /// Why the per-user folder is used instead of the one beside the program.
    pub settings_fallback: Option<String>,
    /// The `--config-dir` given, to pass on to the next program after an update.
    pub restart_config_dir: Option<PathBuf>,
    /// Values shown on first run.
    pub defaults: Config,
    /// The ports of this computer at which engines are looked for.
    pub engine_ports: Vec<u16>,
    pub start_node: StartNode,
    /// How to start the update thread. `None` where no asset is released for this system.
    pub start_update: Option<StartUpdate>,
    /// How this copy came to run after an update.
    pub after: Option<After>,
    /// Where the restart waits until the window and the core are gone.
    pub restart: RestartCell,
    /// Set once the new program has said that it has started.
    pub has_started: HasStarted,
    /// Where the endpoint reads whether requests may be let in and when nobody is owed an answer.
    pub gate: Gate,
    /// The local time of day. Must not block.
    pub clock: Arc<dyn Fn() -> TimeOfDay + Send + Sync>,
}

/// Starts it with what its settings folder holds. The receiver gets every published snapshot.
pub fn start(outside: Outside, inbox: Inbox) -> (CoreHandle, UnboundedReceiver<Arc<Snapshot>>) {
    let Outside {
        config_dir,
        settings_fallback,
        restart_config_dir,
        defaults,
        engine_ports,
        start_node,
        start_update,
        after,
        restart,
        has_started,
        gate,
        clock,
    } = outside;
    let config_path = config_dir.join("config.json");
    let (config, config_set_aside) = match Config::load_from(&config_path) {
        Loaded::Config(config) => (Some(config), None),
        Loaded::FirstRun => (None, None),
        Loaded::SetAside { kept_as } => (None, Some(kept_as)),
    };

    let (serving, members) = (ServingCell::default(), MembersCell::default());
    let lan = LanCell::default();
    // Nobody asks before the core has said what it is.
    let own = OwnStatus::new(PeerStatus {
        name: String::new(),
        sharing: false,
        models: Vec::new(),
        running: 0,
        waiting: 0,
    });
    let wiring = Wiring {
        serving: serving.clone(),
        own: own.clone(),
        members: members.clone(),
        events: inbox.request_sink(),
        news: inbox.news_sink(),
        gate: gate.clone(),
        lan: lan.clone(),
    };
    let at_work = AtWork::default();
    let has_work = at_work.clone();
    let busy = Arc::new(move |engine| has_work.has(engine));
    let engines: Arc<dyn EngineControl> =
        match engines::start(engine_ports, busy, inbox.engine_sink()) {
            Ok(follower) => Arc::new(follower),
            Err(e) => {
                eprintln!("engines: cannot start: {e}");
                Arc::new(NoFollower(inbox.engine_sink()))
            }
        };
    let update_control = match start_update {
        Some(start) => match start(inbox.update_sink()) {
            Ok(control) => Some(control),
            Err(e) => {
                eprintln!("update: cannot start: {e}");
                None
            }
        },
        None => None,
    };
    let news = inbox.node_sink();
    let settings_folder =
        SettingsFolder { path: config_dir.clone(), fallback: settings_fallback };
    let networks_path = config_dir.join("networks.json");
    let keys_path = config_dir.join("engine-keys.json");
    let lan_key_path = config_dir.join("lan-key.json");
    let (endpoint, node): (Arc<dyn Endpoint>, Arc<dyn NodeControl>) =
        match proxy::start(wiring, Limits::APP) {
            Ok(proxy) => {
                let node = node_control(config_dir, start_node, proxy.clone(), news);
                (Arc::new(proxy), Arc::new(node))
            }
            Err(e) => {
                eprintln!("proxy: cannot start: {e}");
                (Arc::new(NoEndpoint), Arc::new(NoNode(news)))
            }
        };

    let deps = CoreDeps {
        config_path,
        settings_folder,
        config,
        config_set_aside,
        defaults,
        endpoint,
        engines,
        at_work,
        keys_path,
        serving,
        lan_key_path,
        lan,
        own,
        gate,
        members,
        networks_path,
        node,
        clock,
        tick: CORE_TICK,
        shutdown_timeout: SHUTDOWN_TIMEOUT,
        update_control,
        restart,
        has_started,
        after,
        restart_config_dir,
        update_times: Times::APP,
    };
    core::spawn(deps, inbox)
}

/// Stands in when the proxy cannot start: opens no port.
struct NoEndpoint;

impl Endpoint for NoEndpoint {
    fn open(&self, _port: u16) -> Result<Opened, PortProblem> {
        Err(PortProblem::Other)
    }

    fn open_lan(&self, _port: u16) -> Result<(), crate::proxy::LanOpenFailure> {
        Err(crate::proxy::LanOpenFailure { lan: PortProblem::Other, loopback: None })
    }

    fn close_lan(&self) -> Result<(), PortProblem> {
        Ok(())
    }

    fn stop(&self) {}
}

/// Stands in when the system can start no thread to follow engines: none of them ever answers.
struct NoFollower(engines::NewsSink);

impl EngineControl for NoFollower {
    fn follow(&self, _engines: Vec<Engine>) {}

    fn trace(&self, lookup: LookupId, _address: Address) {
        (self.0)(News::Traced { lookup, leads: Leads::Nowhere });
    }

    fn set_own_port(&self, _port: u16) {}

    fn look(&self, _always: bool) {}

    fn stop_looking(&self) {}
}

/// Stands in when the proxy cannot start: without it nobody could ask or answer.
struct NoNode(NodeSink);

impl NodeControl for NoNode {
    fn run(&self, networks: Vec<Membership>, _port_mapping: bool) {
        if !networks.is_empty() {
            (self.0)(NodeNews::Failed(NodeProblem::Start));
        }
    }

    fn stop(&self) -> bool {
        true
    }
}
