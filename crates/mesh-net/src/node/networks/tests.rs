mod friends;
mod times;
mod ways;

use futures::FutureExt;
use libp2p::StreamProtocol;

use super::Todo::{Close, Dial};
use super::*;
use crate::node::machines::best_of;
use crate::node::quiet::Quiet;
use crate::node::relays::Relays;
use crate::node::streams::{Need, OpenError};
use crate::node::swarm::IDLE;
use crate::node::{is_relay, member};
use crate::{Family, InviteCode, MemberState, OtherVersion, Rejection, Transport};

const RELAY: &str = "12D3KooWDpJ7As7BWAwRMfu1VU2WCqNjvq387JEYKDBj4kx6nXTN";
const QUIC: Link = direct(Transport::Quic);
const TCP: Link = direct(Transport::Tcp);

const fn direct(transport: Transport) -> Link {
    Link::Direct {
        transport,
        family: Family::V4,
        lan: false,
    }
}

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

fn addrs(texts: &[String]) -> Vec<Multiaddr> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

/// When everything was announced, if a test says nothing else of it.
const AT: Minutes = 29_712_345;

/// A public address, another one for each `n`.
fn public(n: usize) -> Multiaddr {
    format!("/ip4/82.64.1.1/tcp/{}", n + 1).parse().unwrap()
}

/// Networks under test, with the time and what a swarm would do.
struct Bench {
    networks: Networks,
    now: Instant,
    /// What this PC takes for the time.
    clock: Minutes,
    /// The same, in full.
    at: SystemTime,
    /// Gives request ids.
    member: member::Behaviour,
    relays: Vec<PeerId>,
    connections: usize,
    /// Those that answer no ping.
    dead: HashSet<ConnectionId>,
}

impl Bench {
    /// Of the end that leads: no peer id is smaller than its.
    fn new() -> Self {
        Self::of(PeerId::from_bytes(&[0, 0]).unwrap())
    }

    /// Of the end that does not: a hash comes after every id that holds a key.
    fn other() -> Self {
        Self::of(PeerId::from_bytes(&[&[0x12, 0x20][..], &[0xff; 32]].concat()).unwrap())
    }

    fn of(me: PeerId) -> Self {
        let now = Instant::now();
        let switches = TestSwitches::default();
        let at = SystemTime::UNIX_EPOCH + secs(u64::from(AT) * 60);
        Self {
            networks: Networks::new(me, switches, now, at),
            now,
            clock: AT,
            at,
            member: member::behaviour(TestSwitches::default()),
            relays: Vec::new(),
            connections: 0,
            dead: HashSet::new(),
        }
    }

    fn join(&mut self) -> InviteCode {
        let code = InviteCode::generate();
        assert!(
            self.networks
                .join(code.keys(), Vec::new(), self.now)
                .is_some()
        );
        code
    }

    /// What is to be done, but for a proof: [`Self::news`] tells of those.
    fn todo(&mut self) -> Vec<Todo> {
        let mut todo = self.news();
        todo.retain(|todo| !matches!(todo, Todo::Proven(_)));
        todo
    }

    fn news(&mut self) -> Vec<Todo> {
        std::iter::from_fn(|| self.networks.next()).collect()
    }

    /// Lets this much time pass, a second at a time. Whoever is not dead answers a ping in each.
    /// Returns what is to be done by then.
    fn pass(&mut self, seconds: u64) -> Vec<Todo> {
        for _ in 0..seconds {
            self.now += secs(1);
            let open: Vec<_> = self.networks.connections.keys().copied().collect();
            for id in open.into_iter().filter(|id| !self.dead.contains(id)) {
                let rtt = Duration::from_millis(5);
                self.networks.ping_answered(id, rtt, self.now);
            }
            let relays = &self.relays;
            self.networks.tick(self.now, |peer| relays.contains(peer));
        }
        self.todo()
    }

    fn dial(&mut self) -> ConnectionId {
        self.connections += 1;
        ConnectionId::new_unchecked(self.connections)
    }

    fn connect(&mut self, peer: PeerId, link: Link) -> ConnectionId {
        let id = self.dial();
        self.networks.connected(id, peer, link, self.now);
        id
    }

    fn found(&mut self, code: &InviteCode, peer: PeerId, addrs: &[Multiaddr]) {
        let addrs: Vec<_> = addrs.iter().map(|addr| (addr.clone(), AT)).collect();
        self.found_at(code, peer, &addrs);
    }

    /// Each with the time at which it was announced.
    fn found_at(&mut self, code: &InviteCode, peer: PeerId, addrs: &[(Multiaddr, Minutes)]) {
        self.networks
            .found(key(code), peer, addrs, self.clock, self.now);
    }

    fn leave(&mut self, code: &InviteCode) {
        let left = self.networks.leave(code.network_id(), self.now);
        assert_eq!(left, Some(key(code)));
    }

    /// Tells `peer` what is to be told, that `code` was left. Nothing else is to be done.
    #[track_caller]
    fn tell(&mut self, code: &InviteCode, peer: PeerId) -> OutboundRequestId {
        assert_eq!(self.todo(), [Todo::TellLeft(peer, code.network_id())]);
        self.telling(code, peer)
    }

    fn telling(&mut self, code: &InviteCode, peer: PeerId) -> OutboundRequestId {
        let network = code.network_id();
        let left = self.networks.farewell(peer, network, [3; 32]);
        let request = self
            .member
            .send_request(&peer, left.expect("it is to be told"));
        self.networks.telling(request, peer, network);
        request
    }

    /// Sends the one challenge that is to be sent, to `peer` for `code`.
    #[track_caller]
    fn send(&mut self, code: &InviteCode, peer: PeerId) -> OutboundRequestId {
        assert_eq!(self.todo(), [Todo::Challenge(peer, code.network_id())]);
        let id = code.network_id();
        let challenge = self.networks.challenge(peer, id, [1; 32]);
        let request = Request::Challenge(challenge.expect("the network is joined"));
        let request = self.member.send_request(&peer, request);
        self.networks.sent(request, peer, id, [1; 32], self.now);
        request
    }

    /// `peer` says that it has left the network of `code`.
    fn left(&mut self, code: &InviteCode, peer: PeerId) {
        let hello = named(code, Says::Left, peer, self.networks.me);
        self.networks.left(peer, &hello, &NONCE, self.now);
    }

    /// The answer to `challenge`, which comes from `peer`.
    fn challenged(&mut self, peer: PeerId, challenge: &Challenge) -> Answer {
        self.networks.challenged(peer, challenge, self.now)
    }

    /// The right one from `peer` for the network of `code`, and the answer to it.
    fn asked(&mut self, code: &InviteCode, peer: PeerId) -> Answer {
        let challenge = challenge(code, peer, self.networks.me);
        self.challenged(peer, &challenge)
    }

    /// The proof that is due to `peer` for its challenge.
    fn own_proof(&self, code: &InviteCode, peer: PeerId) -> Answer {
        let (me, peer) = (self.networks.me.to_bytes(), peer.to_bytes());
        Answer::Proof(proof(&code.keys().membership, &me, &peer, &NONCE))
    }

    fn cut_off(&mut self, request: OutboundRequestId) {
        self.networks.cut_off(request, self.now);
    }

    fn answer(&mut self, request: OutboundRequestId, answer: Option<Answer>) {
        self.networks.answered(request, answer, self.now);
    }

    /// The right one from `peer`.
    fn proof(&self, code: &InviteCode, peer: PeerId) -> Option<Answer> {
        let (peer, me) = (peer.to_bytes(), self.networks.me.to_bytes());
        let proof = proof(&code.keys().membership, &peer, &me, &[1; 32]);
        Some(Answer::Proof(proof))
    }

    /// Has `peer`, which is connected, verified for one more network.
    #[track_caller]
    fn verify(&mut self, code: &InviteCode, peer: PeerId) {
        self.found(code, peer, &[]);
        let request = self.send(code, peer);
        self.answer(request, self.proof(code, peer));
        assert_eq!(self.todo(), []);
        assert_eq!(self.state(code, peer), Some(MemberState::Verified));
    }

    /// A new member of `code`'s network, connected and verified.
    fn verified(&mut self, code: &InviteCode) -> (PeerId, ConnectionId) {
        let peer = PeerId::random();
        let connection = self.connect(peer, QUIC);
        self.found(code, peer, &[]);
        let request = self.send(code, peer);
        self.answer(request, self.proof(code, peer));
        assert_eq!(self.state(code, peer), Some(MemberState::Verified));
        assert_eq!(self.todo(), []);
        (peer, connection)
    }

    fn state(&self, code: &InviteCode, peer: PeerId) -> Option<MemberState> {
        let networks = self.networks.status();
        let mut networks = networks.into_iter();
        let network = networks.find(|network| network.id == code.network_id())?;
        let mut members = network.members.into_iter();
        members.find(|m| m.peer_id == peer).map(|m| m.state)
    }
}

/// Of whoever asks this node something.
const NONCE: [u8; 32] = [2; 32];

/// What names the network of `code` in a message.
fn named(code: &InviteCode, says: Says, from: PeerId, to: PeerId) -> [u8; 32] {
    let (from, to) = (from.to_bytes(), to.to_bytes());
    hello(&code.keys().hello, says, &from, &to, &NONCE)
}

fn challenge(code: &InviteCode, from: PeerId, to: PeerId) -> Challenge {
    Challenge {
        hello: named(code, Says::Hello, from, to),
        nonce: NONCE,
    }
}

fn key(code: &InviteCode) -> Key {
    keys(code).key
}

fn keys(code: &InviteCode) -> AnnounceKeys {
    AnnounceKeys::of(&code.keys())
}

#[test]
fn addresses_worth_dialling() {
    let (peer, other) = (PeerId::random(), PeerId::random());
    let open = "/ip4/82.64.1.1/tcp/1";
    let relayed = format!("{open}/p2p/{RELAY}/p2p-circuit");
    let quic = format!("/ip4/82.64.1.2/udp/1/quic-v1/p2p/{RELAY}/p2p-circuit");
    let given = addrs(&[
        open.into(),
        relayed.clone(),
        // The same two, with the peer named.
        format!("{open}/p2p/{peer}"),
        format!("{relayed}/p2p/{peer}"),
        format!("{quic}/p2p/{peer}"),
        // Nobody else can dial these.
        "/ip4/192.168.1.2/tcp/1".into(),
        "/ip4/127.0.0.1/tcp/1".into(),
        "/dns4/peer.example/tcp/1".into(),
        format!("/ip4/192.168.1.2/tcp/1/p2p/{RELAY}/p2p-circuit/p2p/{peer}"),
        format!("/ip4/127.0.0.1/tcp/1/p2p/{RELAY}/p2p-circuit"),
        format!("/dns4/relay.example/tcp/1/p2p/{RELAY}/p2p-circuit"),
        // These lead to somebody else, or nowhere.
        format!("{open}/p2p/{other}"),
        format!("{relayed}/p2p/{other}"),
        format!("{relayed}/p2p/{other}/p2p-circuit"),
        format!("{open}/p2p-circuit"),
        format!("/p2p/{RELAY}/p2p-circuit"),
        "/p2p-circuit".into(),
        String::new(),
    ]);
    // Relayed ones first: every member has them, and most can be reached no other way.
    let kept = |given: &[Multiaddr], switches| {
        let given: Vec<_> = given.iter().map(|addr| (addr.clone(), AT)).collect();
        let kept = best_of(dialable(peer, &given, switches), AT).into_iter();
        kept.map(|(addr, _)| addr).collect::<Vec<_>>()
    };
    let expected = addrs(&[relayed, quic, open.into()]);
    assert_eq!(kept(&given, TestSwitches::default()), expected);

    let local = addrs(&[
        "/ip4/127.0.0.1/tcp/1".into(),
        format!("/ip4/127.0.0.1/tcp/1/p2p/{RELAY}/p2p-circuit"),
    ]);
    let switches = TestSwitches {
        allow_loopback: true,
        ..Default::default()
    };
    assert_eq!(kept(&local, switches).len(), 2);

    let relayed = format!("{open}/p2p/{RELAY}/p2p-circuit");
    let v6 = "/ip6/2a01:e0a::1/tcp/1";
    let given = addrs(&[
        open.into(),
        v6.into(),
        relayed.clone(),
        format!("{v6}/p2p/{RELAY}/p2p-circuit"),
    ]);
    let switches = TestSwitches {
        ipv4_only: true,
        ..Default::default()
    };
    let expected = addrs(&[relayed.clone(), open.into()]);
    assert_eq!(kept(&given, switches), expected);
    let switches = TestSwitches {
        ipv4_only: true,
        relay_first: true,
        ..Default::default()
    };
    assert_eq!(kept(&given, switches), addrs(&[relayed]));
}

#[test]
fn all_but_the_newest_of_equal_connections_are_closed_once() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, first) = bench.verified(&x);
    bench.found(&y, peer, &[]);
    let request = bench.send(&y, peer);
    bench.answer(request, bench.proof(&y, peer));
    assert_eq!(bench.todo(), []);
    let extra = [first, bench.connect(peer, QUIC)];
    let newest = bench.connect(peer, QUIC);
    let closed = bench.pass(5);
    // Each of the two books asks for it.
    assert_eq!(closed.len(), 4);
    for id in extra {
        assert!(closed.contains(&Close(id)));
        bench.networks.disconnected(id, bench.now);
    }
    assert!(!closed.contains(&Close(newest)));
    assert_eq!(bench.pass(20), []);
}

/// A member that restarts comes back while its old connection is not known to be dead yet.
#[test]
fn the_older_of_two_equal_connections_is_closed() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, old) = bench.verified(&code);
    bench.pass(60);
    let new = bench.connect(peer, QUIC);
    assert_eq!(bench.pass(5), [Close(old)]);
    bench.networks.disconnected(old, bench.now);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
    assert_eq!(bench.pass(60), []);
    // Were it the other way round, this would be the end of both.
    bench.networks.disconnected(new, bench.now);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Unreachable));
}

#[test]
fn at_most_eight_addresses_are_dialled() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let given: Vec<_> = (0..100).map(public).collect();
    bench.found(&code, peer, &given);
    assert_eq!(bench.todo(), [Dial(peer, given[..8].to_vec())]);
}

#[test]
fn at_most_64_announcers_are_taken_from_one_lookup() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peers: Vec<_> = (0..70).map(|_| PeerId::random()).collect();
    for &peer in &peers[..64] {
        bench.found(&code, peer, &[public(0)]);
        // Again, with more addresses: no other announcer.
        bench.found(&code, peer, &[public(0), public(1)]);
        // Each fails, and so would give its place to the next.
        bench.networks.dialled(peer, None, bench.now);
    }
    assert_eq!(bench.todo().len(), 64);
    for &peer in &peers[64..] {
        bench.found(&code, peer, &[public(0)]);
    }
    assert_eq!(bench.todo(), []);
    // The next lookup starts to count anew.
    bench.networks.lookup_done(key(&code), 70, 0, bench.now);
    bench.found(&code, peers[64], &[public(0)]);
    assert_eq!(bench.todo(), [Dial(peers[64], vec![public(0)])]);
    // Addresses are kept of those that are in the book only.
    bench.networks.lookup_done(key(&code), 1, 0, bench.now);
    let joined = &bench.networks.joined[&code.network_id()];
    assert_eq!(joined.places.len(), joined.book.members().len());
}

#[test]
fn an_announcer_without_an_address_waits_for_one() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found(&code, peer, &["/ip4/10.0.0.1/tcp/1".parse().unwrap()]);
    assert_eq!((bench.todo(), bench.state(&code, peer)), (vec![], None));
    bench.found(&code, peer, &[public(0)]);
    assert_eq!(bench.todo(), [Dial(peer, vec![public(0)])]);
    // One that is connected needs none.
    let near = PeerId::random();
    bench.connect(near, QUIC);
    bench.found(&code, near, &[]);
    bench.send(&code, near);
}

#[test]
fn one_dial_serves_every_network() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    bench.found(&x, peer, &[public(0)]);
    bench.found(&y, peer, &[public(0)]);
    assert_eq!(bench.todo(), [Dial(peer, vec![public(0)])]);
    let dial = bench.dial();
    bench.networks.dialled(peer, Some(dial), bench.now);
    // One of somebody else's.
    let other = bench.dial();
    bench.networks.dial_failed(other, bench.now);
    assert_eq!(bench.state(&x, peer), Some(MemberState::Connecting));
    bench.networks.dial_failed(dial, bench.now);
    for code in [&x, &y] {
        assert_eq!(bench.state(code, peer), Some(MemberState::Unreachable));
    }
    assert_eq!(bench.pass(29), []);
    assert_eq!(bench.pass(1), [Dial(peer, vec![public(0)])]);
}

#[test]
fn a_dial_that_gives_no_known_link_has_failed() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found(&code, peer, &[public(0)]);
    bench.todo();
    let dial = bench.dial();
    bench.networks.dialled(peer, Some(dial), bench.now);
    bench.networks.connected(dial, peer, Link::None, bench.now);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Unreachable));
    assert_eq!(bench.todo(), []);
}

#[test]
fn a_network_joined_later_knows_who_is_connected() {
    let mut bench = Bench::new();
    let peer = PeerId::random();
    bench.connect(peer, QUIC);
    let code = bench.join();
    bench.found(&code, peer, &[public(0)]);
    bench.send(&code, peer);
    assert_eq!(
        bench.networks.join(code.keys(), Vec::new(), bench.now),
        None
    );
}

#[test]
fn only_the_right_proof_verifies() {
    let wrong = Some(MemberState::Rejected(Rejection::WrongProof));
    let not_member = Some(MemberState::Rejected(Rejection::NotMember));
    let mut bench = Bench::new();
    let code = bench.join();
    for (answer, state) in [
        (Some(Answer::Proof([0; 32])), wrong),
        // Made by somebody else, who has the code.
        (bench.proof(&code, PeerId::random()), wrong),
        (Some(Answer::NotMember), not_member),
        (None, Some(MemberState::Connecting)),
    ] {
        let peer = PeerId::random();
        bench.connect(peer, QUIC);
        bench.found(&code, peer, &[]);
        let request = bench.send(&code, peer);
        bench.answer(request, answer);
        assert_eq!(bench.state(&code, peer), state);
    }
    bench.verified(&code);
}

/// What keeps the node from closing their connections.
#[test]
fn everyone_listed_but_the_rejected_counts_as_a_member() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (verified, _) = bench.verified(&code);
    let connecting = PeerId::random();
    bench.connect(connecting, QUIC);
    bench.found(&code, connecting, &[]);
    let request = bench.send(&code, connecting);
    let (unreachable, connection) = bench.verified(&code);
    bench.networks.disconnected(connection, bench.now);
    bench.todo();
    for (peer, state) in [
        (verified, MemberState::Verified),
        (connecting, MemberState::Connecting),
        (unreachable, MemberState::Unreachable),
    ] {
        assert_eq!(bench.state(&code, peer), Some(state));
    }
    let listed = HashSet::from([verified, connecting, unreachable]);
    assert_eq!(bench.networks.members(), listed);

    let mut rejected = PeerId::random();
    for answer in [Answer::Proof([0; 32]), Answer::NotMember] {
        rejected = PeerId::random();
        bench.connect(rejected, QUIC);
        bench.found(&code, rejected, &[]);
        let request = bench.send(&code, rejected);
        bench.answer(request, Some(answer));
        let state = bench.state(&code, rejected);
        assert!(matches!(state, Some(MemberState::Rejected(_))), "{state:?}");
        assert_eq!(bench.networks.members(), listed);
    }
    // To be listed in one network is enough.
    let other = bench.join();
    bench.found(&other, rejected, &[]);
    assert!(bench.networks.members().contains(&rejected));
    bench.leave(&other);
    assert_eq!(bench.networks.members(), listed);

    bench.answer(request, Some(Answer::NotMember));
    assert_eq!(bench.networks.members(), [verified, unreachable].into());
}

#[test]
fn who_is_connected_for_a_network_s_sake() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let met = |bench: &Bench| bench.networks.met();
    let stranger = PeerId::random();
    bench.connect(stranger, QUIC);
    assert_eq!(met(&bench), [].into());
    // As soon as it is listed, and no longer once it is turned away.
    let rejected = PeerId::random();
    bench.connect(rejected, QUIC);
    bench.found(&x, rejected, &[]);
    assert_eq!(met(&bench), [rejected].into());
    let request = bench.send(&x, rejected);
    bench.answer(request, Some(Answer::NotMember));
    assert_eq!(met(&bench), [].into());

    // Who leaves is a member for as long as the connection lasts, whichever end it is.
    let (peer, _) = bench.verified(&x);
    bench.left(&x, peer);
    assert_eq!(bench.state(&x, peer), None);
    assert_eq!(met(&bench), [peer].into());
    let (other, connection) = bench.verified(&y);
    bench.leave(&y);
    assert_eq!(met(&bench), [peer, other].into());
    let told = bench.tell(&y, other);
    bench.answer(told, Some(Answer::Noted));
    assert!(!bench.networks.is_closing(connection));
    bench.networks.tick(bench.now, |_| false);
    assert_eq!(bench.todo(), [Close(connection)]);
    assert_eq!(met(&bench), [peer].into());
    assert!(bench.networks.is_closing(connection));
}

/// A machine that was cut off for some minutes. What failed then says nothing of the members.
#[test]
fn after_a_change_the_waits_of_all_networks_are_over() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    for code in [&x, &y] {
        bench.found(code, peer, &[public(0)]);
        bench.networks.begin_lookups(bench.now);
        bench.networks.lookup_done(key(code), 1, 0, bench.now);
    }
    let fails = |bench: &mut Bench, addrs: &[Multiaddr]| {
        assert_eq!(bench.todo(), [Dial(peer, addrs.to_vec())]);
        let dial = bench.dial();
        bench.networks.dialled(peer, Some(dial), bench.now);
        bench.networks.dial_failed(dial, bench.now);
    };
    for wait in [30, 60, 120, 240] {
        fails(&mut bench, &[public(0)]);
        bench.now += secs(wait);
        bench.networks.tick(bench.now, |_| false);
    }
    // The next wait is 480 s.
    fails(&mut bench, &[public(0)]);
    assert_eq!(bench.pass(10), []);
    bench.networks.start_over(bench.now);
    assert_eq!(bench.todo(), []);
    assert_eq!(bench.networks.begin_lookups(bench.now).len(), 2);
    bench.pass(1);
    // Also at an address that is not said to be later, and once, though both networks have it.
    let both = [public(0), public(1)];
    bench.found(&x, peer, &[public(1)]);
    bench.found(&y, peer, &[public(1)]);
    fails(&mut bench, &both);
    bench.found(&x, peer, &[public(1)]);
    assert_eq!(bench.pass(29), []);
    assert_eq!(bench.pass(1), [Dial(peer, both.to_vec())]);
}

#[test]
fn whoever_is_dialled_or_asked_is_in_flight() {
    let mut bench = Bench::new();
    let code = bench.join();
    let nobody = HashSet::new();
    bench.verified(&code);
    assert_eq!(bench.networks.in_flight(), nobody);

    let dialled = PeerId::random();
    bench.found(&code, dialled, &[public(0)]);
    assert_eq!(bench.todo(), [Dial(dialled, vec![public(0)])]);
    assert_eq!(bench.networks.in_flight(), [dialled].into());
    let dial = bench.dial();
    bench.networks.dialled(dialled, Some(dial), bench.now);
    assert_eq!(bench.networks.in_flight(), [dialled].into());

    let asked = PeerId::random();
    bench.connect(asked, QUIC);
    bench.found(&code, asked, &[]);
    let request = bench.send(&code, asked);
    assert_eq!(bench.networks.in_flight(), [dialled, asked].into());

    bench.networks.dial_failed(dial, bench.now);
    assert_eq!(bench.networks.in_flight(), [asked].into());
    bench.answer(request, bench.proof(&code, asked));
    assert_eq!(bench.networks.in_flight(), nobody);
}

#[test]
fn no_answer_in_ten_seconds_is_none() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let connection = bench.connect(peer, QUIC);
    bench.found(&code, peer, &[]);
    let request = bench.send(&code, peer);
    bench.pass(9);
    assert_eq!(bench.networks.challenges.len(), 1);
    assert!(bench.networks.kept().contains(&peer));
    bench.pass(1);
    assert_eq!(bench.networks.challenges.len(), 0);
    assert!(!bench.networks.kept().contains(&peer));
    // Too late.
    bench.answer(request, bench.proof(&code, peer));
    assert_eq!(bench.state(&code, peer), Some(MemberState::Connecting));
    // Disconnected 20 s after that.
    assert_eq!(bench.pass(19), []);
    assert_eq!(bench.pass(1), [Close(connection)]);
    bench.networks.disconnected(connection, bench.now);
    // The next attempt comes 30 s after the last, whatever happened since.
    assert_eq!(bench.pass(9), []);
    assert_eq!(bench.pass(1), [Dial(peer, vec![])]);
}

#[test]
fn every_connection_to_an_unproven_peer_is_closed() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let first = bench.connect(peer, QUIC);
    bench.found(&code, peer, &[]);
    let request = bench.send(&code, peer);
    bench.answer(request, Some(Answer::NotMember));
    let second = bench.connect(peer, QUIC);
    let mut closed = bench.pass(20);
    closed.sort_by_key(|todo| *todo != Close(first));
    assert_eq!(closed, [Close(first), Close(second)]);
}

#[test]
fn an_unproven_peer_stays_for_a_new_challenge_a_relay_or_another_network() {
    // A new challenge.
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    let connection = bench.connect(peer, QUIC);
    bench.found(&x, peer, &[]);
    let request = bench.send(&x, peer);
    bench.answer(request, Some(Answer::NotMember));
    assert_eq!(bench.pass(15), []);
    bench.found(&y, peer, &[]);
    let request = bench.send(&y, peer);
    assert_eq!(bench.pass(9), []);
    // Its end starts the time again.
    bench.answer(request, Some(Answer::NotMember));
    assert_eq!(bench.pass(19), []);
    // A relay stays until it is none.
    bench.relays.push(peer);
    assert_eq!(bench.pass(60), []);
    bench.relays.clear();
    assert_eq!(bench.pass(20), [Close(connection)]);

    // A member of another network.
    let (member, _) = bench.verified(&y);
    bench.found(&x, member, &[]);
    let request = bench.send(&x, member);
    bench.answer(request, Some(Answer::NotMember));
    assert_eq!(bench.pass(60), []);
    assert_eq!(bench.networks.kept(), HashSet::from([member]));
}

/// Whoever holds the code can announce a member's relay, and so have it challenged.
#[test]
fn a_relay_that_a_member_is_reached_through_stays() {
    let mut bench = Bench::new();
    let code = bench.join();
    let mut quiet = Quiet::new(IDLE, bench.now);
    // This node has no reservation on it.
    let relays = Relays::new(HashSet::new());
    let relay = PeerId::random();
    let to_relay = bench.connect(relay, QUIC);
    quiet.connected(to_relay, relay, &public(0), bench.now);
    let peer = PeerId::random();
    let to_member = bench.connect(peer, Link::Relayed);
    let route = format!("{}/p2p/{relay}/p2p-circuit", public(0));
    quiet.connected(to_member, peer, &route.parse().unwrap(), bench.now);

    let ask = |bench: &mut Bench| {
        bench.found(&code, relay, &[]);
        let request = bench.send(&code, relay);
        bench.answer(request, Some(Answer::NotMember));
    };
    let pass = |bench: &mut Bench, quiet: &Quiet, seconds| {
        for _ in 0..seconds {
            bench.now += secs(1);
            let is_relay = |peer: &PeerId| is_relay(&relays, quiet, peer);
            bench.networks.tick(bench.now, is_relay);
        }
        bench.todo()
    };
    ask(&mut bench);
    assert_eq!(pass(&mut bench, &quiet, 60), []);
    // Once nothing goes through it, it is like any other.
    bench.networks.disconnected(to_member, bench.now);
    quiet.disconnected(to_member);
    assert_eq!(pass(&mut bench, &quiet, 20), [Close(to_relay)]);
}

#[test]
fn leaving_tells_who_is_connected_and_disconnects_those_that_no_other_network_needs() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (only_x, only_x_on) = bench.verified(&x);
    let (both, _) = bench.verified(&x);
    bench.verify(&y, both);
    let relay = PeerId::random();
    bench.connect(relay, QUIC);
    bench.found(&x, relay, &[]);
    bench.send(&x, relay);
    bench.relays.push(relay);
    // Asked in both networks.
    let still_asked = PeerId::random();
    bench.connect(still_asked, QUIC);
    for code in [&x, &y] {
        bench.found(code, still_asked, &[]);
        bench.send(code, still_asked);
    }
    // It may have verified this node already, and would list it for as long as it is connected.
    let asked = PeerId::random();
    let asked_on = bench.connect(asked, QUIC);
    bench.found(&x, asked, &[]);
    let request = bench.send(&x, asked);
    // One that is gone, and a stranger that has nothing to do with it.
    let (_, gone_on) = bench.verified(&x);
    bench.networks.disconnected(gone_on, bench.now);
    bench.connect(PeerId::random(), QUIC);
    bench.todo();

    bench.leave(&x);
    let mut to_tell = bench.todo();
    let mut requests = Vec::new();
    for peer in [only_x, both, relay, still_asked, asked] {
        let tell = Todo::TellLeft(peer, x.network_id());
        let at = to_tell.iter().position(|todo| *todo == tell);
        to_tell.remove(at.unwrap_or_else(|| panic!("{tell:?} in {to_tell:?}")));
        requests.push(bench.telling(&x, peer));
    }
    assert_eq!(to_tell, []);
    // Nobody is one of its members any more, and nobody has to wait for that.
    let route = bench.networks.route(&only_x, Need::Any);
    assert_eq!(route.unwrap_err(), OpenError::NotMember);
    for request in requests {
        bench.answer(request, Some(Answer::Noted));
    }
    let closed = bench.pass(1);
    assert_eq!(closed.len(), 2, "{closed:?}");
    for id in [only_x_on, asked_on] {
        assert!(closed.contains(&Close(id)), "{closed:?}");
        bench.networks.disconnected(id, bench.now);
    }
    assert_eq!(bench.networks.kept(), HashSet::from([both, still_asked]));
    assert_eq!(bench.state(&y, both), Some(MemberState::Verified));
    // An answer that comes now is nobody's.
    bench.answer(request, bench.proof(&x, asked));
    assert_eq!(bench.networks.status().len(), 1);
    assert_eq!(bench.networks.leave(x.network_id(), bench.now), None);
    assert_eq!(bench.todo(), []);
    assert_eq!(bench.asked(&x, both), Answer::NotMember);
    assert_eq!(bench.asked(&y, both), bench.own_proof(&y, both));
}

/// It has this node's proof, and so may have it in its own list.
#[test]
fn who_asked_when_the_list_was_full_is_told_of_the_leaving_too() {
    let mut bench = Bench::new();
    let code = bench.join();
    let ask = |bench: &mut Bench| {
        let peer = PeerId::random();
        bench.connect(peer, QUIC);
        assert_eq!(bench.asked(&code, peer), bench.own_proof(&code, peer));
        peer
    };
    let mut asked: Vec<_> = (0..128).map(|_| ask(&mut bench)).collect();
    let without_place = ask(&mut bench);
    assert!(bench.networks.is_proven(&without_place));
    assert_eq!(bench.state(&code, without_place), None);
    asked.push(without_place);
    bench.todo();

    bench.leave(&code);
    let told = bench.todo();
    // Each once.
    assert_eq!(told.len(), asked.len());
    for peer in asked {
        assert!(told.contains(&Todo::TellLeft(peer, code.network_id())));
    }
}

/// Else the time that it takes would tell a stranger how many networks this node is in.
#[test]
fn a_no_takes_as_many_tries_however_many_networks_are_joined() {
    let mut bench = Bench::new();
    let stranger = PeerId::random();
    for joined in 0..=8 {
        let keys = bench.networks.hello_keys();
        assert_eq!(keys.len(), 8, "{joined} joined");
        let of_networks = keys.iter().filter(|(network, _)| network.is_some());
        assert_eq!(of_networks.count(), joined);
        // The key that fills them up is no secret, and names nothing.
        let (from, to) = (stranger.to_bytes(), bench.networks.me.to_bytes());
        let guessed = Challenge {
            hello: hello(&NO_NETWORK, Says::Hello, &from, &to, &NONCE),
            nonce: NONCE,
        };
        assert_eq!(bench.challenged(stranger, &guessed), Answer::NotMember);
        bench.join();
    }
    // None is left out if there are more.
    assert_eq!(bench.networks.hello_keys().len(), 9);
}

#[test]
fn who_does_not_note_the_leaving_is_disconnected_after_a_second() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, connection) = bench.verified(&code);
    bench.leave(&code);
    let told = bench.tell(&code, peer);
    assert_eq!(bench.networks.deadline(), Some(bench.now + secs(1)));
    let mut tick = |after| {
        bench.networks.tick(bench.now + after, |_| false);
        bench.networks.next()
    };
    assert_eq!(tick(Duration::from_millis(999)), None);
    assert_eq!(tick(secs(1)), Some(Close(connection)));
    assert_eq!(tick(secs(2)), None);
    // Its answer finds nothing left to do.
    bench.answer(told, None);
    assert_eq!(bench.pass(60), []);

    // One that cannot be told, for it speaks no such protocol or its connection breaks.
    let code = bench.join();
    let (peer, connection) = bench.verified(&code);
    bench.leave(&code);
    let told = bench.tell(&code, peer);
    bench.answer(told, None);
    assert_eq!(bench.networks.deadline(), Some(bench.now));
    bench.networks.tick(bench.now, |_| false);
    assert_eq!(bench.todo(), [Close(connection)]);
}

/// Each message has the time that it takes, and the connection stays for the last.
#[test]
fn a_peer_of_two_networks_that_are_left_is_told_of_both() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, connection) = bench.verified(&x);
    bench.verify(&y, peer);
    bench.leave(&x);
    let first = bench.tell(&x, peer);
    bench.leave(&y);
    let second = bench.tell(&y, peer);
    bench.answer(first, Some(Answer::Noted));
    bench.networks.tick(bench.now, |_| false);
    assert_eq!(bench.todo(), []);
    bench.answer(second, Some(Answer::Noted));
    bench.networks.tick(bench.now, |_| false);
    assert_eq!(bench.todo(), [Close(connection)]);
}

/// It joins again at once, and the other end is quicker to ask than to be told.
#[test]
fn a_network_joined_again_keeps_the_connections_it_needs() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, _) = bench.verified(&code);
    bench.leave(&code);
    bench.tell(&code, peer);
    assert!(
        bench
            .networks
            .join(code.keys(), Vec::new(), bench.now)
            .is_some()
    );
    bench.verify(&code, peer);
    assert_eq!(bench.pass(60), []);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
}

/// The peer would forget a member that is back.
#[test]
fn a_network_joined_again_is_not_said_to_be_left() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, dead) = bench.verified(&x);
    bench.verify(&y, peer);
    bench.connect(peer, QUIC);
    // The news is on its way when the network is joined again, and its connection closes.
    bench.leave(&x);
    let told = bench.tell(&x, peer);
    assert!(
        bench
            .networks
            .join(x.keys(), Vec::new(), bench.now)
            .is_some()
    );
    assert!(!bench.networks.is_parting());
    bench.networks.disconnected(dead, bench.now);
    bench.cut_off(told);
    assert_eq!(bench.todo(), []);
    // Or it has not even been sent. That of another network is.
    bench.leave(&x);
    bench.leave(&y);
    assert!(
        bench
            .networks
            .join(x.keys(), Vec::new(), bench.now)
            .is_some()
    );
    bench.tell(&y, peer);
}

#[test]
fn who_says_that_it_left_is_forgotten_in_that_network_alone() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, connection) = bench.verified(&x);
    bench.verify(&y, peer);
    let (other, _) = bench.verified(&x);
    bench.left(&x, peer);
    assert_eq!(bench.state(&x, peer), None);
    assert_eq!(bench.state(&x, other), Some(MemberState::Verified));
    assert_eq!(bench.state(&y, peer), Some(MemberState::Verified));
    assert_eq!(bench.pass(60), []);
    assert_eq!(bench.networks.kept(), HashSet::from([peer, other]));

    // Once more, and without another network: the connection stays for a while, for the other end
    // may join again, and is this end's to close if the other does not.
    bench.left(&x, peer);
    assert_eq!(bench.pass(60), []);
    bench.left(&y, peer);
    assert_eq!(bench.state(&y, peer), None);
    assert_eq!(bench.pass(19), []);
    assert_eq!(bench.pass(1), [Close(connection)]);
}

#[test]
fn who_left_while_it_was_asked_is_not_verified_by_its_answer() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.connect(peer, QUIC);
    bench.found(&code, peer, &[]);
    let request = bench.send(&code, peer);
    bench.left(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    assert_eq!(bench.state(&code, peer), None);
    assert_eq!(bench.todo(), []);
    // Nor asked if that was still to be done.
    bench.found(&code, peer, &[]);
    bench.left(&code, peer);
    assert_eq!(bench.todo(), []);
    // It comes back, and is asked at once.
    bench.asked(&code, peer);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
    // What is no answer to a challenge is none.
    let asked = PeerId::random();
    bench.connect(asked, QUIC);
    bench.found(&code, asked, &[]);
    bench.todo();
    let left = Request::Left {
        hello: [0; 32],
        nonce: [0; 32],
    };
    let request = bench.member.send_request(&asked, left);
    let id = code.network_id();
    bench.networks.sent(request, asked, id, [1; 32], bench.now);
    bench.answer(request, Some(Answer::Noted));
    assert_eq!(bench.state(&code, asked), Some(MemberState::Connecting));
}

#[test]
fn left_for_a_network_not_joined_is_ignored() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, _) = bench.verified(&code);
    let before = bench.networks.status();
    let unknown = InviteCode::generate();
    for sender in [peer, PeerId::random()] {
        bench.left(&unknown, sender);
    }
    // Nor does one that is no member take anyone with it.
    bench.left(&code, PeerId::random());
    assert_eq!(bench.networks.status(), before);
    assert_eq!(bench.pass(60), []);
}

#[test]
fn a_challenger_never_heard_of_is_answered_and_challenged() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.connect(peer, QUIC);
    assert_eq!(bench.asked(&code, peer), bench.own_proof(&code, peer));
    // Being answered makes nobody a member.
    assert_eq!(bench.state(&code, peer), Some(MemberState::Connecting));
    bench.send(&code, peer);
}

/// What anybody can see of who this node deals with, and when it has something to do.
fn traces(bench: &Bench) -> impl PartialEq + std::fmt::Debug + use<> {
    let networks = &bench.networks;
    (
        networks.status(),
        networks.listed(),
        networks.met(),
        networks.kept(),
        networks.in_flight(),
        networks.unproven.clone(),
        networks.deadline(),
    )
}

/// A node in a network, with a member and somebody who is only connected.
fn visited() -> (Bench, InviteCode, PeerId, PeerId) {
    let mut bench = Bench::new();
    let code = bench.join();
    let (member, _) = bench.verified(&code);
    let visitor = PeerId::random();
    bench.connect(visitor, QUIC);
    (bench, code, member, visitor)
}

#[test]
fn a_challenge_without_the_code_is_answered_no_and_noted_nowhere() {
    let (mut bench, code, member, visitor) = visited();
    let me = bench.networks.me;
    let before = traces(&bench);
    let right = challenge(&code, visitor, me);
    let mut almost = right;
    almost.hello[31] ^= 1;
    let mut other_nonce = right;
    other_nonce.nonce[0] ^= 1;
    let says_left = Challenge {
        hello: named(&code, Says::Left, visitor, me),
        nonce: NONCE,
    };
    let elsewhere = challenge(&InviteCode::generate(), visitor, me);
    for wrong in [almost, other_nonce, says_left, elsewhere] {
        assert_eq!(bench.challenged(visitor, &wrong), Answer::NotMember);
        assert_eq!(bench.todo(), []);
        assert_eq!(traces(&bench), before);
        assert!(!bench.networks.is_proven(&visitor));
    }
    // Nor does time bring anything of it.
    assert_eq!(bench.pass(120), []);
    assert_eq!(bench.networks.listed(), [member].into());
    // The right one is taken.
    assert_eq!(
        bench.challenged(visitor, &right),
        bench.own_proof(&code, visitor)
    );
    assert!(bench.networks.is_proven(&visitor));
}

#[test]
fn a_challenge_repeated_by_somebody_else_is_answered_no() {
    let (mut bench, code, member, visitor) = visited();
    let me = bench.networks.me;
    let before = traces(&bench);
    // Of a member to this node, of a member to the visitor, and of this node to the visitor.
    let third = PeerId::random();
    for (from, to) in [(member, me), (third, visitor), (me, visitor)] {
        let repeated = challenge(&code, from, to);
        assert_eq!(bench.challenged(visitor, &repeated), Answer::NotMember);
        assert_eq!(bench.todo(), []);
        assert_eq!(traces(&bench), before);
    }
    // To the one that it was made for it is worth nothing for anybody else.
    let made = challenge(&code, member, me);
    assert_eq!(
        bench.challenged(member, &made),
        bench.own_proof(&code, member)
    );
}

#[test]
fn a_news_of_leaving_without_the_code_changes_nothing() {
    let (mut bench, code, member, visitor) = visited();
    let me = bench.networks.me;
    let before = traces(&bench);
    let elsewhere = InviteCode::generate();
    for sender in [member, visitor] {
        for wrong in [
            [0; 32],
            named(&elsewhere, Says::Left, sender, me),
            // Not what a challenge says, nor what somebody else said or was told.
            named(&code, Says::Hello, sender, me),
            named(&code, Says::Left, PeerId::random(), me),
            named(&code, Says::Left, me, sender),
        ] {
            bench.networks.left(sender, &wrong, &NONCE, bench.now);
            assert_eq!(bench.todo(), []);
            assert_eq!(traces(&bench), before);
        }
    }
    assert_eq!(bench.pass(120), []);
    assert!(bench.networks.is_proven(&member));
    assert_eq!(bench.state(&code, member), Some(MemberState::Verified));
    bench.left(&code, member);
    assert_eq!(bench.state(&code, member), None);
}

#[test]
fn a_machine_in_8_networks_answers_for_the_right_one() {
    let mut bench = Bench::new();
    let codes = [(); 8].map(|()| bench.join());
    let lists = |bench: &Bench, peer| {
        codes
            .each_ref()
            .map(|code| bench.state(code, peer).is_some())
    };
    for (index, code) in codes.iter().enumerate() {
        let peer = PeerId::random();
        bench.connect(peer, QUIC);
        assert_eq!(bench.asked(code, peer), bench.own_proof(code, peer));
        // It is asked for that one alone.
        bench.send(code, peer);
        let mut expected = [false; 8];
        expected[index] = true;
        assert_eq!(lists(&bench, peer), expected);
    }
    let everywhere = PeerId::random();
    bench.connect(everywhere, QUIC);
    for code in &codes {
        bench.verify(code, everywhere);
    }
    let mut expected = [true; 8];
    for (index, code) in codes.iter().enumerate() {
        bench.left(code, everywhere);
        expected[index] = false;
        assert_eq!(lists(&bench, everywhere), expected);
    }
}

#[test]
fn proven_is_who_answered_rightly_or_asked_rightly_until_it_is_gone() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let is_proven = |bench: &Bench, peer| bench.networks.is_proven(&peer);
    // To be found and asked proves nothing, nor does any other answer.
    for answer in [None, Some(Answer::NotMember), Some(Answer::Proof([0; 32]))] {
        let peer = PeerId::random();
        bench.connect(peer, QUIC);
        bench.found(&x, peer, &[]);
        let request = bench.send(&x, peer);
        assert!(!is_proven(&bench, peer));
        bench.answer(request, answer);
        assert!(!is_proven(&bench, peer));
    }
    // Its answer does. It lasts as long as any connection.
    let (answers, first) = bench.verified(&x);
    assert!(is_proven(&bench, answers));
    let second = bench.connect(answers, TCP);
    bench.networks.disconnected(first, bench.now);
    assert!(is_proven(&bench, answers));
    bench.networks.disconnected(second, bench.now);
    assert!(!is_proven(&bench, answers));
    bench.connect(answers, QUIC);
    assert!(!is_proven(&bench, answers));
    bench.todo();

    // So does its challenge, before it has answered anything.
    let asks = PeerId::random();
    bench.connect(asks, QUIC);
    bench.asked(&x, asks);
    assert!(is_proven(&bench, asks));
    let request = bench.send(&x, asks);
    // That it takes its time changes nothing.
    bench.answer(request, None);
    assert!(is_proven(&bench, asks));
    // As long as there is one network left, whichever end leaves.
    bench.asked(&y, asks);
    bench.left(&x, asks);
    assert!(is_proven(&bench, asks));
    bench.leave(&y);
    assert!(!is_proven(&bench, asks));
    bench.todo();

    // Or until it takes it back: it left, or its answer says otherwise.
    let (leaves, _) = bench.verified(&x);
    bench.asked(&x, leaves);
    bench.left(&x, leaves);
    assert!(!is_proven(&bench, leaves));
    for answer in [Answer::NotMember, Answer::Proof([0; 32])] {
        let peer = PeerId::random();
        bench.connect(peer, QUIC);
        bench.asked(&x, peer);
        let request = bench.send(&x, peer);
        bench.answer(request, Some(answer));
        assert!(!is_proven(&bench, peer));
    }
    // What comes in on a connection that counts as ended proves nothing for the next one.
    let dead = PeerId::random();
    bench.asked(&x, dead);
    assert!(!is_proven(&bench, dead));
}

/// Whoever acts on it does so each time: it may have lost what it was told.
#[test]
fn each_right_challenge_and_each_right_answer_is_told_of() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    bench.connect(peer, QUIC);
    bench.asked(&InviteCode::generate(), peer);
    assert_eq!(bench.news(), []);
    let news = Todo::Proven(peer);
    bench.asked(&x, peer);
    // Before the challenge that goes back, which would tell it nothing new.
    let challenge = Todo::Challenge(peer, x.network_id());
    let todo = bench.news();
    assert!(todo.len() == 2 && todo.contains(&news) && todo.contains(&challenge));
    // Once is enough for what has not been acted on yet.
    bench.asked(&x, peer);
    bench.asked(&x, peer);
    assert_eq!(bench.news(), [news]);
    let (answers, _) = {
        let peer = PeerId::random();
        let connection = bench.connect(peer, QUIC);
        bench.found(&y, peer, &[]);
        let request = bench.send(&y, peer);
        bench.answer(request, bench.proof(&y, peer));
        (peer, connection)
    };
    assert_eq!(bench.news(), [Todo::Proven(answers)]);
    let mut proven: Vec<_> = bench.networks.proven().collect();
    proven.sort_unstable();
    let mut expected = [peer, answers];
    expected.sort_unstable();
    assert_eq!(proven, expected);
}

/// The hole punch that the time is for is the same whichever network it was proven for.
#[test]
fn the_time_for_a_punch_begins_with_the_proof_for_any_network() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let peer = PeerId::random();
    bench.connect(peer, Link::Relayed);
    bench.asked(&x, peer);
    bench.found(&y, peer, &[]);
    bench.pass(5);
    // It comes to a network in which it is proven already.
    let z = bench.join();
    bench.found(&z, peer, &[]);
    let failed = |bench: &Bench, code: &InviteCode| {
        let networks = bench.networks.status();
        let network = networks.iter().find(|n| n.id == code.network_id());
        network.unwrap().members[0].failed_punches
    };
    bench.networks.punch_failed(peer, bench.now);
    assert_eq!([&x, &y, &z].map(|code| failed(&bench, code)), [1; 3]);

    // And ends for all when it has left the last one.
    let peer = PeerId::random();
    let (mut bench, other) = (Bench::new(), InviteCode::generate());
    let (x, y) = (bench.join(), bench.join());
    bench.connect(peer, Link::Relayed);
    bench.found(&y, peer, &[]);
    bench.asked(&x, peer);
    bench.asked(&other, peer);
    bench.leave(&x);
    bench.networks.punch_failed(peer, bench.now);
    assert_eq!(failed(&bench, &y), 0);
}

const LAN: Link = Link::Direct {
    transport: Transport::Quic,
    family: Family::V4,
    lan: true,
};

/// When a friend's machine has crashed, its old connection looks alive for the best part of a
/// minute.
#[test]
fn a_home_link_counts_unless_a_newer_connection_puts_it_in_doubt() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, _) = bench.verified(&code);
    let is_at_home = |bench: &Bench| bench.networks.is_at_home(&peer);
    assert!(!is_at_home(&bench));
    let old = bench.connect(peer, LAN);
    assert!(is_at_home(&bench));
    bench.dead.insert(old);
    bench.now += secs(1);
    let relayed = bench.connect(peer, Link::Relayed);
    assert!(!is_at_home(&bench));
    // It lives.
    let rtt = Duration::from_millis(5);
    bench.networks.ping_answered(relayed, rtt, bench.now);
    assert!(!is_at_home(&bench));
    bench.networks.ping_answered(old, rtt, bench.now + secs(1));
    assert!(is_at_home(&bench));
    // Or there is a new one at home.
    bench.now += secs(2);
    bench.connect(peer, Link::Relayed);
    assert!(!is_at_home(&bench));
    let new = bench.connect(peer, LAN);
    assert!(is_at_home(&bench));
    bench.networks.disconnected(new, bench.now);
    bench.networks.disconnected(old, bench.now);
    assert!(!is_at_home(&bench));
}

/// The end that was dialled learns only later that the address is the friend's.
#[test]
fn a_link_that_turns_out_to_be_on_the_lan_is_one_from_then_on() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, id) = bench.verified(&code);
    let shown = |bench: &Bench| {
        let member = &bench.networks.status()[0].members[0];
        (member.state, member.link)
    };
    assert_eq!(shown(&bench), (MemberState::Verified, QUIC));
    bench.networks.relink(id, LAN, bench.now);
    assert_eq!(shown(&bench), (MemberState::Verified, LAN));
    assert_eq!(bench.networks.links_to(&peer), [(id, LAN)]);
    // Never the other way: this PC may have moved, and the connection with it.
    bench.networks.relink(id, QUIC, bench.now);
    assert_eq!(bench.networks.links_to(&peer), [(id, LAN)]);
    assert_eq!(bench.pass(20), []);
    // It ends as what it is by then.
    bench.networks.disconnected(id, bench.now);
    assert_eq!(shown(&bench), (MemberState::Unreachable, Link::None));

    let relayed = bench.connect(peer, Link::Relayed);
    bench.networks.relink(relayed, LAN, bench.now);
    assert_eq!(bench.networks.links_to(&peer), [(relayed, Link::Relayed)]);
}

#[test]
fn links_end_as_they_began() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, first) = bench.verified(&code);
    let second = bench.connect(peer, Link::Relayed);
    // The lesser one is closed, and only that.
    assert_eq!(bench.pass(6), [Close(second)]);
    bench.networks.disconnected(second, bench.now);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
    bench.networks.disconnected(first, bench.now);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Unreachable));
    // It was the last member.
    let due = bench.networks.begin_lookups(bench.now);
    assert_eq!(due, [keys(&code)]);
}

#[test]
fn three_failed_pings_in_a_row_close_the_connection() {
    let mut bench = Bench::new();
    let connection = bench.connect(PeerId::random(), QUIC);
    let other = bench.connect(PeerId::random(), QUIC);
    // The library has kept the first failure to itself.
    bench.networks.ping_failed(connection, bench.now);
    bench.networks.ping_failed(other, bench.now);
    assert_eq!(bench.todo(), []);
    let rtt = Duration::from_millis(5);
    bench.networks.ping_answered(connection, rtt, bench.now);
    bench.networks.ping_failed(connection, bench.now);
    assert_eq!(bench.todo(), []);
    for _ in 0..3 {
        bench.networks.ping_failed(connection, bench.now);
    }
    assert_eq!(bench.todo(), [Close(connection)]);
}

/// The library may take long to close it, for it says goodbye first.
#[test]
fn a_dead_link_is_lost_before_it_is_closed() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, dead) = bench.verified(&code);
    bench.networks.ping_failed(dead, bench.now);
    bench.networks.ping_failed(dead, bench.now);
    assert_eq!(bench.todo(), [Close(dead)]);
    let member = &bench.networks.status()[0].members[0];
    let lost = (MemberState::Unreachable, Link::None);
    assert_eq!((member.state, member.link), lost);
    assert!(bench.networks.is_lookup_due(bench.now));
    assert!(bench.networks.place_on(dead).is_none());
    assert_eq!(bench.networks.kept(), [].into());

    // It is dialled, and comes back on another link.
    assert_eq!(bench.pass(30), [Dial(peer, Vec::new())]);
    let new = bench.connect(peer, Link::Relayed);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    assert_eq!(bench.todo(), []);
    let on = |bench: &Bench| bench.networks.route(&peer, Need::Any).map(|(id, _)| id);
    assert_eq!(on(&bench), Ok(new));
    // Whatever else is heard of the old one changes nothing.
    bench.networks.ping_failed(dead, bench.now);
    let rtt = Duration::from_millis(5);
    bench.networks.ping_answered(dead, rtt, bench.now);
    bench.networks.disconnected(dead, bench.now);
    assert_eq!(on(&bench), Ok(new));
    assert_eq!(bench.networks.status()[0].members[0].rtt, None);
    assert_eq!(bench.todo(), []);
}

/// A member restarts without having closed its connection. The new one is all there is, though the
/// old one is the better link until it has failed its pings.
#[test]
fn a_dead_direct_link_does_not_cost_the_new_relayed_one() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, dead) = bench.verified(&code);
    bench.pass(60);
    bench.dead.insert(dead);
    let relayed = bench.connect(peer, Link::Relayed);
    // Sent when only the direct one was there, and long on its way.
    let early = secs(1);
    bench.now += Duration::from_millis(500);
    bench.networks.ping_answered(dead, early, bench.now);
    assert_eq!(bench.pass(45), []);
    bench.networks.ping_failed(dead, bench.now);
    bench.networks.ping_failed(dead, bench.now);
    assert_eq!(bench.todo(), [Close(dead)]);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
    let (id, _place) = bench.networks.route(&peer, Need::Any).unwrap();
    assert_eq!(id, relayed);
    // It has the time for a hole punch. The direct link that this gives ends it.
    assert_eq!(bench.pass(29), []);
    bench.connect(peer, QUIC);
    assert_eq!(bench.pass(5), [Close(relayed)]);
}

/// Also if the better one was there first: it is asked every 15 s whether it still is.
#[test]
fn a_lesser_connection_goes_once_the_better_one_has_answered() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, better) = bench.verified(&code);
    bench.pass(60);
    bench.dead.insert(better);
    let place = bench.networks.place_on(better).unwrap();
    let lesser = bench.connect(peer, Link::Relayed);
    let held = bench.networks.place_on(lesser).unwrap();
    held.hold();
    assert_eq!(bench.pass(12), []);
    let rtt = Duration::from_millis(5);
    bench.networks.ping_answered(better, rtt, bench.now);
    // A stream keeps it a while longer.
    assert_eq!(bench.pass(10), []);
    drop((place, held));
    assert_eq!(bench.pass(3), [Close(lesser)]);
}

#[test]
fn the_round_trip_time_is_that_of_the_best_link() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (_, best) = bench.verified(&code);
    let peer = bench.networks.status()[0].members[0].peer_id;
    let lesser = bench.connect(peer, TCP);
    let (short, long) = (Duration::from_millis(5), Duration::from_millis(500));
    bench.networks.ping_answered(best, short, bench.now);
    bench.networks.ping_answered(lesser, long, bench.now);
    assert_eq!(bench.networks.status()[0].members[0].rtt, Some(short));
}

#[test]
fn lookups_and_announces_in_the_status() {
    let mut bench = Bench::new();
    bench.pass(100);
    let code = bench.join();
    let status = |bench: &Bench| {
        let network = &bench.networks.status()[0];
        (network.announced, network.looked_up)
    };
    assert_eq!(status(&bench), (None, None));
    // The first one waits for the node for as long as it takes.
    bench.pass(7);
    assert!(bench.networks.is_lookup_due(bench.now));
    assert_eq!(bench.networks.begin_lookups(bench.now), [keys(&code)]);
    assert!(!bench.networks.is_lookup_due(bench.now));
    bench.networks.lookup_done(key(&code), 3, 7, bench.now);
    let looked_up = Some(Lookup {
        at: secs(107),
        machines: 3,
        ignored: 7,
    });
    assert_eq!(status(&bench), (None, looked_up));
    // The first announce calls for one, later ones do not.
    bench.pass(1);
    bench.networks.announced(key(&code), bench.now);
    assert_eq!(bench.networks.begin_lookups(bench.now), [keys(&code)]);
    bench.pass(1);
    bench.networks.announced(key(&code), bench.now);
    assert!(!bench.networks.is_lookup_due(bench.now));
    assert_eq!(status(&bench), (Some(secs(109)), looked_up));
    // No other begins before it has ended.
    bench.pass(19);
    assert!(!bench.networks.is_lookup_due(bench.now));
    bench.networks.lookup_done(key(&code), 3, 0, bench.now);
    assert!(bench.networks.is_lookup_due(bench.now));
}

#[test]
fn a_stream_goes_on_the_best_link_and_on_the_newest_of_equal_ones() {
    let mut bench = Bench::new();
    let code = bench.join();
    let stranger = PeerId::random();
    bench.connect(stranger, QUIC);
    let on = |bench: &Bench, peer, need| bench.networks.route(&peer, need).map(|(id, _)| id);
    assert_eq!(on(&bench, stranger, Need::Any), Err(OpenError::NotMember));

    let (peer, first) = bench.verified(&code);
    bench.connect(peer, TCP);
    bench.connect(peer, Link::Relayed);
    bench.connect(peer, Link::None);
    for need in [Need::Any, Need::Direct] {
        assert_eq!(on(&bench, peer, need), Ok(first));
    }
    let second = bench.connect(peer, QUIC);
    assert_eq!(on(&bench, peer, Need::Any), Ok(second));

    // Once a connection is to be closed, nothing goes on it any more.
    let closed = bench.pass(5);
    assert_eq!(closed.len(), 3, "{closed:?}");
    assert_eq!(on(&bench, peer, Need::Any), Ok(second));
    bench.networks.ping_failed(second, bench.now);
    bench.networks.ping_failed(second, bench.now);
    assert_eq!(bench.todo(), [Close(second)]);
    assert_eq!(on(&bench, peer, Need::Any), Err(OpenError::NotConnected));
    bench.leave(&code);
    assert_eq!(on(&bench, peer, Need::Any), Err(OpenError::NotMember));
}

#[test]
fn a_direct_stream_needs_a_direct_link() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let relayed = bench.connect(peer, Link::Relayed);
    bench.found(&code, peer, &[]);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    let direct = bench.networks.route(&peer, Need::Direct);
    assert_eq!(direct.unwrap_err(), OpenError::NoDirectLink);
    let (id, _place) = bench.networks.route(&peer, Need::Any).unwrap();
    assert_eq!(id, relayed);
}

#[test]
fn a_held_connection_is_closed_when_its_last_hold_ends() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, old) = bench.verified(&x);
    bench.found(&y, peer, &[]);
    let request = bench.send(&y, peer);
    bench.answer(request, bench.proof(&y, peer));
    bench.todo();
    // One of a stream that this end opened, one of a stream that came in, and one that is none.
    let (_, near) = bench.networks.route(&peer, Need::Direct).unwrap();
    let far = bench.networks.place_on(old).unwrap();
    far.hold();
    let _idle = bench.networks.place_on(old).unwrap();

    let new = bench.connect(peer, QUIC);
    assert_eq!(bench.pass(60), []);
    let (id, _place) = bench.networks.route(&peer, Need::Direct).unwrap();
    assert_eq!(id, new);
    drop(near);
    assert_eq!(bench.pass(60), []);
    // It is not looked at every second for that: the end of the hold wakes the node.
    drop(far);
    assert!(bench.networks.freed().now_or_never().is_some());
    assert!(bench.networks.freed().now_or_never().is_none());
    assert_eq!(bench.pass(1), [Close(old)]);
    bench.networks.disconnected(old, bench.now);
    assert!(bench.networks.place_on(old).is_none());
    assert_eq!(bench.state(&x, peer), Some(MemberState::Verified));
    assert_eq!(bench.pass(60), []);
}

#[test]
fn the_end_of_a_hold_is_waited_for_to_the_moment() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, old) = bench.verified(&code);
    let (_, held) = bench.networks.route(&peer, Need::Direct).unwrap();
    bench.connect(peer, QUIC);
    // The rest is by the real clock, which is behind now.
    assert_eq!(bench.pass(5), []);
    let before = Instant::now();
    drop(held);
    let free_at = bench.networks.deadline().unwrap();
    assert!(free_at >= before + secs(1) && free_at <= Instant::now() + secs(1));
    let mut tick = |now| {
        bench.networks.tick(now, |_| false);
        bench.networks.next()
    };
    assert_eq!(tick(free_at - Duration::from_millis(1)), None);
    assert_eq!(tick(free_at), Some(Close(old)));
}

/// The other end may open streams on it for as long as it does not know that it is closed.
#[test]
fn an_extra_connection_stays_a_moment_for_each_stream_that_comes_in() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, old) = bench.verified(&code);
    bench.connect(peer, QUIC);
    assert_eq!(bench.pass(4), []);
    // As long as they come. Such a connection is one too many, and does no other harm.
    for _ in 0..60 {
        bench.networks.given_out(old, bench.now);
        assert_eq!(bench.pass(1), []);
    }
    // The last one came a second ago.
    let free_at = bench.now + secs(1);
    assert_eq!(bench.networks.deadline(), Some(free_at));
    assert_eq!(bench.pass(1), [Close(old)]);
    // One that comes too late changes nothing.
    bench.networks.given_out(old, bench.now);
    assert!(bench.networks.place_on(old).is_none());
}

#[test]
fn a_stream_that_comes_in_keeps_neither_a_relayed_link_nor_one_to_no_member() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, _) = bench.verified(&code);
    let relayed = bench.connect(peer, Link::Relayed);
    assert_eq!(bench.pass(4), []);
    bench.networks.given_out(relayed, bench.now);
    assert_eq!(bench.pass(1), [Close(relayed)]);

    // Nobody has proved anything on this one.
    let stranger = PeerId::random();
    let id = bench.connect(stranger, QUIC);
    let free_at = |bench: &Bench| bench.networks.connections[&id].trunk.free_at();
    let before = free_at(&bench);
    bench.networks.given_out(id, bench.now);
    assert_eq!(free_at(&bench), before);
}

/// `lesser` is held when a better one comes and goes. Returns what is left to look at.
fn better_one_goes(lesser: Link, better: Link) -> (Bench, InviteCode, PeerId, ConnectionId) {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let old = bench.connect(peer, lesser);
    bench.found(&code, peer, &[]);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    bench.todo();
    let held = bench.networks.place_on(old).unwrap();
    held.hold();
    let new = bench.connect(peer, better);
    assert_eq!(bench.pass(10), []);
    bench.networks.disconnected(new, bench.now);
    let (id, _place) = bench.networks.route(&peer, Need::Any).unwrap();
    assert_eq!(id, old);
    drop(held);
    (bench, code, peer, old)
}

#[test]
fn a_spared_connection_stays_if_the_better_one_goes() {
    for better in [QUIC, TCP] {
        let (mut bench, code, peer, old) = better_one_goes(TCP, better);
        assert_eq!(bench.pass(300), []);
        assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
        // The next better one ends it as usual.
        bench.connect(peer, QUIC);
        assert_eq!(bench.pass(5), [Close(old)]);
    }
    // A relayed one has the time for another hole punch, as always when it is alone.
    let (mut bench, _, _, old) = better_one_goes(Link::Relayed, QUIC);
    assert_eq!(bench.pass(28), []);
    assert_eq!(bench.pass(3), [Close(old)]);
}

#[test]
fn a_spared_connection_goes_while_another_better_one_is_left() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, old) = bench.verified(&code);
    let held = bench.networks.place_on(old).unwrap();
    held.hold();
    let lesser = bench.connect(peer, TCP);
    let newer = bench.connect(peer, QUIC);
    assert_eq!(bench.pass(5), [Close(lesser)]);
    // What was no better than it does not matter.
    bench.networks.disconnected(lesser, bench.now);
    let third = bench.connect(peer, QUIC);
    assert_eq!(bench.pass(5), [Close(newer)]);
    bench.networks.disconnected(newer, bench.now);
    let route = bench.networks.route(&peer, Need::Any);
    assert_eq!(route.unwrap().0, third);
    drop(held);
    assert_eq!(bench.pass(60), [Close(old)]);
}

/// Each end dials the other at the same moment, and takes its own dial for the older one.
#[test]
fn two_ends_do_not_close_both_of_two_equal_connections() {
    for held in [true, false] {
        let mut ends = [Bench::new(), Bench::other()].map(|mut bench| {
            let code = bench.join();
            let (peer, own) = bench.verified(&code);
            let place = bench.networks.place_on(own).unwrap();
            if held {
                place.hold();
            }
            let theirs = bench.connect(peer, QUIC);
            assert_eq!(bench.pass(4), []);
            (bench, peer, own, theirs, place)
        });
        if held {
            for (bench, ..) in &mut ends {
                assert_eq!(bench.pass(60), []);
            }
        }
        let [leading, other] = ends;
        let (mut bench, _, own, _, place) = leading;
        drop(place);
        assert_eq!(bench.pass(60), [Close(own)]);

        // The other end leaves the choice to the first, and has nothing to wait for.
        let (mut bench, peer, own, theirs, place) = other;
        drop(place);
        assert_eq!(bench.pass(60), []);
        assert!(bench.networks.deadline() > Some(bench.now));
        bench.networks.disconnected(theirs, bench.now);
        let (id, _place) = bench.networks.route(&peer, Need::Any).unwrap();
        assert_eq!(id, own);
        assert_eq!(bench.pass(300), []);
    }
}

/// No dial takes that long, so both ends agree on which one came last.
#[test]
fn the_other_end_closes_an_extra_connection_of_long_ago() {
    let mut bench = Bench::other();
    let code = bench.join();
    let (peer, old) = bench.verified(&code);
    assert_eq!(bench.pass(15), []);
    bench.connect(peer, QUIC);
    assert_eq!(bench.pass(14), []);
    assert_eq!(bench.pass(1), [Close(old)]);
}

#[test]
fn a_hold_does_not_keep_what_is_to_go_for_another_reason() {
    let mut bench = Bench::new();
    let code = bench.join();
    let hold = |bench: &Bench, id| {
        let place = bench.networks.place_on(id).unwrap();
        place.hold();
        place
    };
    // A dead link.
    let (_, id) = bench.verified(&code);
    let _dead = hold(&bench, id);
    bench.networks.ping_failed(id, bench.now);
    bench.networks.ping_failed(id, bench.now);
    assert_eq!(bench.todo(), [Close(id)]);
    bench.networks.disconnected(id, bench.now);

    // A rejection.
    let peer = PeerId::random();
    let id = bench.connect(peer, QUIC);
    let _rejected = hold(&bench, id);
    bench.found(&code, peer, &[]);
    bench.networks.lookup_done(key(&code), 1, 0, bench.now);
    let request = bench.send(&code, peer);
    bench.answer(request, Some(Answer::NotMember));
    assert_eq!(bench.pass(20), [Close(id)]);
    bench.networks.disconnected(id, bench.now);

    // Leaving, also when the connection was only waiting for the end of the hold.
    let (peer, id) = bench.verified(&code);
    let _left = hold(&bench, id);
    let newer = bench.connect(peer, QUIC);
    assert_eq!(bench.pass(5), []);
    bench.leave(&code);
    let told = bench.tell(&code, peer);
    bench.answer(told, Some(Answer::Noted));
    let closed = bench.pass(1);
    assert_eq!(closed.len(), 2, "{closed:?}");
    assert!(closed.contains(&Close(id)) && closed.contains(&Close(newer)));
}

/// A member that comes back while its dead connection is still being closed can have its challenge
/// sent on that one.
#[test]
fn a_challenge_whose_connection_closes_is_sent_again_on_another() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, dead) = bench.verified(&code);
    for _ in 0..2 {
        bench.networks.ping_failed(dead, bench.now);
    }
    assert_eq!(bench.todo(), [Todo::Close(dead)]);
    assert_eq!(bench.state(&code, peer), Some(MemberState::Unreachable));
    let alive = bench.connect(peer, Link::Relayed);
    let request = bench.send(&code, peer);
    bench.cut_off(request);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    assert_eq!(bench.state(&code, peer), Some(MemberState::Verified));
    bench.todo();

    // Without another one there is nothing to send it on, and nobody is asked again at once.
    let stranger = PeerId::random();
    let only = bench.connect(stranger, QUIC);
    bench.found(&code, stranger, &[]);
    let request = bench.send(&code, stranger);
    bench.networks.disconnected(only, bench.now);
    bench.todo();
    bench.cut_off(request);
    assert_eq!(bench.todo(), []);

    // Nor for a network that was left meanwhile.
    bench.networks.disconnected(alive, bench.now);
    bench.todo();
    bench.connect(peer, QUIC);
    let request = bench.send(&code, peer);
    bench.leave(&code);
    bench.todo();
    bench.cut_off(request);
    assert_eq!(bench.todo(), []);
}

/// The other network keeps the peer connected, so it would go on listing this node in the one that
/// was left.
#[test]
fn the_news_whose_connection_closes_is_sent_again_on_another() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, dead) = bench.verified(&x);
    bench.verify(&y, peer);
    bench.connect(peer, QUIC);
    bench.leave(&x);
    let told = bench.tell(&x, peer);
    bench.networks.disconnected(dead, bench.now);
    bench.cut_off(told);
    let told = bench.tell(&x, peer);
    bench.answer(told, Some(Answer::Noted));
    bench.networks.tick(bench.now, |_| false);
    assert!(!bench.networks.is_parting());

    // Not for longer than the first time: it has a second in all.
    let z = bench.join();
    bench.verify(&z, peer);
    bench.connect(peer, QUIC);
    bench.leave(&z);
    let told = bench.tell(&z, peer);
    bench.now += Duration::from_millis(900);
    bench.cut_off(told);
    let told = bench.tell(&z, peer);
    bench.now += Duration::from_millis(100);
    bench.networks.tick(bench.now, |_| false);
    assert!(!bench.networks.is_parting());
    bench.cut_off(told);
    assert_eq!(bench.todo(), []);
    assert_eq!(bench.state(&y, peer), Some(MemberState::Verified));
}

/// The two come due in the same moment.
#[test]
fn who_is_about_to_be_asked_is_not_disconnected() {
    let mut bench = Bench::new();
    let (x, y) = (bench.join(), bench.join());
    let (peer, _) = bench.verified(&x);
    bench.leave(&x);
    let told = bench.tell(&x, peer);
    bench.answer(told, Some(Answer::Noted));
    bench.found(&y, peer, &[]);
    assert!(bench.networks.kept().contains(&peer));
    bench.networks.tick(bench.now, |_| false);
    assert_eq!(bench.todo(), [Todo::Challenge(peer, y.network_id())]);
}

/// What the book is told of the beginning of a dial.
#[test]
fn a_dial_from_before_the_two_met_leaves_no_direct_link_as_it_is() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found(&code, peer, &[public(0)]);
    bench.todo();
    let dial = bench.dial();
    bench.networks.dialled(peer, Some(dial), bench.now);
    bench.now += secs(1);
    let relayed = bench.connect(peer, Link::Relayed);
    let request = bench.send(&code, peer);
    bench.answer(request, bench.proof(&code, peer));
    bench.now += secs(1);
    bench.networks.punch_failed(peer, bench.now);
    bench.pass(5);
    bench.networks.disconnected(relayed, bench.now);
    bench.now += secs(2);
    bench.networks.dial_failed(dial, bench.now);
    let no_direct_link = |bench: &Bench| {
        let networks = bench.networks.status();
        networks[0].members[0].no_direct_link
    };
    assert!(no_direct_link(&bench));
    assert_eq!(bench.pass(30), [Dial(peer, vec![public(0)])]);
    let dial = bench.dial();
    bench.networks.dialled(peer, Some(dial), bench.now);
    bench.networks.dial_failed(dial, bench.now);
    assert!(!no_direct_link(&bench));
}

/// It would else be taken for the one that is under way, and be up to 5 min late.
#[test]
fn a_lookup_asked_for_during_one_comes_right_after_it_and_once() {
    let mut bench = Bench::new();
    let (code, other) = (bench.join(), bench.join());
    assert_eq!(bench.networks.begin_lookups(bench.now).len(), 2);
    let done = |bench: &mut Bench, code| bench.networks.lookup_done(key(code), 0, 0, bench.now);
    done(&mut bench, &other);
    bench.pass(1);
    for _ in 0..3 {
        bench.networks.announced(key(&code), bench.now);
        bench.networks.look_up_now();
        bench.pass(1);
    }
    // Only the other one has none under way.
    assert_eq!(bench.networks.begin_lookups(bench.now), [keys(&other)]);
    assert!(!bench.networks.is_lookup_due(bench.now));
    assert_eq!(
        bench.networks.begin_lookups(bench.now),
        [] as [AnnounceKeys; 0]
    );
    done(&mut bench, &code);
    assert!(bench.networks.is_lookup_due(bench.now));
    assert_eq!(bench.networks.begin_lookups(bench.now), [keys(&code)]);
    done(&mut bench, &code);
    done(&mut bench, &other);
    assert!(!bench.networks.is_lookup_due(bench.now));
}

#[test]
fn an_announced_friend_of_another_version_is_listed_as_newer() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    bench.found(&code, peer, &[public(0)]);
    bench.todo();
    bench
        .networks
        .introduced(peer, &[StreamProtocol::new("/mesh-net/member/4")]);
    let status = bench.networks.status();
    let member = status[0]
        .members
        .iter()
        .find(|member| member.peer_id == peer)
        .expect("found through the lookup");
    assert_eq!(member.state, MemberState::Connecting);
    assert_eq!(member.other_version, Some(OtherVersion::Newer));
}

#[test]
fn a_member_that_leaves_while_connected_keeps_its_version_until_the_connection_ends() {
    let mut bench = Bench::new();
    let code = bench.join();
    let (peer, connection) = bench.verified(&code);
    bench
        .networks
        .introduced(peer, &[StreamProtocol::new("/mesh-net/member/4")]);
    assert_eq!(
        bench.networks.other_version(&peer),
        Some(OtherVersion::Newer)
    );
    bench.left(&code, peer);
    assert_eq!(
        bench.networks.other_version(&peer),
        Some(OtherVersion::Newer)
    );
    bench.networks.disconnected(connection, bench.now);
    assert_eq!(bench.networks.other_version(&peer), None);
}

#[test]
fn a_peer_that_is_neither_listed_nor_connected_is_forgotten() {
    let mut bench = Bench::new();
    let code = bench.join();
    let peer = PeerId::random();
    let connection = bench.connect(peer, QUIC);
    bench
        .networks
        .introduced(peer, &[StreamProtocol::new("/mesh-net/member/4")]);
    assert_eq!(
        bench.networks.other_version(&peer),
        Some(OtherVersion::Newer)
    );
    assert_eq!(bench.state(&code, peer), None);
    bench.networks.disconnected(connection, bench.now);
    assert_eq!(bench.networks.other_version(&peer), None);
}
