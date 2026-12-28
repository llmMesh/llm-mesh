//! What servers are told, and what they can do with lies.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::joining::{FIND, id_of, join, joined, member, wait_for};
use super::*;
use crate::NetworkStatus;
use crate::seal::{open, seal};

/// `addr` as `peer` announces it to those who hold `keys`.
pub(super) fn sealed_by(keys: &AnnounceKeys, peer: PeerId, addr: Multiaddr) -> Multiaddr {
    let now = minutes(SystemTime::now());
    seal(&keys.announcement, &peer, now, &addr).expect("an address of the usual kind")
}

/// Somewhere to connect to, and how often anybody did.
pub(super) fn counting_listener() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::<AtomicUsize>::default();
    let counted = count.clone();
    // It ends with the test program.
    thread::spawn(move || {
        while listener.accept().is_ok() {
            counted.fetch_add(1, Ordering::Relaxed);
        }
    });
    (port, count)
}

pub(super) fn tcp(port: u16) -> Multiaddr {
    format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap()
}

/// How far `peer` is from `key`, as the DHT measures it.
fn distance(key: &Key, peer: &PeerId) -> impl Ord + use<> {
    use sha2::{Digest, Sha256};
    let (key, peer) = (Sha256::digest(key), Sha256::digest(peer.to_bytes()));
    let bytes: Vec<u8> = key.iter().zip(peer).map(|(a, b)| a ^ b).collect();
    bytes
}

fn the_network(status: &Status) -> &NetworkStatus {
    &status.networks[0]
}

/// They would be dialled as if they were servers, or as members.
#[test]
fn no_invented_announcer_is_ever_dialled() {
    let mut net = TestNet::start(3);
    let code = InviteCode::generate();
    let keys = AnnounceKeys::of(&code.keys());
    let (port, count) = counting_listener();
    let mut servers = net.peer_ids();
    servers.sort_by_cached_key(|peer| distance(&keys.key, peer));
    let is_nearest = |peer: &PeerId| distance(&keys.key, peer) < distance(&keys.key, &servers[0]);
    let mut random = std::iter::repeat_with(PeerId::random);
    let mut invented: Vec<_> = random.by_ref().filter(is_nearest).take(1000).collect();
    invented.extend(random.take(1000));
    let lies = invented.iter().map(|peer| (*peer, vec![tcp(port)]));
    net.add_lying(&keys.key, lies.collect());

    let friend = joined(&net, &code);
    wait_until(&friend, FIND, "an announce", |status| {
        the_network(status).announced.is_some()
    });
    let node = joined(&net, &code);
    let (id, friend_id) = (code.network_id(), id_of(&friend));
    let status = wait_until(&node, FIND, "a lookup", |status| {
        status.networks.iter().any(|n| n.looked_up.is_some())
    });
    let lookup = the_network(&status).looked_up.unwrap();
    assert_eq!(lookup.machines, 1);
    // The liar's list may have lost one to the friend.
    assert!(lookup.ignored >= 1999, "{lookup:?}");
    wait_for(&node, FIND, id, friend_id, MemberState::Verified);
    let first = the_network(&node.status()).looked_up;
    assert_eq!(first, Some(lookup), "met after a later lookup only");
    // What was begun would have arrived.
    thread::sleep(secs(3));
    for of in [&node, &friend] {
        assert_eq!(the_network(&of.status()).members.len(), 1);
    }
    assert_eq!(count.load(Ordering::Relaxed), 0);
}

/// Whoever is listed as a member may be a server too. If it were not asked any more, whoever holds
/// the code could keep the others from finding each other.
#[test]
fn a_server_named_as_an_announcer_is_still_asked() {
    // The last one does not relay, so nothing keeps the node connected to it.
    let mut net = TestNet::start_with(&[true, true, false]);
    let honest = net.peer_ids();
    let last = honest[2];
    let code = InviteCode::generate();
    let keys = AnnounceKeys::of(&code.keys());
    let lie = |&peer: &PeerId| (peer, vec![sealed_by(&keys, peer, dead_address())]);
    net.add_lying(&keys.key, honest.iter().map(lie).collect());
    let node = joined(&net, &code);
    let id = code.network_id();
    let all_listed = |status: &Status| {
        let is_listed = |peer: &PeerId| member(status, id, *peer).is_some();
        honest.iter().all(is_listed)
    };
    wait_until(&node, FIND, "the servers in the list", all_listed);
    // What it is asked from here on takes a new connection.
    net.stop(2);
    let gone = Instant::now() + secs(20);
    while node.connections_to(last) > 0 {
        assert!(Instant::now() < gone, "still connected");
        thread::sleep(Duration::from_millis(50));
    }
    net.restart(2);
    let before = [net.asked(0), net.asked(1), (0, 0)];
    node.lookup_raw(key(8));
    node.announce_raw(key(9));
    let deadline = Instant::now() + secs(25);
    let is_asked = |index: usize| {
        let (records, lookups) = net.asked(index);
        records > before[index].0 && lookups > before[index].1
    };
    while !(0..3).all(is_asked) {
        let asked = [0, 1, 2].map(|index| net.asked(index));
        assert!(Instant::now() < deadline, "{asked:?} after {before:?}");
        thread::sleep(Duration::from_millis(50));
    }
    assert!(all_listed(&node.status()));
}

/// The library reads no more than that, and forgets the whole answer.
#[test]
fn an_answer_above_256_kib_is_read() {
    let mut net = TestNet::start(1);
    let keys = key(1);
    let mut peers: Vec<_> = (0..1000).map(|_| PeerId::random()).collect();
    // A server tells of the nearest first.
    peers.sort_by_cached_key(|peer| distance(&keys.key, peer));
    let friend = peers.pop().unwrap();
    let long = |port: u16| tcp(port).with(Protocol::P2p(friend));
    let junk: Vec<_> = (1..=8).map(long).collect();
    let bytes = junk.iter().map(Multiaddr::len).sum::<usize>() * peers.len();
    assert!(bytes > 256 * 1024, "{bytes}");
    let mut lies: Vec<_> = peers.iter().map(|peer| (*peer, junk.clone())).collect();
    lies.push((friend, vec![sealed_by(&keys, friend, dead_address())]));
    net.add_lying(&keys.key, lies);
    let node = node(net.bootstrap());
    finds_exactly(&node, keys, &[friend]);
}

/// Under each network's key the addresses are sealed for that network alone.
#[test]
fn two_and_three_networks_on_one_machine_are_each_found() {
    for count in [2, 3] {
        let net = TestNet::start(3);
        let codes: Vec<_> = (0..count).map(|_| InviteCode::generate()).collect();
        let one = joined(&net, &codes[0]);
        for code in &codes[1..] {
            join(&one, code);
        }
        let others: Vec<_> = codes.iter().map(|code| joined(&net, code)).collect();
        for (code, other) in codes.iter().zip(&others) {
            let id = code.network_id();
            wait_for(other, FIND, id, id_of(&one), MemberState::Verified);
            wait_for(&one, FIND, id, id_of(other), MemberState::Verified);
        }
    }
}

#[test]
fn what_servers_hold_of_a_node_is_sealed() {
    let net = TestNet::start(3);
    let codes = [(); 2].map(|()| InviteCode::generate());
    let node = joined(&net, &codes[0]);
    join(&node, &codes[1]);
    let me = id_of(&node);
    let of_node = || {
        let mut stored = net.stored();
        stored.retain(|stored| stored.from == me);
        stored
    };
    // Those of the second relay come 10 s after it was reserved.
    let addresses = |stored: &[crate::testnet::Stored]| {
        let addrs = stored.iter().map(|stored| stored.addrs.len());
        addrs.max().unwrap_or(0)
    };
    wait_until(&node, FIND, "both relays announced", |status| {
        status.networks.iter().all(|n| n.announced.is_some()) && addresses(&of_node()) == 2
    });

    let relays = net.peer_ids();
    let mut sealed = HashSet::new();
    let mut opened = HashSet::new();
    for stored in of_node() {
        let is_of = |code: &&InviteCode| AnnounceKeys::of(&code.keys()).key[..] == stored.key[..];
        let code = codes.iter().find(is_of).expect("under a network's key");
        let keys = AnnounceKeys::of(&code.keys());
        assert!(!stored.addrs.is_empty());
        for addr in stored.addrs {
            // In plain there is nothing but what every announcement has.
            let mut text = addr.to_string();
            // The library's servers add who said so.
            if let Some(own) = text.strip_suffix(&format!("/p2p/{me}")) {
                text = own.into();
            }
            let parts: Vec<_> = text.split("/certhash/").collect();
            assert_eq!(parts.len(), 4, "{text}");
            assert_eq!(parts[0], "/ip6/3fff::1/udp/1/quic-v1/webtransport");
            assert!(parts[1..].iter().all(|hash| !hash.contains('/')), "{text}");
            let bytes = addr.to_vec();
            let holds = |part: &[u8]| bytes.windows(part.len()).any(|window| window == part);
            assert!(!holds(&[127, 0, 0, 1]));
            // The last 32 bytes of an id are the key.
            assert!(relays.iter().all(|peer| !holds(&peer.to_bytes()[6..])));

            let (plain, at) = open(&keys.announcement, &me, &addr).expect("it opens");
            // It says which of two is the later one.
            let now = minutes(SystemTime::now());
            assert!(at <= now && now - at <= 1, "{at} at {now}");
            opened.insert(plain.to_string());
            sealed.insert((text, stored.key.clone()));
        }
    }
    // Two relays, and an address of its own is no use to others here.
    let relayed = |addr: &String| relays.iter().any(|relay| addr.contains(&relay.to_string()));
    assert_eq!(opened.len(), 2, "{opened:?}");
    assert!(opened.iter().all(relayed), "{opened:?}");
    // Under two keys nothing is alike.
    let texts: HashSet<_> = sealed.iter().map(|(text, _)| text).collect();
    assert_eq!(texts.len(), sealed.len());
}

/// Else whoever watches the servers would know it again by that, 12 h later.
#[test]
fn what_is_announced_again_is_sealed_anew() {
    let net = TestNet::start(3);
    let keys = key(1);
    let node = node(net.bootstrap());
    node.announce_raw(keys);
    let me = id_of(&node);
    // Each server has it with the addresses through both relays, this many times.
    let complete = |times: usize| {
        let mut stored = net.stored();
        stored.retain(|stored| stored.from == me && stored.addrs.len() == 2);
        (stored.len() >= times * 3).then_some(stored)
    };
    let deadline = Instant::now() + FIND;
    let first = loop {
        if let Some(stored) = complete(1) {
            break stored;
        }
        assert!(Instant::now() < deadline, "no announcement");
        thread::sleep(Duration::from_millis(50));
    };
    // Whether the end of the first has been noted cannot be seen from here.
    let deadline = Instant::now() + FIND;
    let both = loop {
        node.announce_again();
        if let Some(stored) = complete(2) {
            break stored;
        }
        assert!(Instant::now() < deadline, "no second announcement");
        thread::sleep(Duration::from_millis(50));
    };
    let sealed = |stored: &[crate::testnet::Stored]| -> HashSet<Multiaddr> {
        let addrs = stored.iter().flat_map(|stored| stored.addrs.clone());
        addrs.map(|addr| swarm::without_peer(&addr)).collect()
    };
    let opened = |sealed: &HashSet<Multiaddr>| -> HashSet<Multiaddr> {
        let open = |addr| open(&keys.announcement, &me, addr).expect("it opens").0;
        sealed.iter().map(open).collect()
    };
    let (before, all) = (sealed(&first), sealed(&both));
    let again: HashSet<_> = all.difference(&before).cloned().collect();
    assert_eq!(before.len(), 2);
    assert_eq!(again.len() % 2, 0);
    assert!(!again.is_empty(), "the same was sent again");
    assert_eq!(opened(&again), opened(&before));
    // Every server has something new.
    let is_new =
        |stored: &&crate::testnet::Stored| sealed(std::slice::from_ref(stored)).is_subset(&again);
    assert!(both.iter().filter(is_new).count() >= 3);
}

/// Two servers serve nothing for equally long. One of them is told something meanwhile, and does
/// not answer.
#[test]
fn a_connection_on_which_a_server_is_told_something_stays() {
    let mut net = TestNet::start_clinging_on_tcp(4);
    let servers = net.peer_ids();
    let node = node(net.bootstrap());
    let id = id_of(&node);
    wait_until(&node, FIND, "all servers", |status| {
        let mut all = servers.iter();
        status.node.relays == 2
            && net.relays_of(id).len() == 2
            && all.all(|&peer| node.connections_to(peer) > 0)
    });
    let relays = net.relays_of(id);
    let mut others = (0..servers.len()).filter(|index| !relays.contains(index));
    let (silent, other) = (others.next().unwrap(), servers[others.next().unwrap()]);
    let told = servers[silent];
    // Both are closed 20 s after the last search. An answer is waited for for 10 s.
    let mut walks = 0;
    let mut searched = Instant::now();
    while searched.elapsed() < secs(14) {
        for step in node.take_steps() {
            match step.requests {
                None => walks += 1,
                Some(_) => walks -= 1,
            }
        }
        if walks > 0 {
            searched = Instant::now();
        }
        thread::sleep(Duration::from_millis(50));
    }
    let to_told = format!("/p2p/{told}");
    let mut addrs = net.bootstrap().into_iter();
    let addr = addrs.find(|addr| addr.to_string().ends_with(&to_told));
    assert!(node.connections_to(other) > 0 && node.connections_to(told) > 0);
    net.freeze(silent);
    node.tell(told, swarm::without_peer(&addr.unwrap()));
    let begun = Instant::now();
    while node.connections_to(other) > 0 {
        assert!(begun.elapsed() < secs(7), "it serves nothing");
        thread::sleep(Duration::from_millis(50));
    }
    // What is closed at the same time is gone by then.
    let until = Instant::now() + secs(2);
    while Instant::now() < until {
        assert!(node.connections_to(told) > 0);
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_search_goes_on_while_the_network_changes() {
    let mut net = TestNet::start(4);
    let keys = key(1);
    let friend = node(net.bootstrap());
    friend.announce_raw(keys);
    wait_until(&friend, FIND, "an announce", |_| {
        friend.last_announce().is_some()
    });
    let node = node(net.bootstrap());
    wait_until(&node, FIND, "two relays", |status| status.node.relays == 2);
    // It keeps the search open for 3 s at least.
    let ids = net.peer_ids();
    let is_relay = |index: usize| {
        let relays = [&node, &friend].map(|node| net.relays_of(id_of(node)));
        relays.concat().contains(&index)
    };
    let silent = (0..ids.len()).find(|&index| !is_relay(index));
    net.freeze(silent.unwrap_or(0));
    node.take_steps();
    thread::scope(|scope| {
        let search = scope.spawn(|| node.lookup_raw(keys));
        let deadline = Instant::now() + secs(10);
        let is_lookup = |step: &crate::Step| step.kind == StepKind::Lookup;
        let mut steps = Vec::new();
        while !steps.iter().any(is_lookup) {
            assert!(Instant::now() < deadline, "no lookup");
            steps.extend(node.take_steps());
            thread::sleep(Duration::from_millis(20));
        }
        let ended = |step: &crate::Step| is_lookup(step) && step.requests.is_some();
        assert!(!steps.iter().any(ended), "it was over before");
        // The connections may go with the listeners.
        node.stop_listening();
        node.network_changed();
        assert_eq!(search.join().unwrap(), [id_of(&friend)]);
    });
}
