//! The core with networks: a node that is none, and a proxy that the test plays.

use mesh_net::wire::PeerModel;
use mesh_net::{
    Family, Link, Lookup, MemberState, MemberStatus, NetworkStatus, NodeStatus, PeerId, Phase,
    PortMapping, Reachable, Rejection, Status, Transport,
};

use super::*;
use crate::network::file::{NetworksFile, Saved};
use crate::network::invitation::Hidden;
use crate::network::life::{NodeNews, NodeProblem, NodeSink};
use crate::private_file::Contents;
use crate::proxy::{Member, NewsSink, PeerNews};

mod file;
mod inviting;
mod joining;
mod machines;
mod members;
mod node;
mod orders;

const DIRECT: Link =
    Link::Direct { transport: Transport::Quic, family: Family::V4, lan: false };
const LAN: Link = Link::Direct { transport: Transport::Tcp, family: Family::V6, lan: true };
const RTT: Duration = Duration::from_micros(24_600);

/// A core whose node and proxy the test plays.
struct Rig {
    h: CoreHandle,
    node: Arc<FakeNode>,
    members: MembersCell,
    own: OwnStatus,
    engines: crate::engines::NewsSink,
    news: NodeSink,
    peers: NewsSink,
    requests: Sink,
    updates: Updates,
    temp: tempfile::TempDir,
}

fn rig(setup: impl FnOnce(&mut CoreDeps, &Path)) -> Rig {
    let inbox = inbox();
    let (news, peers, requests) = (inbox.node_sink(), inbox.news_sink(), inbox.request_sink());
    let engines = inbox.engine_sink();
    let node = Arc::new(FakeNode::default());
    let mut cells = None;
    let (h, temp, updates) = harness_in(inbox, |deps, temp| {
        deps.node = node.clone();
        cells = Some((deps.members.clone(), deps.own.clone()));
        setup(deps, temp);
    });
    let (members, own) = cells.unwrap();
    Rig { h, node, members, own, engines, news, peers, requests, updates, temp }
}

/// A rig in these networks, whose node has started. The first one is chosen.
fn rig_in(networks: &[&Saved]) -> Rig {
    let rig = rig(|deps, _| write(&deps.networks_path, networks));
    rig.start();
    rig
}

fn network(name: &str) -> Saved {
    Saved { name: name.into(), code: InviteCode::generate() }
}

fn id(network: &Saved) -> NetworkId {
    network.code.network_id()
}

fn write(path: &Path, networks: &[&Saved]) {
    let chosen = networks.first().map(|network| id(network));
    let networks = networks.iter().map(|network| (*network).clone()).collect();
    NetworksFile { chosen, networks }.save_to(path).unwrap();
}

/// In the order of the numbers.
fn peer(number: u8) -> PeerId {
    PeerId::from_bytes(&[0, 8, 1, 2, 3, 4, 5, 6, 7, number]).unwrap()
}

/// This machine.
fn me() -> PeerId {
    peer(200)
}

fn member(number: u8, state: MemberState, link: Link) -> MemberStatus {
    MemberStatus {
        peer_id: peer(number),
        state,
        link,
        rtt: (link != Link::None).then_some(RTT),
        failed_punches: 0,
        no_direct_link: false,
        other_version: None,
        since: Duration::ZERO,
    }
}

fn verified(number: u8) -> MemberStatus {
    member(number, MemberState::Verified, DIRECT)
}

fn lost(number: u8) -> MemberStatus {
    member(number, MemberState::Unreachable, Link::None)
}

fn listing(network: &Saved, members: &[MemberStatus]) -> NetworkStatus {
    let looked_up = Some(Lookup { at: Duration::ZERO, machines: members.len(), ignored: 0 });
    NetworkStatus { id: id(network), announced: None, looked_up, members: members.to_vec() }
}

fn status(phase: Phase, networks: Vec<NetworkStatus>) -> Status {
    let node = NodeStatus {
        peer_id: me(),
        phase,
        relays: 0,
        reachable: Reachable::Unknown,
        port_mapping: PortMapping::Off,
        connections: 0,
        bytes_in: 0,
        bytes_out: 0,
    };
    Status { revision: 1, node, networks }
}

/// What a machine says that is ready to answer.
fn says(name: &str) -> PeerStatus {
    let models = vec![model("nine")];
    PeerStatus { name: name.into(), sharing: true, models, running: 0, waiting: 0 }
}

/// A model of a machine, with nothing to do.
fn model(name: &str) -> PeerModel {
    PeerModel { name: name.into(), running: 0, waiting: 0, tokens_per_sec: Some(18.0) }
}

impl Rig {
    fn start(&self) {
        (self.news)(NodeNews::Started { peer: me() });
    }

    fn list(&self, networks: Vec<NetworkStatus>) {
        self.tell_status(status(Phase::Online, networks));
    }

    fn tell_status(&self, status: Status) {
        (self.news)(NodeNews::Status(Arc::new(status)));
    }

    /// What `peer(number)` says, `ago` before now.
    fn hear_old(&self, number: u8, status: PeerStatus, ago: Duration) {
        let at = Instant::now().checked_sub(ago).expect("this machine runs for a minute");
        (self.peers)(PeerNews::Status { peer: peer(number), status, at });
    }

    fn hear(&self, number: u8, status: PeerStatus) {
        self.hear_old(number, status, Duration::ZERO);
    }

    fn send(&self, command: Command) {
        self.h.send(command);
    }

    /// What is shown once everything sent so far has been dealt with.
    fn view(&self) -> NetworkView {
        round_trip(&self.h);
        self.h.latest().network.clone()
    }

    /// The names and states of all machines, in order.
    fn shown(&self) -> Vec<(String, MachineState)> {
        let machines = self.view().machines.into_iter();
        machines.map(|machine| (machine.name, machine.state)).collect()
    }

    fn names(&self) -> Vec<String> {
        self.shown().into_iter().map(|(name, _)| name).collect()
    }

    /// The only machine there is.
    #[track_caller]
    fn machine(&self) -> Machine {
        let machines = self.view().machines;
        assert_eq!(machines.len(), 1, "{machines:?}");
        machines.into_iter().next().unwrap()
    }

    /// The last thing asked of the node, once everything sent so far has been dealt with.
    fn last_asked(&self) -> Option<Asked> {
        round_trip(&self.h);
        self.node.asked().pop()
    }

    fn notices(&self) -> Vec<Notice> {
        round_trip(&self.h);
        self.h.latest().notices.clone()
    }

    fn not_saved(&self) -> Vec<Notice> {
        vec![Notice::NetworksNotSaved { path: networks_path(&self.temp) }]
    }

    fn file(&self) -> NetworksFile {
        round_trip(&self.h);
        saved_networks(&networks_path(&self.temp))
    }
}

fn saved_networks(path: &Path) -> NetworksFile {
    match NetworksFile::load_from(path) {
        crate::network::file::Loaded::Read(file) => file,
        other => panic!("no networks file: {other:?}"),
    }
}

/// The name and the id of each.
fn listed_in(file: &NetworksFile) -> Vec<(&str, NetworkId)> {
    file.networks.iter().map(|saved| (saved.name.as_str(), id(saved))).collect()
}

fn create(name: &str) -> Command {
    Command::CreateNetwork { name: name.into() }
}

fn join(name: &str, text: impl Into<Hidden>) -> Command {
    Command::JoinNetwork { name: name.into(), text: text.into() }
}

/// `assert!`s say no more than this: a failure must not print a code.
#[track_caller]
fn assert_no_code(text: &str, code: &str) {
    for group in code.split('-') {
        assert!(!text.contains(group), "a part of a code is in it");
    }
}

fn settings_in(rig: &Rig) -> Settings {
    rig.h.latest().settings.clone()
}

/// The end of the id, as it goes behind a name.
fn mark(number: u8) -> String {
    let id = peer(number).to_base58();
    format!(" · {}", &id[id.len() - 4..])
}
