//! `/mesh-net/http/1`: byte streams between verified members. The node knows nothing of what is
//! inside.
//!
//! An opener asks the node, which picks one of the connections to the member and has the handler of
//! that one open the stream. Nothing here dials. A stream that comes in goes to whoever took
//! [`Incoming`], once the node has seen the proof that its peer is a member.
//!
//! The streams are used on other threads than the node's. What the two sides share is one [`Trunk`]
//! for each connection: it counts the streams that hold the connection, and tells all of them when
//! it is over.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use libp2p::core::transport::PortUse;
use libp2p::core::upgrade::ReadyUpgrade;
use libp2p::core::{Endpoint, Multiaddr};
use libp2p::swarm::handler::{
    ConnectionEvent, DialUpgradeError, FullyNegotiatedInbound, FullyNegotiatedOutbound,
};
use libp2p::swarm::{
    ConnectionDenied, ConnectionHandler, ConnectionHandlerEvent, ConnectionId, FromSwarm,
    NetworkBehaviour, NotifyHandler, StreamUpgradeError, SubstreamProtocol, ToSwarm,
};
use libp2p::{PeerId, StreamProtocol};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc::{Receiver, UnboundedSender};
use tokio::sync::{Notify, oneshot};
use tokio_util::compat::{Compat, FuturesAsyncReadCompatExt};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

use super::handle::Command;

/// Whoever changes what machines say so that older copies cannot follow raises this number, also
/// for a change to `STATUS_PATH` or to how announcements and proofs are made.
pub(super) const PROTOCOL: StreamProtocol = StreamProtocol::new("/mesh-net/http/1");
/// From the wish for a stream to the other end's agreement.
const OPEN_WITHIN: Duration = Duration::from_secs(5);
/// How long a stream waits for the proof that its peer is a member. The two ends do not come to
/// that at the same moment.
const PROOF_WITHIN: Duration = Duration::from_secs(10);
/// Streams that wait for one peer's proof.
const MAX_WAITING_OF_PEER: usize = 4;
/// Streams that wait for a proof.
const MAX_WAITING: usize = 32;
/// Streams that [`Incoming`] has yet to give out. One more is dropped.
pub(super) const MAX_UNTAKEN: usize = 64;
/// A connection that is closed takes along what is still on its way, and what the other end has not
/// read yet. So it stays for a while after a stream that held it, for the end of what was sent. The
/// opener is the one that reads last, and closes the connection soon after.
const OPENER_LINGERS: Duration = Duration::from_secs(1);
/// The accepting end cannot see when the opener has read everything. It leaves the closing to it, but
/// not for ever.
const ACCEPTER_LINGERS: Duration = Duration::from_secs(30);

/// Opens streams to members. A clone does the same.
#[derive(Clone, Debug)]
pub struct Streams {
    pub(super) commands: UnboundedSender<Command>,
}

/// What a stream is wanted for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Any connection will do, a relayed one too.
    Any,
    /// Only a direct one will do. This end of the stream is held from the start, as by
    /// [`MemberStream::hold`]. The accepting end has to hold its own, or the stream may be cut when a
    /// better connection comes up.
    Direct,
}

/// Why there is no stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenError {
    /// The peer is not verified in any network that is joined. That is also so for a member whose last
    /// connection has ended: it has to prove itself again on the next one.
    NotMember,
    /// The connection that was to carry the stream is just ending. Another one may be up, for example
    /// right after a hole punch: trying again at once is right then.
    NotConnected,
    /// The member is connected through a relay only.
    NoDirectLink,
    /// The other end does not speak the protocol, or ended the stream at once.
    Refused,
    /// The other end did not answer within 5 s.
    TimedOut,
    /// The node has ended.
    Stopped,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotMember => "the peer is not a connected member of a joined network",
            Self::NotConnected => "the connection to the member is ending",
            Self::NoDirectLink => "there is no direct connection to the member",
            Self::Refused => "the member refused the stream",
            Self::TimedOut => "the member did not answer in time",
            Self::Stopped => "the node has ended",
        })
    }
}

impl Error for OpenError {}

impl Streams {
    /// Opens a stream to `peer` on the best connection there is. Makes none. Ends within 5 s.
    pub async fn open(&self, peer: PeerId, need: Need) -> Result<MemberStream, OpenError> {
        let (reply, answer) = oneshot::channel();
        let wish = Wish { peer, need, reply };
        if self.commands.send(Command::Open(wish)).is_err() {
            return Err(OpenError::Stopped);
        }
        tokio::select! {
            biased;
            // Asked first: a wish sent at the very moment of the end may never be looked at.
            () = self.commands.closed() => Err(OpenError::Stopped),
            answer = answer => match answer {
                // It was opened, and the connection has been given up since.
                Ok(Ok(stream)) if stream.is_over() => Err(OpenError::NotConnected),
                Ok(answer) => answer,
                Err(_) if self.commands.is_closed() => Err(OpenError::Stopped),
                // The connection ended, and the wish with it.
                Err(_) => Err(OpenError::NotConnected),
            },
        }
    }
}

#[cfg(any(test, feature = "test-net"))]
impl Streams {
    /// Has the node panic, as a fault in it would. For tests of what others then do.
    pub fn break_node(&self) {
        let _ = self.commands.send(Command::Panic);
    }

    /// Has the node do nothing until what this returns is dropped, as on a machine that hangs. Its
    /// connections stay open. Returns once it does nothing any more.
    pub fn freeze_node(&self) -> std::sync::mpsc::Sender<()> {
        let (go_on, until) = std::sync::mpsc::channel();
        let (tell, frozen) = std::sync::mpsc::channel();
        let _ = self.commands.send(Command::Freeze(tell, until));
        // Fails if the node has ended, which does nothing either.
        let _ = frozen.recv();
        go_on
    }
}

/// The streams that members open to this node.
#[derive(Debug)]
pub struct Incoming(pub(super) Receiver<MemberStream>);

impl Incoming {
    /// The next one. `None` once the node has ended.
    pub async fn next(&mut self) -> Option<MemberStream> {
        let stream = self.0.recv().await?;
        // One that is left over from a node that has ended is of no use.
        (!self.0.is_closed()).then_some(stream)
    }
}

/// A stream between this node and a member. Dropping it ends it at once, in both directions.
///
/// If the connection is lost, or the node ends, reading and writing fail. Not every loss can be told
/// from an end that the other side meant, though: what is sent has to show by itself whether it is
/// whole.
pub struct MemberStream {
    /// Dropped before `place`, which may let the connection go.
    stream: Compat<libp2p::Stream>,
    /// Done when the connection is over: the library does not tell a reader or a writer that waits
    /// in every case. One for each, for they may be on different tasks.
    reading_over: Pin<Box<WaitForCancellationFutureOwned>>,
    writing_over: Pin<Box<WaitForCancellationFutureOwned>>,
    peer: PeerId,
    place: Place,
}

/// Holds the connection of one [`MemberStream`], for whoever no longer has the stream as such.
#[derive(Debug)]
pub struct Holder(Arc<Hold>);

impl Holder {
    /// The same as [`MemberStream::hold`]. Does nothing once the stream is dropped.
    pub fn hold(self) {
        self.0.take();
    }
}

impl MemberStream {
    pub(super) fn new(peer: PeerId, stream: libp2p::Stream, place: Place) -> Self {
        let over = &place.0.trunk.over;
        let [reading_over, writing_over] =
            [over, over].map(|over| Box::pin(over.clone().cancelled_owned()));
        Self {
            stream: stream.compat(),
            reading_over,
            writing_over,
            peer,
            place,
        }
    }

    /// The other end. It has proved to be a member.
    pub fn peer(&self) -> PeerId {
        self.peer
    }

    /// Keeps this end from closing the connection because there is a better one, or another as good.
    /// Lasts until the stream is dropped, and a little longer for the end of what was sent. Doing it
    /// again changes nothing.
    ///
    /// **Both ends must hold a stream for it to outlive a better connection.** Each decides for
    /// itself, and does not know what the other does. The accepting end has 2 s for it from when the
    /// stream is given out: for so long a direct connection stays by itself.
    pub fn hold(&self) {
        self.place.0.take();
    }

    /// Does the same later, wherever the stream is by then.
    pub fn holder(&self) -> Holder {
        Holder(self.place.0.clone())
    }

    /// Whether its connection has ended or is being closed.
    fn is_over(&self) -> bool {
        self.place.0.trunk.over.is_cancelled()
    }

    pub(super) fn connection(&self) -> ConnectionId {
        self.place.0.trunk.id
    }
}

impl fmt::Debug for MemberStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemberStream")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

fn lost() -> io::Error {
    io::Error::new(
        io::ErrorKind::ConnectionAborted,
        "the connection to the member has ended",
    )
}

/// `done`, or an error if that waits on a connection that is over.
fn unless_over<T>(
    done: Poll<io::Result<T>>,
    over: &mut Pin<Box<WaitForCancellationFutureOwned>>,
    cx: &mut Context<'_>,
) -> Poll<io::Result<T>> {
    if done.is_pending() && over.as_mut().poll(cx).is_ready() {
        return Poll::Ready(Err(lost()));
    }
    done
}

impl AsyncRead for MemberStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let before = buf.remaining();
        let read = Pin::new(&mut this.stream).poll_read(cx, buf);
        let is_end = matches!(read, Poll::Ready(Ok(()))) && before > 0 && buf.remaining() == before;
        // On a TCP connection the library calls this an end like any other.
        if is_end && this.is_over() {
            return Poll::Ready(Err(lost()));
        }
        unless_over(read, &mut this.reading_over, cx)
    }
}

impl AsyncWrite for MemberStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let written = Pin::new(&mut this.stream).poll_write(cx, buf);
        unless_over(written, &mut this.writing_over, cx)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let flushed = Pin::new(&mut this.stream).poll_flush(cx);
        unless_over(flushed, &mut this.writing_over, cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let closed = Pin::new(&mut this.stream).poll_shutdown(cx);
        unless_over(closed, &mut this.writing_over, cx)
    }
}

/// One connection, as the node and the streams on it share it.
struct Shared {
    id: ConnectionId,
    holds: Mutex<Holds>,
    /// Told when nothing holds the connection any more.
    freed: Arc<Notify>,
    /// Cancelled when the connection is over for the streams.
    over: CancellationToken,
}

struct Holds {
    count: usize,
    /// When the connection may be closed, if nothing holds it. Never goes back.
    free_at: Instant,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

impl Shared {
    /// Two numbers, whole at every moment.
    fn holds(&self) -> MutexGuard<'_, Holds> {
        self.holds.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The node's end of a connection. Dropping it is the end of the streams on it, so that they end
/// with the node too, however that ends.
pub(super) struct Trunk(Arc<Shared>);

impl Trunk {
    /// `freed` is told when the last hold on the connection has ended.
    pub(super) fn new(id: ConnectionId, freed: Arc<Notify>, now: Instant) -> Self {
        let holds = Holds {
            count: 0,
            free_at: now,
        };
        Self(Arc::new(Shared {
            id,
            holds: Mutex::new(holds),
            freed,
            over: CancellationToken::new(),
        }))
    }

    /// For one more stream.
    pub(super) fn place(&self, side: Side) -> Place {
        Place(Arc::new(Hold {
            trunk: self.0.clone(),
            side,
            state: Mutex::new(HoldState::Free),
        }))
    }

    /// When the connection may be closed as far as its streams go. `None` while one holds it.
    pub(super) fn free_at(&self) -> Option<Instant> {
        let holds = self.0.holds();
        (holds.count == 0).then_some(holds.free_at)
    }

    /// The connection is not to be closed before `at`, whether a stream holds it or not.
    pub(super) fn stay_until(&self, at: Instant) {
        let mut holds = self.0.holds();
        holds.free_at = holds.free_at.max(at);
    }

    /// The connection is being closed.
    pub(super) fn end(&self) {
        self.0.over.cancel();
    }
}

impl Drop for Trunk {
    fn drop(&mut self) {
        self.end();
    }
}

/// A stream's place on its connection. Dropping it ends the hold, if there is one.
#[derive(Debug)]
pub(super) struct Place(Arc<Hold>);

impl Place {
    pub(super) fn hold(&self) {
        self.0.take();
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Which end of a stream this node has.
#[derive(Clone, Copy, Debug)]
pub(super) enum Side {
    Opener,
    Accepter,
}

/// Whether one stream holds its connection.
#[derive(Debug)]
struct Hold {
    trunk: Arc<Shared>,
    side: Side,
    state: Mutex<HoldState>,
}

#[derive(Debug, PartialEq)]
enum HoldState {
    Free,
    Held,
    /// The stream is gone.
    Over,
}

impl Hold {
    fn state(&self) -> MutexGuard<'_, HoldState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self) {
        let mut state = self.state();
        if *state == HoldState::Free {
            *state = HoldState::Held;
            self.trunk.holds().count += 1;
        }
    }

    fn end(&self) {
        let before = std::mem::replace(&mut *self.state(), HoldState::Over);
        if before != HoldState::Held {
            return;
        }
        let lingers = match self.side {
            Side::Opener => OPENER_LINGERS,
            Side::Accepter => ACCEPTER_LINGERS,
        };
        let mut holds = self.trunk.holds();
        holds.count -= 1;
        // Another stream may need longer, though it ended before.
        holds.free_at = holds.free_at.max(Instant::now() + lingers);
        if holds.count == 0 {
            drop(holds);
            self.trunk.freed.notify_one();
        }
    }
}

/// Somebody waits for a stream.
#[derive(Debug)]
pub(super) struct Wish {
    pub peer: PeerId,
    pub need: Need,
    pub reply: Reply,
}

type Reply = oneshot::Sender<Result<MemberStream, OpenError>>;

/// A wish for which there is a connection.
#[derive(Debug)]
pub(super) struct Opening {
    peer: PeerId,
    place: Place,
    reply: Reply,
}

impl Opening {
    /// Whoever waited may have stopped. The stream is then dropped, and ends.
    fn done(self, stream: Result<libp2p::Stream, OpenError>) {
        let Self { peer, place, reply } = self;
        let _ = reply.send(stream.map(|stream| MemberStream::new(peer, stream, place)));
    }
}

/// Somebody opened a stream, member or not.
#[derive(Debug)]
pub(super) struct Arrived {
    pub peer: PeerId,
    pub connection: ConnectionId,
    pub stream: libp2p::Stream,
}

#[derive(Default)]
pub(super) struct Behaviour {
    todo: VecDeque<ToSwarm<Arrived, Opening>>,
}

impl Behaviour {
    /// Opens a stream on `connection`. If that is gone, the wish is dropped.
    pub(super) fn open(&mut self, connection: ConnectionId, peer: PeerId, place: Place, to: Reply) {
        self.todo.push_back(ToSwarm::NotifyHandler {
            peer_id: peer,
            handler: NotifyHandler::One(connection),
            event: Opening {
                peer,
                place,
                reply: to,
            },
        });
    }
}

impl NetworkBehaviour for Behaviour {
    type ConnectionHandler = Handler;
    type ToSwarm = Arrived;

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<Handler, ConnectionDenied> {
        Ok(Handler::default())
    }

    fn handle_established_outbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> Result<Handler, ConnectionDenied> {
        Ok(Handler::default())
    }

    fn on_swarm_event(&mut self, _: FromSwarm) {}

    fn on_connection_handler_event(
        &mut self,
        peer: PeerId,
        connection: ConnectionId,
        stream: libp2p::Stream,
    ) {
        self.todo.push_back(ToSwarm::GenerateEvent(Arrived {
            peer,
            connection,
            stream,
        }));
    }

    fn poll(&mut self, _: &mut Context<'_>) -> Poll<ToSwarm<Arrived, Opening>> {
        // It gets something to do between two polls of the swarm, so there is nobody to wake.
        self.todo.pop_front().map_or(Poll::Pending, Poll::Ready)
    }
}

#[derive(Default)]
pub(super) struct Handler {
    openings: VecDeque<Opening>,
    arrived: VecDeque<libp2p::Stream>,
}

impl ConnectionHandler for Handler {
    type FromBehaviour = Opening;
    type ToBehaviour = libp2p::Stream;
    type InboundProtocol = ReadyUpgrade<StreamProtocol>;
    type OutboundProtocol = ReadyUpgrade<StreamProtocol>;
    type InboundOpenInfo = ();
    type OutboundOpenInfo = Opening;

    fn listen_protocol(&self) -> SubstreamProtocol<Self::InboundProtocol> {
        SubstreamProtocol::new(ReadyUpgrade::new(PROTOCOL), ())
    }

    fn on_behaviour_event(&mut self, opening: Opening) {
        self.openings.push_back(opening);
    }

    fn poll(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<ConnectionHandlerEvent<Self::OutboundProtocol, Opening, libp2p::Stream>> {
        if let Some(stream) = self.arrived.pop_front() {
            return Poll::Ready(ConnectionHandlerEvent::NotifyBehaviour(stream));
        }
        while let Some(opening) = self.openings.pop_front() {
            if !opening.reply.is_closed() {
                let protocol = SubstreamProtocol::new(ReadyUpgrade::new(PROTOCOL), opening)
                    .with_timeout(OPEN_WITHIN);
                return Poll::Ready(ConnectionHandlerEvent::OutboundSubstreamRequest { protocol });
            }
        }
        Poll::Pending
    }

    fn on_connection_event(
        &mut self,
        event: ConnectionEvent<Self::InboundProtocol, Self::OutboundProtocol, (), Opening>,
    ) {
        match event {
            ConnectionEvent::FullyNegotiatedInbound(FullyNegotiatedInbound {
                protocol: stream,
                ..
            }) => self.arrived.push_back(stream),
            ConnectionEvent::FullyNegotiatedOutbound(FullyNegotiatedOutbound {
                protocol: stream,
                info: opening,
            }) => opening.done(Ok(stream)),
            ConnectionEvent::DialUpgradeError(DialUpgradeError {
                info: opening,
                error,
            }) => opening.done(Err(why(error))),
            _ => {}
        }
    }
}

fn why(error: StreamUpgradeError<Infallible>) -> OpenError {
    match error {
        StreamUpgradeError::Timeout => OpenError::TimedOut,
        StreamUpgradeError::Apply(error) => match error {},
        StreamUpgradeError::NegotiationFailed | StreamUpgradeError::Io(_) => OpenError::Refused,
    }
}

/// The streams whose peers have yet to prove that they are members. Only for peers that are listed in
/// some network: those of strangers would take every place.
pub(super) struct Waiting<S>(Vec<Early<S>>);

struct Early<S> {
    peer: PeerId,
    connection: ConnectionId,
    until: Instant,
    stream: S,
}

impl<S> Default for Waiting<S> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<S> Waiting<S> {
    /// Drops the stream if there are too many.
    pub(super) fn add(&mut self, peer: PeerId, connection: ConnectionId, stream: S, now: Instant) {
        let of_peer = self.0.iter().filter(|early| early.peer == peer).count();
        if of_peer < MAX_WAITING_OF_PEER && self.0.len() < MAX_WAITING {
            self.0.push(Early {
                peer,
                connection,
                until: now + PROOF_WITHIN,
                stream,
            });
        }
    }

    /// The connection is gone, and its streams with it.
    pub(super) fn disconnected(&mut self, connection: ConnectionId) {
        self.0.retain(|early| early.connection != connection);
    }

    /// Takes out the streams of those that have become members, oldest first. Drops those that have
    /// waited too long.
    pub(super) fn proven(&mut self, now: Instant, is_member: impl Fn(&PeerId) -> bool) -> Vec<S> {
        let (proven, others) = std::mem::take(&mut self.0)
            .into_iter()
            .partition::<Vec<_>, _>(|early| is_member(&early.peer));
        self.0 = others;
        self.0.retain(|early| early.until > now);
        proven.into_iter().map(|early| early.stream).collect()
    }

    /// When to call [`Self::proven`] if nothing happens before.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.0.iter().map(|early| early.until).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn id(number: usize) -> ConnectionId {
        ConnectionId::new_unchecked(number)
    }

    #[test]
    fn early_streams_wait_for_their_own_peer() {
        let start = Instant::now();
        let mut waiting = Waiting::default();
        let [a, b] = [PeerId::random(), PeerId::random()];
        assert_eq!(waiting.deadline(), None);
        waiting.add(a, id(1), "a1", start);
        waiting.add(b, id(2), "b1", start + secs(1));
        waiting.add(a, id(3), "a2", start + secs(2));
        assert_eq!(waiting.deadline(), Some(start + secs(10)));
        assert!(waiting.proven(start + secs(3), |_| false).is_empty());
        let proven = waiting.proven(start + secs(3), |peer| *peer == a);
        assert_eq!(proven, ["a1", "a2"]);
        assert_eq!(waiting.deadline(), Some(start + secs(11)));
        // Ten seconds, not one more.
        assert!(waiting.proven(start + secs(11), |_| false).is_empty());
        assert!(waiting.proven(start + secs(11), |_| true).is_empty());
        assert_eq!(waiting.deadline(), None);
    }

    #[test]
    fn early_streams_are_few() {
        let now = Instant::now();
        let mut waiting = Waiting::default();
        let peers: Vec<_> = (0..9).map(|_| PeerId::random()).collect();
        for (number, peer) in peers.iter().enumerate() {
            for nth in 0..6 {
                waiting.add(*peer, id(number), (number, nth), now);
            }
        }
        // Four of each of the first eight.
        let expected = (0..8).flat_map(|number| (0..4).map(move |nth| (number, nth)));
        let expected: Vec<_> = expected.collect();
        // A connection that ends gives its places back.
        waiting.disconnected(id(0));
        waiting.add(peers[8], id(8), (8, 0), now);
        let proven = waiting.proven(now, |_| true);
        assert_eq!(proven[..28], expected[4..]);
        assert_eq!(proven[28..], [(8, 0)]);
    }

    /// Whether the node was told that the connection is free.
    fn is_told(freed: &Notify) -> bool {
        let told = std::pin::pin!(freed.notified());
        let mut cx = Context::from_waker(std::task::Waker::noop());
        told.poll(&mut cx).is_ready()
    }

    #[test]
    fn a_connection_is_free_some_time_after_its_last_hold() {
        let (freed, now) = (Arc::new(Notify::new()), Instant::now());
        let trunk = Trunk::new(id(1), freed.clone(), now);
        let [one, other, idle] = [(); 3].map(|()| trunk.place(Side::Opener));
        assert_eq!(trunk.free_at(), Some(now));
        one.hold();
        // Twice is once, whoever does it.
        one.hold();
        Holder(one.0.clone()).hold();
        Holder(other.0.clone()).hold();
        drop(idle);
        assert_eq!(trunk.free_at(), None);
        drop(one);
        assert_eq!(trunk.free_at(), None);
        assert!(!is_told(&freed));
        // After its stream it no longer holds anything.
        let late = Holder(other.0.clone());
        drop(other);
        let free_at = trunk.free_at().unwrap();
        assert!(free_at >= now + secs(1) && free_at <= Instant::now() + secs(1));
        assert!(is_told(&freed));
        late.hold();
        assert_eq!(trunk.free_at(), Some(free_at));
    }

    #[test]
    fn of_two_streams_the_one_that_needs_longer_counts() {
        for accepted_ends_first in [true, false] {
            let now = Instant::now();
            let trunk = Trunk::new(id(1), Arc::default(), now);
            let [opened, accepted] = [Side::Opener, Side::Accepter].map(|side| trunk.place(side));
            opened.hold();
            accepted.hold();
            let (first, last) = match accepted_ends_first {
                true => (accepted, opened),
                false => (opened, accepted),
            };
            drop(first);
            assert_eq!(trunk.free_at(), None);
            drop(last);
            let free_at = trunk.free_at().unwrap();
            assert!(free_at >= now + secs(30) && free_at <= Instant::now() + secs(30));
        }
    }
}
