//! One question or one announcement to a server, and what comes back: a length, then a message of
//! [`wire`], in either direction.

use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use futures::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use libp2p::request_response::{self, Codec, ProtocolSupport};
use libp2p::{Multiaddr, PeerId, StreamProtocol};
use tokio::time::{Instant, timeout_at};

use super::wire::{self, Number, Opens, Reader, Rubbish};
use crate::node::discovery::Key;
use crate::node::swarm::KAD;
use crate::seal::{Minutes, minutes};

/// Of an answer. As much as the servers of the public network send.
const LONGEST: usize = 4 * 1024 * 1024;
/// Of one that names servers alone, 20 as a rule.
const LONGEST_OF_SERVERS: usize = 256 * 1024;
const READ_BY_ONE_LOOKUP: usize = 8 * 1024 * 1024;
/// Of each answer, also when the lookup has read its part: else two servers that send junk could
/// keep this node from what the others say. An honest answer has 4 to 8 KiB as a rule, and more
/// where a machine has announced often: then what is read of it counts.
const READ_ANYWAY: usize = 64 * 1024;
/// What is read at a time.
const PIECE: usize = 4096;
/// The first byte of an answer comes within this time, counted from the first byte of the request.
const BEGINS_WITHIN: Duration = Duration::from_secs(10);
/// The last one, counted in the same way.
const ENDS_WITHIN: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(in crate::node) enum Request {
    /// Who announces `key`, and which servers are nearer to it?
    Ask {
        key: Key,
        /// Opens the addresses that belong to the network. It is not sent.
        announcement: [u8; 32],
        /// That of the lookup that this is part of.
        budget: Budget,
    },
    /// Which servers are nearer to `key`?
    Nearer { key: Key },
    /// This node announces `key` at `addrs`, which are sent as they are.
    Tell { key: Key, addrs: Vec<Multiaddr> },
}

/// Without the key, and without anything that could be told from an address.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ask { .. } => "Ask",
            Self::Nearer { .. } => "Nearer",
            Self::Tell { .. } => "Tell",
        })
    }
}

/// Only how much there is: it holds the addresses of friends.
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            nearer,
            found,
            ignored,
        } = self;
        let (nearer, found) = (nearer.len(), found.len());
        write!(
            f,
            "Answer({nearer} nearer, {found} found, {ignored} ignored)"
        )
    }
}

/// Empty after a [`Request::Tell`].
#[derive(Default, PartialEq)]
pub(in crate::node) struct Answer {
    /// Servers, each with an address at least.
    pub nearer: Vec<(PeerId, Vec<Multiaddr>)>,
    /// The machines with an address that opens, each once.
    pub found: Vec<Announcer>,
    /// How many entries had no such address.
    pub ignored: usize,
}

#[derive(PartialEq)]
pub(in crate::node) struct Announcer {
    pub peer: PeerId,
    /// The best that open, one at least, each once.
    pub addrs: Vec<(Multiaddr, Minutes)>,
}

/// How many bytes one lookup may still read, in all its answers together. The first
/// [`READ_ANYWAY`] of each answer count too, but are read in any case.
#[derive(Clone)]
pub(in crate::node) struct Budget(Arc<AtomicUsize>);

impl Budget {
    pub(in crate::node) fn new() -> Self {
        Self::of(READ_BY_ONE_LOOKUP)
    }

    fn of(bytes: usize) -> Self {
        Self(Arc::new(AtomicUsize::new(bytes)))
    }

    fn left(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }

    /// Takes `bytes`, or as many as there are. Returns how many.
    fn take(&self, bytes: usize) -> usize {
        let less = |left: usize| Some(left.saturating_sub(bytes));
        let before = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, less);
        before.map_or(0, |before| before.min(bytes))
    }
}

pub(in crate::node) type Behaviour = request_response::Behaviour<DhtCodec>;

/// `me` is who announces. This node asks, and never answers.
pub(in crate::node) fn behaviour(me: PeerId) -> Behaviour {
    // The codec ends a request by itself. The library's clock starts a little sooner than the
    // codec's, and is not to come first.
    let later = ENDS_WITHIN + Duration::from_secs(5);
    let config = request_response::Config::default().with_request_timeout(later);
    let protocols = [(KAD, ProtocolSupport::Outbound)];
    request_response::Behaviour::with_codec(DhtCodec::new(me), protocols, config)
}

/// The library makes a copy for each request, which writes it and then reads the answer.
#[derive(Clone)]
pub(in crate::node) struct DhtCodec {
    me: PeerId,
    asked: Option<Asked>,
}

/// What has been written, and when that began.
#[derive(Clone)]
struct Asked {
    at: Instant,
    awaited: Awaited,
}

#[derive(Clone)]
enum Awaited {
    Announcers {
        announcement: [u8; 32],
        budget: Budget,
    },
    Servers,
    /// The end of the stream: the server has read the announcement.
    Nothing,
}

impl DhtCodec {
    fn new(me: PeerId) -> Self {
        Self { me, asked: None }
    }
}

/// Reads an answer of `longest` at most, as far as `budget` allows. Once that is empty it ends with
/// what it has.
async fn read_answer<T: AsyncRead + Unpin + Send>(
    io: &mut T,
    begins_by: Instant,
    mut reader: Reader,
    longest: usize,
    budget: Option<&Budget>,
) -> io::Result<Answer> {
    let mut buffer = [0; PIECE];
    let mut length = Number::default();
    // Of the message, once its length is known.
    let mut left = None;
    let mut has_begun = false;
    let mut anyway = READ_ANYWAY;
    while left != Some(0) {
        if anyway == 0 && budget.is_some_and(|budget| budget.left() == 0) {
            return Ok(reader.end());
        }
        let read = if has_begun {
            io.read(&mut buffer).await?
        } else {
            timeout_at(begins_by, io.read(&mut buffer)).await??
        };
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        has_begun = true;
        let paid = budget.map_or(read, |budget| budget.take(read));
        let mut bytes = &buffer[..paid.max(read.min(anyway))];
        anyway -= read.min(anyway);
        while left.is_none()
            && let Some((&byte, rest)) = bytes.split_first()
        {
            left = length.push(byte)?;
            bytes = rest;
            if left.is_some_and(|left| left > longest as u64) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "too long"));
            }
        }
        if let Some(left) = &mut left {
            // The bytes after the message, if there are any, are nobody's.
            let within = bytes.len().min(*left as usize);
            reader.feed(&bytes[..within])?;
            *left -= within as u64;
        }
    }
    if !reader.is_whole() {
        return Err(Rubbish.into());
    }
    Ok(reader.end())
}

#[async_trait]
impl Codec for DhtCodec {
    type Protocol = StreamProtocol;
    type Request = Request;
    type Response = Answer;

    async fn read_request<T>(&mut self, _: &StreamProtocol, _: &mut T) -> io::Result<Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn read_response<T>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<Answer>
    where
        T: AsyncRead + Unpin + Send,
    {
        let Asked { at, awaited } = self.asked.take().ok_or(io::ErrorKind::Unsupported)?;
        let begins_by = at + BEGINS_WITHIN;
        let answer = async {
            match awaited {
                Awaited::Announcers {
                    announcement,
                    budget,
                } => {
                    let clock = minutes(SystemTime::now());
                    let reader = Reader::new(Some(Opens {
                        announcement,
                        clock,
                    }));
                    read_answer(io, begins_by, reader, LONGEST, Some(&budget)).await
                }
                Awaited::Servers => {
                    let reader = Reader::new(None);
                    read_answer(io, begins_by, reader, LONGEST_OF_SERVERS, None).await
                }
                Awaited::Nothing => {
                    timeout_at(begins_by, io.read(&mut [0])).await??;
                    Ok(Answer::default())
                }
            }
        };
        timeout_at(at + ENDS_WITHIN, answer).await?
    }

    async fn write_request<T>(
        &mut self,
        _: &StreamProtocol,
        io: &mut T,
        request: Request,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        let (message, awaited) = match request {
            Request::Ask {
                key,
                announcement,
                budget,
            } => (
                wire::ask(&key),
                Awaited::Announcers {
                    announcement,
                    budget,
                },
            ),
            Request::Nearer { key } => (wire::nearer(&key), Awaited::Servers),
            Request::Tell { key, addrs } => (wire::tell(&key, &self.me, &addrs), Awaited::Nothing),
        };
        let mut out = Vec::new();
        wire::put_number(&mut out, message.len() as u64);
        out.extend(message);

        let at = Instant::now();
        self.asked = Some(Asked { at, awaited });
        let write = async {
            io.write_all(&out).await?;
            io.flush().await
        };
        timeout_at(at + BEGINS_WITHIN, write).await?
    }

    async fn write_response<T>(
        &mut self,
        _: &StreamProtocol,
        _: &mut T,
        _: Answer,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;
    use libp2p::identity::Keypair;
    use libp2p::swarm::SwarmEvent;
    use libp2p::{Swarm, SwarmBuilder, noise, tcp, yamux};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream, duplex};
    use tokio_util::compat::TokioAsyncReadCompatExt;

    use super::*;
    use crate::seal::seal;
    use crate::testnet::TestNet;

    const KEY: Key = [7; 34];
    const ANNOUNCEMENT: [u8; 32] = [5; 32];
    const DIRECT: &str = "/ip4/1.2.3.4/udp/4001/quic-v1";

    fn ask(budget: &Budget) -> Request {
        Request::Ask {
            key: KEY,
            announcement: ANNOUNCEMENT,
            budget: budget.clone(),
        }
    }

    fn tell(addrs: Vec<Multiaddr>) -> Request {
        Request::Tell { key: KEY, addrs }
    }

    fn sealed(announcer: &PeerId) -> Multiaddr {
        let addr = DIRECT.parse().unwrap();
        seal(&ANNOUNCEMENT, announcer, 1, &addr).unwrap()
    }

    /// `message` with its length before it.
    fn framed(message: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        wire::put_number(&mut out, message.len() as u64);
        out.extend(message);
        out
    }

    /// A message of `len` bytes with nothing in it.
    fn empty(len: usize) -> Vec<u8> {
        let mut message = vec![0x7a];
        let digits = |len: usize| {
            let mut out = Vec::new();
            wire::put_number(&mut out, len as u64);
            out
        };
        let within = (1..=len).rev().find(|&n| 1 + digits(n).len() + n == len);
        message.extend(digits(within.unwrap()));
        message.resize(len, 0);
        message
    }

    /// Sends `request` to a server that does `serve` with its end of the stream. The time does not
    /// pass by itself, so that waiting costs none.
    async fn exchange<F>(
        request: Request,
        serve: impl FnOnce(DuplexStream) -> F,
    ) -> (io::Result<Answer>, Duration)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (ours, theirs) = duplex(64 * 1024);
        let server = tokio::spawn(serve(theirs));
        let mut ours = ours.compat();
        let mut codec = DhtCodec::new(PeerId::random());
        let began = Instant::now();
        let answer = async {
            codec.write_request(&KAD, &mut ours, request).await?;
            codec.read_response(&KAD, &mut ours).await
        };
        let answer = answer.await;
        let took = began.elapsed();
        server.abort();
        (answer, took)
    }

    /// A server that sends `bytes` and ends the stream.
    async fn answered(request: Request, bytes: Vec<u8>) -> io::Result<Answer> {
        let serve = |mut stream: DuplexStream| async move {
            // Whoever has read enough hangs up.
            let _ = stream.write_all(&bytes).await;
        };
        exchange(request, serve).await.0
    }

    #[track_caller]
    fn failed(answer: io::Result<Answer>, kind: io::ErrorKind) {
        assert_eq!(answer.err().map(|error| error.kind()), Some(kind));
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_goes_out_after_its_length() {
        let me = PeerId::random();
        let budget = Budget::new();
        let addr = sealed(&me);
        for (request, message) in [
            (ask(&budget), wire::ask(&KEY)),
            (Request::Nearer { key: KEY }, wire::nearer(&KEY)),
            (tell(vec![addr.clone()]), wire::tell(&KEY, &me, &[addr])),
        ] {
            let mut out = Vec::new();
            let mut codec = DhtCodec::new(me);
            codec.write_request(&KAD, &mut out, request).await.unwrap();
            assert_eq!(out, framed(&message));
        }
        assert_eq!(budget.left(), READ_BY_ONE_LOOKUP);
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_server_says_comes_back() {
        let friend = PeerId::random();
        // An announcement is what a server's list of announcers looks like, but for the type.
        let message = wire::tell(&KEY, &friend, &[sealed(&friend)]);
        let budget = Budget::new();
        let answer = answered(ask(&budget), framed(&message)).await;
        let answer = answer.unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(answer.found.len(), 1);
        assert_eq!(answer.found[0].peer, friend);
        // Who asks for servers only is told of no machine.
        let answer = answered(Request::Nearer { key: KEY }, framed(&message)).await;
        assert!(answer.is_ok_and(|answer| answer == Answer::default()));
        // What follows the message does not matter, and neither does it that the stream stays open.
        let serve = |mut stream: DuplexStream| async move {
            stream.write_all(&framed(&message)).await.unwrap();
            stream.write_all(&[0xff; 100]).await.unwrap();
            std::future::pending::<()>().await;
        };
        let (answer, took) = exchange(ask(&budget), serve).await;
        assert!(answer.is_ok_and(|answer| answer.found.len() == 1));
        assert_eq!(took, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn half_an_answer_and_rubbish_are_errors() {
        let friend = PeerId::random();
        let message = framed(&wire::tell(&KEY, &friend, &[sealed(&friend)]));
        for len in 0..message.len() {
            let answer = answered(ask(&Budget::new()), message[..len].to_vec()).await;
            failed(answer, io::ErrorKind::UnexpectedEof);
        }
        // As long as it says, but it ends within an entry; and a length that is none.
        let cut = framed(&wire::tell(&KEY, &friend, &[sealed(&friend)])[..60]);
        for rubbish in [cut, vec![0x80; 11], framed(&[0x0b, 1])] {
            let answer = answered(ask(&Budget::new()), rubbish).await;
            failed(answer, io::ErrorKind::InvalidData);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_above_4_mib_is_an_error() {
        let answer = answered(ask(&Budget::new()), framed(&empty(LONGEST))).await;
        assert!(answer.is_ok_and(|answer| answer == Answer::default()));

        for len in [LONGEST as u64 + 1, 1 << 63, u64::MAX] {
            // The length is all that has to come for that.
            let serve = move |mut stream: DuplexStream| async move {
                let mut bytes = Vec::new();
                wire::put_number(&mut bytes, len);
                stream.write_all(&bytes).await.unwrap();
                std::future::pending::<()>().await;
            };
            let (answer, took) = exchange(ask(&Budget::new()), serve).await;
            failed(answer, io::ErrorKind::InvalidData);
            assert_eq!(took, Duration::ZERO);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_above_256_kib_is_an_error_if_only_servers_were_asked_for() {
        let nearer = || Request::Nearer { key: KEY };
        let answer = answered(nearer(), framed(&empty(LONGEST_OF_SERVERS))).await;
        assert!(answer.is_ok_and(|answer| answer == Answer::default()));
        let answer = answered(nearer(), framed(&empty(LONGEST_OF_SERVERS + 1))).await;
        failed(answer, io::ErrorKind::InvalidData);
    }

    /// Else two liars could end a lookup before the others were read.
    #[tokio::test(start_paused = true)]
    async fn after_8_mib_of_junk_an_honest_answer_is_still_read() {
        let friend = PeerId::random();
        let budget = Budget::new();
        for _ in 0..2 {
            let answer = answered(ask(&budget), framed(&empty(LONGEST))).await;
            assert!(answer.is_ok_and(|answer| answer == Answer::default()));
        }
        assert_eq!(budget.left(), 0);
        let honest = wire::tell(&KEY, &friend, &[sealed(&friend)]);
        let answer = answered(ask(&budget), framed(&honest)).await;
        assert!(answer.is_ok_and(|answer| answer.found.len() == 1));
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_budget_64_kib_are_read_and_no_more() {
        let entry = || {
            let friend = PeerId::random();
            wire::tell(&KEY, &friend, &[sealed(&friend)])
        };
        let (first, second) = (entry(), entry());
        // Two entries, the second of which ends with this byte. 3 are the length of the message.
        let message = |end: usize| {
            let between = empty(end - 3 - first.len() - second.len());
            framed(&[&first[..], &between, &second, &empty(100_000)].concat())
        };
        for (end, found) in [(READ_ANYWAY, 2), (READ_ANYWAY + 1, 1)] {
            // What had come by then counts, and nothing more is waited for.
            let mut bytes = message(end);
            bytes.truncate(READ_ANYWAY + 10);
            let serve = |mut stream: DuplexStream| async move {
                let _ = stream.write_all(&bytes).await;
                std::future::pending::<()>().await;
            };
            let (answer, took) = exchange(ask(&Budget::of(0)), serve).await;
            assert!(
                answer.is_ok_and(|answer| answer.found.len() == found),
                "{end}"
            );
            assert_eq!(took, Duration::ZERO);
        }
        // The first 64 KiB are paid for too, and with a budget there is more. All answers of a
        // lookup take from one.
        let budget = Budget::of(200_000);
        let long = message(READ_ANYWAY + 1);
        let answer = answered(ask(&budget), long.clone()).await;
        assert!(answer.is_ok_and(|answer| answer.found.len() == 2));
        assert_eq!(budget.left(), 200_000 - long.len());
        let answer = answered(ask(&budget), long).await;
        assert!(answer.is_ok_and(|answer| answer.found.len() == 1));
        assert_eq!(budget.left(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_says_nothing_has_10_s() {
        for request in [
            ask(&Budget::new()),
            Request::Nearer { key: KEY },
            tell(Vec::new()),
        ] {
            let silent = |stream: DuplexStream| async move {
                std::future::pending::<()>().await;
                drop(stream);
            };
            let (answer, took) = exchange(request, silent).await;
            failed(answer, io::ErrorKind::TimedOut);
            // The clock goes in steps of a millisecond.
            assert_eq!(took.as_secs(), BEGINS_WITHIN.as_secs());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_goes_on_and_on_has_30_s() {
        let slow = |mut stream: DuplexStream| async move {
            let message = framed(&empty(1000));
            for byte in message {
                tokio::time::sleep(Duration::from_secs(9)).await;
                stream.write_all(&[byte]).await.unwrap();
            }
        };
        let (answer, took) = exchange(ask(&Budget::new()), slow).await;
        failed(answer, io::ErrorKind::TimedOut);
        assert_eq!(took.as_secs(), ENDS_WITHIN.as_secs());
    }

    /// One that takes nothing in has no more time than one that says nothing.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_does_not_read_has_10_s() {
        let silent = |stream: DuplexStream| async move {
            std::future::pending::<()>().await;
            drop(stream);
        };
        let addrs = vec![DIRECT.parse().unwrap(); 10_000];
        let (answer, took) = exchange(tell(addrs), silent).await;
        failed(answer, io::ErrorKind::TimedOut);
        assert_eq!(took.as_secs(), BEGINS_WITHIN.as_secs());
    }

    #[tokio::test(start_paused = true)]
    async fn a_told_server_need_not_answer() {
        let read_all = |mut stream: DuplexStream| async move {
            let mut told = Vec::new();
            // The stream is not closed by the codec, but by whoever calls it.
            let _ = stream.read_buf(&mut told).await;
        };
        let (answer, _) = exchange(tell(Vec::new()), read_all).await;
        assert!(answer.is_ok_and(|answer| answer == Answer::default()));
        // Nor does it matter what it says if it does.
        let answer = answered(tell(Vec::new()), vec![0xff; 100]).await;
        assert!(answer.is_ok_and(|answer| answer == Answer::default()));
    }

    fn swarm(keypair: Keypair) -> Swarm<Behaviour> {
        SwarmBuilder::with_existing_identity(keypair)
            .with_tokio()
            .with_tcp(
                tcp::Config::default(),
                noise::Config::new,
                yamux::Config::default,
            )
            .unwrap()
            .with_quic()
            .with_behaviour(|keypair| behaviour(keypair.public().to_peer_id()))
            .unwrap()
            .build()
    }

    async fn send(swarm: &mut Swarm<Behaviour>, to: &Multiaddr, request: Request) -> Answer {
        let peer = crate::node::swarm::peer_of(to).unwrap();
        swarm
            .behaviour_mut()
            .send_request_with_addresses(&peer, request, vec![to.clone()]);
        let answer = async {
            loop {
                match swarm.select_next_some().await {
                    SwarmEvent::Behaviour(request_response::Event::Message {
                        message: request_response::Message::Response { response, .. },
                        ..
                    }) => return response,
                    SwarmEvent::Behaviour(request_response::Event::OutboundFailure {
                        error,
                        ..
                    }) => panic!("{error}"),
                    _ => {}
                }
            }
        };
        let answer = tokio::time::timeout(Duration::from_secs(20), answer).await;
        answer.expect("an answer in time")
    }

    /// The library's own server, over TCP and over QUIC.
    #[test]
    fn a_server_of_the_library_understands_both_messages() {
        let net = TestNet::start(3);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            for to in &net.bootstrap()[..2] {
                let friend = Keypair::generate_ed25519();
                let id = friend.public().to_peer_id();
                let told = send(&mut swarm(friend), to, tell(vec![sealed(&id)])).await;
                assert!(told == Answer::default());

                let mut asker = swarm(Keypair::generate_ed25519());
                let answer = send(&mut asker, to, ask(&Budget::new())).await;
                let found: Vec<_> = answer.found.iter().filter(|one| one.peer == id).collect();
                assert_eq!(found.len(), 1);
                assert!(found[0].addrs == [(DIRECT.parse().unwrap(), 1)]);
                assert_eq!(answer.ignored, 0);

                // The servers meet each other after they have started.
                let asked = crate::node::swarm::peer_of(to).unwrap();
                let others = net.peer_ids().into_iter().filter(|&other| other != asked);
                let others: Vec<_> = others.collect();
                let deadline = Instant::now() + Duration::from_secs(20);
                loop {
                    let answer = send(&mut asker, to, Request::Nearer { key: KEY }).await;
                    assert!(answer.found.is_empty());
                    if answer
                        .nearer
                        .iter()
                        .any(|(named, _)| others.contains(named))
                    {
                        break;
                    }
                    assert!(Instant::now() < deadline, "it names no other server");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        });
    }
}
