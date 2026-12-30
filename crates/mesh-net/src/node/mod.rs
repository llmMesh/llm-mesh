//! The running node: a thread of its own that goes online and says how it is doing.

mod announces;
mod bootstrap;
mod change;
mod dht;
mod discovery;
mod friends;
mod gate;
mod goodbye;
mod handle;
mod introduction;
mod ipv4;
mod keep;
mod limits;
mod machines;
mod member;
mod networks;
mod paths;
mod pings;
mod places;
mod ports;
mod probe;
mod proven;
mod punch;
mod quiet;
mod relay_dials;
mod relays;
mod seen;
mod streams;
mod swarm;
mod taken;
#[cfg(test)]
mod tests;
mod traffic;

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use futures::StreamExt;
use libp2p::core::ConnectedPoint;
use libp2p::core::transport::ListenerId;
use libp2p::multiaddr::Protocol;
use libp2p::swarm::{ConnectionId, SwarmEvent};
use libp2p::{Multiaddr, PeerId, Swarm, identify, ping, relay, request_response, upnp};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::addr::{ip_of, is_relayed, relay_in};
use crate::keys::NetworkKeys;
use crate::seal::minutes;
use crate::status::Step;
#[cfg(any(test, feature = "test-net"))]
use crate::testnet::TestNet;
use crate::{Friend, Identity, KnownRelay, Memory, NetworkId, Phase, Ports, Status};
use announces::Announces;
use bootstrap::Bootstrap;
use change::Changes;
use discovery::{Discovery, Found, IpfsDht};
pub use handle::Handle;
use handle::{Command, Ended, Shared};
use limits::Shares;
use member::{Answer, MOST_HOME_ADDRS, Request};
use networks::{Networks, Todo};
use paths::{Lan, Reach};
use quiet::Quiet;
use relays::Relays;
use seen::Seen;
use streams::{Arrived, Waiting, Wish};
pub use streams::{Holder, Incoming, MemberStream, Need, OpenError, Streams};
use swarm::{Behaviour, BehaviourEvent};
use traffic::Traffic;

/// Once online, how long bootstrap peers are left alone for others to be met that relay.
const MEET_OTHERS: Duration = Duration::from_secs(5);
/// The same, once the bootstrap query is over and only its last answers may still be on their way.
const MEET_LAST: Duration = Duration::from_secs(1);
/// How long after a change of the listen addresses friends are told. A change of network is several,
/// one right after the other.
const TELL_HOME_AFTER: Duration = Duration::from_millis(250);
/// How often the status takes in the byte counts. They change with everything that happens, and
/// each change is a status sent.
const COUNT_EVERY: Duration = Duration::from_secs(1);
/// How long the connections may take to close when the node ends. [`LAST_WORDS`] come on top.
const CLOSE_WITHIN: Duration = Duration::from_millis(200);
/// How long the node stays after that, for the last messages of its QUIC connections to go out.
const LAST_WORDS: Duration = Duration::from_millis(10);

/// What a node is started with.
#[derive(Debug)]
pub struct Options {
    pub identity: Identity,
    /// The peers through which the network is entered.
    pub bootstrap: Vec<Multiaddr>,
    /// Whether to ask the router to open a port.
    pub port_mapping: bool,
    /// Where to listen, if nobody else does. Those of the last run, so that friends still find this
    /// node: see [`Handle::memory`].
    pub ports: Ports,
    /// The relay of the last run, for the same reason.
    pub relay: Option<KnownRelay>,
    pub test: TestSwitches,
    /// Every interface. Tests stay on 127.0.0.1.
    pub(crate) listen: Vec<Multiaddr>,
    /// Of the connections that others may make.
    pub(crate) shares: Shares,
}

/// For tests and checks only.
///
/// Other crates start from the default and set what they want: with the feature `test-net` there are
/// fields that they cannot name.
#[derive(Default, Clone, Copy, Debug)]
#[non_exhaustive]
pub struct TestSwitches {
    /// Loopback and private addresses are as good as public ones.
    pub allow_loopback: bool,
    /// Neither listen nor dial over IPv6.
    pub ipv4_only: bool,
    /// Never connect to a member directly before a relayed connection to it exists.
    pub relay_first: bool,
    /// Do not dial members on the LAN.
    pub no_lan: bool,
    /// Loopback is good enough for a relay, without [`Self::allow_loopback`].
    #[cfg(any(test, feature = "test-net"))]
    pub(crate) relays_on_loopback: bool,
    /// Loopback is a LAN, without [`Self::allow_loopback`] or with it.
    #[cfg(any(test, feature = "test-net"))]
    pub(crate) lan_on_loopback: bool,
    /// How long every answer to a challenge waits. The others prove to this node that they are
    /// members before it proves that it is one.
    #[cfg(any(test, feature = "test-net"))]
    pub proves_after: Duration,
    /// Neither listen nor dial over QUIC.
    #[cfg(any(test, feature = "test-net"))]
    pub no_quic: bool,
    /// Neither listen nor dial over TCP.
    #[cfg(any(test, feature = "test-net"))]
    pub no_tcp: bool,
    /// Of the two dials of a hole punch, the dialler's begins only once the other one has come in.
    #[cfg(test)]
    pub(crate) dialler_is_late: bool,
    /// How long a connection stays that serves nothing, if not as long as usual.
    #[cfg(test)]
    pub(crate) idle: Option<Duration>,
    /// How often every connection is pinged, if not as often as usual.
    #[cfg(test)]
    pub(crate) pings_every: Option<Duration>,
    /// For how long a relay at which this node is to reserve is dialled by one alone, if not as long as
    /// usual.
    #[cfg(test)]
    pub(crate) relay_alone_for: Option<Duration>,
}

impl TestSwitches {
    /// Those that go for the address of a server, whether it relays or not.
    fn for_servers(self) -> Self {
        #[cfg(any(test, feature = "test-net"))]
        if self.relays_on_loopback {
            return Self {
                allow_loopback: true,
                ..self
            };
        }
        self
    }

    fn has_quic(self) -> bool {
        #[cfg(any(test, feature = "test-net"))]
        return !self.no_quic;
        #[cfg(not(any(test, feature = "test-net")))]
        true
    }

    fn has_tcp(self) -> bool {
        #[cfg(any(test, feature = "test-net"))]
        return !self.no_tcp;
        #[cfg(not(any(test, feature = "test-net")))]
        true
    }

    /// How long a connection stays that serves nothing.
    fn idle(self) -> Duration {
        #[cfg(test)]
        if let Some(idle) = self.idle {
            return idle;
        }
        swarm::IDLE
    }

    fn lan_on_loopback(self) -> bool {
        #[cfg(any(test, feature = "test-net"))]
        return self.lan_on_loopback;
        #[cfg(not(any(test, feature = "test-net")))]
        false
    }
}

impl Options {
    /// On the public network, with port mapping.
    pub fn new(identity: Identity) -> Self {
        let every_interface = [
            "/ip4/0.0.0.0/udp/0/quic-v1",
            "/ip4/0.0.0.0/tcp/0",
            "/ip6/::/udp/0/quic-v1",
            "/ip6/::/tcp/0",
        ];
        Self {
            identity,
            bootstrap: public_bootstrap(),
            port_mapping: true,
            ports: Ports::default(),
            relay: None,
            test: TestSwitches::default(),
            listen: parse(&every_interface),
            shares: Shares::default(),
        }
    }
}

#[cfg(any(test, feature = "test-net"))]
impl Options {
    /// A node that enters `net` and never leaves 127.0.0.1, without port mapping. Loopback counts as
    /// a LAN: members meet over a relay of `net` and then connect directly. With `test.no_lan` they
    /// never do, for neither has an address to give for a hole punch: they are relayed, on and off.
    pub fn on_test_net(identity: Identity, net: &TestNet) -> Self {
        let mut options = Self::on_loopback(identity, net.bootstrap());
        options.test.relays_on_loopback = true;
        options.test.lan_on_loopback = true;
        options
    }

    /// A node that never leaves 127.0.0.1.
    fn on_loopback(identity: Identity, bootstrap: Vec<Multiaddr>) -> Self {
        Self {
            identity,
            bootstrap,
            port_mapping: false,
            ports: Ports::default(),
            relay: None,
            test: TestSwitches::default(),
            listen: parse(&["/ip4/127.0.0.1/tcp/0", "/ip4/127.0.0.1/udp/0/quic-v1"]),
            shares: Shares::EVERYTHING,
        }
    }
}

/// The IPFS network's own bootstrap peers (kubo's defaults, December 2026).
pub fn public_bootstrap() -> Vec<Multiaddr> {
    parse(&[
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmNnooDu7bfjPFoTZYxMNLWUQJyrVwtbZg5gBMjTezGAJN",
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmQCU2EcMqAqQPR2i9bChDtGNJchTbq5TbXJJ16u19uLTa",
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmbLHAnMoJPWSCR5Zhtx6BHJX9KiKNN6tpvbUcqanj75Nb",
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmcZf59bWwK5XFi76CZX8cbJ4BhTzzA3gU1ZjYZcYW3dwt",
        "/dnsaddr/va1.bootstrap.libp2p.io/p2p/12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8",
        "/ip4/104.131.131.82/tcp/4001/p2p/QmaCpDMGvV2BGHeYERUEnRQAwe3N8SzbUtfsmvsqQLuvuJ",
    ])
}

fn parse(addrs: &[&str]) -> Vec<Multiaddr> {
    let parse = |text: &&str| text.parse().expect("a valid address");
    addrs.iter().map(parse).collect()
}

/// Why a node did not start.
#[derive(Debug)]
pub enum StartError {
    /// It cannot listen on any address. Gives the reason for each.
    Listen(String),
    Thread(io::Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Listen(reasons) => write!(f, "cannot listen on any address: {reasons}"),
            Self::Thread(error) => write!(f, "cannot run the network thread: {error}"),
        }
    }
}

// No `source()`: the message above already gives the reason.
impl std::error::Error for StartError {}

/// Starts a node. When this returns it listens, and is on its way online.
pub fn start(options: Options) -> Result<Handle, StartError> {
    let port_mapping = paths::mapping_state(options.port_mapping, false, Duration::ZERO);
    let status = Status::starting(options.identity.peer_id(), port_mapping);
    let memory = Memory {
        ports: options.ports,
        ..Memory::default()
    };
    let shared = Arc::new(Shared::new(status, memory));
    let (commands, receiver) = unbounded_channel();
    let (ready, started) = mpsc::channel();
    let thread = thread::Builder::new()
        .name("mesh-net".into())
        .spawn({
            let shared = shared.clone();
            move || {
                // Dropped last, also when the thread panics.
                let _ended = Ended(&shared);
                run(options, &shared, receiver, &ready);
            }
        })
        .map_err(StartError::Thread)?;
    // Dropped here on an error, which waits for the thread.
    let handle = Handle {
        shared,
        commands,
        thread: Some(thread),
    };
    match started.recv() {
        Ok(started) => started.map(|()| handle),
        Err(_) => Err(StartError::Thread(io::Error::other("it ended at once"))),
    }
}

/// The thread's whole life. `ready` gets one message: whether the node listens.
fn run(
    options: Options,
    shared: &Shared,
    // Dropped after the node and its runtime: once it is, a handle takes the node for over, and
    // another one may be started with its identity.
    mut commands: UnboundedReceiver<Command>,
    ready: &mpsc::Sender<Result<(), StartError>>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(StartError::Thread(error)));
            return;
        }
    };
    runtime.block_on(async {
        match Node::new(options, shared) {
            Ok(node) => {
                let _ = ready.send(Ok(()));
                node.run(&mut commands).await;
            }
            Err(error) => {
                let _ = ready.send(Err(error));
            }
        }
    });
}

struct Node<'a> {
    shared: &'a Shared,
    status: Status,
    /// What is published beside it.
    memory: Arc<Memory>,
    swarm: Swarm<Behaviour>,
    switches: TestSwitches,
    bootstrap_addrs: Vec<Multiaddr>,
    bootstrap: Bootstrap,
    relays: Relays,
    discovery: IpfsDht,
    announces: Announces,
    networks: Networks,
    /// Streams from peers that have yet to prove that they are members.
    early: Waiting<MemberStream>,
    lan: Lan,
    seen: Seen,
    reach: Reach,
    changes: Changes,
    /// Where it listens, reservations on relays not counted.
    listening: Vec<(ListenerId, Multiaddr)>,
    /// What friends are told of that.
    home: Vec<Multiaddr>,
    /// Of that list, 0 before there is one.
    home_number: u64,
    /// When those who have proven themselves are told of a change to it.
    tell_all_at: Option<Instant>,
    quiet: Quiet,
    traffic: Traffic,
    /// It was asked to stop. It begins no round of dials to the bootstrap peers, no reservation, no
    /// announce and no lookup any more, and deals with no change of network.
    stops: bool,
    next_count: Instant,
    started: Instant,
    /// Connections, since then.
    opened: u64,
    #[cfg(test)]
    raw_lookups: tests::Lookups,
    /// Every connection.
    open: HashMap<ConnectionId, (PeerId, ConnectedPoint)>,
}

impl<'a> Node<'a> {
    fn new(options: Options, shared: &'a Shared) -> Result<Self, StartError> {
        let traffic = Traffic::default();
        let mut swarm = swarm::build(
            options.identity.keypair(),
            &traffic,
            options.shares,
            options.test,
            options.port_mapping,
        );
        let mut listen = options.listen;
        if options.test.ipv4_only {
            listen.retain(|addr| matches!(addr.iter().next(), Some(Protocol::Ip4(_))));
        }
        swarm::listen(&mut swarm, &listen, options.ports).map_err(StartError::Listen)?;
        let now = Instant::now();
        let me = *swarm.local_peer_id();
        let bootstrap_peers = options.bootstrap.iter().filter_map(swarm::peer_of);
        let mut relays = Relays::new(bootstrap_peers.collect());
        let can_relay = |relay: &KnownRelay| {
            swarm::open_to_all(&relay.addr, options.test.for_servers()).is_some()
        };
        if let Some(relay) = options.relay.filter(can_relay) {
            // At once, and not only when somebody else has answered: friends may be waiting there.
            let addr = relay.addr.clone();
            let dial = swarm::dial_to_reserve(&mut swarm, relay.peer, addr, now);
            let peer = relay.peer;
            relays.remembered(relay);
            if let Some(dial) = dial {
                relays.dialled(peer, dial, false);
            }
        }
        Ok(Self {
            shared,
            status: Status::clone(&shared.status()),
            memory: shared.memory(),
            swarm,
            switches: options.test,
            relays,
            bootstrap_addrs: options.bootstrap,
            bootstrap: Bootstrap::new(now),
            discovery: IpfsDht::new(options.test.for_servers()),
            announces: Announces::default(),
            networks: Networks::new(me, options.test, now, SystemTime::now()),
            early: Waiting::default(),
            lan: Lan::new(options.test),
            seen: Seen::new(options.test),
            reach: Reach::new(options.port_mapping, now),
            changes: Changes::new(now, SystemTime::now()),
            listening: Vec::new(),
            home: Vec::new(),
            home_number: 0,
            tell_all_at: None,
            quiet: Quiet::new(options.test.idle(), now),
            traffic,
            stops: false,
            next_count: now,
            started: now,
            opened: 0,
            #[cfg(test)]
            raw_lookups: tests::Lookups::default(),
            open: HashMap::new(),
        })
    }

    async fn run(mut self, commands: &mut UnboundedReceiver<Command>) {
        self.live(commands).await;
        self.networks.set_clock(SystemTime::now());
        self.networks.ends();
        self.note_memory();
        self.shared.publish(self.status.clone(), &self.memory, None);
        self.close_all().await;
    }

    /// Returns when the node is to end.
    async fn live(&mut self, commands: &mut UnboundedReceiver<Command>) {
        loop {
            let deadline = self.advance(Instant::now());
            // The members of the networks that it is in are not told. It is still one of them, and
            // offline. Those of a network that was left are, and have a second for it in any case.
            if self.stops && !self.networks.is_parting() {
                return;
            }
            tokio::select! {
                event = self.swarm.select_next_some() => self.on_event(event, Instant::now()),
                command = commands.recv(), if !self.stops => match command {
                    Some(Command::Stop) | None if self.networks.is_parting() => self.wind_down(),
                    Some(Command::Stop) | None => return,
                    Some(Command::Join(keys, friends)) => self.join(keys, friends, Instant::now()),
                    Some(Command::Leave(id)) => self.leave(id, Instant::now()),
                    Some(Command::Open(wish)) => self.open(wish),
                    #[cfg(any(test, feature = "test-net"))]
                    Some(Command::Panic) => panic!("asked to, by a test"),
                    // Holds up the thread, which runs everything the node has.
                    #[cfg(any(test, feature = "test-net"))]
                    Some(Command::Freeze(frozen, until)) => {
                        let _ = frozen.send(());
                        let _ = until.recv();
                    }
                    #[cfg(test)]
                    Some(Command::Raw(raw)) => self.on_raw(raw, Instant::now()),
                },
                () = self.networks.freed() => {}
                () = sleep_until(deadline) => {}
            }
        }
    }

    /// Closes every connection, so that the other ends know at once: one of them may be answering a
    /// request of this node. Of a TCP connection the system would tell them, and of a QUIC one
    /// nobody. They would find out by their pings, after most of a minute.
    async fn close_all(&mut self) {
        let peers: Vec<_> = self.swarm.connected_peers().copied().collect();
        for peer in peers {
            // Fails only if it is not connected.
            let _ = self.swarm.disconnect_peer_id(peer);
        }
        let closed = async {
            while self.swarm.network_info().num_peers() > 0 {
                self.swarm.select_next_some().await;
            }
        };
        // An end that is silent is not waited for.
        let _ = tokio::time::timeout(CLOSE_WITHIN, closed).await;
        // The library counts a QUIC connection as closed a moment before a task of its own sends
        // the message.
        tokio::time::sleep(LAST_WORDS).await;
    }

    /// Goes on only until those are told that are to hear of a leaving.
    fn wind_down(&mut self) {
        self.stops = true;
        self.changes.stop();
    }

    /// Does what is due and publishes the outcome. Returns when to do so again if nothing happens
    /// before.
    fn advance(&mut self, now: Instant) -> Option<Instant> {
        self.networks.set_clock(SystemTime::now());
        if !self.stops && self.bootstrap.due().is_some_and(|due| due <= now) {
            let dials = swarm::dial(&mut self.swarm, &self.bootstrap_addrs);
            self.bootstrap.round_started(now, dials);
        }
        let (connections, outside) = (self.connections(), self.outside());
        // This cannot come often: a round of dials must have failed since the last time, and there is
        // one in 30 s at most, or one after each change of network.
        if self.bootstrap.settle(now, outside) && !self.stops {
            self.networks.start_over(now);
        }
        self.networks.set_online(outside > 0, now);
        if self.changes.is_due(now, SystemTime::now()) {
            self.network_changed(now);
        }

        for listener in self.relays.overdue(now) {
            self.relays.closed(listener, now);
            self.swarm.remove_listener(listener);
        }
        // While offline every relay would fail, and be the last choice later on.
        while !self.stops
            && outside > 0
            && let Some((peer, addr)) = self.relays.pick(now, |peer| self.swarm.is_connected(peer))
        {
            if !self.swarm.is_connected(&peer) || !self.relays.has_reached(&peer) {
                match swarm::dial_to_reserve(&mut self.swarm, peer, addr, now) {
                    Some(dial) => self.relays.dialled(peer, dial, true),
                    None => self.relays.not_asked(peer, now),
                }
                continue;
            }
            match self.swarm.listen_on(swarm::through(peer, addr)) {
                Ok(listener) => self.relays.asked(peer, listener, now),
                Err(_) => self.relays.not_asked(peer, now),
            }
        }

        // Those that were asked may refuse.
        let relays_missing = usize::from(self.relays.held()) < relays::WANTED;
        self.discovery.limit_walk(&mut self.swarm, relays_missing);

        self.announces
            .addresses(self.swarm.external_addresses(), now);
        if !self.stops {
            let addrs: Vec<_> = self.swarm.external_addresses().cloned().collect();
            let at = minutes(SystemTime::now());
            for keys in self.announces.due(now) {
                self.announces.begun(keys.key);
                let swarm = &mut self.swarm;
                if self.discovery.announce(swarm, &keys, &addrs, at).is_none() {
                    self.announces.ended(keys.key, false, now);
                }
            }
        }

        self.advance_networks(now);
        if !self.stops && self.tell_all_at.is_some_and(|at| at <= now) {
            self.tell_all_at = None;
            for peer in self.networks.proven().collect::<Vec<_>>() {
                self.tell_home(peer);
            }
        }
        let mut has_found = false;
        if !self.stops {
            for found in self.discovery.advance(&mut self.swarm, now) {
                has_found = true;
                self.on_found(found, now);
            }
        }
        let has_word = self.seen.tick(now);
        if self.seen.set_first(self.relays.serving()) || has_word {
            self.is_seen();
        }
        self.swarm.behaviour_mut().punch.tick(now);
        self.swarm.behaviour_mut().relay_dials.tick(now);
        let networks = &self.networks;
        let proven = self.early.proven(now, |peer| networks.is_verified(peer));
        for stream in &proven {
            networks.given_out(stream.connection(), now);
        }
        self.close_unneeded(now);
        self.note_steps(now, connections);

        let node = &mut self.status.node;
        node.phase = self.bootstrap.phase();
        node.relays = self.relays.held();
        node.connections = connections;
        node.reachable = self.reach.reachable();
        node.port_mapping = self.reach.port_mapping(now);
        if self.next_count <= now {
            self.next_count = now + COUNT_EVERY;
            node.bytes_in = self.traffic.bytes_in();
            node.bytes_out = self.traffic.bytes_out();
        }
        self.status.networks = self.networks.status();
        self.note_memory();
        let own = self.swarm.external_addresses();
        let way = networks::way_to(*self.swarm.local_peer_id(), own, self.switches);
        let way = way.filter(|_| self.outside() > 0 && !self.stops);
        self.shared.publish(self.status.clone(), &self.memory, way);
        // Whoever gets one finds its member verified in the status.
        for stream in proven {
            self.shared.deliver(stream);
        }

        let begins = [
            self.bootstrap.due(),
            self.relays.deadline(now),
            self.announces.deadline(),
            self.discovery.deadline(now),
            self.tell_all_at,
            // What was found has yet to be acted on.
            has_found.then_some(now),
        ];
        // What is due and not begun would be due again at once, and the node do nothing else.
        let begins = begins.into_iter().filter(|_| !self.stops);
        let deadlines = [
            self.networks.deadline(),
            self.swarm.behaviour().punch.deadline(),
            self.swarm.behaviour().relay_dials.deadline(),
            self.early.deadline(),
            self.quiet.deadline(),
            self.reach.deadline(now),
            self.seen.deadline(),
            Some(self.changes.deadline()),
        ];
        begins.chain(deadlines).flatten().min()
    }

    /// Brings up to date what the next run is to have.
    fn note_memory(&mut self) {
        let listening = self.listening.iter().map(|(_, addr)| addr);
        let ports = ports::of(listening);
        // While it listens nowhere, the last ones are still the best guess.
        let ports = Ports {
            udp: ports.udp.or(self.memory.ports.udp),
            tcp: ports.tcp.or(self.memory.ports.tcp),
        };
        let relay = self.relays.to_remember();
        if self.networks.has_friends_news()
            || (ports, relay) != (self.memory.ports, self.memory.relay.as_ref())
        {
            self.memory = Arc::new(Memory {
                ports,
                relay: relay.cloned(),
                networks: self.networks.friends(),
            });
        }
    }

    /// This machine's network changed. What was learned in the old one is learned anew, without waiting
    /// for the schedule. Connections that still work stay: each is pinged, and goes if it does not
    /// answer.
    fn network_changed(&mut self, now: Instant) {
        // Those on relays go with their reservations.
        let reached = self.swarm.external_addresses();
        let reached = reached.filter(|addr| !is_relayed(addr));
        for addr in reached.cloned().collect::<Vec<_>>() {
            self.swarm.remove_external_address(&addr);
        }
        self.reach.forget(now);
        let open = self.quiet.open();
        let behaviour = self.swarm.behaviour_mut();
        behaviour.probe.forget();
        behaviour.introduction.network_changed();
        self.seen.network_changed();
        self.relays.network_changed(now);
        behaviour.look_for_router_again(&self.listening);
        behaviour.ping.ping_now(open);
        self.bootstrap.network_changed(now);
        self.announces.network_changed(now);
        self.networks.start_over(now);
    }

    /// Something was said of where this node is seen, or whose word counts most.
    fn is_seen(&mut self) {
        let behaviour = self.swarm.behaviour_mut();
        for addr in self.seen.to_test() {
            behaviour.probe.test(&addr);
        }
        behaviour.punch.offer(self.seen.offered());
    }

    /// The listen addresses changed.
    fn listens(&mut self, now: Instant) {
        let ips = self.listening.iter().filter_map(|(_, addr)| ip_of(addr));
        let ips: Vec<_> = ips.collect();
        let has_moved = self.lan.moved(&ips);
        self.changes.listens_on(ips.into_iter().collect(), now);

        let addrs: Vec<_> = self
            .listening
            .iter()
            .map(|(_, addr)| addr.clone())
            .collect();
        let home = paths::home_addrs(&addrs, self.switches);
        if home != self.home {
            self.home = home;
            self.home_number = paths::next_number(self.home_number, SystemTime::now());
            self.tell_all_at.get_or_insert(now + TELL_HOME_AFTER);
        }
        if has_moved {
            for peer in self.networks.proven().collect::<Vec<_>>() {
                self.meet_at_home(peer, now);
            }
        }
    }

    /// Tells `peer`, which has proven itself, where this node is at home. On every connection: one may
    /// be dead without anyone knowing yet, and the library takes them in turn, whichever it is.
    fn tell_home(&mut self, peer: PeerId) {
        let connections = self.open.values().filter(|(to, _)| *to == peer).count();
        let addrs: Vec<_> = self.home.iter().map(Multiaddr::to_vec).collect();
        let number = self.home_number;
        for _ in 0..connections {
            let addrs = addrs.clone();
            let member = &mut self.swarm.behaviour_mut().member;
            // Nothing waits for the outcome: at the next proof it is told again.
            member.send_request(&peer, Request::Home { number, addrs });
        }
    }

    /// If `peer`, which has proven itself, has come through a relay of this node, that is one to keep.
    fn note_relay_of(&mut self, peer: &PeerId) {
        for (to, endpoint) in self.open.values() {
            if to == peer
                && let ConnectedPoint::Listener { local_addr, .. } = endpoint
                && let Some(relay) = relay_in(local_addr)
            {
                self.relays.has_brought_a_friend(relay);
            }
        }
    }

    /// Looks again whether `peer` can be reached through the home network, or is already, by what it
    /// has said and where this machine is now. Does nothing before it has proven itself.
    fn meet_at_home(&mut self, peer: PeerId, now: Instant) {
        if !self.networks.is_proven(&peer) {
            return;
        }
        for (id, (to, endpoint)) in &self.open {
            if *to == peer {
                let link = self.lan.link(&peer, endpoint, true);
                self.networks.relink(*id, link, now);
            }
        }
        if self.stops || self.networks.is_at_home(&peer) {
            return;
        }
        let addrs = self.lan.targets(&peer);
        if !addrs.is_empty()
            && let Some(dial) = swarm::dial_member(&mut self.swarm, peer, addrs.clone())
        {
            self.lan.dialled(dial, peer, addrs);
        }
    }

    /// `peer` says where it is at home, whether it has proven itself or not.
    fn told_home(&mut self, peer: PeerId, number: u64, addrs: Vec<Vec<u8>>, now: Instant) {
        // The message may have come on a connection that has ended since.
        if !self.swarm.is_connected(&peer) {
            return;
        }
        let addrs = addrs.into_iter().take(MOST_HOME_ADDRS);
        let addrs = addrs.filter_map(|addr| Multiaddr::try_from(addr).ok());
        if self.lan.told(peer, number, addrs.collect()) {
            self.meet_at_home(peer, now);
        }
    }

    fn advance_networks(&mut self, now: Instant) {
        let is_relay = |peer: &PeerId| is_relay(&self.relays, &self.quiet, peer);
        self.networks.tick(now, is_relay);
        // Before that a lookup would end at once with nobody.
        if !self.stops
            && self.bootstrap.phase() == Phase::Online
            && self.networks.is_lookup_due(now)
            && self.discovery.can_look_up(&mut self.swarm)
        {
            for keys in self.networks.begin_lookups(now) {
                if self.discovery.lookup(&mut self.swarm, &keys).is_none() {
                    // Else its end would be waited for.
                    self.networks.lookup_done(keys.key, 0, 0, now);
                }
            }
        }
        while let Some(todo) = self.networks.next() {
            match todo {
                Todo::Dial(peer, addrs) => {
                    let dial = swarm::dial_member(&mut self.swarm, peer, addrs.clone());
                    if let Some(dial) = dial {
                        self.quiet.dialled(dial, &addrs);
                    }
                    self.networks.dialled(peer, dial, now);
                }
                Todo::Challenge(peer, network) => self.challenge(peer, network, now),
                Todo::TellLeft(peer, network) => self.tell_left(peer, network),
                // It may be gone since.
                Todo::Proven(peer) if self.networks.is_proven(&peer) => {
                    self.swarm.behaviour_mut().punch.proven(peer);
                    self.note_relay_of(&peer);
                    self.tell_home(peer);
                    self.lan.proven(&peer);
                    self.meet_at_home(peer, now);
                }
                Todo::Proven(_) => {}
                Todo::Close(connection) => {
                    // The end of the closing may be seconds away.
                    self.early.disconnected(connection);
                    self.swarm.close_connection(connection);
                }
            }
        }
        let behaviour = self.swarm.behaviour_mut();
        let is_proven = |peer: &PeerId| self.networks.is_proven(peer);
        behaviour.punch.retain_proven(is_proven);
        behaviour.keep.set(self.networks.kept());
        behaviour.gate.set_members(self.networks.listed());
        behaviour.limits.set_members(self.networks.members());
    }

    fn note_steps(&mut self, now: Instant, connections: usize) {
        for (kind, requests) in self.discovery.steps(&self.swarm) {
            self.shared.note(Step {
                at: now.saturating_duration_since(self.started),
                kind,
                requests,
                connections,
                opened: self.opened,
                bytes_in: self.traffic.bytes_in(),
                bytes_out: self.traffic.bytes_out(),
            });
        }
    }

    fn close_unneeded(&mut self, now: Instant) {
        if !self.quiet.is_due(now) {
            return;
        }
        let members = self.networks.members();
        let relays = self.relays.in_use().chain(self.quiet.relays()).collect();
        let in_flight = if self.discovery.is_busy(&self.swarm) {
            self.quiet.peers()
        } else {
            let mut in_flight = self.networks.in_flight();
            in_flight.extend(self.discovery.in_flight());
            in_flight
        };
        let needed = |peer: &PeerId| quiet::needed(peer, &members, &relays, &in_flight);
        // A relay passes whoever calls on over any of its connections, and only on the one with the
        // reservation are they taken. Which one of a member stays is up to `networks`.
        let reserved = self.relays.reserved();
        let reserved = reserved.filter(|relay| !self.networks.is_proven(relay));
        let dials = &self.swarm.behaviour().relay_dials;
        let extra = reserved.flat_map(|relay| dials.extra(relay)).collect();
        for connection in self.quiet.tick(now, needed, &extra) {
            self.swarm.close_connection(connection);
        }
    }

    fn challenge(&mut self, peer: PeerId, network: NetworkId, now: Instant) {
        let nonce = fresh_nonce();
        let Some(challenge) = self.networks.challenge(peer, network, nonce) else {
            return;
        };
        let member = &mut self.swarm.behaviour_mut().member;
        let request = member.send_request(&peer, Request::Challenge(challenge));
        self.networks.sent(request, peer, network, nonce, now);
    }

    fn tell_left(&mut self, peer: PeerId, network: NetworkId) {
        let Some(left) = self.networks.farewell(peer, network, fresh_nonce()) else {
            return;
        };
        let request = self.swarm.behaviour_mut().member.send_request(&peer, left);
        self.networks.telling(request, peer, network);
    }

    fn join(&mut self, keys: NetworkKeys, friends: Vec<Friend>, now: Instant) {
        self.networks.set_clock(SystemTime::now());
        if let Some(keys) = self.networks.join(keys, friends, now) {
            self.announces.add(keys, now);
        }
    }

    fn leave(&mut self, id: NetworkId, now: Instant) {
        if let Some(key) = self.networks.leave(id, now) {
            self.announces.remove(key);
            self.discovery.withdraw(key);
        }
    }

    fn open(&mut self, wish: Wish) {
        let Wish { peer, need, reply } = wish;
        match self.networks.route(&peer, need) {
            Ok((connection, place)) => {
                let streams = &mut self.swarm.behaviour_mut().streams;
                streams.open(connection, peer, place, reply);
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn arrived(&mut self, arrived: Arrived, now: Instant) {
        let Arrived {
            peer,
            connection,
            stream,
        } = arrived;
        let Some(place) = self.networks.place_on(connection) else {
            return;
        };
        let stream = MemberStream::new(peer, stream, place);
        if self.networks.is_verified(&peer) {
            self.give_out(stream, now);
        } else if self.networks.is_listed(&peer) {
            self.early.add(peer, connection, stream, now);
        }
        // Anybody else's ends here. A member opens one only once this node has answered its challenge,
        // and is listed by then.
    }

    fn give_out(&self, stream: MemberStream, now: Instant) {
        self.networks.given_out(stream.connection(), now);
        self.shared.deliver(stream);
    }

    fn connections(&self) -> usize {
        let info = self.swarm.network_info();
        info.connection_counters().num_established() as usize
    }

    /// The connections that show that the internet is there: those to anyone but the members, who may
    /// be on the LAN. Also those to a member that serves this node, for anyone can have a server
    /// listed as one. Counted anew each time, for a peer becomes a member, or ceases to be one, while
    /// it is connected.
    fn outside(&self) -> usize {
        let met = self.networks.met();
        let is_outside = |(connection, peer): &(ConnectionId, PeerId)| {
            let is_met = met.contains(peer) || self.networks.is_closing(*connection);
            !is_met || self.relays.serves(peer)
        };
        self.quiet.open().filter(is_outside).count()
    }

    fn on_event(&mut self, mut event: SwarmEvent<BehaviourEvent>, now: Instant) {
        for found in self.discovery.on_event(&mut self.swarm, &mut event, now) {
            self.on_found(found, now);
        }
        if swarm::walked(&event) {
            self.relays.bootstrap_from(now + MEET_LAST);
        }
        match event {
            SwarmEvent::ConnectionEstablished {
                peer_id,
                connection_id,
                endpoint,
                ..
            } => {
                self.opened += 1;
                let reached = match &endpoint {
                    ConnectedPoint::Dialer { address, .. } => {
                        relays::relay_addr(address, &[], self.switches)
                    }
                    ConnectedPoint::Listener { .. } => None,
                };
                self.relays.connected(&peer_id, reached);
                let has_more = self.lan.ended(connection_id);
                self.lan.connected(&peer_id);
                let is_proven = self.networks.is_proven(&peer_id);
                let link = self.lan.link(&peer_id, &endpoint, is_proven);
                self.networks.connected(connection_id, peer_id, link, now);
                if let ConnectedPoint::Dialer { address, .. } = &endpoint {
                    self.networks.reached(connection_id, address);
                }
                let (ConnectedPoint::Dialer { address: route, .. }
                | ConnectedPoint::Listener {
                    local_addr: route, ..
                }) = &endpoint;
                self.quiet.connected(connection_id, peer_id, route, now);
                if self.outside() > 0 {
                    self.relays.bootstrap_from(now + MEET_OTHERS);
                }
                self.open.insert(connection_id, (peer_id, endpoint));
                if is_proven {
                    self.note_relay_of(&peer_id);
                }
                if let Some(peer) = has_more {
                    self.meet_at_home(peer, now);
                }
            }
            SwarmEvent::ConnectionClosed {
                connection_id,
                peer_id,
                num_established,
                ..
            } => {
                self.open.remove(&connection_id);
                if num_established == 0 {
                    self.lan.gone(&peer_id);
                }
                self.networks.disconnected(connection_id, now);
                self.quiet.disconnected(connection_id);
                self.early.disconnected(connection_id);
            }
            SwarmEvent::OutgoingConnectionError {
                connection_id,
                error,
                ..
            } => {
                self.bootstrap.dial_failed(connection_id);
                let is_online = self.outside() > 0;
                self.relays.dial_failed(connection_id, is_online, now);
                match swarm::wrong_peer_at(&error) {
                    Some(addr) => self.networks.wrong_peer(connection_id, &addr, now),
                    None => self.networks.dial_failed(connection_id, now),
                }
                self.quiet.dial_failed(connection_id);
                if let Some(peer) = self.lan.ended(connection_id) {
                    self.meet_at_home(peer, now);
                }
            }
            SwarmEvent::NewListenAddr {
                listener_id,
                address,
            } if !is_relayed(&address) => {
                self.listening.push((listener_id, address));
                self.listens(now);
                // That is no change of network, but the first dials may have been too early.
                if self.changes.is_starting(now) && !self.stops {
                    self.bootstrap.network_changed(now);
                }
            }
            SwarmEvent::ExpiredListenAddr {
                listener_id,
                address,
            } if !is_relayed(&address) => {
                let expired = (listener_id, address);
                self.listening.retain(|listening| *listening != expired);
                self.listens(now);
                let (_, address) = expired;
                let lost = ip_of(&address).map(|ip| self.reach.lost(ip));
                for addr in lost.into_iter().flatten() {
                    self.swarm.remove_external_address(&addr);
                }
            }
            SwarmEvent::ListenerClosed { listener_id, .. } => {
                self.listening.retain(|(id, _)| *id != listener_id);
                self.listens(now);
                if self.changes.is_new(now, SystemTime::now()) {
                    self.relays.network_changed(now);
                }
                if let Some((relay, addr)) = self.relays.closed(listener_id, now) {
                    // The library forgets it only when the connection to the relay closes, which
                    // is later when the relay just refused to renew.
                    let me = Protocol::P2p(*self.swarm.local_peer_id());
                    let addr = swarm::through(relay, addr).with(me);
                    self.swarm.remove_external_address(&addr);
                }
            }
            SwarmEvent::Behaviour(event) => self.on_behaviour_event(event, now),
            _ => {}
        }
    }

    fn on_behaviour_event(&mut self, event: BehaviourEvent, now: Instant) {
        match event {
            BehaviourEvent::Introduction(identify::Event::Received {
                connection_id,
                peer_id,
                info,
            }) => {
                self.networks.introduced(peer_id, &info.protocols);
                if info.protocols.contains(&relay::HOP_PROTOCOL_NAME)
                    && let Some((_, reached)) = self.open.get(&connection_id)
                    && reached.is_dialer()
                    && !reached.is_relayed()
                    && let Some(addr) = relays::relay_addr(
                        reached.get_remote_address(),
                        &info.listen_addrs,
                        self.switches,
                    )
                {
                    self.relays.offered(peer_id, addr);
                }
                if self.seen.says(peer_id, &info.observed_addr, now) {
                    self.is_seen();
                }
            }
            BehaviourEvent::Punch(event) => match event {
                punch::Event::Failed(peer) => self.networks.punch_failed(peer, now),
                punch::Event::Failing(peer) => self.networks.punch_failing(peer, now),
            },
            BehaviourEvent::Probe(event) => match event {
                probe::Event::Asked(connection) => self.quiet.used(connection, now),
                probe::Event::Tested { addr, reached } => self.reach.tested(&addr, reached),
            },
            BehaviourEvent::RelayDials(relay_dials::Event::Begin(options)) => {
                let dial = options.connection_id();
                if self.relays.waits_for(dial) && !self.stops && self.swarm.dial(options).is_err() {
                    let is_online = self.outside() > 0;
                    self.relays.dial_failed(dial, is_online, now);
                }
            }
            BehaviourEvent::Upnp(event) => match event {
                upnp::Event::NewExternalAddr(addr) => {
                    self.swarm.behaviour_mut().probe.test_mapped(&addr);
                    self.reach.mapped(addr);
                }
                upnp::Event::ExpiredExternalAddr(addr) => self.reach.unmapped(&addr),
                // The status says so after 30 s without a mapping.
                upnp::Event::GatewayNotFound | upnp::Event::NonRoutableGateway => {}
            },
            BehaviourEvent::Relay(relay::client::Event::ReservationReqAccepted {
                relay_peer_id,
                ..
            }) => self.relays.accepted(relay_peer_id),
            BehaviourEvent::Ping(ping::Event {
                connection, result, ..
            }) => match result {
                Ok(rtt) => self.networks.ping_answered(connection, rtt, now),
                // It is there, and speaks no ping.
                Err(ping::Failure::Unsupported) => {}
                Err(_) => self.networks.ping_failed(connection, now),
            },
            BehaviourEvent::Member(event) => self.on_member_event(event, now),
            BehaviourEvent::Streams(arrived) => self.arrived(arrived, now),
            _ => {}
        }
    }

    fn on_member_event(&mut self, event: member::Event, now: Instant) {
        use request_response::{Event, Message, OutboundFailure};
        match event {
            Event::Message { peer, message, .. } => match message {
                Message::Request {
                    request, channel, ..
                } => {
                    let answer = match request {
                        Request::Challenge(challenge) => {
                            self.networks.challenged(peer, &challenge, now)
                        }
                        Request::Left { hello, nonce } => {
                            self.networks.left(peer, &hello, &nonce, now);
                            Answer::Noted
                        }
                        Request::Home { number, addrs } => {
                            self.told_home(peer, number, addrs, now);
                            Answer::Noted
                        }
                    };
                    // Refused if the connection is gone.
                    let member = &mut self.swarm.behaviour_mut().member;
                    let _ = member.send_response(channel, answer);
                }
                Message::Response {
                    request_id,
                    response,
                } => self.networks.answered(request_id, Some(response), now),
            },
            Event::OutboundFailure {
                request_id,
                error: OutboundFailure::ConnectionClosed,
                ..
            } => self.networks.cut_off(request_id, now),
            Event::OutboundFailure { request_id, .. } => {
                self.networks.answered(request_id, None, now);
            }
            Event::InboundFailure { .. } | Event::ResponseSent { .. } => {}
        }
    }

    fn on_found(&mut self, found: Found, now: Instant) {
        #[cfg(test)]
        self.raw_lookups.on_found(&found);
        match found {
            Found::Announced { key, ok } => {
                self.announces.ended(key, ok, now);
                if ok {
                    self.networks.announced(key, now);
                }
            }
            Found::Machine { key, peer, addrs } => {
                let clock = minutes(SystemTime::now());
                self.networks.found(key, peer, &addrs, clock, now);
            }
            Found::LookupDone {
                key,
                machines,
                ignored,
            } => self.networks.lookup_done(key, machines, ignored, now),
        }
    }
}

/// Whether a reservation, a relayed connection or a dial under way goes through `peer`: closing its
/// connection would cut that.
fn is_relay(relays: &Relays, quiet: &Quiet, peer: &PeerId) -> bool {
    relays.is_in_use(peer) || quiet.relays().contains(peer)
}

fn fresh_nonce() -> [u8; 32] {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).expect("the operating system provides random bytes");
    nonce
}

/// For ever when there is no deadline.
async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}
