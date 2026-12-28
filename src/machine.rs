//! One whole machine but for its window: the core, the proxy and the node, tied to each other. The
//! app starts one; the tests of [`crate::whole_machines`] start several.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::mpsc::UnboundedReceiver;
use mesh_net::wire::PeerStatus;

use crate::config::{Config, Loaded};
use crate::core::state::{Snapshot, TimeOfDay};
use crate::core::{self, AtWork, CoreDeps, CoreHandle, Inbox};
use crate::engines::{self, Address, Engine, EngineControl, Leads, LookupId, News};
use crate::network::life::{
    Membership, NodeControl, NodeNews, NodeProblem, NodeSink, StartNode, node_control,
};
use crate::proxy::{
    self, Endpoint, Limits, MayLeave, MembersCell, Opened, OwnStatus, PortProblem, ServingCell,
    Wiring,
};

const CORE_TICK: Duration = Duration::from_millis(200);
/// A second more than the node may take to end, so that it is not cut off at the very end of that.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(6);

/// What a machine is started with. The rest is the same for all.
pub struct Outside {
    /// The settings folder.
    pub config_dir: PathBuf,
    /// Values shown on first run.
    pub defaults: Config,
    /// The ports of this computer at which engines are looked for.
    pub engine_ports: Vec<u16>,
    pub start_node: StartNode,
    /// The local time of day. Must not block.
    pub clock: Arc<dyn Fn() -> TimeOfDay + Send + Sync>,
}

/// Starts it with what its settings folder holds. The receiver gets every published snapshot.
pub fn start(outside: Outside, inbox: Inbox) -> (CoreHandle, UnboundedReceiver<Arc<Snapshot>>) {
    let config_path = outside.config_dir.join("config.json");
    let (config, config_set_aside) = match Config::load_from(&config_path) {
        Loaded::Config(config) => (Some(config), None),
        Loaded::FirstRun => (None, None),
        Loaded::SetAside { kept_as } => (None, Some(kept_as)),
    };

    let (serving, members) = (ServingCell::default(), MembersCell::default());
    let may_leave = MayLeave::default();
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
        may_leave: may_leave.clone(),
        members: members.clone(),
        events: inbox.request_sink(),
        news: inbox.news_sink(),
    };
    let at_work = AtWork::default();
    let has_work = at_work.clone();
    let busy = Arc::new(move |engine| has_work.has(engine));
    let engines: Arc<dyn EngineControl> =
        match engines::start(outside.engine_ports, busy, inbox.engine_sink()) {
            Ok(follower) => Arc::new(follower),
            Err(e) => {
                eprintln!("engines: cannot start: {e}");
                Arc::new(NoFollower(inbox.engine_sink()))
            }
        };
    let news = inbox.node_sink();
    let networks_path = outside.config_dir.join("networks.json");
    let keys_path = outside.config_dir.join("engine-keys.json");
    let (endpoint, node): (Arc<dyn Endpoint>, Arc<dyn NodeControl>) =
        match proxy::start(wiring, Limits::APP) {
            Ok(proxy) => {
                let node =
                    node_control(outside.config_dir, outside.start_node, proxy.clone(), news);
                (Arc::new(proxy), Arc::new(node))
            }
            Err(e) => {
                eprintln!("proxy: cannot start: {e}");
                (Arc::new(NoEndpoint), Arc::new(NoNode(news)))
            }
        };

    let deps = CoreDeps {
        config_path,
        config,
        config_set_aside,
        defaults: outside.defaults,
        endpoint,
        engines,
        at_work,
        keys_path,
        serving,
        own,
        may_leave,
        members,
        networks_path,
        node,
        clock: outside.clock,
        tick: CORE_TICK,
        shutdown_timeout: SHUTDOWN_TIMEOUT,
    };
    core::spawn(deps, inbox)
}

/// Stands in when the proxy cannot start: opens no port.
struct NoEndpoint;

impl Endpoint for NoEndpoint {
    fn open(&self, _port: u16) -> Result<Opened, PortProblem> {
        Err(PortProblem::Other)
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

    fn stop(&self) {}
}
