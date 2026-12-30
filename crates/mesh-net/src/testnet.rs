//! A private copy of the IPFS network on 127.0.0.1, for tests: servers that answer Kademlia
//! queries and, unless told not to, relay connections.

#![expect(
    unreachable_code,
    reason = "in what `derive(NetworkBehaviour)` writes; an attribute on the struct does not reach it"
)]
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "other crates start it, and only this crate's own tests do more with it"
    )
)]

pub(crate) mod heard;
pub(crate) mod stranger;

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use futures::StreamExt;
use libp2p::identity::Keypair;
use libp2p::kad::store::{MemoryStore, MemoryStoreConfig, RecordStore as _};
use libp2p::multiaddr::Protocol;
use libp2p::request_response::ProtocolSupport;
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, Swarm, SwarmBuilder, Transport, autonat, identify, kad, ping, relay,
    request_response,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use crate::{Handle, InviteCode, Status};
use heard::Heard;
use stranger::{FOR_EVER, Manners, PROTOCOL, Raw, Say, Stranger};

const KAD: libp2p::StreamProtocol = libp2p::StreamProtocol::new("/ipfs/kad/1.0.0");

/// Where servers listen. No system hands these ports out to whoever asks for any port, so a server
/// that is stopped for a while finds its own free when it comes back.
const PORTS: Range<u16> = 20_000..32_000;
/// Which of them is tried next. Other test programs run beside this one, and begin elsewhere.
static NEXT_PORT: LazyLock<AtomicU16> = LazyLock::new(|| {
    let any = getrandom::u32().expect("the system gives random numbers");
    AtomicU16::new(PORTS.start + (any % PORTS.len() as u32) as u16)
});

/// The next port that is free for TCP and for UDP. A plain socket finds out: the listener of the
/// library shares a port with others, so that it works says nothing.
fn free_port(next: &AtomicU16) -> u16 {
    let after = |port| {
        if port + 1 < PORTS.end {
            port + 1
        } else {
            PORTS.start
        }
    };
    for _ in PORTS {
        let port = next.try_update(Ordering::Relaxed, Ordering::Relaxed, |port| {
            Some(after(port))
        });
        let port = port.expect("there is always a next one");
        let at = (Ipv4Addr::LOCALHOST, port);
        if TcpListener::bind(at).is_ok() && UdpSocket::bind(at).is_ok() {
            return port;
        }
    }
    panic!("no port is free");
}

/// Where a server is to listen.
enum Place {
    /// Over TCP and over QUIC, at a port that nobody has.
    Somewhere,
    At(Vec<Multiaddr>),
}

/// Over TCP and over QUIC. Another program may take the port before this one does.
fn somewhere() -> Vec<Multiaddr> {
    let port = free_port(&NEXT_PORT);
    let listen = [
        format!("/ip4/127.0.0.1/tcp/{port}"),
        format!("/ip4/127.0.0.1/udp/{port}/quic-v1"),
    ];
    listen.map(|text| text.parse().unwrap()).to_vec()
}

/// Servers that know each other. Dropping it stops them all.
pub struct TestNet {
    servers: Vec<Server>,
    /// What all of them are sent.
    heard: Heard,
}

/// Announces itself as the members of a network do, and cannot prove to them that it is one of
/// them. They connect to it.
pub struct Outsider(Stranger);

impl Outsider {
    /// One that waits where the members of `code`'s network look for each other.
    pub fn start(net: &TestNet, code: &InviteCode) -> Self {
        let says_nothing = Manners {
            relayed: true,
            ..Manners::default()
        };
        Self(Stranger::start(net.bootstrap(), &code.keys(), says_nothing))
    }

    pub fn is_connected_to(&self, peer: PeerId) -> bool {
        self.0.is_connected_to(peer)
    }

    /// Opens a stream as members do, to a `peer` that is connected, and writes `bytes`. What comes
    /// back goes to the receiver, which is told if the stream ends without.
    pub fn open(&self, peer: PeerId, bytes: Vec<u8>) -> mpsc::Receiver<Vec<u8>> {
        self.0.open(peer, bytes)
    }
}

struct Server {
    /// Keeps other programs away from the port of a server without QUIC: over TCP two could share it.
    _port: Option<UdpSocket>,
    keypair: Keypair,
    /// One TCP and mostly one QUIC address. The same ones after a restart.
    addrs: Vec<Multiaddr>,
    manner: Manner,
    circle: Circle,
    running: Option<Running>,
}

/// The only servers that a lying one tells of. Nor does it tell what was announced to it.
type Circle = Option<Arc<HashSet<PeerId>>>;

/// How a server behaves beyond answering queries.
#[derive(Clone, Copy, PartialEq)]
enum Manner {
    Relays,
    DoesNotRelay,
    /// Relays, and opens another stream every 5 s on which it says nothing, so that a connection to
    /// it is never idle.
    Clings,
    /// Relays, and dials a node back to tell it whether it can be reached.
    DialsBack,
}

struct Running {
    /// Dropping it stops the server.
    stop: oneshot::Sender<()>,
    /// Has the server know nothing more of what was announced to it, and take in nothing new. Takes whom
    /// to tell then.
    forget: UnboundedSender<mpsc::Sender<()>>,
    /// Takes whom to tell once the server is frozen. Dropping it lets a frozen server go on.
    freeze: mpsc::Sender<mpsc::Sender<()>>,
    thread: JoinHandle<()>,
    reservations: Arc<Mutex<HashSet<PeerId>>>,
    circuits: Arc<Mutex<Circuits>>,
    /// The provider records that it stored, in the order in which they came.
    records: Arc<Mutex<Vec<Stored>>>,
    /// How many times it was asked who provides something.
    lookups: Arc<AtomicUsize>,
    introductions: Arc<Mutex<Introductions>>,
    /// Whoever has connected, once for each connection.
    visitors: Arc<Mutex<Vec<PeerId>>>,
}

/// What a server was told by whoever announced something, as it came.
#[derive(Clone)]
pub(crate) struct Stored {
    pub from: PeerId,
    pub key: Vec<u8>,
    pub addrs: Vec<Multiaddr>,
}

/// Who is said to announce a key, each with its addresses.
type Lies = Vec<kad::ProviderRecord>;

/// Whom a relay has connected to whom.
type Circuits = Vec<(PeerId, PeerId)>;

/// What each peer last said of itself.
type Introductions = HashMap<PeerId, identify::Info>;

#[derive(NetworkBehaviour)]
struct Behaviour {
    kad: kad::Behaviour<MemoryStore>,
    identify: identify::Behaviour,
    relay: Toggle<relay::Behaviour>,
    ping: ping::Behaviour,
    clings: Toggle<request_response::Behaviour<Raw>>,
    autonat: Toggle<autonat::v2::server::Behaviour>,
}

impl TestNet {
    /// This many servers, all of which relay. Two are enough for nodes to hold as many relays as they
    /// want.
    pub fn start(servers: usize) -> Self {
        Self::start_as(vec![Manner::Relays; servers])
    }

    /// This many servers that relay and do everything to keep whoever connects.
    pub(crate) fn start_clinging(servers: usize) -> Self {
        Self::start_as(vec![Manner::Clings; servers])
    }

    /// The same, reached over TCP only. Unlike a QUIC connection, one to such a server stays for as
    /// long as the server is frozen.
    pub(crate) fn start_clinging_on_tcp(servers: usize) -> Self {
        let mut net = Self::start_as(Vec::new());
        for _ in 0..servers {
            let (port, kept) = loop {
                let port = free_port(&NEXT_PORT);
                if let Ok(kept) = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)) {
                    break (port, kept);
                }
            };
            let listen = format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();
            let keypair = Keypair::generate_ed25519();
            let place = Place::At(vec![listen]);
            net.add_as(keypair, place, Manner::Clings, None, Vec::new());
            net.servers.last_mut().expect("it was added")._port = Some(kept);
        }
        net
    }

    /// This many servers that relay and tell whoever asks whether it can be reached.
    pub(crate) fn start_dialling_back(servers: usize) -> Self {
        Self::start_as(vec![Manner::DialsBack; servers])
    }

    /// The same, and everything that they are sent is kept.
    pub(crate) fn start_overheard(servers: usize) -> Self {
        let mut net = Self {
            servers: Vec::new(),
            heard: Heard::default(),
        };
        for _ in 0..servers {
            net.add(Manner::DialsBack, Vec::new());
        }
        net
    }

    /// Everything that `peer` has sent to the servers, each stream by itself.
    pub(crate) fn heard_from(&self, peer: PeerId) -> Vec<Vec<u8>> {
        assert!(!self.heard.is_deaf(), "nothing was kept");
        self.heard.from(peer)
    }

    /// One server for each item, which says whether it relays.
    pub(crate) fn start_with(servers: &[bool]) -> Self {
        let manner = |&relays: &bool| match relays {
            true => Manner::Relays,
            false => Manner::DoesNotRelay,
        };
        Self::start_as(servers.iter().map(manner).collect())
    }

    fn start_as(servers: Vec<Manner>) -> Self {
        let mut net = Self {
            servers: Vec::new(),
            heard: Heard::nothing(),
        };
        for manner in servers {
            net.add(manner, Vec::new());
        }
        net
    }

    /// Adds a server that relays, and that tells whoever looks `key` up that all in `lies` announce
    /// it at those addresses. An honest one takes that from each of them alone.
    pub(crate) fn add_lying(&mut self, key: &[u8], lies: Vec<(PeerId, Vec<Multiaddr>)>) {
        let key = kad::RecordKey::new(&key);
        let lie = |(peer, addrs)| kad::ProviderRecord::new(key.clone(), peer, addrs);
        self.add(Manner::Relays, lies.into_iter().map(lie).collect());
    }

    /// So many servers that lie together, and one honest server, the last, which knows them all and
    /// that `announcer` announces `key`. The liars are nearer to the key.
    pub(crate) fn start_beside_liars(
        liars: usize,
        key: &[u8],
        announcer: (PeerId, Vec<Multiaddr>),
    ) -> Self {
        let mut net = Self::start_as(Vec::new());
        let key = kad::RecordKey::new(&key);
        let distance = |server: &Keypair| {
            let id = kad::KBucketKey::from(server.public().to_peer_id());
            id.distance(&kad::KBucketKey::new(key.clone()))
        };
        let mut servers: Vec<_> = (0..2 * liars + 1)
            .map(|_| Keypair::generate_ed25519())
            .collect();
        servers.sort_by_cached_key(distance);
        let honest = servers.pop().expect("there is one at least");
        servers.truncate(liars);
        let ids = servers.iter().map(|liar| liar.public().to_peer_id());
        let circle: Circle = Some(Arc::new(ids.collect()));
        for liar in servers {
            net.add_as(
                liar,
                Place::Somewhere,
                Manner::Relays,
                circle.clone(),
                Vec::new(),
            );
        }
        let (peer, addrs) = announcer;
        let record = kad::ProviderRecord::new(key, peer, addrs);
        net.add_as(
            honest,
            Place::Somewhere,
            Manner::Relays,
            None,
            vec![record],
        );
        net
    }

    fn add(&mut self, manner: Manner, lies: Lies) {
        let keypair = Keypair::generate_ed25519();
        self.add_as(keypair, Place::Somewhere, manner, None, lies);
    }

    fn add_as(
        &mut self,
        keypair: Keypair,
        place: Place,
        manner: Manner,
        circle: Circle,
        lies: Lies,
    ) {
        let (addrs, running) = serve(
            &keypair,
            manner,
            circle.clone(),
            place,
            self.bootstrap(),
            lies,
            self.heard.clone(),
        );
        self.servers.push(Server {
            _port: None,
            keypair,
            addrs,
            manner,
            circle,
            running: Some(running),
        });
    }

    /// Every address of every server, running or not, with its peer id.
    pub(crate) fn bootstrap(&self) -> Vec<Multiaddr> {
        let of = |server: &Server| {
            let id = server.keypair.public().to_peer_id();
            let addrs = server.addrs.clone().into_iter();
            addrs.map(move |addr| addr.with(Protocol::P2p(id)))
        };
        self.servers.iter().flat_map(of).collect()
    }

    pub(crate) fn peer_ids(&self) -> Vec<PeerId> {
        let id = |server: &Server| server.keypair.public().to_peer_id();
        self.servers.iter().map(id).collect()
    }

    /// Returns once the server is gone and its ports are free.
    pub(crate) fn stop(&mut self, index: usize) {
        let running = self.servers[index].running.take();
        running.expect("the server runs").stop();
    }

    /// Leaves a server's connections open and answers nothing on them any more, from the return of
    /// this on.
    pub(crate) fn freeze(&mut self, index: usize) {
        let running = self.servers[index].running.as_ref();
        let running = running.expect("the server runs");
        let (tell, frozen) = mpsc::channel();
        running.freeze.send(tell).expect("the server runs");
        frozen.recv().expect("the server runs");
    }

    /// From the return of this on no running server knows who announces what, whoever announces it again.
    /// They go on relaying.
    pub fn forget_announcements(&self) {
        for running in self.servers.iter().filter_map(|s| s.running.as_ref()) {
            let (tell, forgotten) = mpsc::channel();
            running.forget.send(tell).expect("the server runs");
            forgotten.recv().expect("the server runs");
        }
    }

    /// Brings a stopped server back with the same peer id and addresses.
    pub(crate) fn restart(&mut self, index: usize) {
        assert!(self.servers[index].running.is_none(), "the server runs");
        let peers = self.bootstrap();
        let server = &mut self.servers[index];
        let (addrs, running) = serve(
            &server.keypair,
            server.manner,
            server.circle.clone(),
            Place::At(server.addrs.clone()),
            peers,
            Vec::new(),
            self.heard.clone(),
        );
        assert_eq!(addrs, server.addrs);
        server.running = Some(running);
    }

    /// How many of the running servers have stored a provider record.
    pub(crate) fn servers_with_records(&self) -> usize {
        let running = self.servers.iter().filter_map(|s| s.running.as_ref());
        running
            .filter(|running| !running.records.lock().unwrap().is_empty())
            .count()
    }

    /// How many provider records a running server has stored, and how many lookups it was asked in,
    /// since it was last started.
    pub(crate) fn asked(&self, index: usize) -> (usize, usize) {
        let running = self.servers[index].running.as_ref();
        let running = running.expect("the server runs");
        let records = running.records.lock().unwrap().len();
        (records, running.lookups.load(Ordering::Relaxed))
    }

    /// Every provider record that a running server has stored since it was last started.
    pub(crate) fn stored(&self) -> Vec<Stored> {
        let running = self.servers.iter().filter_map(|s| s.running.as_ref());
        running
            .flat_map(|running| running.records.lock().unwrap().clone())
            .collect()
    }

    /// What `peer` last told a running server about itself, if it has.
    pub(crate) fn introduction_of(&self, index: usize, peer: PeerId) -> Option<identify::Info> {
        let running = self.servers[index].running.as_ref();
        let running = running.expect("the server runs");
        running.introductions.lock().unwrap().get(&peer).cloned()
    }

    /// How many connections `peer` has had with a running server since that was last started, relayed ones
    /// not counted.
    pub(crate) fn connections_of(&self, index: usize, peer: PeerId) -> usize {
        let running = self.servers[index].running.as_ref();
        let running = running.expect("the server runs");
        let visitors = running.visitors.lock().unwrap();
        visitors.iter().filter(|visitor| **visitor == peer).count()
    }

    /// The running servers that hold a relay reservation for `peer`.
    pub(crate) fn relays_of(&self, peer: PeerId) -> Vec<usize> {
        let holds = |server: &Server| {
            let running = server.running.as_ref();
            running.is_some_and(|running| running.reservations.lock().unwrap().contains(&peer))
        };
        (0..self.servers.len())
            .filter(|&index| holds(&self.servers[index]))
            .collect()
    }

    /// Between whom a running server has relayed connections since it was last started, those included
    /// that the other end then refused. Who made it comes first.
    pub(crate) fn circuits_of(&self, index: usize) -> Vec<(PeerId, PeerId)> {
        let running = self.servers[index].running.as_ref();
        let running = running.expect("the server runs");
        running.circuits.lock().unwrap().clone()
    }
}

impl Drop for TestNet {
    fn drop(&mut self) {
        for server in &mut self.servers {
            if let Some(running) = server.running.take() {
                running.stop();
            }
        }
    }
}

impl Running {
    fn stop(self) {
        drop(self.stop);
        drop(self.freeze);
        let ended = self.thread.join();
        // While a failed test unwinds, a second panic would hide its message.
        if !thread::panicking() {
            ended.expect("the server did not panic");
        }
    }
}

/// Waits until the node's status satisfies `ok`, which is asked again on every change and at least
/// ten times a second. Fails with `what` and the last status when that takes longer than `within`.
#[track_caller]
pub(crate) fn wait_until(
    node: &Handle,
    within: Duration,
    what: &str,
    ok: impl Fn(&Status) -> bool,
) -> Arc<Status> {
    let deadline = Instant::now() + within;
    loop {
        // Asked first: the status after that is the last one.
        let ended = node.has_ended();
        let status = node.status();
        if ok(&status) {
            return status;
        }
        assert!(!ended, "the node ended before: {what}; {status:#?}");
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "not within {within:?}: {what}; {status:#?}"
        );
        node.next(status.revision, left.min(Duration::from_millis(100)));
    }
}

/// The next status after `after`, for a test that looks at each. Fails with `what` and the last
/// status when there is none before `deadline`.
#[track_caller]
pub(crate) fn next_before(node: &Handle, deadline: Instant, after: u64, what: &str) -> Arc<Status> {
    let left = deadline.saturating_duration_since(Instant::now());
    let Some(next) = node.next(after, left) else {
        panic!("not in time: {what}; {:#?}", node.status());
    };
    next
}

/// Runs a server on its own thread. Returns once it listens, with the addresses it listens on in
/// the order in which `place` has them.
fn serve(
    keypair: &Keypair,
    manner: Manner,
    circle: Circle,
    place: Place,
    peers: Vec<Multiaddr>,
    lies: Lies,
    heard: Heard,
) -> (Vec<Multiaddr>, Running) {
    let (stop, stopped) = oneshot::channel();
    let (freeze, frozen) = mpsc::channel();
    let (forget, mut to_forget) = unbounded_channel();
    let (ready, bound) = mpsc::channel();
    let reservations = Arc::<Mutex<HashSet<PeerId>>>::default();
    let circuits = Arc::<Mutex<Circuits>>::default();
    let records = Arc::<Mutex<Vec<Stored>>>::default();
    let lookups = Arc::<AtomicUsize>::default();
    let introductions = Arc::<Mutex<Introductions>>::default();
    let visitors = Arc::<Mutex<Vec<PeerId>>>::default();
    let thread = thread::Builder::new()
        .name("test-server".into())
        .spawn({
            let (keypair, reservations) = (keypair.clone(), reservations.clone());
            let (circuits, records) = (circuits.clone(), records.clone());
            let lookups = lookups.clone();
            let introductions = introductions.clone();
            let visitors = visitors.clone();
            move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let mut swarm = build(keypair, manner, circle.is_some(), lies.len(), heard);
                    for lie in lies {
                        let store = swarm.behaviour_mut().kad.store_mut();
                        store.add_provider(lie).unwrap();
                    }
                    ready.send(settle(&mut swarm, place).await).unwrap();
                    for peer in peers {
                        // Refused when a dial to the same peer is under way, which is fine.
                        let _ = swarm.dial(peer);
                    }
                    tokio::select! {
                        _ = stopped => {}
                        () = drive(&mut swarm, manner, &circle, &reservations, &circuits, &records, &lookups, &introductions, &visitors, &mut to_forget) => {}
                        () = wait_frozen(&frozen) => {}
                    }
                });
            }
        })
        .unwrap();
    let addrs = bound
        .recv_timeout(Duration::from_secs(20))
        .expect("the server listens");
    let running = Running {
        stop,
        forget,
        freeze,
        thread,
        reservations,
        circuits,
        records,
        lookups,
        introductions,
        visitors,
    };
    (addrs, running)
}

/// It tells of `lies` announcers of one key, or of as many as other servers do if that is more.
/// Its table takes in whoever connects, unless it `chooses`.
fn build(
    keypair: Keypair,
    manner: Manner,
    chooses: bool,
    lies: usize,
    heard: Heard,
) -> Swarm<Behaviour> {
    SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_other_transport(|key| {
            let all = heard::transport(key)?;
            let hear = move |(peer, connection), _| (peer, heard.on(peer, connection));
            Ok(Transport::map(all, hear))
        })
        .unwrap()
        .with_behaviour(|key| {
            let me = key.public().to_peer_id();
            let mut config = kad::Config::new(KAD);
            // What comes in is seen before it is stored.
            config.set_record_filtering(kad::StoreInserts::FilterBoth);
            if chooses {
                config.set_kbucket_inserts(kad::BucketInserts::Manual);
            }
            let mut kept = MemoryStoreConfig::default();
            if let Some(told) = NonZeroUsize::new(lies).filter(|told| *told > kad::K_VALUE) {
                // The library tells of as many as it would itself announce something to.
                config.set_replication_factor(told);
                kept.max_providers_per_key = told.get();
            }
            let store = MemoryStore::with_config(me, kept);
            let mut kad = kad::Behaviour::with_config(me, store, config);
            kad.set_mode(Some(kad::Mode::Server));
            // The default rate limits count per IP address, and every test node has the same one.
            let relay = relay::Config {
                max_reservations: 1024,
                max_reservations_per_peer: 1024,
                reservation_rate_limiters: Vec::new(),
                max_circuits: 1024,
                max_circuits_per_peer: 1024,
                circuit_src_rate_limiters: Vec::new(),
                ..Default::default()
            };
            Behaviour {
                kad,
                identify: identify::Behaviour::new(identify::Config::new(
                    "ipfs/0.1.0".into(),
                    key.public(),
                )),
                relay: (manner != Manner::DoesNotRelay)
                    .then(|| relay::Behaviour::new(me, relay))
                    .into(),
                ping: ping::Behaviour::default(),
                clings: (manner == Manner::Clings)
                    .then(|| {
                        request_response::Behaviour::with_codec(
                            Raw,
                            // The other servers are left alone.
                            [(PROTOCOL, ProtocolSupport::Outbound)],
                            request_response::Config::default().with_request_timeout(FOR_EVER),
                        )
                    })
                    .into(),
                autonat: (manner == Manner::DialsBack)
                    .then(autonat::v2::server::Behaviour::default)
                    .into(),
            }
        })
        .unwrap()
        // Never the side that closes an idle connection: that is what the nodes are tested for.
        .with_swarm_config(|config| config.with_idle_connection_timeout(Duration::from_secs(3600)))
        .build()
}

/// Has the server listen at `place`, and gives its addresses.
async fn settle(swarm: &mut Swarm<Behaviour>, place: Place) -> Vec<Multiaddr> {
    let bound = match place {
        // After a restart, the system may take a moment to give the port back, and another program may
        // have it for a moment, to see whether it is free.
        Place::At(listen) => bind(swarm, listen, Duration::from_secs(10)).await,
        Place::Somewhere => {
            let mut bound = bind(swarm, somewhere(), Duration::ZERO).await;
            for _ in 0..20 {
                if bound.is_ok() {
                    break;
                }
                bound = bind(swarm, somewhere(), Duration::ZERO).await;
            }
            bound
        }
    };
    let addrs = bound.unwrap_or_else(|error| panic!("{error}"));
    for addr in &addrs {
        // A relay answers a reservation with its external addresses.
        swarm.add_external_address(addr.clone());
    }
    addrs
}

/// Listens on all of `listen`, or on none if one of them is taken for longer than `patience`.
async fn bind(
    swarm: &mut Swarm<Behaviour>,
    listen: Vec<Multiaddr>,
    patience: Duration,
) -> Result<Vec<Multiaddr>, String> {
    let mut listeners = Vec::new();
    let mut addrs = Vec::new();
    for addr in listen {
        let give_up = Instant::now() + patience;
        let listener = loop {
            match swarm.listen_on(addr.clone()) {
                Ok(listener) => break listener,
                Err(error) if Instant::now() >= give_up => {
                    for listener in listeners {
                        swarm.remove_listener(listener);
                        let is_it = |event: &_| {
                            matches!(event, SwarmEvent::ListenerClosed { listener_id, .. }
                                if *listener_id == listener)
                        };
                        while !is_it(&swarm.select_next_some().await) {}
                    }
                    return Err(format!("cannot use {addr}: {error}"));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        };
        listeners.push(listener);
        let addr = loop {
            if let SwarmEvent::NewListenAddr {
                listener_id,
                address,
            } = swarm.select_next_some().await
                && listener_id == listener
            {
                break address;
            }
        };
        addrs.push(addr);
    }
    Ok(addrs)
}

/// Once asked to, holds up the thread, which runs everything the server has, until it is to stop.
async fn wait_frozen(asked: &mpsc::Receiver<mpsc::Sender<()>>) {
    let tell = loop {
        match asked.try_recv() {
            Ok(tell) => break tell,
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    };
    let _ = tell.send(());
    let _ = asked.recv();
}

async fn drive(
    swarm: &mut Swarm<Behaviour>,
    manner: Manner,
    circle: &Circle,
    reservations: &Mutex<HashSet<PeerId>>,
    circuits: &Mutex<Circuits>,
    records: &Mutex<Vec<Stored>>,
    lookups: &AtomicUsize,
    introductions: &Mutex<Introductions>,
    visitors: &Mutex<Vec<PeerId>>,
    to_forget: &mut UnboundedReceiver<mpsc::Sender<()>>,
) {
    let mut forgets = false;
    let mut cling = tokio::time::interval(Duration::from_secs(5));
    loop {
        let event = tokio::select! {
            event = swarm.select_next_some() => event,
            Some(tell) = to_forget.recv() => {
                forgets = true;
                let store = swarm.behaviour_mut().kad.store_mut();
                for Stored { from, key, .. } in records.lock().unwrap().iter() {
                    store.remove_provider(&kad::RecordKey::new(key), from);
                }
                let _ = tell.send(());
                continue;
            }
            _ = cling.tick(), if manner == Manner::Clings => {
                let peers: Vec<_> = swarm.connected_peers().copied().collect();
                let clings = swarm.behaviour_mut().clings.as_mut();
                let clings = clings.expect("it has what it clings with");
                for peer in peers {
                    clings.send_request(&peer, Say::Nothing);
                }
                continue;
            }
        };
        match event {
            SwarmEvent::ConnectionEstablished {
                peer_id, endpoint, ..
            } if !endpoint.is_relayed() => visitors.lock().unwrap().push(peer_id),
            SwarmEvent::Behaviour(BehaviourEvent::Identify(identify::Event::Received {
                peer_id,
                info,
                ..
            })) => {
                // How a server learns where another one that dialled it can be reached.
                let tells_of_it = circle.as_ref().is_none_or(|ids| ids.contains(&peer_id));
                if info.protocols.contains(&KAD) && tells_of_it {
                    for addr in info.listen_addrs.clone() {
                        swarm.behaviour_mut().kad.add_address(&peer_id, addr);
                    }
                }
                introductions.lock().unwrap().insert(peer_id, info);
            }
            SwarmEvent::Behaviour(BehaviourEvent::Kad(kad::Event::InboundRequest {
                request: kad::InboundRequest::AddProvider { record },
            })) => {
                let record = record.expect("the library leaves the storing to this");
                let stored = Stored {
                    from: record.provider,
                    key: record.key.to_vec(),
                    addrs: record.addresses.clone(),
                };
                if !forgets {
                    if circle.is_none() {
                        let store = swarm.behaviour_mut().kad.store_mut();
                        store.add_provider(record).expect("there is room");
                    }
                    records.lock().unwrap().push(stored);
                }
            }
            SwarmEvent::Behaviour(BehaviourEvent::Kad(kad::Event::InboundRequest {
                request: kad::InboundRequest::GetProvider { .. },
            })) => {
                lookups.fetch_add(1, Ordering::Relaxed);
            }
            SwarmEvent::Behaviour(BehaviourEvent::Relay(event)) => {
                let mut reservations = reservations.lock().unwrap();
                match event {
                    relay::Event::ReservationReqAccepted { src_peer_id, .. } => {
                        reservations.insert(src_peer_id);
                    }
                    relay::Event::ReservationClosed { src_peer_id }
                    | relay::Event::ReservationTimedOut { src_peer_id } => {
                        reservations.remove(&src_peer_id);
                    }
                    relay::Event::CircuitReqAccepted {
                        src_peer_id,
                        dst_peer_id,
                    } => circuits.lock().unwrap().push((src_peer_id, dst_peer_id)),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restarted_server_keeps_its_id_and_addresses() {
        let mut net = TestNet::start(2);
        let (ids, addrs) = (net.peer_ids(), net.bootstrap());
        assert_eq!((ids.len(), addrs.len()), (2, 4));
        for (index, addr) in addrs.iter().enumerate() {
            assert!(addr.to_string().starts_with("/ip4/127.0.0.1/"), "{addr}");
            assert!(addr.to_string().ends_with(&ids[index / 2].to_string()));
        }
        net.stop(1);
        net.restart(1); // checks the addresses itself
        assert_eq!((net.peer_ids(), net.bootstrap()), (ids, addrs));
    }

    /// Nobody is given the port of a stopped server then.
    #[test]
    fn servers_have_ports_that_the_system_does_not_hand_out() {
        let net = TestNet::start(2);
        let addrs = net.bootstrap();
        let port = |addr: &Multiaddr| {
            addr.iter().find_map(|part| match part {
                Protocol::Tcp(port) | Protocol::Udp(port) => Some(port),
                _ => None,
            })
        };
        let ports: Vec<_> = addrs.iter().map(|addr| port(addr).unwrap()).collect();
        assert!(ports.iter().all(|port| PORTS.contains(port)), "{ports:?}");
        assert_ne!(ports[0], ports[2], "of two servers");
    }

    #[test]
    fn a_port_that_is_taken_is_skipped() {
        let begin = || AtomicU16::new(PORTS.end - 40);
        let tcp = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok();
        let first = free_port(&begin());
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, first)).unwrap();
        let second = free_port(&begin());
        assert_ne!(second, first);
        let taken_too = UdpSocket::bind((Ipv4Addr::LOCALHOST, second)).unwrap();
        assert!(tcp(second), "only UDP is taken");
        assert!(![first, second].contains(&free_port(&begin())));
        drop((taken, taken_too));

        // After the last one comes the first.
        let next = AtomicU16::new(PORTS.end - 1);
        let ports: Vec<_> = (0..3).map(|_| free_port(&next)).collect();
        assert!(ports.iter().all(|port| PORTS.contains(port)), "{ports:?}");
        assert!(ports[2] < PORTS.start + 1000, "{ports:?}");
    }

    /// Over TCP the library would share the port with whoever has it, so that alone shows nothing.
    #[tokio::test]
    async fn a_port_that_is_lost_to_somebody_else_is_given_up_whole() {
        let port = free_port(&NEXT_PORT);
        let _taken = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let listen = [
            format!("/ip4/127.0.0.1/tcp/{port}"),
            format!("/ip4/127.0.0.1/udp/{port}/quic-v1"),
        ];
        let listen = listen.map(|text| text.parse().unwrap()).to_vec();
        let mut swarm = build(
            Keypair::generate_ed25519(),
            Manner::Relays,
            false,
            0,
            Heard::nothing(),
        );
        let bound = bind(&mut swarm, listen, Duration::ZERO).await;
        assert!(bound.is_err(), "{bound:?}");
        assert_eq!(swarm.listeners().count(), 0);
        // It finds another one.
        let addrs = settle(&mut swarm, Place::Somewhere).await;
        assert_eq!(addrs.len(), 2);
    }
}
