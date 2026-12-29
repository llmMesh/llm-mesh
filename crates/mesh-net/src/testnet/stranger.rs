//! A peer that announces itself as a member of a network does, and speaks `/mesh-net/member/3`
//! badly.

#![expect(
    unreachable_code,
    reason = "in what `derive(NetworkBehaviour)` writes; an attribute on the struct does not reach it"
)]

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use futures::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, StreamExt};
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::upgrade;
use libp2p::identity::Keypair;
use libp2p::kad::store::MemoryStore;
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{
    self, Codec, Event, Message, OutboundRequestId, ProtocolSupport, ResponseChannel,
};
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::{FromSwarm, NetworkBehaviour, NewExternalAddrCandidate, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, StreamProtocol, Swarm, SwarmBuilder, Transport as _, dcutr, identify, kad,
    noise, ping, relay, yamux,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::KAD;
use super::heard::{self, Heard};
use crate::keys::{NetworkKeys, dht_key};
use crate::seal::{minutes, seal};

pub(super) const PROTOCOL: StreamProtocol = StreamProtocol::new("/mesh-net/member/3");
pub(super) const FOR_EVER: Duration = Duration::from_secs(3600);

/// What members speak HTTP on.
const HTTP: StreamProtocol = StreamProtocol::new("/mesh-net/http/1");

/// What the library's identify takes at any time: where the one who says it sees the other, among
/// other things.
const PUSH: StreamProtocol = StreamProtocol::new("/ipfs/id/push/1.0.0");

/// What it writes to a stream.
#[derive(Clone, Debug)]
pub(crate) enum Say {
    /// These bytes, then the end.
    Bytes(Vec<u8>),
    /// The same, after this long.
    Late(Duration, Vec<u8>),
    /// These bytes, then zeros until the other end has had enough.
    Endless(Vec<u8>),
    /// Nothing, and no end either.
    Nothing,
}

/// How it treats a node that connects to it.
#[derive(Clone)]
pub(crate) struct Manners {
    /// To every challenge.
    pub answer: Say,
    /// What to answer instead, and how long after the challenge.
    pub proves: Option<(Duration, Arc<Prove>)>,
    /// Opens another stream every 5 s on which it says nothing, so that the connection is never
    /// idle.
    pub clings: bool,
    /// Can be reached through a server that relays too, as members can.
    pub relayed: bool,
    /// Takes part in hole punches, and begins one with whoever comes through a relay.
    pub punches: bool,
    /// What it speaks as its member protocol, `/mesh-net/member/<member>`.
    pub member: u32,
}

/// It says nothing, and does no more than it has to.
impl Default for Manners {
    fn default() -> Self {
        Self {
            answer: Say::Nothing,
            proves: None,
            clings: false,
            relayed: false,
            punches: false,
            member: 3,
        }
    }
}

/// Makes the answer to a challenge from the stranger's own id, the challenger's and the challenge.
pub(crate) type Prove = dyn Fn(PeerId, PeerId, &[u8]) -> Vec<u8> + Send + Sync;

/// Dropping it stops it.
pub(crate) struct Stranger {
    pub peer_id: PeerId,
    member: StreamProtocol,
    seen: Arc<Mutex<Seen>>,
    heard: Heard,
    /// Closed to stop it.
    orders: Option<UnboundedSender<Order>>,
    thread: Option<JoinHandle<()>>,
}

enum Order {
    Dial(Multiaddr),
    Ask(Ask),
}

struct Ask {
    peer: PeerId,
    protocol: StreamProtocol,
    say: Say,
    /// Dropped if no answer comes.
    answer: mpsc::Sender<Vec<u8>>,
}

#[derive(Default)]
struct Seen {
    challenges: Vec<(PeerId, Vec<u8>)>,
    open: HashMap<PeerId, u32>,
    /// From the first connection of a peer until its last was gone, in the order of their ends.
    visits: Vec<(PeerId, Duration)>,
}

#[derive(NetworkBehaviour)]
struct Behaviour {
    kad: kad::Behaviour<MemoryStore>,
    identify: identify::Behaviour,
    ping: ping::Behaviour,
    relay: relay::client::Behaviour,
    punch: Toggle<dcutr::Behaviour>,
    member: request_response::Behaviour<Raw>,
    http: request_response::Behaviour<Raw>,
    push: request_response::Behaviour<Raw>,
}

/// Writes and reads anything at all.
#[derive(Clone)]
pub(super) struct Raw;

impl Stranger {
    /// Announces itself under the keys of a network to the servers in `bootstrap`, again and again.
    pub(crate) fn start(bootstrap: Vec<Multiaddr>, keys: &NetworkKeys, manners: Manners) -> Self {
        Self::start_as(Keypair::generate_ed25519(), bootstrap, keys, manners)
    }

    /// The same, with an identity of the caller's, so that it can come back as the same peer.
    pub(crate) fn start_as(
        keypair: Keypair,
        bootstrap: Vec<Multiaddr>,
        keys: &NetworkKeys,
        manners: Manners,
    ) -> Self {
        let (key, sealing) = (dht_key(&keys.discovery), keys.announcement);
        let peer_id = keypair.public().to_peer_id();
        let member = StreamProtocol::try_from_owned(format!("/mesh-net/member/{}", manners.member))
            .expect("a protocol begins with a slash");
        let seen = Arc::<Mutex<Seen>>::default();
        let heard = Heard::default();
        let (orders, ordered) = unbounded_channel();
        let thread = thread::Builder::new()
            .name("test-stranger".into())
            .spawn({
                let (seen, heard) = (seen.clone(), heard.clone());
                let swarm_member = member.clone();
                let live_member = member.clone();
                move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    runtime.block_on(async {
                        let swarm = swarm(keypair, heard, manners.punches, swarm_member);
                        live(
                            swarm,
                            bootstrap,
                            key,
                            sealing,
                            manners,
                            live_member,
                            &seen,
                            ordered,
                        )
                        .await;
                    });
                }
            })
            .unwrap();
        Self {
            peer_id,
            member,
            seen,
            heard,
            orders: Some(orders),
            thread: Some(thread),
        }
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap()
    }

    /// What `peer` sent as challenges.
    pub(crate) fn challenges_of(&self, peer: PeerId) -> Vec<Vec<u8>> {
        let seen = self.seen();
        let of_peer = seen.challenges.iter().filter(|(from, _)| *from == peer);
        of_peer.map(|(_, challenge)| challenge.clone()).collect()
    }

    pub(crate) fn is_connected_to(&self, peer: PeerId) -> bool {
        self.seen().open.contains_key(&peer)
    }

    /// How long `peer` stayed connected, each time that is over.
    pub(crate) fn visits_of(&self, peer: PeerId) -> Vec<Duration> {
        let seen = self.seen();
        let of_peer = seen.visits.iter().filter(|(from, _)| *from == peer);
        of_peer.map(|(_, lasted)| *lasted).collect()
    }

    /// Everything that it was sent, each stream by itself. What came through a relay is there twice:
    /// encrypted as the relay passed it on, and as it was meant.
    pub(crate) fn heard(&self) -> Vec<Vec<u8>> {
        self.heard.streams()
    }

    /// What `peer` alone has sent, through a relay or not.
    pub(crate) fn heard_from(&self, peer: PeerId) -> Vec<Vec<u8>> {
        self.heard.from(peer)
    }

    /// Connects to whoever is at `addr`, whether they know of this one or not.
    pub(crate) fn dial(&self, addr: Multiaddr) {
        let _ = self.orders.as_ref().unwrap().send(Order::Dial(addr));
    }

    /// Sends `say` to `peer`, which must be connected. `None` if it does not answer.
    pub(crate) fn ask(&self, peer: PeerId, say: Say) -> Option<Vec<u8>> {
        let answered = self.send(peer, self.member.clone(), say);
        answered.recv_timeout(Duration::from_secs(20)).ok()
    }

    /// Opens a stream for HTTP to `peer`, which must be connected, and writes `bytes`. What comes
    /// back goes to the receiver, which is told if the stream ends without.
    pub(crate) fn open(&self, peer: PeerId, bytes: Vec<u8>) -> mpsc::Receiver<Vec<u8>> {
        self.send(peer, HTTP, Say::Bytes(bytes))
    }

    /// Tells `peer`, which must be connected, that it is seen at `addr`. The receiver is told when it
    /// has been heard, or not.
    pub(crate) fn tell_seen_at(&self, peer: PeerId, addr: &Multiaddr) -> mpsc::Receiver<Vec<u8>> {
        // One field of a protobuf message, with its length before it. All are shorter than 128 bytes.
        let addr = addr.to_vec();
        let field = [&[4 << 3 | 2, addr.len() as u8], &addr[..]].concat();
        let message = [&[field.len() as u8], &field[..]].concat();
        self.send(peer, PUSH, Say::Bytes(message))
    }

    fn send(&self, peer: PeerId, protocol: StreamProtocol, say: Say) -> mpsc::Receiver<Vec<u8>> {
        let (answer, answered) = mpsc::channel();
        let ask = Ask {
            peer,
            protocol,
            say,
            answer,
        };
        // One that has ended drops it.
        let _ = self.orders.as_ref().unwrap().send(Order::Ask(ask));
        answered
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        self.orders = None;
        let ended = self.thread.take().unwrap().join();
        if !thread::panicking() {
            ended.expect("the stranger did not panic");
        }
    }
}

/// Of one who has an address to offer. Without any, neither end would tell the other one.
fn punch(me: PeerId) -> dcutr::Behaviour {
    let mut punch = dcutr::Behaviour::new(me);
    let addr = "/ip4/127.0.0.1/tcp/1".parse().unwrap();
    let seen = NewExternalAddrCandidate { addr: &addr };
    punch.on_swarm_event(FromSwarm::NewExternalAddrCandidate(seen));
    punch
}

/// Must be called within a tokio runtime.
fn swarm(
    keypair: Keypair,
    heard: Heard,
    punches: bool,
    member: StreamProtocol,
) -> Swarm<Behaviour> {
    let me = keypair.public().to_peer_id();
    // By hand, as the library's builder does it: that one leaves no room to hear what comes through
    // a relay.
    let (relayed, relay) = relay::client::new(me);
    SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_other_transport(|key| {
            let relayed = relayed
                .upgrade(upgrade::Version::V1Lazy)
                .authenticate(noise::Config::new(key)?)
                .multiplex(yamux::Config::default())
                .map(|(peer, connection), _| (peer, StreamMuxerBox::new(connection)));
            let all = relayed.or_transport(heard::transport(key)?);
            Ok(all.map(move |either, _| {
                let (peer, connection) = either.into_inner();
                (peer, heard.on(peer, connection))
            }))
        })
        .unwrap()
        .with_behaviour(|key| {
            let mut kad =
                kad::Behaviour::with_config(me, MemoryStore::new(me), kad::Config::new(KAD));
            kad.set_mode(Some(kad::Mode::Client));
            let config = request_response::Config::default().with_request_timeout(FOR_EVER);
            let only_opens = |protocol| [(protocol, ProtocolSupport::Outbound)];
            Behaviour {
                kad,
                identify: identify::Behaviour::new(identify::Config::new(
                    "ipfs/0.1.0".into(),
                    key.public(),
                )),
                ping: ping::Behaviour::default(),
                relay,
                punch: punches.then(|| punch(me)).into(),
                member: request_response::Behaviour::with_codec(
                    Raw,
                    [(member, ProtocolSupport::Full)],
                    config.clone(),
                ),
                http: request_response::Behaviour::with_codec(
                    Raw,
                    only_opens(HTTP),
                    config.clone(),
                ),
                push: request_response::Behaviour::with_codec(Raw, only_opens(PUSH), config),
            }
        })
        .unwrap()
        .with_swarm_config(|config| config.with_idle_connection_timeout(FOR_EVER))
        .build()
}

async fn live(
    mut swarm: Swarm<Behaviour>,
    bootstrap: Vec<Multiaddr>,
    key: [u8; 34],
    sealing: [u8; 32],
    manners: Manners,
    member: StreamProtocol,
    seen: &Mutex<Seen>,
    mut ordered: UnboundedReceiver<Order>,
) {
    for addr in ["/ip4/127.0.0.1/tcp/0", "/ip4/127.0.0.1/udp/0/quic-v1"] {
        swarm.listen_on(addr.parse().unwrap()).unwrap();
    }
    if manners.relayed {
        let relay = bootstrap[0].clone();
        swarm.listen_on(relay.with(Protocol::P2pCircuit)).unwrap();
    }
    for mut addr in bootstrap {
        let Some(Protocol::P2p(peer)) = addr.pop() else {
            panic!("a server's address names it");
        };
        swarm.behaviour_mut().kad.add_address(&peer, addr);
    }

    let mut since = HashMap::<PeerId, Instant>::new();
    let me = *swarm.local_peer_id();
    // Each protocol counts its requests by itself.
    let mut waiting = HashMap::<(StreamProtocol, OutboundRequestId), mpsc::Sender<Vec<u8>>>::new();
    let mut announce = tokio::time::interval(Duration::from_secs(2));
    let mut cling = tokio::time::interval(Duration::from_secs(5));
    loop {
        let event = tokio::select! {
            event = swarm.select_next_some() => event,
            order = ordered.recv() => {
                let Ask { peer, protocol, say, answer } = match order {
                    Some(Order::Ask(ask)) => ask,
                    Some(Order::Dial(addr)) => {
                        swarm.dial(addr).unwrap();
                        continue;
                    }
                    None => return,
                };
                let behaviour = swarm.behaviour_mut();
                let asked = if protocol == HTTP {
                    &mut behaviour.http
                } else if protocol == PUSH {
                    &mut behaviour.push
                } else {
                    &mut behaviour.member
                };
                waiting.insert((protocol, asked.send_request(&peer, say)), answer);
                continue;
            }
            _ = announce.tick() => {
                let key = kad::RecordKey::new(&key);
                swarm.behaviour_mut().kad.start_providing(key).unwrap();
                continue;
            }
            _ = cling.tick(), if manners.clings => {
                let challengers: Vec<_> = {
                    let seen = seen.lock().unwrap();
                    let open = seen.open.keys().copied();
                    open.filter(|peer| seen.challenges.iter().any(|(from, _)| from == peer))
                        .collect()
                };
                for peer in challengers {
                    swarm.behaviour_mut().member.send_request(&peer, Say::Nothing);
                }
                continue;
            }
        };
        match event {
            // Announces name it, for those who hold the code.
            SwarmEvent::NewListenAddr { address, .. } => {
                let now = minutes(SystemTime::now());
                let sealed = seal(&sealing, &me, now, &address);
                swarm.add_external_address(sealed.expect("an address of the usual kind"));
            }
            SwarmEvent::ConnectionEstablished { peer_id, .. } => {
                *seen.lock().unwrap().open.entry(peer_id).or_default() += 1;
                since.entry(peer_id).or_insert_with(Instant::now);
            }
            SwarmEvent::ConnectionClosed {
                peer_id,
                num_established: 0,
                ..
            } => {
                let mut seen = seen.lock().unwrap();
                seen.open.remove(&peer_id);
                let lasted = since.remove(&peer_id).unwrap().elapsed();
                seen.visits.push((peer_id, lasted));
            }
            SwarmEvent::Behaviour(BehaviourEvent::Member(event)) => match event {
                Event::Message { peer, message, .. } => match message {
                    Message::Request {
                        request, channel, ..
                    } => {
                        let mut answer = manners.answer.clone();
                        if let Say::Bytes(challenge) = request {
                            if let Some((after, prove)) = &manners.proves {
                                answer = Say::Late(*after, prove(me, peer, &challenge));
                            }
                            seen.lock().unwrap().challenges.push((peer, challenge));
                        }
                        let channel: ResponseChannel<Say> = channel;
                        let member = &mut swarm.behaviour_mut().member;
                        let _ = member.send_response(channel, answer);
                    }
                    Message::Response {
                        request_id,
                        response,
                    } => {
                        if let (Some(answer), Say::Bytes(bytes)) =
                            (waiting.remove(&(member.clone(), request_id)), response)
                        {
                            let _ = answer.send(bytes);
                        }
                    }
                },
                Event::OutboundFailure { request_id, .. } => {
                    waiting.remove(&(member.clone(), request_id));
                }
                _ => {}
            },
            SwarmEvent::Behaviour(BehaviourEvent::Http(event)) => match event {
                Event::Message {
                    message:
                        Message::Response {
                            request_id,
                            response,
                        },
                    ..
                } => {
                    if let (Some(answer), Say::Bytes(bytes)) =
                        (waiting.remove(&(HTTP, request_id)), response)
                    {
                        let _ = answer.send(bytes);
                    }
                }
                Event::OutboundFailure { request_id, .. } => {
                    waiting.remove(&(HTTP, request_id));
                }
                _ => {}
            },
            // It is never answered.
            SwarmEvent::Behaviour(BehaviourEvent::Push(Event::OutboundFailure {
                request_id,
                ..
            })) => {
                waiting.remove(&(PUSH, request_id));
            }
            _ => {}
        }
    }
}

async fn hear<T: AsyncRead + Unpin + Send>(io: &mut T) -> io::Result<Say> {
    let mut bytes = Vec::new();
    io.take(4096).read_to_end(&mut bytes).await?;
    if bytes.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Say::Bytes(bytes))
}

async fn speak<T: AsyncWrite + Unpin + Send>(io: &mut T, say: Say) -> io::Result<()> {
    match say {
        Say::Bytes(bytes) => io.write_all(&bytes).await,
        Say::Late(after, bytes) => {
            tokio::time::sleep(after).await;
            io.write_all(&bytes).await
        }
        Say::Endless(start) => {
            io.write_all(&start).await?;
            loop {
                io.write_all(&[0; 512]).await?;
                io.flush().await?;
            }
        }
        Say::Nothing => {
            // The stream is negotiated with the first bytes that are sent.
            io.flush().await?;
            std::future::pending().await
        }
    }
}

#[async_trait]
impl Codec for Raw {
    type Protocol = StreamProtocol;
    type Request = Say;
    type Response = Say;

    async fn read_request<T>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<Say>
    where
        T: AsyncRead + Unpin + Send,
    {
        hear(io).await
    }

    async fn read_response<T>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<Say>
    where
        T: AsyncRead + Unpin + Send,
    {
        hear(io).await
    }

    async fn write_request<T>(&mut self, _: &StreamProtocol, io: &mut T, say: Say) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        speak(io, say).await
    }

    async fn write_response<T>(
        &mut self,
        _: &StreamProtocol,
        io: &mut T,
        say: Say,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        speak(io, say).await
    }
}
