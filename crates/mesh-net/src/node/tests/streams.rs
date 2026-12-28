//! Streams between members.
//!
//! Where it matters which links a pair has, the two know no servers. Each connection between them
//! is then one that the test asked for.

use std::sync::Arc;

use futures::FutureExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::direct::{Pair, is_direct, switches};
use super::joining::{FIND, id_of, join, joined, member, wait_for};
use super::*;
use crate::keys::proof;
use crate::node::member::{Answer, Challenge, Request, wire};
use crate::testnet::stranger::{Manners, Prove, Stranger};
use crate::{Incoming, InviteCode, Link, MemberStream, Need, OpenError, Transport};

/// Two nodes without servers that have joined the same network.
pub(super) struct Two {
    /// The first one has the smaller id, so it is the one that closes connections first.
    pub(super) nodes: [Handle; 2],
    pub(super) ids: [PeerId; 2],
    /// Empty if nobody takes them.
    incoming: Vec<Incoming>,
    pub(super) code: InviteCode,
}

impl Two {
    /// Verified, over one connection of this kind that the first one dialled.
    #[track_caller]
    pub(super) fn over(transport: Transport) -> Self {
        let mut two = Self::without_takers(transport);
        let incoming = two.nodes.iter().map(|node| node.take_incoming().unwrap());
        two.incoming = incoming.collect();
        two
    }

    #[track_caller]
    fn without_takers(transport: Transport) -> Self {
        let mut nodes = [(); 2].map(|()| {
            let mut options = options(vec![dead_address()]);
            options.test.no_lan = true;
            start(options).unwrap()
        });
        nodes.sort_by_key(id_of);
        let code = InviteCode::generate();
        for node in &nodes {
            join(node, &code);
        }
        let two = Self {
            ids: nodes.each_ref().map(id_of),
            incoming: Vec::new(),
            nodes,
            code,
        };
        let addrs = vec![two.address_of(1, transport)];
        two.nodes[0].found_raw(machine(&two.code, two.ids[1], addrs));
        for (node, other) in [(0, 1), (1, 0)] {
            let (node, other) = (&two.nodes[node], two.ids[other]);
            let id = two.code.network_id();
            wait_for(node, secs(20), id, other, MemberState::Verified);
        }
        for links in two.links() {
            assert!(
                matches!(links[..], [(_, Link::Direct { transport: t, .. })] if t == transport),
                "{links:?}"
            );
        }
        two
    }

    /// Has both join one more network and find each other there.
    #[track_caller]
    fn share(&self, code: &InviteCode) {
        for node in &self.nodes {
            join(node, code);
        }
        self.nodes[0].found_raw(machine(code, self.ids[1], vec![]));
        for (node, other) in [(0, 1), (1, 0)] {
            let (node, other) = (&self.nodes[node], self.ids[other]);
            wait_for(
                node,
                secs(5),
                code.network_id(),
                other,
                MemberState::Verified,
            );
        }
    }

    #[track_caller]
    fn address_of(&self, index: usize, transport: Transport) -> Multiaddr {
        let protocol = match transport {
            Transport::Quic => "/udp/",
            Transport::Tcp => "/tcp/",
        };
        let deadline = Instant::now() + secs(10);
        loop {
            let mut addrs = self.nodes[index].listeners().into_iter();
            if let Some(addr) = addrs.find(|addr| addr.to_string().contains(protocol)) {
                return addr;
            }
            assert!(Instant::now() < deadline, "it does not listen");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// The connections between the two, as each has them.
    pub(super) fn links(&self) -> [Vec<(ConnectionId, Link)>; 2] {
        [(0, 1), (1, 0)].map(|(node, other)| self.nodes[node].links_to(self.ids[other]))
    }

    /// Makes another connection. Returns once both ends have it.
    #[track_caller]
    fn connect(&self, transport: Transport) {
        let before = self.links().map(|links| links.len());
        self.nodes[0].dial_raw(self.ids[1], self.address_of(1, transport));
        let deadline = Instant::now() + secs(10);
        while self.links().map(|links| links.len()) != before.map(|links| links + 1) {
            assert!(Instant::now() < deadline, "{:?}", self.links());
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until the next connection is so much younger than the present ones that both ends agree
    /// on which one came last. Before that, only the first of them closes one for another.
    fn grow_apart(&self) {
        thread::sleep(secs(16));
    }

    /// A stream from the node `opener` to the other, as each end has it.
    #[track_caller]
    pub(super) fn stream(&mut self, opener: usize, need: Need) -> [MemberStream; 2] {
        let other = 1 - opener;
        let streams = self.nodes[opener].streams();
        let near = run(secs(6), "a stream", streams.open(self.ids[other], need)).unwrap();
        let far = run(secs(5), "its other end", self.incoming[other].next()).unwrap();
        assert_eq!(
            (near.peer(), far.peer()),
            (self.ids[other], self.ids[opener])
        );
        [near, far]
    }

    /// Whether the connections of these two ends are still there.
    fn has(&self, opener: usize, stream: [ConnectionId; 2]) -> [bool; 2] {
        let links = self.links();
        [(opener, stream[0]), (1 - opener, stream[1])]
            .map(|(node, id)| links[node].iter().any(|(open, _)| *open == id))
    }
}

/// What `future` gives, on a runtime that has nothing to do with the node's.
#[track_caller]
fn run<T>(within: Duration, what: &str, future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let done = runtime.block_on(async { tokio::time::timeout(within, future).await });
    done.unwrap_or_else(|_| panic!("not within {within:?}: {what}"))
}

/// Sends a few bytes there and back.
#[track_caller]
pub(super) fn echo([near, far]: &mut [MemberStream; 2]) {
    let there_and_back = async {
        let mut bytes = [0; 4];
        near.write_all(b"ping").await?;
        far.read_exact(&mut bytes).await?;
        assert_eq!(&bytes, b"ping");
        far.write_all(b"pong").await?;
        near.read_exact(&mut bytes).await?;
        assert_eq!(&bytes, b"pong");
        std::io::Result::Ok(())
    };
    run(secs(5), "an echo", there_and_back).unwrap();
}

/// Waits for the end of the stream, and says whether it was an error. Nothing else is to come.
#[track_caller]
fn ends_in_error(stream: &mut MemberStream, within: Duration) -> bool {
    let read = run(within, "the end of the stream", stream.read(&mut [0; 8]));
    read.map(|bytes| assert_eq!(bytes, 0)).is_err()
}

#[test]
fn a_stream_carries_bytes_both_ways() {
    for transport in [Transport::Tcp, Transport::Quic] {
        let mut two = Two::over(transport);
        let sent: [Vec<u8>; 2] = [3, 5].map(|seed: usize| {
            let byte = |at: usize| (at * seed + at / 251) as u8;
            (0..1 << 20).map(byte).collect()
        });
        let sides = two.stream(0, Need::Any);
        let mut both = sides.into_iter().zip(&sent).map(|(stream, bytes)| async {
            let (mut from, mut to) = tokio::io::split(stream);
            let mut got = Vec::new();
            let send = async {
                to.write_all(bytes).await.unwrap();
                to.shutdown().await.unwrap();
            };
            let (_, read) = futures::join!(send, from.read_to_end(&mut got));
            read.unwrap();
            got
        });
        let (near, far) = (both.next().unwrap(), both.next().unwrap());
        // Without any runtime of tokio's.
        let (near, far) = futures::executor::block_on(async { futures::join!(near, far) });
        assert!(near == sent[1] && far == sent[0]);
    }
}

#[test]
fn dropping_either_end_is_seen_at_the_other_within_1_s() {
    for transport in [Transport::Tcp, Transport::Quic] {
        let mut two = Two::over(transport);
        for near_goes in [true, false] {
            let mut stream = two.stream(0, Need::Direct);
            echo(&mut stream);
            let [near, far] = stream;
            let (goes, mut stays) = if near_goes { (near, far) } else { (far, near) };
            // While the other end waits for something to read.
            let (begun, dropped) = channel();
            let waits = thread::spawn(move || {
                let mut byte = [0];
                let read = stays.read(&mut byte);
                begun.send(()).unwrap();
                let read = run(secs(10), "the end", read);
                assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
                // Nor is what it writes from then on taken for ever.
                run(secs(10), "a refusal", async {
                    while stays.write_all(&[0; 1024]).await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                });
                Instant::now()
            });
            dropped.recv().unwrap();
            thread::sleep(Duration::from_millis(200));
            let at = Instant::now();
            drop(goes);
            let ended = waits.join().unwrap();
            assert!(ended - at < secs(1), "{:?}", ended - at);
        }
        // The connection is none the worse for it.
        echo(&mut two.stream(1, Need::Direct));
    }
}

#[test]
fn no_stream_to_a_peer_that_is_not_a_member() {
    let net = TestNet::start(1);
    let node = node(net.bootstrap());
    let server = net.peer_ids()[0];
    wait_until(&node, secs(20), "a connection", |_| {
        node.connections_to(server) > 0
    });
    let opened = |node: &Handle, peer| {
        let open = node.streams();
        run(secs(1), "a refusal", open.open(peer, Need::Any)).unwrap_err()
    };
    assert_eq!(opened(&node, server), OpenError::NotMember);
    assert_eq!(opened(&node, PeerId::random()), OpenError::NotMember);

    let two = Two::over(Transport::Tcp);
    two.nodes[0].leave(two.code.network_id());
    wait_until(&two.nodes[0], secs(5), "no network", |status| {
        status.networks.is_empty()
    });
    assert_eq!(opened(&two.nodes[0], two.ids[1]), OpenError::NotMember);
}

/// Neither end has an address to give for a hole punch.
#[test]
fn a_direct_stream_is_refused_on_a_relayed_link() {
    let pair = Pair::start(TestSwitches {
        allow_loopback: false,
        relays_on_loopback: true,
        ..switches()
    });
    let [(a, b_id), (b, a_id)] = &pair.nodes;
    let mut incoming = b.take_incoming().unwrap();
    let streams = a.streams();
    // The relayed link lasts some seconds and comes again after 30 s: a busy machine may need more
    // than the first of them.
    let deadline = Instant::now() + secs(100);
    loop {
        assert!(Instant::now() < deadline, "{:#?}", a.status());
        thread::sleep(Duration::from_millis(20));
        let verified = |node: &Handle, other| {
            let status = node.status();
            let other = member(&status, pair.id, other);
            other.is_some_and(|other| other.state == MemberState::Verified)
        };
        if !verified(a, *b_id) || !verified(b, *a_id) {
            continue;
        }
        let direct = run(secs(6), "an answer", streams.open(*b_id, Need::Direct));
        let any = run(secs(6), "an answer", streams.open(*b_id, Need::Any));
        assert!(direct.is_err(), "{direct:?}");
        let Ok(near) = any else { continue };
        assert_eq!(direct.unwrap_err(), OpenError::NoDirectLink);
        let far = run(secs(5), "its other end", incoming.next()).unwrap();
        assert_eq!(far.peer(), *a_id);
        echo(&mut [near, far]);
        return;
    }
}

#[test]
fn the_best_link_carries_it() {
    let pair = Pair::start(TestSwitches {
        relay_first: true,
        ..switches()
    });
    let (node, other) = &pair.nodes[0];
    let deadline = Instant::now() + FIND;
    let links = || node.links_to(*other);
    // The relayed one is closed 5 s after the direct one came up.
    let both_are_up = || {
        let links = links();
        let status = node.status();
        let verified = member(&status, pair.id, *other)
            .is_some_and(|other| other.state == MemberState::Verified);
        verified
            && links.iter().any(|(_, link)| *link == Link::Relayed)
            && links.iter().any(|(_, link)| is_direct(*link))
    };
    while !both_are_up() {
        assert!(Instant::now() < deadline, "{:?}", links());
        thread::sleep(Duration::from_millis(10));
    }
    let open = node.streams();
    for need in [Need::Any, Need::Direct] {
        // The punch may have made several direct ones, of which the other end drops all but the
        // first within milliseconds. A stream on such a one ends with it. A request does not get
        // that far: its `open` fails, and the app tries that once more after 100 ms.
        let used = loop {
            assert!(Instant::now() < deadline, "{:?}", links());
            let stream = match run(secs(6), "a stream", open.open(*other, need)) {
                // The two that the app tries again.
                Err(OpenError::NotConnected | OpenError::Refused) => continue,
                stream => stream.unwrap(),
            };
            let used = links()
                .into_iter()
                .find(|(id, _)| *id == stream.connection());
            if let Some((_, link)) = used {
                break link;
            }
        };
        assert!(is_direct(used), "{used:?}");
    }

    // The better one also if it is the older, and the newer of two that are equal.
    let mut two = Two::over(Transport::Quic);
    let old = two.links().map(|links| links[0].0);
    two.connect(Transport::Tcp);
    let [near, far] = two.stream(0, Need::Any);
    assert_eq!([near.connection(), far.connection()], old);
    two.connect(Transport::Quic);
    let [near, _far] = two.stream(0, Need::Any);
    assert!(near.connection() > old[0]);
}

/// What a peer does to prove that it holds the code, so long after it was asked.
pub(super) fn proves(code: &InviteCode, after: Duration) -> (Duration, Arc<Prove>) {
    let membership = code.keys().membership;
    let prove = move |me: PeerId, asker: PeerId, challenge: &[u8]| {
        let Request::Challenge(Challenge { nonce, .. }) = wire::to_request(challenge).unwrap()
        else {
            return wire::of_answer(Answer::Noted);
        };
        let proof = proof(&membership, &me.to_bytes(), &asker.to_bytes(), &nonce);
        wire::of_answer(Answer::Proof(proof))
    };
    (after, Arc::new(prove))
}

/// A peer that opens streams to `node`, and proves to be a member `proves_after` it was asked, or
/// never.
fn opener(net: &TestNet, code: &InviteCode, proves_after: Option<Duration>) -> Stranger {
    let manners = Manners {
        proves: proves_after.map(|after| proves(code, after)),
        ..Manners::default()
    };
    Stranger::start(net.bootstrap(), &code.keys(), manners)
}

#[test]
fn a_stream_before_the_proof_waits_for_it() {
    let net = TestNet::start(2);
    let code = InviteCode::generate();
    let (late, silent) = (
        opener(&net, &code, Some(secs(3))),
        opener(&net, &code, None),
    );
    let node = node(net.bootstrap());
    let node_id = id_of(&node);
    let mut incoming = node.take_incoming().unwrap();
    join(&node, &code);
    let asked = |stranger: &Stranger| {
        wait_until(&node, FIND, "a challenge", |_| {
            !stranger.challenges_of(node_id).is_empty()
        });
    };
    thread::scope(|scope| {
        // One place too few: the first one to end is the one that got none.
        let silent = scope.spawn(|| {
            asked(&silent);
            let begun = Instant::now();
            let streams = [(); 5].map(|()| silent.open(node_id, b"never".to_vec()));
            let mut ends = streams.map(|stream| {
                scope.spawn(move || {
                    stream.recv_timeout(secs(30)).unwrap_err();
                    begun.elapsed()
                })
            });
            let mut ends = ends.each_mut().map(|end| {
                std::mem::replace(end, scope.spawn(Duration::default))
                    .join()
                    .unwrap()
            });
            ends.sort();
            ends
        });
        asked(&late);
        let answer = late.open(node_id, b"hello".to_vec());
        let begun = Instant::now();
        // Whoever comes first is the one that proves itself: the other never does.
        let mut stream = run(FIND, "the stream", incoming.next()).unwrap();
        assert!(begun.elapsed() > secs(1), "{:?}", begun.elapsed());
        assert_eq!(stream.peer(), late.peer_id);
        let status = node.status();
        let state = member(&status, code.network_id(), late.peer_id).unwrap();
        assert_eq!(state.state, MemberState::Verified);
        let said = run(secs(5), "what it says", async {
            let mut said = Vec::new();
            stream.read_to_end(&mut said).await.unwrap();
            stream.write_all(b"yes").await.unwrap();
            stream.shutdown().await.unwrap();
            said
        });
        assert_eq!(said, b"hello");
        assert_eq!(answer.recv_timeout(secs(5)).unwrap(), b"yes");

        let ends = silent.join().unwrap();
        assert!(ends[0] < secs(3), "{ends:?}");
        assert!(ends[1] > secs(9) && ends[4] < secs(15), "{ends:?}");
    });
    // None of those was delivered, and no more come.
    drop(node);
    assert!(run(secs(1), "the end", incoming.next()).is_none());
}

/// Somebody else's streams would take every place there is for those that wait, and leave none for a
/// member's.
#[test]
fn a_stranger_s_stream_before_the_proof_is_ended_at_once_and_a_listed_machine_s_waits() {
    let code = InviteCode::generate();
    let mut options = options(vec![dead_address()]);
    options.test.no_lan = true;
    let node = start(options).unwrap();
    let mut incoming = node.take_incoming().unwrap();
    join(&node, &code);
    let id = id_of(&node);
    let addr = tcp_addr(&node);
    let connected = |stranger: &Stranger| {
        stranger.dial(addr.clone());
        wait_until(&node, secs(20), "a connection", |_| {
            stranger.is_connected_to(id) && node.connections_to(stranger.peer_id) == 1
        });
    };

    let strangers = [(); 8].map(|()| {
        // It announces itself nowhere.
        let keys = InviteCode::generate().keys();
        let stranger = Stranger::start(Vec::new(), &keys, Manners::default());
        connected(&stranger);
        stranger
    });
    let open = || {
        let of_each = |stranger: &Stranger| [(); 4].map(|()| stranger.open(id, b"hello".to_vec()));
        strangers.iter().flat_map(of_each).collect::<Vec<_>>()
    };
    let first = open();

    let friend = Stranger::start(
        Vec::new(),
        &code.keys(),
        Manners {
            proves: Some(proves(&code, secs(3))),
            ..Manners::default()
        },
    );
    node.found_raw(machine(&code, friend.peer_id, vec![dead_address()]));
    connected(&friend);
    wait_until(&node, secs(20), "a challenge", |_| {
        !friend.challenges_of(id).is_empty()
    });
    let answer = friend.open(id, b"hello".to_vec());
    for stream in first.into_iter().chain(open()) {
        // One that waits for a proof is there for 10 s.
        let end = stream.recv_timeout(secs(5));
        assert_eq!(end, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }

    let mut stream = run(secs(20), "the friend's stream", incoming.next()).unwrap();
    assert_eq!(stream.peer(), friend.peer_id);
    run(secs(5), "an answer", async {
        stream.write_all(b"yes").await.unwrap();
        stream.shutdown().await.unwrap();
    });
    assert_eq!(answer.recv_timeout(secs(5)).unwrap(), b"yes");
    // The strangers themselves are not turned away.
    assert!(strangers.iter().all(|one| one.is_connected_to(id)));
}

/// How a stream outlives a better link.
fn outlives(opener: usize, first: Transport, better: Transport) {
    let mut two = Two::over(first);
    // The opener's end is held already.
    let mut held = two.stream(opener, Need::Direct);
    held[1].hold();
    let old = held.each_ref().map(MemberStream::connection);
    two.grow_apart();
    two.connect(better);
    let up = Instant::now();
    while up.elapsed() < secs(20) {
        echo(&mut held);
        assert_eq!(two.has(opener, old), [true; 2]);
        thread::sleep(Duration::from_millis(200));
    }
    let mut new = two.stream(opener, Need::Direct);
    assert_ne!(new[0].connection(), old[0]);
    assert_ne!(new[1].connection(), old[1]);
    echo(&mut held);

    let ended = Instant::now();
    drop(held);
    while two.has(opener, old) != [false; 2] {
        // Within 2 s. The rest is for a machine that is busy with the other tests.
        assert!(ended.elapsed() < secs(4), "{:?}", two.links());
        thread::sleep(Duration::from_millis(20));
    }
    echo(&mut new);
    assert_eq!(two.links().map(|links| links.len()), [1; 2]);
}

#[test]
fn a_held_stream_outlives_a_better_link() {
    thread::scope(|scope| {
        for opener in [0, 1] {
            scope.spawn(move || outlives(opener, Transport::Tcp, Transport::Quic));
            // As good as the first one, which is then one too many.
            scope.spawn(move || outlives(opener, Transport::Quic, Transport::Quic));
        }
    });
}

/// How long after a better link is up both ends want the lesser one closed.
const BOTH_WANT_IT_CLOSED: Duration = secs(17);

/// The accepting end is done as soon as it has written. The opener is not before it has read.
fn is_read_late(first: Transport) {
    let mut two = Two::over(first);
    let [mut near, mut far] = two.stream(1, Need::Direct);
    far.hold();
    let old = [near.connection(), far.connection()];
    two.grow_apart();
    two.connect(Transport::Quic);
    thread::sleep(BOTH_WANT_IT_CLOSED);
    // As much as is taken from the writer while nobody reads.
    let sent: Vec<_> = (0..200_000_u32).map(|at| (at % 251) as u8).collect();
    run(secs(5), "a place for all of it", far.write_all(&sent)).unwrap();
    drop(far);
    thread::sleep(secs(5));
    // Nothing new goes there meanwhile.
    let new = two.stream(0, Need::Any);
    assert!(new[0].connection() != old[1] && new[1].connection() != old[0]);
    let mut got = vec![0; sent.len()];
    run(secs(5), "all of it", near.read_exact(&mut got)).unwrap();
    assert!(got == sent);
    assert_eq!(two.has(1, old), [true; 2]);
    let ended = Instant::now();
    drop(near);
    while two.has(1, old) != [false; 2] {
        // Within 2 s, and some for a busy machine.
        assert!(ended.elapsed() < secs(4), "{:?}", two.links());
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_end_of_an_answer_is_not_lost() {
    thread::scope(|scope| {
        for first in [Transport::Tcp, Transport::Quic] {
            scope.spawn(move || is_read_late(first));
        }
    });
}

#[test]
fn the_lesser_link_stays_if_the_better_one_goes() {
    let mut two = Two::over(Transport::Tcp);
    let mut held = two.stream(1, Need::Direct);
    held[1].hold();
    let old = held.each_ref().map(MemberStream::connection);
    two.connect(Transport::Quic);
    thread::sleep(BOTH_WANT_IT_CLOSED);
    let links = two.links();
    let better = links[0].iter().find(|(id, _)| *id != old[1]).unwrap();
    two.nodes[0].close_raw(better.0);
    let gone = Instant::now() + secs(5);
    while two.links().map(|links| links.len()) != [1; 2] {
        assert!(Instant::now() < gone, "{:?}", two.links());
        thread::sleep(Duration::from_millis(20));
    }
    let mut new = two.stream(1, Need::Direct);
    assert_eq!(new.each_ref().map(MemberStream::connection), old);
    echo(&mut new);
    echo(&mut held);
    drop((new, held));
    // Longer than a connection that is to go outlives its streams.
    let ended = Instant::now();
    while ended.elapsed() < secs(35) {
        assert_eq!(two.has(1, old), [true; 2]);
        for (node, other) in [(0, 1), (1, 0)] {
            let status = two.nodes[node].status();
            let other = member(&status, two.code.network_id(), two.ids[other]).unwrap();
            assert_eq!(other.state, MemberState::Verified, "{other:?}");
        }
        thread::sleep(Duration::from_millis(200));
    }
    echo(&mut two.stream(0, Need::Direct));
}

/// The one that leads would close the connection 5 s after the better one came up.
#[test]
fn the_accepting_end_can_hold_too() {
    let mut two = Two::over(Transport::Tcp);
    let mut stream = two.stream(1, Need::Any);
    let old = stream.each_ref().map(MemberStream::connection);
    let holder = stream[1].holder();
    two.connect(Transport::Quic);
    let up = Instant::now();
    holder.hold();
    // Not for longer: the opener does not hold it, and closes it after 15 s.
    while up.elapsed() < secs(11) {
        echo(&mut stream);
        assert_eq!(two.has(1, old), [true; 2]);
        thread::sleep(Duration::from_millis(200));
    }
}

/// An idle connection is closed after 20 s.
#[test]
fn a_stream_on_which_nothing_happens_lasts() {
    thread::scope(|scope| {
        for transport in [Transport::Tcp, Transport::Quic] {
            scope.spawn(move || {
                let mut two = Two::over(transport);
                let mut stream = two.stream(0, Need::Any);
                thread::sleep(secs(45));
                echo(&mut stream);
            });
        }
    });
}

#[test]
fn a_stream_that_is_not_held_does_not_keep_a_lesser_link() {
    let mut two = Two::over(Transport::Tcp);
    let [mut near, mut far] = two.stream(1, Need::Any);
    let old = [near.connection(), far.connection()];
    two.connect(Transport::Quic);
    // The one that leads closes it after 5 s.
    ends_in_error(&mut near, secs(12));
    ends_in_error(&mut far, secs(2));
    let gone = Instant::now() + secs(2);
    while two.has(1, old) != [false; 2] {
        assert!(Instant::now() < gone, "{:?}", two.links());
        thread::sleep(Duration::from_millis(20));
    }
    echo(&mut two.stream(1, Need::Any));
}

/// Has both dial each other at the same moment. Each takes the connection that the other dialled for
/// the newest, so they do not agree on which of the two is one too many.
#[track_caller]
fn cross_dials(two: &mut Two) {
    let deadline = Instant::now() + secs(30);
    loop {
        assert!(Instant::now() < deadline, "the dials do not cross");
        let addrs = [1, 0].map(|other| two.address_of(other, Transport::Quic));
        for (index, addr) in addrs.into_iter().enumerate() {
            two.nodes[index].dial_raw(two.ids[1 - index], addr);
        }
        thread::sleep(Duration::from_millis(300));
        let [near, far] = two.stream(1, Need::Any);
        let newest = |links: &[(ConnectionId, Link)]| links.iter().map(|(id, _)| *id).max();
        let [leading, other] = two.links();
        assert_eq!(Some(near.connection()), newest(&other));
        if Some(far.connection()) != newest(&leading) {
            return;
        }
    }
}

/// Opens a stream every few milliseconds while a connection that is one too many is closed. On each,
/// the first bytes come 50 ms after the opening, as over a long line. Returns how many streams were
/// opened, and how many of those the other end never read from.
fn read_while_one_is_closed(two: &mut Two, opener: usize) -> (u32, u32) {
    let streams = two.nodes[opener].streams();
    let (peer, incoming) = (two.ids[1 - opener], &mut two.incoming[1 - opener]);
    let ends = Instant::now() + secs(8);
    let answers = async {
        let mut open = tokio::task::JoinSet::new();
        // Without a hold: the end of one would keep the connection for 30 s.
        while let Some(mut far) = incoming.next().await {
            open.spawn(async move {
                let mut bytes = [0; 4];
                if far.read_exact(&mut bytes).await.is_ok() {
                    let _ = far.write_all(&bytes).await;
                    let _ = far.read(&mut bytes).await;
                }
            });
        }
    };
    let asks = async {
        let mut open = tokio::task::JoinSet::new();
        while Instant::now() < ends {
            let streams = streams.clone();
            open.spawn(async move {
                // One that fails is tried again by whoever wants it.
                let mut near = streams.open(peer, Need::Direct).await.ok()?;
                tokio::time::sleep(Duration::from_millis(50)).await;
                let mut bytes = [0; 4];
                let read = async {
                    near.write_all(b"head").await?;
                    near.read_exact(&mut bytes).await
                };
                Some(read.await.is_ok())
            });
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        let opened: Vec<_> = open.join_all().await.into_iter().flatten().collect();
        let lost = opened.iter().filter(|is_read| !**is_read).count();
        (opened.len() as u32, lost as u32)
    };
    run(secs(30), "the end of all streams", async {
        tokio::select! {
            () = answers => panic!("the node has ended"),
            counts = asks => counts,
        }
    })
}

/// The end that closes it cannot know that the other still opens streams on it.
#[test]
fn no_stream_is_lost_to_the_closing_of_an_extra_connection() {
    thread::scope(|scope| {
        for opener in [0, 1] {
            scope.spawn(move || {
                let mut two = Two::over(Transport::Quic);
                cross_dials(&mut two);
                let (opened, lost) = read_while_one_is_closed(&mut two, opener);
                assert!(opened > 100, "only {opened} streams");
                assert_eq!(lost, 0, "of {opened} streams that {opener} opened");
                // They have only put it off.
                let deadline = Instant::now() + secs(10);
                while two.links().map(|links| links.len()) != [1; 2] {
                    assert!(Instant::now() < deadline, "{:?}", two.links());
                    thread::sleep(Duration::from_millis(20));
                }
                echo(&mut two.stream(opener, Need::Direct));
            });
        }
    });
}

/// Its connection stays open as far as TCP can tell.
#[test]
fn a_silent_peer_ends_its_streams() {
    let mut two = Two::over(Transport::Tcp);
    let mut held = two.stream(0, Need::Direct);
    echo(&mut held);
    let frozen = two.nodes[1].freeze();
    // Pings come every 15 s and fail after 20 s.
    assert!(ends_in_error(&mut held[0], secs(110)));
    let (node, peer) = (&two.nodes[0], two.ids[1]);
    wait_until(node, secs(5), "no link", |status| {
        member(status, two.code.network_id(), peer).unwrap().link == Link::None
    });
    let open = node.streams();
    let error = run(secs(1), "a refusal", open.open(peer, Need::Any)).unwrap_err();
    assert_eq!(error, OpenError::NotMember);
    drop(frozen);
}

/// Then the library cannot say goodbye on a TCP connection, and does not close it.
fn is_lost_with_full_buffers(transport: Transport) {
    let mut two = Two::over(transport);
    let (writers, readers): (Vec<_>, Vec<_>) = (0..60)
        .map(|_| two.stream(0, Need::Direct))
        .map(|[near, far]| {
            far.hold();
            (near, far)
        })
        .unzip();
    let written = thread::spawn(move || {
        let write = |mut stream: MemberStream| async move {
            let bytes = vec![7; 1 << 16];
            while stream.write_all(&bytes).await.is_ok() {}
        };
        let all = futures::future::join_all(writers.into_iter().map(write));
        run(secs(120), "the end of every stream", all);
    });
    // The other end takes all there is, until it freezes.
    let read = thread::spawn(move || {
        let read = |mut stream: MemberStream| async move {
            let mut bytes = vec![0; 1 << 16];
            while !matches!(stream.read(&mut bytes).await, Ok(0) | Err(_)) {}
        };
        let all = futures::future::join_all(readers.into_iter().map(read));
        run(secs(180), "the end of every stream", all);
    });
    thread::sleep(secs(2));
    let frozen = two.nodes[1].freeze();
    written.join().unwrap();
    let (node, peer) = (&two.nodes[0], two.ids[1]);
    wait_until(node, secs(2), "a lost member", |status| {
        let member = member(status, two.code.network_id(), peer).unwrap();
        (member.state, member.link) == (MemberState::Unreachable, Link::None)
    });
    let open = node.streams();
    let error = run(secs(1), "a refusal", open.open(peer, Need::Any)).unwrap_err();
    assert_eq!(error, OpenError::NotMember);
    // Nor is it left open for as long as the other end is silent.
    let given_up = Instant::now();
    while node.connections_to(peer) > 0 {
        assert!(given_up.elapsed() < secs(9), "{transport:?}");
        thread::sleep(Duration::from_millis(50));
    }

    drop(frozen);
    read.join().unwrap();
    two.nodes[1].dial_raw(two.ids[0], two.address_of(0, Transport::Quic));
    let id = two.code.network_id();
    wait_for(&two.nodes[0], secs(20), id, peer, MemberState::Verified);
    wait_for(
        &two.nodes[1],
        secs(20),
        id,
        two.ids[0],
        MemberState::Verified,
    );
    echo(&mut two.stream(0, Need::Direct));
}

#[test]
fn a_silent_peer_that_was_sent_a_lot_is_lost() {
    thread::scope(|scope| {
        for transport in [Transport::Tcp, Transport::Quic] {
            scope.spawn(move || is_lost_with_full_buffers(transport));
        }
    });
}

#[test]
fn a_peer_that_does_not_answer_is_waited_for_5_s() {
    for transport in [Transport::Tcp, Transport::Quic] {
        let two = Two::over(transport);
        let frozen = two.nodes[1].freeze();
        let streams = two.nodes[0].streams();
        let begun = Instant::now();
        let open = streams.open(two.ids[1], Need::Any);
        let error = run(secs(7), "an answer", open).unwrap_err();
        assert_eq!(error, OpenError::TimedOut);
        assert!(begun.elapsed() > Duration::from_millis(4900));
        drop(frozen);
    }
}

/// Whether the one that leads leaves or the other. No lookup can bring it back here.
#[test]
fn who_leaves_is_gone_from_the_other_s_status_within_2_s() {
    for leaver in [0, 1] {
        let two = Two::over(Transport::Quic);
        let id = two.code.network_id();
        two.nodes[leaver].leave(id);
        let other = &two.nodes[1 - leaver];
        let nobody = |status: &Status| status.networks[0].members.is_empty();
        wait_until(other, secs(2), "nobody", nobody);
        wait_until(other, secs(2), "no connection", |_| {
            two.links() == [vec![], vec![]]
        });
        assert!(nobody(&other.status()), "{:#?}", other.status());
    }
}

/// Neither its connection nor the streams on it.
#[test]
fn a_shared_second_network_is_undisturbed() {
    let mut two = Two::over(Transport::Quic);
    let (x, y) = (two.code.network_id(), InviteCode::generate());
    two.share(&y);
    let mut stream = two.stream(0, Need::Direct);
    let links = two.links();

    two.nodes[0].leave(x);
    let of_x = |status: &Status| {
        let mut networks = status.networks.iter();
        networks.find(|network| network.id == x).cloned()
    };
    wait_until(&two.nodes[1], secs(2), "nobody in X", |status| {
        of_x(status).unwrap().members.is_empty()
    });
    // Longer than it takes to disconnect those that nothing else needs.
    let told = Instant::now();
    while told.elapsed() < secs(3) {
        assert_eq!(two.links(), links);
        for (node, other) in [(0, 1), (1, 0)] {
            let status = two.nodes[node].status();
            let other = member(&status, y.network_id(), two.ids[other]).unwrap();
            assert_eq!(other.state, MemberState::Verified, "{status:#?}");
        }
        echo(&mut stream);
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(of_x(&two.nodes[0].status()), None);

    // The last one that they share takes both with it.
    two.nodes[0].leave(y.network_id());
    let [near, far] = &mut stream;
    ends_in_error(near, secs(3));
    ends_in_error(far, secs(3));
    wait_until(&two.nodes[1], secs(3), "no connection", |_| {
        two.links() == [vec![], vec![]]
    });
}

/// As when somebody leaves the only network: the app has no use for the node then.
#[test]
fn who_leaves_and_stops_at_once_is_gone_from_the_other_s_status_within_2_s() {
    for leaver in [0, 1] {
        for end in [|node: Handle| drop(node.shutdown()), drop::<Handle>] {
            let two = Two::over(Transport::Quic);
            let [first, second] = two.nodes;
            let (gone, other) = if leaver == 0 {
                (first, second)
            } else {
                (second, first)
            };
            gone.leave(two.code.network_id());
            let begun = Instant::now();
            end(gone);
            // It is told in a moment, and nothing else is waited for.
            assert!(begun.elapsed() < Duration::from_millis(900));
            let nobody = |status: &Status| status.networks[0].members.is_empty();
            wait_until(&other, secs(2), "nobody", nobody);
        }
    }
}

/// The other end may be at work for whoever has the stream, and is to stop. Over QUIC nothing but a
/// message tells it: there is no socket for the system to close.
#[test]
fn who_ends_takes_its_streams_with_it_at_the_other_end() {
    for transport in [Transport::Quic, Transport::Tcp] {
        for leaves in [true, false] {
            for opener in [0, 1] {
                let mut two = Two::over(transport);
                let [near, mut far] = two.stream(opener, Need::Direct);
                far.hold();
                let [first, second] = two.nodes;
                let (gone, other) = if opener == 0 {
                    (first, second)
                } else {
                    (second, first)
                };
                if leaves {
                    gone.leave(two.code.network_id());
                }
                let begun = Instant::now();
                gone.shutdown();
                let took = begun.elapsed();
                assert!(took < Duration::from_millis(900), "{took:?}");
                ends_in_error(&mut far, secs(2));
                // Whoever has the near end may keep it for longer.
                drop((near, other));
            }
        }
    }
}

#[test]
fn a_stop_waits_a_second_for_a_member_that_does_not_note_the_leaving() {
    for transport in [Transport::Tcp, Transport::Quic] {
        let two = Two::over(transport);
        let frozen = two.nodes[1].freeze();
        let begun = Instant::now();
        two.nodes[0].leave(two.code.network_id());
        two.nodes[0].stop();
        let lasted = begun.elapsed();
        assert!(two.nodes[0].has_ended());
        assert!(lasted > Duration::from_millis(900), "{lasted:?}");
        assert!(lasted < Duration::from_millis(2000), "{lasted:?}");
        drop(frozen);
    }
}

#[test]
fn who_stops_begins_no_lookup_and_no_announce() {
    let net = TestNet::start(1);
    let (x, y) = (InviteCode::generate(), InviteCode::generate());
    let nodes = [(); 2].map(|()| joined(&net, &x));
    let other = id_of(&nodes[1]);
    wait_for(
        &nodes[0],
        secs(60),
        x.network_id(),
        other,
        MemberState::Verified,
    );
    join(&nodes[0], &y);
    wait_until(&nodes[0], secs(20), "a lookup of Y", |status| {
        let mut networks = status.networks.iter();
        networks.any(|network| network.id == y.network_id() && network.looked_up.is_some())
    });
    // Those that follow an announce.
    thread::sleep(secs(2));
    // It asks nothing either from now on.
    let _frozen = nodes[1].freeze();
    let before = net.asked(0);
    let begun = Instant::now();
    let other = AnnounceKeys::of(&InviteCode::generate().keys());
    let stop = Raw::LeaveAndStop(x.network_id(), other);
    let _ = nodes[0].commands.send(Command::Raw(stop));
    while !nodes[0].has_ended() {
        assert!(begun.elapsed() < secs(5), "it goes on");
        thread::sleep(Duration::from_millis(20));
    }
    // It had the time for them.
    assert!(begun.elapsed() > Duration::from_millis(900));
    assert_eq!(net.asked(0), before);
}

/// It is still a member, and offline. That one network was left is said of that one alone.
#[test]
fn who_stops_without_leaving_stays_in_the_other_s_status() {
    let two = Two::over(Transport::Quic);
    let (x, y) = (two.code.network_id(), InviteCode::generate());
    two.share(&y);
    two.nodes[0].leave(x);
    let begun = Instant::now();
    two.nodes[0].stop();
    assert!(begun.elapsed() < Duration::from_millis(900));
    let of = |status: &Status, id| {
        let mut networks = status.networks.iter();
        networks.find(|network| network.id == id).cloned().unwrap()
    };
    wait_until(&two.nodes[1], secs(2), "nobody in X", |status| {
        of(status, x).members.is_empty()
    });
    // No news of it comes later either.
    thread::sleep(secs(3));
    assert_eq!(of(&two.nodes[1].status(), y.network_id()).members.len(), 1);

    // With nobody to tell there is nothing to wait for.
    let two = Two::over(Transport::Quic);
    let begun = Instant::now();
    two.nodes[0].stop();
    assert!(begun.elapsed() < Duration::from_millis(500));
    thread::sleep(secs(3));
    let status = two.nodes[1].status();
    assert_eq!(of(&status, two.code.network_id()).members.len(), 1);
}

/// It is a member and knows nothing of streams.
#[test]
fn a_member_can_refuse() {
    let net = TestNet::start(2);
    let code = InviteCode::generate();
    let other = opener(&net, &code, Some(Duration::ZERO));
    let node = node(net.bootstrap());
    join(&node, &code);
    let (id, peer) = (code.network_id(), other.peer_id);
    wait_for(&node, FIND, id, peer, MemberState::Verified);
    let streams = node.streams();
    let error = run(secs(6), "an answer", streams.open(peer, Need::Any)).unwrap_err();
    assert_eq!(error, OpenError::Refused);
}

#[test]
fn no_stream_is_given_out_on_a_connection_that_has_ended() {
    for transport in [Transport::Tcp, Transport::Quic] {
        let mut two = Two::over(transport);
        let streams = two.nodes[0].streams();
        let mut open = Box::pin(streams.open(two.ids[1], Need::Any));
        // The wish is sent, and nobody looks at the answer yet. The node cannot give one before.
        let frozen = two.nodes[0].freeze();
        assert!((&mut open).now_or_never().is_none());
        drop(frozen);
        let _far = run(secs(5), "its other end", two.incoming[1].next()).unwrap();
        thread::sleep(secs(1));
        two.nodes[0].close_raw(two.links()[0][0].0);
        let gone = Instant::now() + secs(5);
        while !two.links()[0].is_empty() {
            assert!(Instant::now() < gone, "{:?}", two.links());
            thread::sleep(Duration::from_millis(20));
        }
        let error = run(secs(1), "a refusal", open).unwrap_err();
        assert_eq!(error, OpenError::NotConnected);
    }
}

/// Whoever has to know that a node is over asks for a stream. The folder of its identity is given to
/// another node then.
#[test]
fn a_node_that_still_closes_its_connections_is_not_over() {
    let mut two = Two::over(Transport::Tcp);
    // With its buffers full the library cannot say goodbye, and the closing takes as long as it may.
    let (writers, _readers): (Vec<_>, Vec<_>) =
        (0..60).map(|_| two.stream(0, Need::Direct).into()).unzip();
    let frozen = two.nodes[1].freeze();
    let writing = thread::spawn(move || {
        let write = |mut stream: MemberStream| async move {
            while stream.write_all(&[7; 1 << 16]).await.is_ok() {}
        };
        let all = futures::future::join_all(writers.into_iter().map(write));
        run(secs(20), "the end of every stream", all);
    });
    thread::sleep(secs(1));
    let (node, me) = (&two.nodes[0], two.ids[0]);
    let streams = node.streams();
    let is_over = || {
        let answer = streams.open(me, Need::Any).now_or_never();
        matches!(answer, Some(Err(OpenError::Stopped)))
    };
    let begun = Instant::now();
    let _ = node.commands.send(Command::Stop);
    while !is_over() {
        assert!(begun.elapsed() < secs(5), "it goes on");
        thread::sleep(Duration::from_millis(1));
    }
    let said = begun.elapsed();
    while !node.has_ended() {
        assert!(begun.elapsed() < secs(5), "it goes on");
        thread::sleep(Duration::from_millis(1));
    }
    let ended = begun.elapsed();
    // Else this test shows nothing.
    assert!(ended >= CLOSE_WITHIN, "{ended:?}");
    assert!(
        said >= CLOSE_WITHIN,
        "said after {said:?}, and it ended after {ended:?}"
    );
    drop(frozen);
    writing.join().unwrap();
}

#[test]
fn after_the_node_ends() {
    for (transport, end) in [
        (Transport::Tcp, Handle::stop as fn(&Handle)),
        (Transport::Quic, Handle::stop),
        (Transport::Quic, |node| {
            node.commands.send(Command::Panic).unwrap();
        }),
    ] {
        let mut two = Two::over(transport);
        let [near, far] = two.stream(1, Need::Direct);
        let streams = two.nodes[0].streams();
        let (mut from, mut to) = tokio::io::split(far);
        // More than anybody takes, so that both halves wait.
        let waiting = thread::spawn(move || {
            run(secs(10), "the end of both halves", async {
                let (read, written) =
                    futures::join!(async { from.read(&mut [0; 8]).await }, async {
                        to.write_all(&vec![0; 64 << 20]).await
                    });
                assert!(read.is_err() && written.is_err(), "{read:?}, {written:?}");
            });
        });
        thread::sleep(secs(1));
        assert!(!waiting.is_finished());
        end(&two.nodes[0]);
        waiting.join().unwrap();
        assert_eq!(two.nodes[0].next(u64::MAX, secs(5)), None);
        let open = streams.open(two.ids[1], Need::Any);
        let error = run(secs(1), "a refusal", open).unwrap_err();
        assert_eq!(error, OpenError::Stopped);
        assert!(run(secs(1), "the end", two.incoming[0].next()).is_none());
        drop(near);
    }
    // Taken after the end, it says so too.
    let node = node(vec![dead_address()]);
    node.stop();
    let mut incoming = node.take_incoming().unwrap();
    assert!(run(secs(1), "the end", incoming.next()).is_none());
}

#[test]
fn incoming_streams_are_taken_once_and_dropped_without_a_taker() {
    let two = Two::without_takers(Transport::Tcp);
    let open = two.nodes[1].streams();
    let is_dropped = || {
        let mut near = run(secs(6), "a stream", open.open(two.ids[0], Need::Any)).unwrap();
        ends_in_error(&mut near, secs(2));
    };
    is_dropped();
    let taken = two.nodes[0].take_incoming().unwrap();
    assert!(two.nodes[0].take_incoming().is_none());
    drop(taken);
    is_dropped();
    assert!(two.nodes[0].take_incoming().is_none());
}
