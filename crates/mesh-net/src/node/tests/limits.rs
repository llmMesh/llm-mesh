//! Whom a node takes connections from when there are many.

use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, TcpStream};

use futures::StreamExt;
use futures::stream::{FuturesUnordered, SelectAll};
use libp2p::swarm::{Swarm, SwarmEvent, dummy};
use libp2p::{SwarmBuilder, noise, tcp, yamux};

use super::joining::{id_of, join, member};
use super::*;
use crate::addr::ip_of;
use crate::node::limits::Shares;

type Stranger = Swarm<dummy::Behaviour>;

/// Somebody who connects and says nothing.
fn stranger() -> Stranger {
    SwarmBuilder::with_new_identity()
        .with_tokio()
        .with_tcp(
            tcp::Config::default(),
            noise::Config::new,
            yamux::Config::default,
        )
        .unwrap()
        .with_behaviour(|_| dummy::Behaviour)
        .unwrap()
        .with_swarm_config(|config| config.with_idle_connection_timeout(secs(3600)))
        .build()
}

/// Has it connect to `addr`. This end takes the connection for made before the other can refuse it.
async fn connected(mut stranger: Stranger, addr: Multiaddr) -> Stranger {
    stranger.dial(addr).unwrap();
    loop {
        match stranger.select_next_some().await {
            SwarmEvent::ConnectionEstablished { .. } => return stranger,
            SwarmEvent::OutgoingConnectionError { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
}

/// One stranger too many finds its connection closed.
async fn is_refused(node: &Handle, addr: Multiaddr) {
    let mut late = connected(stranger(), addr).await;
    let refused = async {
        while !matches!(
            late.select_next_some().await,
            SwarmEvent::ConnectionClosed { .. }
        ) {}
    };
    let refused = tokio::time::timeout(secs(5), refused).await;
    refused.expect("the connection of one too many is closed");
    assert_eq!(node.connections_to(*late.local_peer_id()), 0);
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn is_verified(status: &Status, other: PeerId) -> bool {
    let id = status.networks[0].id;
    member(status, id, other).is_some_and(|member| member.state == MemberState::Verified)
}

/// Those that say nothing are closed after 20 s, so all this has to be quicker.
#[test]
fn many_strangers_do_not_keep_a_member_out() {
    const MOST: usize = 128;
    let code = InviteCode::generate();
    let [node, listed, unlisted] = [(); 3].map(|()| {
        let mut options = options(vec![dead_address()]);
        options.test.no_lan = true;
        let node = start(options).unwrap();
        join(&node, &code);
        node
    });
    let found = |of: &Handle, peer, addr| {
        of.found_raw(machine(&code, peer, vec![addr]));
    };
    // It cannot be dialled, so it is listed and not connected.
    found(&node, id_of(&listed), dead_address());
    wait_until(&node, secs(10), "a member that is not there", |status| {
        status.networks[0]
            .members
            .iter()
            .any(|member| member.state == MemberState::Unreachable)
    });
    let addr = tcp_addr(&node);
    runtime().block_on(async {
        let mut crowd = SelectAll::new();
        // Fewer at once than may be on their way.
        for _ in 0..MOST / 32 {
            let batch = (0..32).map(|_| connected(stranger(), addr.clone()));
            let batch: Vec<_> = batch.collect::<FuturesUnordered<_>>().collect().await;
            crowd.extend(batch);
            let so_far = crowd.len();
            wait_until(&node, secs(5), "the strangers", |status| {
                status.node.connections == so_far
            });
        }

        is_refused(&node, addr.clone()).await;

        // A member that the node has not heard of is one more stranger.
        found(&unlisted, id_of(&node), addr.clone());
        found(&listed, id_of(&node), addr.clone());
        wait_until(&listed, secs(5), "the member gets in", |status| {
            is_verified(status, id_of(&node))
        });
        wait_until(&node, secs(5), "the member is known", |status| {
            is_verified(status, id_of(&listed))
        });
        assert_eq!(node.connections_to(id_of(&unlisted)), 0);
        assert!(!is_verified(&unlisted.status(), id_of(&node)));
        // All were there until then.
        assert_eq!(node.status().node.connections, MOST + 1);
        drop(crowd);
    });
}

/// A connection on which nothing is ever said.
fn silent(addr: &Multiaddr) -> TcpStream {
    let at = SocketAddr::new(
        ip_of(addr).unwrap(),
        super::changes::tcp_port(addr).unwrap(),
    );
    TcpStream::connect(at).unwrap()
}

/// Whether the node closes it within this time.
fn is_closed(stream: &mut TcpStream, within: Duration) -> bool {
    stream.set_read_timeout(Some(within)).unwrap();
    loop {
        match stream.read(&mut [0; 64]) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(error) => {
                let still_there =
                    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
                return !still_there;
            }
        }
    }
}

/// All are on 127.0.0.1, as if the friend shared a router with somebody who wants to keep everybody
/// out.
#[test]
fn who_takes_the_whole_share_of_an_address_does_not_keep_a_friend_there_out() {
    let code = InviteCode::generate();
    let [node, friend] = [(); 2].map(|()| {
        let mut options = options(vec![dead_address()]);
        options.shares = Shares::default();
        options.test.no_lan = true;
        options.test.idle = Some(secs(3600));
        let node = start(options).unwrap();
        join(&node, &code);
        node
    });
    let addr = tcp_addr(&node);
    let mut begun: Vec<_> = (0..8).map(|_| silent(&addr)).collect();
    assert!(is_closed(&mut silent(&addr), secs(5)), "a ninth");
    for stream in &mut begun {
        assert!(!is_closed(stream, Duration::from_millis(50)));
    }

    runtime().block_on(async {
        // Whoever says nothing has its place for 10 s.
        for stream in &mut begun {
            assert!(is_closed(stream, secs(15)));
        }
        let mut crowd = SelectAll::new();
        for here in 1..=16 {
            crowd.push(connected(stranger(), addr.clone()).await);
            wait_until(&node, secs(5), "a stranger", |status| {
                status.node.connections == here
            });
        }
        is_refused(&node, addr.clone()).await;

        node.found_raw(machine(&code, id_of(&friend), vec![dead_address()]));
        wait_until(&node, secs(10), "a friend that is not there", |status| {
            let mut members = status.networks[0].members.iter();
            members.any(|member| member.state == MemberState::Unreachable)
        });
        friend.found_raw(machine(&code, id_of(&node), vec![addr]));
        wait_until(&node, secs(10), "the friend", |status| {
            is_verified(status, id_of(&friend))
        });
        assert_eq!(node.status().node.connections, 17);
        drop(crowd);
    });
}
