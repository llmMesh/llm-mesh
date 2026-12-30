use std::time::Duration;

use futures::StreamExt;
use libp2p::StreamProtocol;
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::swarm::ConnectionId;
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};

use super::*;
use crate::examples::peer;
use crate::node::dht::Announcer;
use crate::node::limits::Shares;
use crate::node::traffic::Traffic;
use crate::seal::open;
use crate::testnet::TestNet;

mod slow;

const KEYS: AnnounceKeys = keys(7);
const TICK: Duration = Duration::from_millis(100);

const fn keys(byte: u8) -> AnnounceKeys {
    let mut key = [byte; 34];
    [key[0], key[1]] = [0x12, 0x20];
    AnnounceKeys {
        key,
        announcement: [byte; 32],
    }
}

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

fn in_runtime<T>(test: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(test)
}

/// Discovery alone, driven as the node does it.
struct Bench {
    dht: IpfsDht,
    swarm: Swarm<Behaviour>,
}

impl Bench {
    /// Knows all servers of `net`.
    fn new(net: Option<&TestNet>) -> Self {
        let switches = TestSwitches {
            allow_loopback: true,
            ..Default::default()
        };
        let keypair = Keypair::generate_ed25519();
        let mut swarm = swarm::build(
            &keypair,
            &Traffic::default(),
            Shares::default(),
            switches,
            false,
        );
        for addr in net.map(TestNet::bootstrap).unwrap_or_default() {
            let peer = swarm::peer_of(&addr).unwrap();
            swarm.behaviour_mut().kad.add_address(&peer, addr);
        }
        Self {
            dht: IpfsDht::new(switches),
            swarm,
        }
    }

    fn id(&self) -> PeerId {
        *self.swarm.local_peer_id()
    }

    fn announce(&mut self, keys: &AnnounceKeys, addr: &str) -> Option<QueryRef> {
        let addrs = [addr.parse().unwrap()];
        let now = minutes(SystemTime::now());
        self.dht.announce(&mut self.swarm, keys, &addrs, now)
    }

    fn lookup(&mut self, keys: &AnnounceKeys) -> QueryRef {
        let query = self.dht.lookup(&mut self.swarm, keys);
        query.expect("a lookup is begun")
    }

    /// Goes on until something has happened, or for a moment.
    async fn step(&mut self) -> Vec<Found> {
        let Self { dht, swarm } = self;
        dht.limit_walk(swarm, false);
        let mut found = dht.advance(swarm, Instant::now());
        let left = dht.deadline(Instant::now());
        let left = left.map_or(TICK, |due| due.saturating_duration_since(Instant::now()));
        let event = tokio::time::timeout(left.min(TICK), swarm.select_next_some()).await;
        if let Ok(mut event) = event {
            found.extend(dht.on_event(swarm, &mut event, Instant::now()));
        }
        found
    }

    /// The next things that are found, within this time.
    async fn next(&mut self, within: Duration) -> Vec<Found> {
        let found = async {
            loop {
                let found = self.step().await;
                if !found.is_empty() {
                    return found;
                }
            }
        };
        let found = tokio::time::timeout(within, found).await;
        found.expect("something found in time")
    }

    /// Nothing more is found for as long.
    async fn silence(&mut self, lasting: Duration) {
        let until = Instant::now() + lasting;
        while Instant::now() < until {
            assert_eq!(self.step().await, []);
        }
    }

    /// Asks `server`, dialled at `at`, who is near a key.
    fn ask(&mut self, job: u64, server: PeerId, at: Vec<Multiaddr>) -> bool {
        let purpose = Purpose {
            job,
            part: Part::Search,
        };
        let request = Request::Nearer { key: KEYS.key };
        let Self { dht, swarm } = self;
        dht.courier.send(swarm, server, at, request, purpose)
    }

    /// Goes on until so many have been answered, and gives what each was for. The others failed.
    async fn answered(&mut self, count: usize) -> HashSet<u64> {
        let Self { dht, swarm } = self;
        let begun = Instant::now();
        let mut answered = HashSet::new();
        while answered.len() < count {
            assert!(begun.elapsed() < secs(5), "{answered:?}");
            let event = tokio::time::timeout(TICK, swarm.select_next_some()).await;
            let Ok(mut event) = event else { continue };
            for back in dht.courier.on_event(swarm, &mut event) {
                assert!(back.answer.is_some());
                answered.insert(back.what_for.job);
            }
        }
        answered
    }

    /// Those of one kind.
    fn steps(&mut self, kind: StepKind) -> Vec<Option<Requests>> {
        let mut steps = self.dht.steps(&self.swarm);
        steps.retain(|(other, _)| *other == kind);
        steps.into_iter().map(|(_, requests)| requests).collect()
    }
}

/// The servers in this node's table.
fn table(bench: &mut Bench) -> HashSet<PeerId> {
    let buckets = bench.swarm.behaviour_mut().kad.kbuckets();
    let ids = buckets.flat_map(|bucket| {
        let ids = bucket.iter().map(|entry| *entry.node.key.preimage());
        ids.collect::<Vec<_>>()
    });
    ids.collect()
}

fn nobody(keys: &AnnounceKeys) -> Found {
    Found::LookupDone {
        key: keys.key,
        machines: 0,
        ignored: 0,
    }
}

const ADDR: &str = "/ip4/1.2.3.4/tcp/5";

#[test]
fn a_search_begins_with_the_nearest_in_one_line_and_five_others() {
    assert!(in_lines(Vec::<usize>::new()).is_empty());
    // Whoever knows few has them in lines of their own.
    for (known, near) in [(1, 0), (5, 0), (6, 1), (24, 19), (25, 20), (300, 20)] {
        let lines = in_lines((0..known).collect());
        let (shared, alone): (Vec<_>, Vec<_>) =
            lines.iter().cloned().partition(|line| line[0] < near);
        assert_eq!(shared.concat(), (0..near).collect::<Vec<_>>());
        assert!(shared.len() <= 1);
        assert_eq!(alone.len(), known.min(5));
        assert!(alone.iter().all(|line| line.len() == 1));
        let once: HashSet<_> = lines.concat().into_iter().collect();
        assert_eq!(once.len(), near + alone.len());
    }
    // Which ones the others are cannot be known before.
    let drawn = (0..50).flat_map(|_| in_lines((0..300).collect::<Vec<usize>>())[1..].concat());
    let drawn: HashSet<_> = drawn.collect();
    assert!(drawn.len() > 100, "{}", drawn.len());
}

#[test]
fn an_announce_that_reaches_nobody_is_not_ok() {
    in_runtime(async {
        let mut bench = Bench::new(None);
        assert!(bench.announce(&KEYS, ADDR).is_some());
        let key = KEYS.key;
        let expected = [Found::Announced { key, ok: false }];
        assert_eq!(bench.next(secs(5)).await, expected);
        let ended = Some(Requests::default());
        assert_eq!(bench.steps(StepKind::Announce), [None, ended]);
        assert!(bench.dht.deadline(Instant::now()).is_none());
    });
}

#[test]
fn without_an_address_that_can_be_sealed_nothing_is_announced() {
    in_runtime(async {
        let mut bench = Bench::new(None);
        assert_eq!(bench.announce(&KEYS, "/dns4/a.example/tcp/1"), None);
        assert!(!bench.dht.is_busy(&bench.swarm));
        assert_eq!(bench.steps(StepKind::Announce), []);
    });
}

#[test]
fn a_lookup_that_reaches_nobody_ends() {
    in_runtime(async {
        let mut bench = Bench::new(None);
        assert!(!bench.dht.can_look_up(&mut bench.swarm));
        bench.lookup(&KEYS);
        assert_eq!(bench.next(secs(5)).await, [nobody(&KEYS)]);
    });
}

/// A server that is slow to answer may be the only one to know a machine. Of this node it may tell
/// too: what it announces opens like that of the others.
#[test]
fn a_late_answer_counts_and_this_node_does_not() {
    in_runtime(async {
        let mut bench = Bench::new(None);
        bench.lookup(&KEYS);
        assert_eq!(bench.next(secs(5)).await, [nobody(&KEYS)]);
        // As if one had been asked, and had not answered by then.
        bench.lookup(&KEYS);
        let (&job, late) = bench.dht.jobs.iter_mut().next().unwrap();
        late.search = Some(Search::new(
            &KEYS.key,
            Vec::new(),
            bench.dht.switches,
            Instant::now(),
        ));
        late.has_searched = true;
        let (me, other) = (bench.id(), peer(1));
        let mut back = Return {
            what_for: Purpose {
                job,
                part: Part::Search,
            },
            from: peer(2),
            answer: Some(Default::default()),
        };
        let addrs = vec![(ADDR.parse().unwrap(), 5)];
        for peer in [me, other] {
            let addrs = addrs.clone();
            let found = &mut back.answer.as_mut().unwrap().found;
            found.push(Announcer { peer, addrs });
        }
        let expected = Found::Machine {
            key: KEYS.key,
            peer: other,
            addrs,
        };
        assert_eq!(bench.dht.ended(&me, back, Instant::now()), [expected]);
    });
}

/// Of an announcement to this many servers, which take it or fail in the order of `ends`: how many
/// ends it took until something was said of it, and what.
fn said_of_an_announcement(told: usize, ends: &[bool]) -> Vec<(usize, bool)> {
    in_runtime(async {
        let mut bench = Bench::new(None);
        bench.announce(&KEYS, ADDR).unwrap();
        let (&job, announce) = bench.dht.jobs.iter_mut().next().unwrap();
        announce.has_searched = true;
        let Aim::Announce { told: to, open, .. } = &mut announce.aim else {
            panic!("an announce");
        };
        (*to, *open) = (told, told);
        let me = bench.id();
        assert_eq!(bench.steps(StepKind::Announce), [None]);
        let mut said = Vec::new();
        for (index, &takes) in ends.iter().enumerate() {
            let back = Return {
                what_for: Purpose {
                    job,
                    part: Part::Tell,
                },
                from: peer(2),
                answer: takes.then(Default::default),
            };
            for found in bench.dht.ended(&me, back, Instant::now()) {
                let Found::Announced { key, ok } = found else {
                    panic!("{found:?}");
                };
                assert_eq!(key, KEYS.key);
                said.push((index + 1, ok));
            }
            // What it cost is known with the last.
            let steps = bench.steps(StepKind::Announce);
            assert_eq!(steps.len(), usize::from(index + 1 == told));
        }
        said
    })
}

/// The app looks at once for whoever was there before, so it is not to wait for a silent server.
#[test]
fn an_announce_has_worked_once_half_of_those_told_have_taken_it() {
    let (yes, no) = (true, false);
    for (told, ends, expected) in [
        (1, vec![yes], (1, true)),
        (1, vec![no], (1, false)),
        (4, vec![yes, yes, no, no], (2, true)),
        (4, vec![no, no, yes, yes], (4, true)),
        (5, vec![yes, yes, no, yes, no], (4, true)),
        // Two of five are too few, which is certain after the third that failed.
        (5, vec![no, yes, no, no, yes], (4, false)),
        (3, vec![no, no, yes], (2, false)),
        // Some are not told of their end yet.
        (4, vec![yes, yes], (2, true)),
    ] {
        assert_eq!(
            said_of_an_announcement(told, &ends),
            [expected],
            "{told} {ends:?}"
        );
    }
}

/// Beside a liar half of those told are invented, and may all fail.
#[test]
fn ten_that_have_taken_it_are_enough() {
    let ends = |failed, took| [vec![false; failed], vec![true; took]].concat();
    assert_eq!(said_of_an_announcement(40, &ends(30, 10)), [(40, true)]);
    assert_eq!(said_of_an_announcement(40, &ends(0, 40)), [(10, true)]);
    assert_eq!(said_of_an_announcement(40, &ends(31, 9)), [(31, false)]);
    assert_eq!(said_of_an_announcement(20, &ends(11, 9)), [(11, false)]);
}

#[test]
fn a_key_is_looked_up_once_at_a_time() {
    in_runtime(async {
        let mut bench = Bench::new(None);
        assert!(!bench.dht.is_busy(&bench.swarm));
        let first = bench.lookup(&KEYS);
        assert!(bench.dht.is_busy(&bench.swarm));
        assert_eq!(bench.steps(StepKind::Lookup), [None]);
        assert_eq!(bench.steps(StepKind::Lookup), []);
        assert_eq!(bench.lookup(&KEYS), first);
        assert_ne!(bench.lookup(&keys(8)), first);
        let ended = bench.next(secs(5)).await;
        assert_eq!(ended, [nobody(&KEYS), nobody(&keys(8))]);
        // The second begins, and both end.
        let ended = Some(Requests::default());
        assert_eq!(bench.steps(StepKind::Lookup), [None, ended, ended]);
        assert!(!bench.dht.is_busy(&bench.swarm));
        assert!(bench.dht.jobs.is_empty());
        assert_ne!(bench.lookup(&KEYS), first);
    });
}

/// Of an announce that is still looking for servers.
#[test]
fn the_last_addresses_are_the_ones_announced() {
    const LATER: &str = "/ip4/1.2.3.4/tcp/6";
    let net = TestNet::start(3);
    in_runtime(async {
        let mut bench = Bench::new(Some(&net));
        let first = bench.announce(&KEYS, ADDR);
        assert_eq!(bench.step().await, []);
        assert_eq!(bench.announce(&KEYS, LATER), first);
        while !bench.dht.jobs.is_empty() {
            bench.step().await;
        }
        // A server has closed the stream by now, and may store what it was told a moment later.
        let begun = Instant::now();
        while net.stored().len() < 3 {
            assert!(begun.elapsed() < secs(5), "{} stored", net.stored().len());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let me = bench.id();
        let stored = net.stored();
        assert_eq!(stored.len(), 3);
        for stored in stored {
            let opened = stored.addrs.iter().map(|addr| {
                let (addr, _) = open(&KEYS.announcement, &me, addr).expect("it opens");
                addr.to_string()
            });
            assert_eq!(opened.collect::<Vec<_>>(), [LATER]);
        }
    });
}

#[test]
fn a_key_left_during_its_announcement_is_told_to_nobody_more() {
    let net = TestNet::start(4);
    in_runtime(async {
        let mut bench = Bench::new(Some(&net));
        bench.announce(&KEYS, ADDR).unwrap();
        bench.lookup(&KEYS);
        // Servers are being asked who is to be told.
        while bench.swarm.connected_peers().next().is_none() {
            assert_eq!(bench.step().await, []);
        }
        bench.dht.withdraw(KEYS.key);
        assert!(bench.dht.jobs.is_empty());
        let steps = bench.dht.steps(&bench.swarm);
        for kind in [StepKind::Announce, StepKind::Lookup] {
            let steps = steps.iter().filter(|(other, _)| *other == kind);
            let steps: Vec<_> = steps.map(|(_, requests)| *requests).collect();
            let [None, Some(requests)] = steps[..] else {
                panic!("one that began and ended: {steps:?}");
            };
            assert!(requests.sent > 0 && requests.answered < 4, "{requests:?}");
        }
        assert!(bench.dht.in_flight().is_empty());
        // The other key goes its way, and nothing more is said of this one.
        let other = keys(8);
        bench.announce(&other, ADDR).unwrap();
        let expected = [Found::Announced {
            key: other.key,
            ok: true,
        }];
        assert_eq!(bench.next(secs(20)).await, expected);
        bench.silence(secs(2)).await;
        let stored = net.stored();
        assert_eq!(stored.len(), 4);
        assert!(stored.iter().all(|stored| stored.key == other.key));
    });
}

/// Somebody has told false addresses of a server before the right ones came.
#[test]
fn a_dial_to_a_false_address_holds_no_other_up() {
    let net = TestNet::start(1);
    // It takes connections and says nothing.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    in_runtime(async {
        let mut bench = Bench::new(None);
        let server = net.peer_ids()[0];
        let wrong = vec![format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap()];
        assert!(bench.ask(100, server, wrong));
        assert!(bench.ask(101, server, net.bootstrap()));
        assert_eq!(bench.answered(2).await.len(), 2);
        assert_eq!(bench.dht.courier.servers().count(), 0);
    });
}

/// The library dials servers by itself, at whatever addresses it has for them.
#[test]
fn a_dial_that_was_not_made_for_an_errand_neither_holds_it_up_nor_ends_it() {
    let net = TestNet::start(1);
    // It takes connections and says nothing.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent: Multiaddr = format!("/ip4/127.0.0.1/tcp/{}", silent.local_addr().unwrap().port())
        .parse()
        .unwrap();
    let dial = |bench: &mut Bench, to: PeerId, at: Vec<Multiaddr>| {
        let options = DialOpts::peer_id(to).condition(PeerCondition::Always);
        let options = options.addresses(at).build();
        let id = options.connection_id();
        bench.swarm.dial(options).unwrap();
        id
    };
    let server = net.peer_ids()[0];
    in_runtime(async {
        let mut bench = Bench::new(None);
        dial(&mut bench, server, vec![silent.clone()]);
        assert!(bench.ask(1, server, net.bootstrap()));
        assert_eq!(bench.answered(1).await, [1].into());

        let mut bench = Bench::new(None);
        // Nothing listens there.
        let failing = dial(
            &mut bench,
            server,
            vec!["/ip4/127.0.0.1/tcp/1".parse().unwrap()],
        );
        assert!(bench.ask(2, server, vec![silent.clone()]));
        loop {
            let event = tokio::time::timeout(secs(10), bench.swarm.select_next_some());
            let mut event = event.await.expect("the dial fails");
            let Bench { dht, swarm } = &mut bench;
            assert!(dht.courier.on_event(swarm, &mut event).is_empty());
            if let SwarmEvent::OutgoingConnectionError { connection_id, .. } = event
                && connection_id == failing
            {
                break;
            }
        }
        assert_eq!(bench.dht.in_flight(), [server].into());
        // One that brings a connection is used.
        dial(&mut bench, server, net.bootstrap());
        assert_eq!(bench.answered(1).await, [2].into());
    });
}

/// Once this node reserves there, one connection is all that there may be.
#[test]
fn an_errand_to_a_relay_that_is_being_dialled_waits_for_that() {
    let net = TestNet::start(1);
    let (server, at) = (net.peer_ids()[0], net.bootstrap());
    let without_peer = |addr: &Multiaddr| swarm::without_peer(addr);
    // It takes connections and says nothing.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let silent: Multiaddr = format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();
    let nobody: Multiaddr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
    in_runtime(async {
        for own in [without_peer(&at[0]), nobody, silent] {
            let is_silent = own.to_string().ends_with(&format!("/{port}"));
            let mut bench = Bench::new(None);
            let begun = Instant::now();
            swarm::dial_to_reserve(&mut bench.swarm, server, own, begun).unwrap();
            assert!(bench.ask(1, server, vec![at[1].clone()]));
            let info = bench.swarm.network_info();
            assert_eq!(info.connection_counters().num_pending_outgoing(), 1);
            if is_silent {
                bench
                    .swarm
                    .behaviour_mut()
                    .relay_dials
                    .tick(begun + secs(3));
            }
            assert_eq!(bench.answered(1).await, [1].into());
            let info = bench.swarm.network_info();
            assert_eq!(info.connection_counters().num_established(), 1);
        }
    });
}

#[test]
fn a_request_lost_with_its_connection_is_sent_again() {
    let net = TestNet::start(1);
    let server = net.peer_ids()[0];
    in_runtime(async {
        let mut bench = Bench::new(None);
        assert!(bench.ask(1, server, net.bootstrap()));
        assert_eq!(bench.answered(1).await, [1].into());
        assert!(bench.swarm.is_connected(&server));
        assert!(bench.ask(2, server, net.bootstrap()));
        bench.swarm.disconnect_peer_id(server).unwrap();
        assert_eq!(bench.answered(1).await, [2].into());
    });
}

/// Whoever says that a server is elsewhere could else have this node connect to anybody.
#[test]
fn a_server_is_dialled_only_where_the_search_has_it() {
    let net = TestNet::start(1);
    let server = net.peer_ids()[0];
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = other.local_addr().unwrap().port();
    other.set_nonblocking(true).unwrap();
    in_runtime(async {
        let mut bench = Bench::new(Some(&net));
        // The library's own search comes with the first server of its table, and only then.
        let begun = Instant::now();
        while !bench.swarm.is_connected(&server) || bench.dht.is_busy(&bench.swarm) {
            assert!(begun.elapsed() < secs(20));
            bench.step().await;
        }
        bench.swarm.disconnect_peer_id(server).unwrap();
        while bench.swarm.is_connected(&server) {
            assert!(begun.elapsed() < secs(20));
            bench.step().await;
        }
        let elsewhere: Multiaddr = format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();
        let kad = &mut bench.swarm.behaviour_mut().kad;
        kad.add_address(&server, elsewhere.clone());
        let mut known = kad.kbuckets().flat_map(|bucket| {
            let addrs = bucket
                .iter()
                .map(|entry| entry.node.value.clone().into_vec());
            addrs.flatten().collect::<Vec<_>>()
        });
        assert!(known.any(|addr| swarm::without_peer(&addr) == elsewhere));
        drop(known);
        assert!(bench.ask(1, server, net.bootstrap()));
        assert_eq!(bench.answered(1).await, [1].into());
        bench.silence(secs(1)).await;
        assert!(other.accept().is_err(), "it was dialled");
    });
}

/// As when a cable is pulled and another network takes over.
#[test]
fn searches_go_on_after_all_connections_were_lost() {
    let net = TestNet::start(8);
    in_runtime(async {
        let mut one = Bench::new(Some(&net));
        one.announce(&KEYS, ADDR).unwrap();
        let key = KEYS.key;
        let announced = |key| Found::Announced { key, ok: true };
        assert_eq!(one.next(secs(30)).await, [announced(key)]);

        let mut other = Bench::new(Some(&net));
        other.lookup(&KEYS);
        other.announce(&keys(8), ADDR).unwrap();
        while other.dht.courier.servers().count() == 0
            || other.swarm.connected_peers().next().is_none()
        {
            assert_eq!(other.step().await, []);
        }
        for peer in other.swarm.connected_peers().copied().collect::<Vec<_>>() {
            other.swarm.disconnect_peer_id(peer).unwrap();
        }
        assert!(other.dht.jobs.values().all(|job| !job.has_searched));
        let mut found = Vec::new();
        while found.len() < 3 {
            found.extend(other.next(secs(30)).await);
        }
        let is_one =
            |found: &Found| matches!(found, Found::Machine { peer, .. } if *peer == one.id());
        assert!(found.iter().any(is_one), "{found:?}");
        assert!(found.contains(&announced(keys(8).key)), "{found:?}");
        let done = Found::LookupDone {
            key,
            machines: 1,
            ignored: 0,
        };
        assert!(found.contains(&done), "{found:?}");
    });
}

#[test]
fn relayed_addresses_are_chosen_first_8_at_most_and_sent_in_any_order() {
    let (me, relay) = (peer(1), peer(2));
    let direct = |port: u16| format!("/ip4/1.2.3.4/tcp/{port}");
    let relayed = |port: u16| format!("{}/p2p/{relay}/p2p-circuit", direct(port));
    let parsed = |texts: Vec<String>| -> Vec<Multiaddr> {
        texts.iter().map(|text| text.parse().unwrap()).collect()
    };
    let opened = |sealed: &[Multiaddr]| -> Vec<String> {
        let opened = sealed.iter().map(|addr| {
            let (addr, at) = open(&KEYS.announcement, &me, addr).expect("it opens");
            assert_eq!(at, 77);
            addr.to_string()
        });
        opened.collect()
    };
    let mut given: Vec<_> = (1..=10).map(direct).collect();
    // One that is not announced takes no place.
    given.push(format!("/dns4/a.example/tcp/1/p2p/{relay}/p2p-circuit"));
    given.extend((1..=3).map(relayed));
    let given = parsed(given);
    let expected: HashSet<_> = (1..=3).map(relayed).chain((1..=5).map(direct)).collect();
    let mut orders = HashSet::new();
    for _ in 0..50 {
        let order = opened(&sealed(&KEYS, &me, &given, 77));
        assert_eq!(order.len(), 8);
        assert_eq!(order.iter().cloned().collect::<HashSet<_>>(), expected);
        orders.insert(order);
    }
    assert!(orders.len() > 40, "{} orders", orders.len());

    let many = parsed((1..=9).map(relayed).collect());
    let expected: HashSet<_> = (1..=8).map(relayed).collect();
    let chosen = opened(&sealed(&KEYS, &me, &many, 77));
    assert_eq!(chosen.into_iter().collect::<HashSet<_>>(), expected);
}

#[test]
fn neither_keys_nor_addresses_are_shown() {
    let peer = PeerId::random();
    let found = Found::Machine {
        key: KEYS.key,
        peer,
        addrs: vec![(ADDR.parse().unwrap(), 1)],
    };
    assert_eq!(format!("{found:?}"), format!("Machine({peer}, 1)"));
    assert_eq!(format!("{KEYS:?}"), "AnnounceKeys");
}

fn addrs(texts: &[&str]) -> Vec<Multiaddr> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

#[test]
fn a_servers_addresses_count_if_everyone_can_dial_them() {
    let listed = addrs(&[
        "/ip4/82.64.1.1/tcp/4001",
        "/ip4/192.168.1.2/tcp/4001",
        "/ip4/127.0.0.1/tcp/4001",
        "/dns4/server.example/tcp/4001",
    ]);
    let open: Vec<_> = open_to_all(&listed, TestSwitches::default()).collect();
    assert_eq!(open, [&listed[0]]);
}

/// Nothing is dialled here: the swarm is never run.
#[test]
fn a_servers_addresses_enter_the_routing_table() {
    let listed = addrs(&["/ip4/127.0.0.1/tcp/1", "/ip4/127.0.0.1/udp/1/quic-v1"]);
    for (protocol, expected) in [
        (swarm::KAD, listed.clone()),
        (StreamProtocol::new("/other"), Vec::new()),
    ] {
        let server = Keypair::generate_ed25519();
        let kept = in_runtime(async { kept_of(&server, listed.clone(), protocol) });
        assert_eq!(kept, expected);
    }
}

/// A server is dialled at what the table holds, and what comes through it as a relay is told by the
/// name in that address.
#[test]
fn a_server_s_address_holds_nobody_else_s_name() {
    let server = Keypair::generate_ed25519();
    let (own, other) = (server.public().to_peer_id(), PeerId::random());
    let listed = [
        format!("/ip4/127.0.0.1/tcp/1/p2p/{other}/p2p/{own}"),
        format!("/ip4/127.0.0.1/p2p/{other}/tcp/2"),
        format!("/ip4/127.0.0.1/tcp/3/p2p/{own}"),
        // The same place once more.
        "/ip4/127.0.0.1/tcp/1".to_owned(),
    ];
    let listed = addrs(&listed.each_ref().map(String::as_str));
    let kept = in_runtime(async { kept_of(&server, listed, swarm::KAD) });
    let expected = [1, 2, 3].map(|port| format!("/ip4/127.0.0.1/tcp/{port}"));
    assert_eq!(kept, addrs(&expected.each_ref().map(String::as_str)));
}

/// What the routing table holds after `server`, which speaks `protocol`, said that it listens on
/// `listen_addrs`. Each has the server's name at its end, which is left out here.
fn kept_of(
    server: &Keypair,
    listen_addrs: Vec<Multiaddr>,
    protocol: StreamProtocol,
) -> Vec<Multiaddr> {
    let mut swarm = swarm::build(
        &Keypair::generate_ed25519(),
        &Traffic::default(),
        Shares::default(),
        TestSwitches::default(),
        false,
    );
    let mut dht = IpfsDht::new(TestSwitches {
        allow_loopback: true,
        ..Default::default()
    });
    let public_key = server.public();
    let id = public_key.to_peer_id();
    let event = identify::Event::Received {
        connection_id: ConnectionId::new_unchecked(0),
        peer_id: id,
        info: identify::Info {
            public_key,
            protocol_version: String::new(),
            agent_version: String::new(),
            listen_addrs,
            protocols: vec![protocol],
            observed_addr: Multiaddr::empty(),
            signed_peer_record: None,
        },
    };
    let mut event = SwarmEvent::Behaviour(BehaviourEvent::Introduction(event));
    assert_eq!(dht.on_event(&mut swarm, &mut event, Instant::now()), []);
    let mut kept = Vec::new();
    let knows_one = dht.can_look_up(&mut swarm);
    for bucket in swarm.behaviour_mut().kad.kbuckets() {
        for entry in bucket.iter() {
            kept.extend(entry.node.value.iter().map(|addr| {
                let mut addr = addr.clone();
                assert_eq!(addr.pop(), Some(Protocol::P2p(id)));
                addr
            }));
        }
    }
    assert_eq!(knows_one, !kept.is_empty());
    kept
}
