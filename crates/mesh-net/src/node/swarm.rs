//! The libp2p side of the node: its protocols and transports.

#![expect(
    unreachable_code,
    reason = "in what `derive(NetworkBehaviour)` writes; an attribute on the struct does not reach it"
)]

use std::collections::HashSet;
use std::error::Error;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use hickory_resolver::config::NameServerConfig;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::transport::timeout::TransportTimeout;
use libp2p::core::transport::{ListenerId, OptionalTransport, TransportError};
use libp2p::core::upgrade;
use libp2p::identity::Keypair;
use libp2p::kad::store::MemoryStore;
use libp2p::multiaddr::Protocol;
use libp2p::swarm::behaviour::NewListenAddr;
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use libp2p::swarm::{ConnectionId, DialError, FromSwarm, NetworkBehaviour, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, StreamProtocol, Swarm, Transport as _, dns, kad, noise, ping, quic, relay,
    swarm, tcp, upnp, yamux,
};

use super::dht;
use super::gate::Gate;
use super::goodbye::Goodbye;
use super::introduction::Introduction;
use super::ipv4::Ipv4Only;
use super::keep::Keep;
use super::limits::{Limits, Shares};
use super::pings::Pings;
use super::probe::Probe;
use super::punch::Punch;
use super::relay_dials::{self, RelayDials};
use super::taken::{NewPorts, PastTaken};
use super::traffic::{Counted, Traffic};
use super::{TestSwitches, member, ports, streams};
use crate::addr::{ip_of, is_local, is_public, link_of};
use crate::{Family, Link, Ports, Transport};

/// The public IPFS network's.
pub(super) const KAD: StreamProtocol = StreamProtocol::new("/ipfs/kad/1.0.0");
/// A connection that nothing uses is closed after this.
pub(super) const IDLE: Duration = Duration::from_secs(20);
/// A dial, or a connection that comes in, has this long. For a relayed dial that is with the way to
/// the relay.
const CONNECT_WITHIN: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(15);

/// To add a protocol, add a field here and in [`Behaviour::new`].
#[derive(NetworkBehaviour)]
pub(super) struct Behaviour {
    /// The first two, for they refuse connections.
    pub(super) gate: Gate,
    pub(super) limits: Limits,
    /// Keeps the connection to a relay open for as long as the reservation on it stands.
    relay: relay::client::Behaviour,
    pub(super) relay_dials: RelayDials,
    pub(super) punch: Punch,
    pub(super) probe: Probe,
    upnp: Toggle<upnp::tokio::Behaviour>,
    pub(super) introduction: Introduction,
    /// Finds servers. What is announced and looked up goes through `dht`.
    pub(super) kad: kad::Behaviour<MemoryStore>,
    pub(super) dht: dht::Behaviour,
    pub(super) ping: Pings,
    pub(super) member: member::Behaviour,
    pub(super) streams: streams::Behaviour,
    pub(super) keep: Keep,
}

impl Behaviour {
    /// With `port_mapping` it begins to look for a router at once.
    fn new(
        key: &Keypair,
        relay: relay::client::Behaviour,
        relay_dials: RelayDials,
        new_ports: NewPorts,
        shares: Shares,
        switches: TestSwitches,
        port_mapping: bool,
    ) -> Self {
        let me = key.public().to_peer_id();
        let punch = Punch::new(me);
        #[cfg(test)]
        let punch = punch.with_late_dialler(switches.dialler_is_late);
        #[cfg(test)]
        let relay_dials = match switches.relay_alone_for {
            Some(alone_for) => relay_dials.with_alone_for(alone_for),
            None => relay_dials,
        };
        let ping_every = PING_EVERY;
        #[cfg(test)]
        let ping_every = switches.pings_every.unwrap_or(ping_every);
        Self {
            gate: Gate::new(switches.relay_first),
            limits: Limits::new(shares),
            relay,
            relay_dials,
            punch,
            probe: Probe::new(me),
            upnp: port_mapping.then(upnp::tokio::Behaviour::default).into(),
            introduction: Introduction::new(key.public(), new_ports),
            kad: kademlia(me),
            dht: dht::behaviour(me),
            ping: Pings::new(ping::Config::new().with_interval(ping_every)),
            member: member::behaviour(switches),
            streams: streams::Behaviour::default(),
            keep: Keep::default(),
        }
    }

    /// Looks for the router afresh: after a change of network there may be another one, and the library
    /// looks only once. `listening` is what the ports are opened for. Without port mapping it does
    /// nothing.
    pub(super) fn look_for_router_again(&mut self, listening: &[(ListenerId, Multiaddr)]) {
        restart(&mut self.upnp, upnp::tokio::Behaviour::default, listening);
    }
}

/// Puts what `new` makes in the place of `behaviour` if there is one, and tells it where this node
/// listens, which only those that are there from the start are told by the swarm.
fn restart<B: NetworkBehaviour>(
    behaviour: &mut Toggle<B>,
    new: impl FnOnce() -> B,
    listening: &[(ListenerId, Multiaddr)],
) {
    if !behaviour.is_enabled() {
        return;
    }
    let mut new = new();
    for (listener_id, addr) in listening {
        let listener_id = *listener_id;
        new.on_swarm_event(FromSwarm::NewListenAddr(NewListenAddr {
            listener_id,
            addr,
        }));
    }
    *behaviour = Some(new).into();
}

fn kademlia(me: PeerId) -> kad::Behaviour<MemoryStore> {
    let mut config = kad::Config::new(KAD);
    config
        // The library runs a bootstrap query by itself when the first servers enter its empty
        // table. That one is wanted; repeating it every 5 minutes is not.
        .set_periodic_bootstrap_interval(None)
        .set_query_timeout(Duration::from_secs(120))
        // As go-libp2p does, whose servers these are.
        .set_parallelism(const { NonZeroUsize::new(10).unwrap() })
        // The default 16 KiB is tight for their answers.
        .set_max_packet_size(256 * 1024);
    let mut kad = kad::Behaviour::with_config(me, MemoryStore::new(me), config);
    kad.set_mode(Some(kad::Mode::Client));
    kad
}

/// A TCP or QUIC connection as the swarm has it. A relayed one is made by the library, and is neither
/// counted by itself nor limited in its closing.
type Muxer = Goodbye<Counted<StreamMuxerBox>>;

/// QUIC, and TCP with noise and yamux: what the library's own builder makes of them, with the
/// traffic counted and the closing limited. Its builder leaves no room for that, except behind a
/// feature.
fn transport(
    key: &Keypair,
    traffic: Traffic,
    new_ports: NewPorts,
    switches: TestSwitches,
) -> Result<
    impl libp2p::Transport<
        Output = (PeerId, Muxer),
        Error: Send + Sync,
        ListenerUpgrade: Send,
        Dial: Send,
    >
    + Send
    + Unpin
    + 'static
    + use<>,
    Box<dyn Error + Send + Sync>,
> {
    let tcp = || tcp::tokio::Transport::new(tcp::Config::default().nodelay(true));
    let tcp = PastTaken::new(tcp(), tcp(), new_ports)
        .upgrade(upgrade::Version::V1Lazy)
        .authenticate(noise::Config::new(key)?)
        .multiplex(yamux::Config::default())
        .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
    let tcp = if switches.has_tcp() {
        OptionalTransport::some(tcp)
    } else {
        OptionalTransport::none()
    };
    let quic = quic::tokio::Transport::new(quic::Config::new(key))
        .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
    let quic = if switches.has_quic() {
        OptionalTransport::some(quic)
    } else {
        OptionalTransport::none()
    };
    Ok(
        Ipv4Only::new(tcp.or_transport(quic), switches.ipv4_only).map(move |either, _| {
            let (peer, connection) = either.into_inner();
            (peer, Goodbye::new(traffic.count(connection)))
        }),
    )
}

/// What goes over the swarm's connections is added to `traffic`. Must be called within a tokio
/// runtime.
pub(super) fn build(
    keypair: &Keypair,
    traffic: &Traffic,
    shares: Shares,
    switches: TestSwitches,
    port_mapping: bool,
) -> Swarm<Behaviour> {
    // Android has no file that names the system's DNS servers.
    let system = if cfg!(target_os = "android") {
        None
    } else {
        hickory_resolver::system_conf::read_system_conf().ok()
    };
    let (servers, options) = dns_config(system.map(|(config, _)| config.name_servers().to_vec()));
    let new_ports = NewPorts::default();
    let direct = transport(keypair, traffic.clone(), new_ports.clone(), switches)
        .expect("an Ed25519 key signs the noise key");
    let direct = dns::tokio::Transport::custom(direct, servers, options)
        .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
    let me = keypair.public().to_peer_id();
    let (relayed, relay) = relay::client::new(me);
    let (relayed, relay_dials) = relay_dials::new(relayed);
    let noise = noise::Config::new(keypair).expect("an Ed25519 key signs the noise key");
    let relayed = relayed
        .upgrade(upgrade::Version::V1Lazy)
        .authenticate(noise)
        .multiplex(yamux::Config::default())
        .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
    let transport = relayed
        .or_transport(direct)
        .map(|either, _| either.into_inner());
    let behaviour = Behaviour::new(
        keypair,
        relay,
        relay_dials,
        new_ports,
        shares,
        switches,
        port_mapping,
    );
    // What the library's own builder makes, which leaves no room for `relay_dials`.
    Swarm::new(
        TransportTimeout::new(transport, CONNECT_WITHIN).boxed(),
        behaviour,
        me,
        swarm::Config::with_tokio_executor().with_idle_connection_timeout(switches.idle()),
    )
}

fn dns_config(system: Option<Vec<NameServerConfig>>) -> (dns::ResolverConfig, dns::ResolverOpts) {
    let servers = name_servers(system);
    let options = dns_options(&servers);
    // Without the system's search domains: only full names are looked up, and those domains are
    // no business of the public servers.
    let config = dns::ResolverConfig::from_parts(None, Vec::new(), servers);
    (config, options)
}

/// The DNS servers to use, given the system's if they can be read: those, then the public ones,
/// each once.
///
/// The list is made once, at start. The system may have no server then, being offline, or be moved
/// to another network later, where its old ones are out of reach. The public ones serve in both
/// cases. What is looked up is the names of the bootstrap peers, and any that DHT peers give as
/// addresses: Kademlia may dial those.
fn name_servers(system: Option<Vec<NameServerConfig>>) -> Vec<NameServerConfig> {
    let mut servers = Vec::<NameServerConfig>::new();
    for server in system.into_iter().flatten().chain(public_name_servers()) {
        let same = |known: &NameServerConfig| {
            (known.socket_addr, known.protocol) == (server.socket_addr, server.protocol)
        };
        if !servers.iter().any(same) {
            servers.push(server);
        }
    }
    servers
}

fn public_name_servers() -> Vec<NameServerConfig> {
    let (cloudflare, google) = (
        dns::ResolverConfig::cloudflare(),
        dns::ResolverConfig::google(),
    );
    [cloudflare.name_servers(), google.name_servers()].concat()
}

/// All servers are asked at once and the first answer counts. By default they are asked two at a
/// time, in an order that starts out random, 5 s for each pair that is silent; a dial, its look-ups
/// included, is given up after 10 s. A few servers out of reach would be enough to fail it.
fn dns_options(servers: &[NameServerConfig]) -> dns::ResolverOpts {
    let mut options = dns::ResolverOpts::default();
    options.num_concurrent_reqs = servers.len();
    options
}

/// Listens on every address that can be listened on, at the ports of `before` if they are free. Fails,
/// with every reason, when none can.
pub(super) fn listen(
    swarm: &mut Swarm<Behaviour>,
    addrs: &[Multiaddr],
    before: Ports,
) -> Result<(), String> {
    let mut reasons = Vec::new();
    for (addr, at) in addrs.iter().zip(ports::choose(addrs, before)) {
        // Somebody may have taken the port since it was chosen.
        let listens = swarm.listen_on(at);
        if let Err(error) = listens.or_else(|_| swarm.listen_on(addr.clone())) {
            // Its own message leaves the reason out.
            let reason = match error {
                TransportError::Other(error) => error.to_string(),
                error => error.to_string(),
            };
            reasons.push(format!("{addr}: {reason}"));
        }
    }
    if reasons.len() == addrs.len() {
        return Err(reasons.join("; "));
    }
    Ok(())
}

/// Dials every peer in `addrs`, each on all of its addresses at once. Returns the dials begun.
pub(super) fn dial(swarm: &mut Swarm<Behaviour>, addrs: &[Multiaddr]) -> HashSet<ConnectionId> {
    let mut peers: Vec<(Option<PeerId>, Vec<Multiaddr>)> = Vec::new();
    for addr in addrs {
        let peer = peer_of(addr);
        match peers
            .iter_mut()
            .find(|(known, _)| peer.is_some() && *known == peer)
        {
            Some((_, addrs)) => addrs.push(addr.clone()),
            None => peers.push((peer, vec![addr.clone()])),
        }
    }
    let mut dials = HashSet::new();
    for (peer, mut addrs) in peers {
        let options: DialOpts = match peer {
            Some(peer) => DialOpts::peer_id(peer).addresses(addrs).build(),
            None => addrs.remove(0).into(),
        };
        let id = options.connection_id();
        // An error means that this peer is connected or being dialled already.
        if swarm.dial(options).is_ok() {
            dials.insert(id);
        }
    }
    dials
}

/// Dials `peer` on `addrs`, connected already or not. `None` if that cannot be begun.
///
/// The library tries eight at once, and the next when one of these has failed. But the time that each
/// may take begins now for all, so if eight are silent none is left for the others. And the first at
/// which anybody answers ends the dial, see [`wrong_peer_at`].
pub(super) fn dial_member(
    swarm: &mut Swarm<Behaviour>,
    peer: PeerId,
    addrs: Vec<Multiaddr>,
) -> Option<ConnectionId> {
    // Were the library to refuse because another dial to the peer is under way, nothing would tell
    // how that one ends.
    let options = DialOpts::peer_id(peer)
        .condition(PeerCondition::Always)
        .addresses(addrs)
        .build();
    let id = options.connection_id();
    swarm.dial(options).is_ok().then_some(id)
}

/// Dials `relay` for a reservation there, or will if another dial to it that is under way fails. `None` if
/// that cannot be begun.
pub(super) fn dial_to_reserve(
    swarm: &mut Swarm<Behaviour>,
    relay: PeerId,
    addr: Multiaddr,
    now: Instant,
) -> Option<ConnectionId> {
    let dials = &mut swarm.behaviour_mut().relay_dials;
    let (id, begins) = dials.to_reserve(relay, addr, now);
    begins
        .is_none_or(|options| swarm.dial(options).is_ok())
        .then_some(id)
}

/// Where somebody else than the peer that was dialled has answered, as it was given to
/// [`dial_member`]. The library has tried none of the other addresses to the end then.
pub(super) fn wrong_peer_at(error: &DialError) -> Option<Multiaddr> {
    let DialError::WrongPeerId { address, .. } = error else {
        return None;
    };
    let mut addr = address.clone();
    // The library adds whom it dials.
    if let Some(Protocol::P2p(_)) = addr.iter().last() {
        addr.pop();
    }
    Some(addr)
}

/// Whether `event` is the end of the walk through the DHT on which a node that went online meets
/// others.
pub(super) fn walked(event: &SwarmEvent<BehaviourEvent>) -> bool {
    matches!(
        event,
        SwarmEvent::Behaviour(BehaviourEvent::Kad(kad::Event::OutboundQueryProgressed {
            result: kad::QueryResult::Bootstrap(_),
            step,
            ..
        })) if step.last
    )
}

/// How `addr` is reached, if everyone can dial it: directly, at a public address. With
/// `allow_loopback` private addresses and loopback count as such. `None` too if `switches` rule it
/// out.
pub(super) fn open_to_all(addr: &Multiaddr, switches: TestSwitches) -> Option<(Transport, Family)> {
    let Link::Direct {
        transport, family, ..
    } = link_of(addr, &[])
    else {
        return None;
    };
    let is_open = |ip| is_public(ip) || (switches.allow_loopback && is_local(ip));
    let open = ip_of(addr).is_some_and(is_open);
    let allowed = !switches.ipv4_only || family == Family::V4;
    (open && allowed).then_some((transport, family))
}

/// The peer that `addr` names at its end.
pub(super) fn peer_of(addr: &Multiaddr) -> Option<PeerId> {
    match addr.iter().last() {
        Some(Protocol::P2p(peer)) => Some(peer),
        _ => None,
    }
}

pub(super) fn without_peer(addr: &Multiaddr) -> Multiaddr {
    addr.iter()
        .filter(|part| !matches!(part, Protocol::P2p(_)))
        .collect()
}

/// The address to listen on for a reservation on `relay`.
pub(super) fn through(relay: PeerId, addr: Multiaddr) -> Multiaddr {
    addr.with(Protocol::P2p(relay)).with(Protocol::P2pCircuit)
}

#[cfg(test)]
mod tests {
    use std::net::{SocketAddr, UdpSocket};
    use std::task::{Context, Poll};

    use hickory_resolver::TokioResolver;
    use hickory_resolver::name_server::TokioConnectionProvider;
    use hickory_resolver::proto::xfer::Protocol::{self, Tcp, Udp};
    use libp2p::core::Endpoint;
    use libp2p::core::transport::PortUse;
    use libp2p::swarm::{ConnectionDenied, THandlerInEvent, THandlerOutEvent, ToSwarm};

    use super::*;

    fn server(addr: &str, protocol: Protocol) -> NameServerConfig {
        let mut server = NameServerConfig::new(addr.parse().unwrap(), protocol);
        // As the system's come.
        server.trust_negative_responses = false;
        server
    }

    /// What tells one server from another.
    fn keys(servers: &[NameServerConfig]) -> Vec<(SocketAddr, Protocol)> {
        let key = |server: &NameServerConfig| (server.socket_addr, server.protocol);
        servers.iter().map(key).collect()
    }

    #[test]
    fn the_systems_dns_servers_come_before_the_public_ones() {
        let system = vec![server("192.168.1.1:53", Udp), server("192.168.1.1:53", Tcp)];
        let expected = [keys(&system), keys(&public_name_servers())].concat();
        assert_eq!(keys(&name_servers(Some(system))), expected);
    }

    #[test]
    fn no_dns_server_is_listed_twice() {
        // One of Cloudflare's, and two adapters that name the same server.
        let system = vec![
            server("1.1.1.1:53", Udp),
            server("192.168.1.1:53", Udp),
            server("192.168.1.1:53", Udp),
        ];
        let mut expected = keys(&system[..2]);
        let mut public = keys(&public_name_servers());
        public.retain(|key| *key != expected[0]);
        assert_eq!(public.len(), public_name_servers().len() - 1);
        expected.extend(public);
        assert_eq!(keys(&name_servers(Some(system))), expected);
    }

    #[test]
    fn without_a_system_dns_server_the_public_ones_remain() {
        let public = keys(&public_name_servers());
        assert!(!public.is_empty());
        // Windows with no adapter up.
        assert_eq!(keys(&name_servers(Some(Vec::new()))), public);
        // A configuration that cannot be read.
        assert_eq!(keys(&name_servers(None)), public);
    }

    /// Stands for the library's, which would speak to the router as soon as it is made.
    #[derive(Default)]
    struct Fake {
        told: Vec<(ListenerId, Multiaddr)>,
    }

    impl NetworkBehaviour for Fake {
        type ConnectionHandler = libp2p::swarm::dummy::ConnectionHandler;
        type ToSwarm = std::convert::Infallible;

        fn handle_established_inbound_connection(
            &mut self,
            _: ConnectionId,
            _: PeerId,
            _: &Multiaddr,
            _: &Multiaddr,
        ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
            unreachable!("nobody connects")
        }

        fn handle_established_outbound_connection(
            &mut self,
            _: ConnectionId,
            _: PeerId,
            _: &Multiaddr,
            _: Endpoint,
            _: PortUse,
        ) -> Result<Self::ConnectionHandler, ConnectionDenied> {
            unreachable!("nobody connects")
        }

        fn on_swarm_event(&mut self, event: FromSwarm) {
            if let FromSwarm::NewListenAddr(new) = event {
                self.told.push((new.listener_id, new.addr.clone()));
            }
        }

        fn on_connection_handler_event(
            &mut self,
            _: PeerId,
            _: ConnectionId,
            event: THandlerOutEvent<Self>,
        ) {
            match event {}
        }

        fn poll(
            &mut self,
            _: &mut Context<'_>,
        ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
            Poll::Pending
        }
    }

    #[test]
    fn the_router_is_looked_for_again_only_with_port_mapping() {
        let addrs = ["/ip4/192.168.1.5/tcp/4001", "/ip4/192.168.1.5/udp/4001"];
        let listening = addrs.map(|addr| (ListenerId::next(), addr.parse().unwrap()));
        let old = Fake {
            told: vec![(ListenerId::next(), "/ip4/10.0.0.1/tcp/1".parse().unwrap())],
        };
        let mut on = Toggle::from(Some(old));
        restart(&mut on, Fake::default, &listening);
        assert_eq!(on.as_ref().map(|new| &new.told[..]), Some(&listening[..]));

        let mut off = Toggle::<Fake>::from(None);
        restart(&mut off, || panic!("it is off"), &listening);
        assert!(!off.is_enabled());
    }

    /// The names of the system's network must not reach the public servers.
    #[test]
    fn no_search_domain_is_added_to_a_name() {
        let (config, _) = dns_config(None);
        assert_eq!(config.domain(), None);
        assert_eq!(config.search(), []);
    }

    /// As after a move to another network: the servers listed first are gone.
    #[test]
    fn dns_servers_that_do_not_answer_cost_no_time() {
        let silent: Vec<_> = (0..6)
            .map(|_| UdpSocket::bind("127.0.0.1:0").unwrap())
            .collect();
        let answering = UdpSocket::bind("127.0.0.1:0").unwrap();
        let servers: Vec<_> = silent
            .iter()
            .chain([&answering])
            .map(|socket| server(&socket.local_addr().unwrap().to_string(), Udp))
            .collect();
        std::thread::spawn(move || {
            let mut packet = [0; 512];
            while let Ok((_, from)) = answering.recv_from(&mut packet) {
                // The header and the question sent back, then one TXT record, "ok".
                let name = packet[12..].iter().position(|byte| *byte == 0).unwrap();
                let mut answer = packet[..12 + name + 5].to_vec();
                answer[2..12].copy_from_slice(&[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
                answer.extend([0xc0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 3, 2, b'o', b'k']);
                answering.send_to(&answer, from).unwrap();
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let begun = Instant::now();
        let answer = runtime.block_on(async {
            let options = dns_options(&servers);
            let config = dns::ResolverConfig::from_parts(None, Vec::new(), servers);
            TokioResolver::builder_with_config(config, TokioConnectionProvider::default())
                .with_options(options)
                .build()
                .txt_lookup("_dnsaddr.peer.example")
                .await
                .unwrap()
        });
        assert_eq!(answer.iter().next().unwrap().to_string(), "ok");
        assert!(
            begun.elapsed() < Duration::from_secs(3),
            "{:?}",
            begun.elapsed()
        );
    }
}
