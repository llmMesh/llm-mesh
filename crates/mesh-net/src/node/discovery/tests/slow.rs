//! Left out of the fast tests, for they take seconds each.

use super::*;

/// One machine with 20 names, which are all nearer to a key than any honest server. The first search
/// asks them too, and so they come into this node's table.
#[test]
fn liars_near_a_key_do_not_have_the_next_searches_to_themselves() {
    const LIARS: usize = 20;
    let friend = peer(1);
    let now = minutes(SystemTime::now());
    let sealed = seal(&KEYS.announcement, &friend, now, &ADDR.parse().unwrap());
    let net = TestNet::start_beside_liars(LIARS, &KEYS.key, (friend, vec![sealed.unwrap()]));
    let honest = net.peer_ids()[LIARS];
    in_runtime(async {
        let mut bench = Bench::new(None);
        for addr in &net.bootstrap()[2 * LIARS..] {
            assert_eq!(swarm::peer_of(addr), Some(honest));
            bench
                .swarm
                .behaviour_mut()
                .kad
                .add_address(&honest, addr.clone());
        }
        // The honest server knows them only a moment after its start.
        let begun = Instant::now();
        while table(&mut bench).len() <= LIARS {
            assert!(begun.elapsed() < secs(60));
            bench.lookup(&KEYS);
            while !matches!(
                bench.next(secs(30)).await[..],
                [.., Found::LookupDone { .. }]
            ) {}
        }
        for round in 0..5 {
            let (_, before) = net.asked(LIARS);
            bench.lookup(&KEYS);
            let mut found = Vec::new();
            while !matches!(found[..], [.., Found::LookupDone { .. }]) {
                found.extend(bench.next(secs(30)).await);
            }
            assert!(net.asked(LIARS).1 > before, "not asked in lookup {round}");
            let is_friend =
                |found: &Found| matches!(found, Found::Machine { peer, .. } if *peer == friend);
            assert!(found.iter().any(is_friend), "{found:?}");

            bench.announce(&KEYS, ADDR).unwrap();
            while !bench.dht.jobs.is_empty() {
                bench.step().await;
            }
            let (told, _) = net.asked(LIARS);
            assert_eq!(told, round + 1, "announcements that reached it");
        }
    });
}

/// It keeps the search open for 3 s.
#[test]
fn what_is_found_waits_for_no_silent_server() {
    let mut net = TestNet::start(24);
    let key = kad::KBucketKey::new(kad::RecordKey::new(&KEYS.key));
    let distance = |peer: &PeerId| kad::KBucketKey::from(*peer).distance(&key);
    let ids = net.peer_ids();
    // Without the nearest a search cannot end before.
    let nearest = (0..ids.len()).min_by_key(|&index| distance(&ids[index]));
    net.freeze(nearest.unwrap());
    in_runtime(async {
        let mut one = Bench::new(Some(&net));
        assert!(one.dht.can_look_up(&mut one.swarm));
        one.announce(&KEYS, ADDR).unwrap();
        let key = KEYS.key;
        assert_eq!(
            one.next(secs(30)).await,
            [Found::Announced { key, ok: true }]
        );
        // Half of them have it by then. The others are told all the same.
        let begun = Instant::now();
        while !one.dht.jobs.is_empty() {
            assert!(begun.elapsed() < secs(30));
            assert_eq!(one.step().await, []);
        }
        // A server says nothing about it, so it may still have to read the last one.
        while net.servers_with_records() < 20 {
            assert!(begun.elapsed() < secs(40), "{}", net.servers_with_records());
            one.step().await;
        }
        assert!(net.servers_with_records() <= 23);
        let [None, Some(requests)] = one.steps(StepKind::Announce)[..] else {
            panic!("one announce");
        };
        // Each was asked and told, but for the silent one.
        assert!(requests.answered >= 40, "{requests:?}");
        assert!(requests.sent > requests.answered, "{requests:?}");

        // Another node finds it.
        let mut other = Bench::new(Some(&net));
        other.lookup(&KEYS);
        let begun = Instant::now();
        let found = other.next(secs(20)).await;
        let [Found::Machine { peer, addrs, .. }] = &found[..] else {
            panic!("{found:?}");
        };
        assert_eq!(*peer, one.id());
        let [(addr, at)] = &addrs[..] else {
            panic!("{} addresses", addrs.len());
        };
        assert_eq!(addr.to_string(), ADDR);
        assert!(minutes(SystemTime::now()) - at <= 1);
        assert!(other.dht.is_busy(&other.swarm));
        // Everybody says the same, so the end is the next that is said.
        let expected = [Found::LookupDone {
            key,
            machines: 1,
            ignored: 0,
        }];
        assert_eq!(other.next(secs(30)).await, expected);
        assert!(begun.elapsed() > secs(2), "{:?}", begun.elapsed());
        let [None, Some(requests)] = other.steps(StepKind::Lookup)[..] else {
            panic!("one lookup");
        };
        assert!(requests.answered >= 20, "{requests:?}");
    });
}

/// Nothing that a server still says could change it, and one may be silent for 10 s.
#[test]
fn an_announce_that_can_be_told_to_too_few_has_failed_at_once() {
    in_runtime(async {
        for (reached, fails_at_once) in [(1, true), (2, false)] {
            let mut bench = Bench::new(None);
            // Where this node listens itself it dials nobody.
            let any = "/ip4/127.0.0.1/tcp/0".parse().unwrap();
            bench.swarm.listen_on(any).unwrap();
            let own = loop {
                if let SwarmEvent::NewListenAddr { address, .. } =
                    bench.swarm.select_next_some().await
                {
                    break address;
                }
            };
            // It takes connections and says nothing on them.
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = silent.local_addr().unwrap().port();
            let there: Multiaddr = format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();
            let at = |index| if index < reached { &there } else { &own };
            let seeds: Vec<_> = (0..4)
                .map(|index| vec![(peer(index), vec![at(index).clone()])])
                .collect();

            bench.announce(&KEYS, ADDR).unwrap();
            let now = Instant::now();
            let switches = bench.dht.switches;
            let mut search = Search::new(&KEYS.key, seeds, switches, now);
            while let Some((server, _)) = search.next(now) {
                search.answered(server, Vec::new(), now);
            }
            let job = bench.dht.jobs.values_mut().next().unwrap();
            job.search = Some(search);

            let said = bench.dht.advance(&mut bench.swarm, now);
            let key = KEYS.key;
            let failed = Found::Announced { key, ok: false };
            let expected = if fails_at_once {
                vec![failed]
            } else {
                Vec::new()
            };
            assert_eq!(said, expected, "{reached} of 4");
            // What it cost is known only with the last end.
            assert_eq!(bench.steps(StepKind::Announce), [None]);
            if fails_at_once {
                let begun = Instant::now();
                while !bench.dht.jobs.is_empty() {
                    assert!(begun.elapsed() < secs(60));
                    // It is not said again.
                    assert_eq!(bench.step().await, []);
                }
                let ended = Requests {
                    sent: 5,
                    answered: 4,
                };
                assert_eq!(bench.steps(StepKind::Announce), [Some(ended)]);
            }
        }
    });
}

#[test]
fn a_silent_server_does_not_hold_up_the_word_that_an_announce_has_worked() {
    let mut net = TestNet::start(4);
    in_runtime(async {
        let mut one = Bench::new(Some(&net));
        one.announce(&KEYS, ADDR).unwrap();
        let is_telling = |bench: &Bench| {
            let mut jobs = bench.dht.jobs.values();
            jobs.any(|job| {
                matches!(
                    job.aim,
                    Aim::Announce {
                        told: 4,
                        open: 4,
                        ..
                    }
                )
            })
        };
        let begun = Instant::now();
        // Nothing has left this machine when the search is found to be over.
        while !is_telling(&one) {
            assert!(begun.elapsed() < secs(30));
            assert_eq!(one.step().await, []);
            assert_eq!(one.dht.advance(&mut one.swarm, Instant::now()), []);
        }
        net.freeze(0);
        let begun = Instant::now();
        let key = KEYS.key;
        let announced = Found::Announced { key, ok: true };
        assert_eq!(one.next(secs(5)).await, [announced]);
        // So a lookup that follows is not held up either: whoever is there is found.
        one.lookup(&KEYS);
        let mut other = Bench::new(Some(&net));
        other.lookup(&KEYS);
        let found = other.next(secs(5)).await;
        let is_one =
            |found: &Found| matches!(found, Found::Machine { peer, .. } if *peer == one.id());
        assert!(found.iter().all(is_one), "{found:?}");
        assert_eq!(one.steps(StepKind::Announce), [None]);
        assert!(begun.elapsed() < secs(8), "{:?}", begun.elapsed());
        // The one that is silent has 10 s, and what the announcement cost is known only then.
        assert_eq!(
            one.next(secs(30)).await,
            [Found::LookupDone {
                key,
                machines: 0,
                ignored: 0
            }]
        );
        let begun = Instant::now();
        let requests = loop {
            assert!(begun.elapsed() < secs(30));
            assert_eq!(one.step().await, []);
            if let [Some(requests)] = one.steps(StepKind::Announce)[..] {
                break requests;
            }
        };
        assert_eq!((requests.sent, requests.answered), (8, 7));
    });
}

/// It was chosen as one to be told, and its connection is gone since.
#[test]
fn who_is_dialled_to_be_told_is_not_told_after_a_key_was_left() {
    let net = TestNet::start(1);
    for leaves in [true, false] {
        in_runtime(async {
            let mut bench = Bench::new(Some(&net));
            let me = bench.id();
            bench.announce(&KEYS, ADDR).unwrap();
            assert_eq!(bench.step().await, []);
            // As if the search were over.
            let (&id, job) = bench.dht.jobs.iter_mut().next().unwrap();
            job.has_searched = true;
            let Aim::Announce {
                addrs, told, open, ..
            } = &mut job.aim
            else {
                panic!("an announce");
            };
            (*told, *open) = (1, 1);
            let (key, addrs) = (KEYS.key, addrs.clone());
            bench.dht.courier.drop_all(|_| true);
            let server = net.peer_ids()[0];
            let at = net.bootstrap();
            let purpose = Purpose {
                job: id,
                part: Part::Tell,
            };
            let request = Request::Tell { key, addrs };
            let Bench { dht, swarm } = &mut bench;
            assert!(!swarm.is_connected(&server));
            assert!(dht.courier.send(swarm, server, at, request, purpose));
            // Its connection is not to be closed as unneeded, though nobody searches.
            assert_eq!(dht.in_flight(), [server].into());
            if leaves {
                dht.withdraw(key);
                assert_eq!(dht.in_flight(), [].into());
            }
            let until = Instant::now() + secs(3);
            while Instant::now() < until {
                bench.step().await;
            }
            assert!(bench.swarm.is_connected(&server));
            let is_told = net.stored().iter().any(|stored| stored.from == me);
            assert_eq!(is_told, !leaves);
        });
    }
}
