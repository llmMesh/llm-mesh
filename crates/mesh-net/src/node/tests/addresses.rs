//! Who is told where this machine is: nobody before it has proven that it holds a network's code.

use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

use libp2p::StreamProtocol;

use super::changes::tcp_port;
use super::dht::{counting_listener, tcp};
use super::direct::{is_direct, switches, way_to};
use super::joining::{FIND, challenge, id_of, join, member};
use super::strangers::talk;
use super::streams::proves;
use super::*;
use crate::Link;
use crate::addr::is_relayed;
use crate::node::member::{Answer, Request, wire};
use crate::testnet::heard::beginning;
use crate::testnet::stranger::{Manners, Say, Stranger};

const MEMBER: StreamProtocol = StreamProtocol::new("/mesh-net/member/3");
const PUNCH: StreamProtocol = StreamProtocol::new("/libp2p/dcutr");
/// On which a server is asked whether it can reach this node, at an address that is named.
const TEST_FROM_OUTSIDE: StreamProtocol = StreamProtocol::new("/libp2p/autonat/2/dial-request");

/// A node with much to tell: its router has opened a port, servers have found that it can be reached,
/// and it is on two relays, in a network and on a home network.
struct Host {
    node: Handle,
    id: PeerId,
    code: InviteCode,
    /// Where the router opened the port.
    mapped: Multiaddr,
    /// Dropped last.
    net: TestNet,
}

impl Host {
    #[track_caller]
    fn start() -> Self {
        let net = TestNet::start_overheard(3);
        let mut options = options(net.bootstrap());
        options.test = TestSwitches {
            lan_on_loopback: true,
            ..switches()
        };
        let node = start(options).unwrap();
        let id = id_of(&node);
        let at = ([127, 0, 0, 1], tcp_port_of(&node)).into();
        let mapped = tcp(way_to(at, Duration::ZERO));
        node.mapped(mapped.clone());
        wait_until(&node, secs(60), "reachable, on two relays", |status| {
            let is_tested = |stream: &Vec<u8>| tells(stream, &mapped);
            status.node.reachable == Reachable::Yes
                && status.node.relays == 2
                && net.relays_of(id).len() == 2
                && net.heard_from(id).iter().any(is_tested)
        });
        let code = InviteCode::generate();
        join(&node, &code);
        wait_until(&node, FIND, "an announce and a lookup", |status| {
            let network = &status.networks[0];
            network.announced.is_some() && network.looked_up.is_some()
        });
        Self {
            node,
            id,
            code,
            mapped,
            net,
        }
    }

    /// Someone who does as `manners` say and has nothing to do with the network, at a server that
    /// relays.
    fn stranger(&self, manners: Manners) -> Stranger {
        let keys = InviteCode::generate().keys();
        Stranger::start(self.net.bootstrap(), &keys, manners)
    }

    #[track_caller]
    fn wait_connected(&self, stranger: &Stranger) {
        wait_until(&self.node, secs(20), "a connection", |_| {
            stranger.is_connected_to(self.id)
        });
    }

    /// Connects `stranger` to the node through a relay. It is the one that dials.
    #[track_caller]
    fn is_visited_by(&self, stranger: &Stranger) {
        visit(stranger, &self.node);
    }

    /// Has the node dial `stranger` through a relay: someone who holds the code says that it is a
    /// member.
    #[track_caller]
    fn visits(&self, stranger: &Stranger) {
        let relay = self.net.bootstrap()[0].clone();
        let at = vec![relay.with(Protocol::P2pCircuit)];
        // It may not be on that relay yet.
        let deadline = Instant::now() + secs(20);
        while !self.net.relays_of(stranger.peer_id).contains(&0) {
            assert!(Instant::now() < deadline, "it is on no relay");
            thread::sleep(Duration::from_millis(20));
        }
        self.node
            .found_raw(machine(&self.code, stranger.peer_id, at));
        self.wait_connected(stranger);
    }

    /// Whether any of these streams tells an address of the node.
    fn is_told_in(&self, streams: &[Vec<u8>]) -> bool {
        let own = self.node.own();
        assert!(own.contains(&self.mapped));
        let tells_one = |stream: &Vec<u8>| own.iter().any(|addr| tells(stream, addr));
        streams.iter().any(tells_one)
    }
}

/// Where `node` listens over TCP.
#[track_caller]
fn tcp_port_of(node: &Handle) -> u16 {
    let deadline = Instant::now() + secs(20);
    loop {
        let addrs = node.listeners();
        let mut own = addrs.iter().filter(|addr| !is_relayed(addr));
        if let Some(port) = own.find_map(tcp_port) {
            return port;
        }
        assert!(Instant::now() < deadline, "it does not listen");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Connects `stranger`, which knows the servers, to `node` through a relay.
#[track_caller]
pub(super) fn visit(stranger: &Stranger, node: &Handle) {
    let id = id_of(node);
    wait_until(node, secs(20), "a relay", |_| {
        node.listeners().iter().any(is_relayed)
    });
    let at = node.listeners().into_iter().find(is_relayed).unwrap();
    // Were it still connecting to the relay, the library would fail the dial.
    let relay = at.iter().find_map(|part| match part {
        Protocol::P2p(relay) => Some(relay),
        _ => None,
    });
    let relay = relay.expect("it names the relay");
    wait_until(node, secs(20), "a connection to the relay", |_| {
        stranger.is_connected_to(relay)
    });
    stranger.dial(at.with_p2p(id).unwrap());
    wait_until(node, secs(20), "a connection", |_| {
        stranger.is_connected_to(id)
    });
}

fn punches() -> Manners {
    Manners {
        punches: true,
        ..Manners::default()
    }
}

/// Whether `addr` stands in `stream` in any form in which an address can travel. The same number at the
/// other protocol is somebody else's: the system gives those out from one range.
fn tells(stream: &[u8], addr: &Multiaddr) -> bool {
    let mut parts = addr.iter();
    let (ip, over, port) = match (parts.next(), parts.next()) {
        (Some(Protocol::Ip4(ip)), Some(Protocol::Tcp(port))) => (ip, "tcp", port),
        (Some(Protocol::Ip4(ip)), Some(Protocol::Udp(port))) => (ip, "udp", port),
        _ => panic!("no address of the usual kind"),
    };
    forms(ip, over, port)
        .iter()
        .any(|form| stream.windows(form.len()).any(|at| at == form))
}

/// Every port here has five digits, so that none begins like another one.
fn forms(ip: Ipv4Addr, over: &str, port: u16) -> Vec<Vec<u8>> {
    assert!(port >= 10_000);
    let as_multiaddr = |text: String| text.parse::<Multiaddr>().unwrap().to_vec();
    let mapped = ip.to_ipv6_mapped();
    // An address over IPv6 that has this one in it ends like it.
    let mut forms = vec![
        as_multiaddr(format!("/ip4/{ip}/{over}/{port}")),
        as_multiaddr(format!("/ip6/{mapped}/{over}/{port}")),
        [&ip.octets()[..], &port.to_be_bytes()].concat(),
        [&ip.octets()[..], &port.to_le_bytes()].concat(),
        SocketAddrV4::new(ip, port).to_string().into_bytes(),
        format!("[{mapped}]:{port}").into_bytes(),
        // Whatever address stands before it in a text.
        format!("/{over}/{port}").into_bytes(),
    ];
    // As a list of numbers, which is how the messages hold their bytes.
    let lists: Vec<_> = forms.iter().map(|form| numbers(form)).collect();
    forms.extend(lists);
    forms
}

/// How a list of numbers stands in a message.
pub(super) fn numbers(bytes: &[u8]) -> Vec<u8> {
    let number = |&byte: &u8| match byte {
        0..24 => vec![byte],
        _ => vec![0x18, byte],
    };
    bytes.iter().flat_map(number).collect()
}

/// The streams for `protocol`, each without its beginning.
fn streams_for(protocol: &StreamProtocol, heard: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let beginning = beginning(protocol);
    let rest = |stream: &Vec<u8>| Some(stream.strip_prefix(&beginning[..])?.to_vec());
    heard.iter().filter_map(rest).collect()
}

#[test]
fn an_address_is_found_in_every_form() {
    let addr: Multiaddr = "/ip4/127.0.0.1/udp/54321/quic-v1".parse().unwrap();
    let in_v6: Multiaddr = "/ip6/::ffff:127.0.0.1/udp/54321".parse().unwrap();
    let home = Request::Home {
        number: 1,
        addrs: vec![addr.to_vec()],
    };
    for told in [
        addr.to_vec(),
        in_v6.to_vec(),
        addr.to_string().into_bytes(),
        in_v6.to_string().into_bytes(),
        b"at 127.0.0.1:54321".to_vec(),
        wire::of_request(home),
    ] {
        assert!(tells(&told, &addr), "{told:?}");
    }
    let next: Multiaddr = "/ip4/127.0.0.1/udp/54322/quic-v1".parse().unwrap();
    for other in [next, tcp(54321)] {
        assert!(!tells(&other.to_vec(), &addr), "{other}");
        assert!(!tells(other.to_string().as_bytes(), &addr), "{other}");
    }
}

/// Everybody who is connected gets it. Relays and servers know the way back without it.
#[test]
fn the_introduction_names_no_address() {
    let mut host = Host::start();
    // One that comes now is told all that there is to tell.
    host.net.add_lying(&[], Vec::new());
    let last = host.net.peer_ids().len() - 1;
    let addr = host.net.bootstrap()[last * 2].clone();
    host.node.dial_raw(host.net.peer_ids()[last], addr);
    wait_until(&host.node, secs(20), "an introduction", |_| {
        host.net.introduction_of(last, host.id).is_some()
    });
    for index in 0..=last {
        let said = host.net.introduction_of(index, host.id);
        let said = said.expect("it was connected to all of them");
        assert_eq!(said.listen_addrs, [], "to server {index}");
    }
}

/// But for the test whether it can be reached: there is no other way to ask for that. The server that
/// makes the test knows the address from then on, and the servers here do tell others: the library
/// may take whomever it has dialled for a server of the DHT. So this looks at what the node has sent.
#[test]
fn no_server_and_no_stranger_is_told_an_address_of_this_machine() {
    let host = Host::start();
    let direct = host.stranger(punches());
    direct.dial(tcp(tcp_port_of(&host.node)));
    host.wait_connected(&direct);
    let comes = host.stranger(punches());
    host.is_visited_by(&comes);
    let reached = host.stranger(Manners {
        relayed: true,
        ..punches()
    });
    host.visits(&reached);
    let strangers = [direct, comes, reached];
    for stranger in &strangers {
        talk(stranger, host.id);
        drop(stranger.open(host.id, b"hello".to_vec()));
    }
    // It has something new to tell, for whoever is told such things.
    host.node.listen("/ip4/127.0.0.1/tcp/0".parse().unwrap());
    // What was begun would have arrived.
    thread::sleep(secs(3));

    for stranger in &strangers {
        let heard = stranger.heard_from(host.id);
        // It is no use to look where nothing came.
        assert!(!streams_for(&MEMBER, &heard).is_empty());
        assert!(!host.is_told_in(&heard));
    }
    let test = beginning(&TEST_FROM_OUTSIDE);
    let (tests, others): (Vec<_>, Vec<_>) = host
        .net
        .heard_from(host.id)
        .into_iter()
        .partition(|stream| stream.starts_with(&test));
    // So what is looked for would be found.
    assert!(host.is_told_in(&tests));
    assert!(!host.is_told_in(&others));
}

/// It is the end that was dialled that begins one, and tells its addresses with that.
#[test]
fn a_stranger_who_comes_through_the_relay_gets_no_hole_punch() {
    let host = Host::start();
    let stranger = host.stranger(punches());
    host.is_visited_by(&stranger);
    talk(&stranger, host.id);
    thread::sleep(secs(3));
    assert!(stranger.is_connected_to(host.id));
    let heard = stranger.heard_from(host.id);
    assert_eq!(streams_for(&PUNCH, &heard), [] as [Vec<u8>; 0]);
    assert!(!host.is_told_in(&heard));
}

/// The end that dialled answers with its own addresses. A code holder can have it dial anybody.
#[test]
fn a_stranger_reached_through_a_relay_who_begins_a_punch_is_told_nothing() {
    let host = Host::start();
    let stranger = host.stranger(Manners {
        relayed: true,
        ..punches()
    });
    host.visits(&stranger);
    let has_begun = || streams_for(&PUNCH, &stranger.heard_from(host.id));
    wait_until(&host.node, secs(10), "its stream", |_| {
        !has_begun().is_empty()
    });
    // It gives up after 10 s, and is disconnected after 30.
    wait_until(&host.node, secs(60), "the end", |_| {
        !stranger.is_connected_to(host.id)
    });
    // The stream was taken, and nothing came on it.
    assert!(has_begun().iter().all(Vec::is_empty));
    assert!(!host.is_told_in(&stranger.heard_from(host.id)));
    // It is no failed punch.
    for status in host.node.all_after(0, Duration::ZERO) {
        for member in status.networks.iter().flat_map(|network| &network.members) {
            assert_eq!(member.failed_punches, 0, "{member:?}");
            assert!(!member.no_direct_link, "{member:?}");
        }
    }
}

/// At either end.
#[test]
fn a_friend_who_comes_through_the_relay_gets_one_after_the_proof() {
    let host = Host::start();
    let told =
        |friend: &Stranger| host.is_told_in(&streams_for(&PUNCH, &friend.heard_from(host.id)));

    let comes = host.stranger(punches());
    host.is_visited_by(&comes);
    thread::sleep(secs(2));
    assert_eq!(
        streams_for(&PUNCH, &comes.heard_from(host.id)),
        [] as [Vec<u8>; 0]
    );
    prove(&comes, host.id, &host.code);
    wait_until(&host.node, secs(10), "the punch", |_| told(&comes));

    // This one begins it itself, seconds before its proof.
    let reached = host.stranger(Manners {
        relayed: true,
        proves: Some(proves(&host.code, secs(3))),
        ..punches()
    });
    host.visits(&reached);
    wait_until(&host.node, secs(20), "the answer to its punch", |_| {
        let is_told = told(&reached);
        let status = host.node.status();
        let member = member(&status, host.code.network_id(), reached.peer_id);
        let is_proven = member.is_some_and(|member| member.state == MemberState::Verified);
        assert!(is_proven || !is_told, "before the proof");
        is_told
    });
}

#[test]
fn a_relay_is_still_got_and_reachability_still_found_out() {
    let net = TestNet::start_dialling_back(3);
    let node = node(net.bootstrap());
    let id = id_of(&node);
    wait_until(&node, secs(60), "reachable, on two relays", |status| {
        status.node.reachable == Reachable::Yes
            && status.node.relays == 2
            && net.relays_of(id).len() == 2
    });
    for server in net.relays_of(id) {
        let said = net.introduction_of(server, id).unwrap();
        assert_eq!(said.listen_addrs, []);
    }
}

/// A node for which loopback is the home network, and which can punch no holes.
struct Home {
    node: Handle,
    id: PeerId,
    code: InviteCode,
    /// Dropped last.
    net: TestNet,
}

impl Home {
    fn start() -> Self {
        Self::start_with(false)
    }

    fn start_with(no_quic: bool) -> Self {
        let net = TestNet::start(1);
        let mut options = Options::on_test_net(Identity::throwaway(), &net);
        options.test.no_quic = no_quic;
        let node = start(options).unwrap();
        let code = InviteCode::generate();
        join(&node, &code);
        Self {
            id: id_of(&node),
            node,
            code,
            net,
        }
    }

    /// Someone who has connected to it through a relay, and answers no challenge.
    #[track_caller]
    fn guest(&self) -> Stranger {
        let keys = InviteCode::generate().keys();
        let guest = Stranger::start(self.net.bootstrap(), &keys, Manners::default());
        visit(&guest, &self.node);
        guest
    }

    /// Everything that it has told `guest` of where it is, each time by itself.
    fn told(&self, guest: &Stranger) -> Vec<Vec<Multiaddr>> {
        let lists = self.lists_told(guest).into_iter();
        lists.map(|(_, addrs)| addrs).collect()
    }

    /// The same, each with its number.
    fn lists_told(&self, guest: &Stranger) -> Vec<(u64, Vec<Multiaddr>)> {
        let requests = guest.challenges_of(self.id).into_iter();
        let requests = requests.map(|bytes| wire::to_request(&bytes[..]).unwrap());
        let homes = requests.filter_map(|request| match request {
            Request::Home { number, addrs } => Some((number, addrs)),
            _ => None,
        });
        let parse = |addr| Multiaddr::try_from(addr).unwrap();
        homes
            .map(|(number, addrs)| (number, addrs.into_iter().map(parse).collect()))
            .collect()
    }

    /// Where it listens, in the order in which it tells.
    fn listens(&self) -> Vec<Multiaddr> {
        let mut addrs = self.node.listeners();
        addrs.retain(|addr| !is_relayed(addr));
        addrs
    }

    #[track_caller]
    fn wait(&self, what: &str, ok: impl Fn() -> bool) {
        wait_until(&self.node, secs(10), what, |_| ok());
    }
}

/// `from` sends a right challenge, and so proves that it holds the code.
#[track_caller]
fn prove(from: &Stranger, to: PeerId, code: &InviteCode) {
    let right = challenge(code, from.peer_id, to);
    let answer = from.ask(to, Say::Bytes(wire::of_challenge(right)));
    let answer = wire::to_answer(&answer.expect("an answer")[..]).unwrap();
    assert!(matches!(answer, Answer::Proof(_)));
}

/// `from` says that it is at home at `addrs`.
#[track_caller]
fn tell_home(from: &Stranger, to: PeerId, number: u64, addrs: &[Multiaddr]) {
    let addrs = addrs.iter().map(Multiaddr::to_vec).collect();
    let answer = from.ask(
        to,
        Say::Bytes(wire::of_request(Request::Home { number, addrs })),
    );
    let answer = wire::to_answer(&answer.expect("an answer")[..]).unwrap();
    // Also if it is of no use: it is nobody's business whether it is.
    assert_eq!(answer, Answer::Noted);
}

fn same(some: &[Multiaddr], others: &[Multiaddr]) -> bool {
    some.len() == others.len() && some.iter().all(|addr| others.contains(addr))
}

#[test]
fn a_changed_home_address_is_told_again() {
    let home = Home::start();
    let [friend, stranger] = [(); 2].map(|()| home.guest());
    let is_last = |addrs: &[Multiaddr]| {
        let told = home.told(&friend);
        told.last().is_some_and(|last| same(last, addrs))
    };
    talk(&stranger, home.id);
    prove(&friend, home.id, &home.code);
    let before = home.listens();
    assert_eq!(before.len(), 2);
    home.wait("its addresses", || is_last(&before));
    // Also if nothing has changed: whoever asks again may have lost them.
    let times = home.told(&friend).len();
    prove(&friend, home.id, &home.code);
    home.wait("the same again", || home.told(&friend).len() > times);

    home.node.listen("/ip4/127.0.0.1/tcp/0".parse().unwrap());
    home.wait("the new one", || {
        let now = home.listens();
        now.len() == 3 && is_last(&now)
    });
    assert_eq!(home.told(&stranger), [] as [Vec<Multiaddr>; 0]);
}

/// Each of them is an event of its own, and a list from their midst is of no use to anyone.
#[test]
fn several_new_addresses_are_told_at_once_and_with_a_higher_number() {
    let home = Home::start();
    let friend = home.guest();
    prove(&friend, home.id, &home.code);
    home.wait("its addresses", || {
        let told = home.told(&friend);
        told.last().is_some_and(|last| same(last, &home.listens()))
    });
    let before = home.lists_told(&friend);
    let begun = Instant::now();
    for _ in 0..8 {
        home.node.listen("/ip4/127.0.0.1/tcp/0".parse().unwrap());
    }
    home.wait("all of them", || {
        let now = home.listens();
        now.len() == 10 && same(home.told(&friend).last().unwrap(), &now)
    });
    let lists = home.lists_told(&friend);
    let new = &lists[before.len()..];
    // One on a machine that has time. On a busy one the changes may come far apart, and then each
    // list still waits for others that may follow.
    let took = begun.elapsed();
    let most = took.as_millis() / TELL_HOME_AFTER.as_millis() + 1;
    assert!(new.len() as u128 <= most, "{} lists in {took:?}", new.len());
    let last = [&before[before.len() - 1..], new].concat();
    assert!(last.is_sorted_by(|(a, _), (b, _)| a < b));
}

/// Takes connections and says nothing on them. Gives its port, and each as it comes.
fn silent_listener() -> (u16, Receiver<TcpStream>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (came, comes) = channel();
    // It ends with the test program.
    thread::spawn(move || {
        while listener
            .accept()
            .is_ok_and(|(one, _)| came.send(one).is_ok())
        {}
    });
    (port, comes)
}

/// Or a friend, or whoever has got hold of the code, could have it dial as often as it likes.
#[test]
fn a_friend_that_changes_its_list_again_and_again_is_dialled_once_at_a_time() {
    let home = Home::start();
    let friend = home.guest();
    prove(&friend, home.id, &home.code);
    let (silent, comes) = silent_listener();
    tell_home(&friend, home.id, 1, &[tcp(silent)]);
    let dial = comes.recv_timeout(secs(10)).expect("a dial");
    let others = [(); 19].map(|()| counting_listener());
    for (number, (port, _)) in (2..).zip(&others) {
        tell_home(&friend, home.id, number, &[tcp(*port)]);
    }
    let dials = || {
        others
            .each_ref()
            .map(|(_, dials)| dials.load(Ordering::Relaxed))
    };
    // Those that were begun would have arrived.
    thread::sleep(secs(1));
    assert_eq!(dials(), [0; 19]);
    // The first has failed now.
    drop(dial);
    home.wait("a dial to the last address", || dials()[18] == 1);
    thread::sleep(secs(1));
    assert_eq!(dials()[..18], [0; 18]);
    assert_eq!(dials()[18], 1);
    assert!(comes.try_recv().is_err());
}

#[test]
fn home_addresses_that_come_before_the_proof_are_used_after_it_and_never_without() {
    let home = Home::start();
    let [friend, stranger] = [(); 2].map(|()| home.guest());
    let [
        (early, early_dials),
        (late, late_dials),
        (never, never_dials),
    ] = [(); 3].map(|()| counting_listener());
    let dials = |count: &AtomicUsize| count.load(Ordering::Relaxed);
    tell_home(&friend, home.id, 1, &[tcp(early)]);
    tell_home(&stranger, home.id, 1, &[tcp(never)]);
    talk(&stranger, home.id);
    // One that was begun would have arrived.
    thread::sleep(secs(1));
    assert_eq!(dials(&early_dials), 0);

    prove(&friend, home.id, &home.code);
    home.wait("a dial after the proof", || dials(&early_dials) == 1);
    // The list has changed since.
    tell_home(&friend, home.id, 2, &[tcp(late)]);
    home.wait("a dial to the new address", || dials(&late_dials) == 1);
    // It has not.
    tell_home(&friend, home.id, 3, &[tcp(late)]);
    // And this one was overtaken.
    tell_home(&friend, home.id, 1, &[tcp(early)]);
    thread::sleep(secs(1));
    assert_eq!((dials(&early_dials), dials(&late_dials)), (1, 1));
    assert_eq!(dials(&never_dials), 0);
}

/// It is in the same place as the friend only from then on.
#[test]
fn this_pc_moves_into_the_friend_s_home_network_and_finds_the_way() {
    // A connection over QUIC ends when the port that it goes through is given up.
    let home = Home::start_with(true);
    let friend = home.guest();
    // It has no address of its own any more, so it is on nobody's home network.
    home.node.stop_listening();
    home.wait("no address", || home.listens().is_empty());
    let (port, dials) = counting_listener();
    prove(&friend, home.id, &home.code);
    tell_home(&friend, home.id, 1, &[tcp(port)]);
    thread::sleep(secs(1));
    assert_eq!(dials.load(Ordering::Relaxed), 0);

    home.node.listen("/ip4/127.0.0.1/tcp/0".parse().unwrap());
    home.wait("a dial from the new place", || {
        dials.load(Ordering::Relaxed) == 1
    });
}

/// Its machine went without a word, so the old link is not known to be dead before two pings have
/// gone unanswered. The node pings so seldom that this takes longer than the friend needs to come
/// back, on a busy machine too. All is over TCP, for QUIC gives a silent link up after 10 s.
#[test]
fn a_friend_that_crashed_and_comes_back_through_a_relay_gets_both_again() {
    // The addresses at home, and the hole punch.
    thread::scope(|scope| {
        for is_at_home in [true, false] {
            scope.spawn(move || a_friend_comes_back(is_at_home));
        }
    });
}

fn a_friend_comes_back(is_at_home: bool) {
    let folder = tempfile::tempdir().unwrap();
    let net = TestNet::start(3);
    let code = InviteCode::generate();
    let id = code.network_id();
    let mut both = Options::on_test_net(Identity::throwaway(), &net).test;
    if !is_at_home {
        both = switches();
    }
    both.no_quic = true;
    let start_with = |identity, test| {
        let mut options = options(net.bootstrap());
        options.identity = identity;
        options.test = test;
        let node = start(options).unwrap();
        join(&node, &code);
        node
    };
    let identity = || Identity::load_or_create(folder.path()).unwrap().0;
    // Of two punches the end with the smaller id leaves one out, and the friend's new one is none of two.
    let mut smaller = Identity::throwaway();
    while smaller.peer_id() > identity().peer_id() {
        smaller = Identity::throwaway();
    }
    let seldom = TestSwitches {
        pings_every: Some(secs(600)),
        ..both
    };
    let node = start_with(smaller, seldom);
    let friend = start_with(identity(), both);
    let (me, peer) = (id_of(&node), id_of(&friend));
    let has_direct = |status: &Status, peer| {
        let member = member(status, id, peer);
        member.is_some_and(|m| m.state == MemberState::Verified && is_direct(m.link))
    };
    for (end, other) in [(&node, peer), (&friend, me)] {
        wait_until(end, FIND, "a direct link", |status| {
            has_direct(status, other)
        });
    }
    let _frozen = friend.freeze();
    // From here on nothing ends the old link but the node, once it has the new one.
    let mut old = node.links_to(peer).into_iter();
    assert!(old.any(|(_, link)| is_direct(link)), "the old link is known to be dead");
    // Only the node can dial it at home, so it is to be told where that is.
    let back = start_with(
        identity(),
        TestSwitches {
            no_lan: true,
            ..both
        },
    );
    // Were it still connecting to that relay, the library would fail the dial.
    wait_until(&back, secs(20), "two relays", |status| {
        status.node.relays == 2
    });
    let relay = net.bootstrap()[net.relays_of(me)[0] * 2].clone();
    back.found_raw(machine(&code, me, vec![relay.with(Protocol::P2pCircuit)]));
    let status = wait_until(&back, secs(60), "a direct link again", |status| {
        has_direct(status, me)
    });
    if is_at_home {
        // It has been told the address that this one comes from.
        wait_until(&back, secs(10), "a home link", |status| {
            let link = member(status, id, me).map(|member| member.link);
            matches!(link, Some(Link::Direct { lan: true, .. }))
        });
    } else {
        assert!(!node.punched().is_empty(), "{status:?}");
    }
}
