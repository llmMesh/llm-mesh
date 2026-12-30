//! What the app core and the proxy tell each other. Only metadata about a request is ever
//! in here, nothing of a prompt or an answer.

use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use mesh_net::PeerId;
use mesh_net::wire::PeerStatus;
use tokio::sync::watch;

use super::socket::Io;
use crate::engines::{Address, EngineId, Key, Kind, Listed};

/// An engine that answers for this machine.
#[derive(Clone, Debug, PartialEq)]
pub struct ServedEngine {
    pub id: EngineId,
    pub address: Address,
    /// It goes to this engine and nowhere else.
    pub key: Option<Key>,
    pub kind: Kind,
    /// All that it lists, loaded or not.
    pub models: Vec<Listed>,
}

/// The engines of this machine as they are now, in the order in which they are asked. The core
/// writes it, always the whole of it, and the proxy reads it for each request; clones share it.
#[derive(Clone, Default)]
pub struct ServingCell(Arc<Mutex<Arc<[ServedEngine]>>>);

impl ServingCell {
    pub fn set(&self, engines: Vec<ServedEngine>) {
        *self.lock() = engines.into();
    }

    pub fn get(&self) -> Arc<[ServedEngine]> {
        self.lock().clone()
    }

    /// The value is replaced whole, so it is sound even if a holder of the lock panicked.
    fn lock(&self) -> MutexGuard<'_, Arc<[ServedEngine]>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What members are told of this machine, and what is refused to them: nothing is generated for
/// them while it says that this machine does not share. The core writes it; clones share it.
#[derive(Clone)]
pub struct OwnStatus(Arc<OwnStatusInner>);

struct OwnStatusInner {
    state: Mutex<StatusAndLeaving>,
    /// What members are told: the status, without sharing or models while leaving.
    told: watch::Sender<PeerStatus>,
    /// The user's switch alone, which withdraws waiting requests as it always did.
    switch: watch::Sender<bool>,
}

struct StatusAndLeaving {
    status: PeerStatus,
    leaving: bool,
}

impl OwnStatus {
    pub fn new(status: PeerStatus) -> Self {
        let switch = status.sharing;
        Self(Arc::new(OwnStatusInner {
            state: Mutex::new(StatusAndLeaving { status: status.clone(), leaving: false }),
            told: watch::Sender::new(status),
            switch: watch::Sender::new(switch),
        }))
    }

    pub fn set(&self, status: PeerStatus) {
        let mut state = self.lock();
        let switch = status.sharing;
        state.status = status;
        self.tell(&state);
        self.0.switch.send_if_modified(|known| {
            let changed = *known != switch;
            *known = switch;
            changed
        });
    }

    /// Whether this machine is leaving for an update. What members are told is that it does not
    /// share while it is, and no models; the user's switch is another thing.
    pub fn is_leaving(&self) -> bool {
        self.lock().leaving
    }

    /// Leaves for an update, or stops. Members are told at once, and what was set last comes back.
    pub fn set_leaving(&self, leaving: bool) {
        let mut state = self.lock();
        if state.leaving == leaving {
            return;
        }
        state.leaving = leaving;
        self.tell(&state);
    }

    pub fn is_sharing(&self) -> bool {
        self.lock().status.sharing
    }

    /// Returns once this machine does not share. Only the user's switch: leaving for an update
    /// does not withdraw a request that waits.
    pub async fn not_sharing(&self) {
        // It cannot fail, for the other end is here.
        let _ = self.0.switch.subscribe().wait_for(|sharing| !*sharing).await;
    }

    /// For whoever wants each change. The first is the status as it is.
    pub fn watch(&self) -> watch::Receiver<PeerStatus> {
        self.0.told.subscribe()
    }

    /// Sends what members are told, if it changed. Called with `state` locked.
    fn tell(&self, state: &StatusAndLeaving) {
        let mut told = state.status.clone();
        if state.leaving {
            told.sharing = false;
            told.models.clear();
        }
        self.0.told.send_if_modified(|known| {
            let changed = *known != told;
            *known = told;
            changed
        });
    }

    fn lock(&self) -> MutexGuard<'_, StatusAndLeaving> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Whether requests may leave this machine for a member when it has the model and is busy. Not until
/// it is said. The core writes it, the proxy reads it for each request; clones share it.
#[derive(Clone, Default)]
pub struct MayLeave(Arc<AtomicBool>);

impl MayLeave {
    pub fn set(&self, may_leave: bool) {
        self.0.store(may_leave, Ordering::Relaxed);
    }

    pub fn get(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// A machine that has proved to be in a network with this one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Member {
    pub peer: PeerId,
    /// It can be reached without a relay, and so be asked.
    pub direct: bool,
    /// How long a message takes there and back, once that has been measured.
    pub rtt: Option<Duration>,
}

/// The members there are now, each once. The core writes it, the proxy reads it for each request
/// and follows it to hear their statuses; clones share it.
#[derive(Clone, Default)]
pub struct MembersCell(watch::Sender<Vec<Member>>);

impl MembersCell {
    pub fn set(&self, members: Vec<Member>) {
        self.0.send_if_modified(|known| {
            let changed = *known != members;
            *known = members;
            changed
        });
    }

    pub fn get(&self) -> Vec<Member> {
        self.0.borrow().clone()
    }

    /// For whoever wants each change.
    pub fn watch(&self) -> watch::Receiver<Vec<Member>> {
        self.0.subscribe()
    }
}

/// What is heard of a member. `at` is when it came.
#[derive(Clone, Debug, PartialEq)]
pub enum PeerNews {
    Status { peer: PeerId, status: PeerStatus, at: Instant },
    /// The stream its statuses came on, or were to come on, has ended. If it is still a member,
    /// another is opened.
    Silent { peer: PeerId },
}

/// Must return at once: it is called by the thread that passes on every answer.
pub type NewsSink = Arc<dyn Fn(PeerNews) + Send + Sync>;

/// The networks as the proxy sees them. The app's is the running node; tests use pipes.
pub trait Peers: Send + Sync {
    /// Opens a stream to a member. `direct`: a relayed connection will not do. That is asked for a
    /// request; a member's status may come over a relay.
    ///
    /// Three things are up to whoever implements this:
    /// - It ends within some seconds, for nobody else limits it.
    /// - A stream opened with `direct` keeps its connection from the moment it is open until it is
    ///   dropped, as [`PeerStream::hold`] does at the other end: a better connection that comes up
    ///   must not cut off an answer.
    /// - If it fails because a connection was just being replaced by another, it is tried once more.
    ///   The proxy does not try again: to it, a member that is not reached is one that has failed.
    fn open(
        &self,
        peer: PeerId,
        direct: bool,
    ) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>>;
}

/// There is no stream to the member, whatever the reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotReached;

/// A stream that a member has opened, for one request.
pub struct PeerStream {
    /// Has proved to be a member.
    pub peer: PeerId,
    pub io: Box<dyn Io>,
    /// Has the stream's connection stay when a better one comes up, until the stream is dropped.
    pub hold: Box<dyn FnOnce() + Send>,
}

/// What ties the proxy to a running node.
pub struct PeersLink {
    pub peers: Arc<dyn Peers>,
    pub incoming: BoxStream<'static, PeerStream>,
}

pub type RequestId = u64;

/// Something that happened to a generation request. `at` is when it happened, which can be
/// well before the core gets to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: RequestId,
    pub at: Instant,
    pub kind: EventKind,
}

/// Whose request it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    /// A program on this machine.
    You,
    Member(PeerId),
}

/// Who answers a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Server {
    /// This engine of this machine.
    Here(EngineId),
    Member(PeerId),
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    /// It waits for its turn, or for the member that is to answer it, whose line nobody here can
    /// see. `model`: the name served, at most 80 characters.
    Queued { model: String, asker: Asker, server: Server },
    /// A stream to the member that it is with is open: that one can have read it from now on. Like
    /// `Moved` it comes only between Queued and Started.
    Reached,
    /// It has gone on to another machine, or back to one that it was with before.
    Moved { server: Server },
    /// Its turn came: it is with the engine. If a member answers: its answer has begun.
    Started,
    /// Output events seen so far in a streamed answer. At most twice a second.
    Progress { tokens: u32 },
    /// Last event of a request that was Queued. It can come without Started: the client left, this
    /// machine stopped sharing while a member's request waited, no member that was to answer it did,
    /// or it came home from them, and too many were waiting here or a page may not say what it says.
    Ended { outcome: Outcome, figures: Option<Figures> },
    /// A request refused before it could wait. Its only event. `model`: as asked, if one was;
    /// the name served, if only the queue was full. At most 80 characters. A member asks for one in
    /// the head of its request, too.
    Refused { model: Option<String>, status: u16, asker: Asker },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Done,
    Cancelled,
    Refused { status: u16 },
    Failed { status: u16 },
    CutOff,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    pub tokens: u32,
    /// From the engine's own count; false when the proxy counted events.
    pub exact: bool,
    pub per_sec: Option<f32>,
    /// Time the engine spent producing them (`timings.predicted_ms`), when it said so.
    pub generation: Option<Duration>,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PortProblem {
    InUse,
    NotAllowed,
    Other,
}

impl PortProblem {
    pub fn of(error: &std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::AddrInUse => Self::InUse,
            ErrorKind::PermissionDenied => Self::NotAllowed,
            _ => Self::Other,
        }
    }
}

/// A listener that is open and not yet serving. Call it to serve on it from now on, in
/// place of the one before; drop it to close it unused.
pub type Opened = Box<dyn FnOnce() + Send>;

/// Why the wide listener could not be opened, and whether 127.0.0.1 is still listening.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LanOpenFailure {
    pub lan: PortProblem,
    /// `Some` when the narrow listener could not be put back.
    pub loopback: Option<PortProblem>,
}

/// The core's view of the endpoint. The app's is the proxy; tests use a fake.
pub trait Endpoint: Send + Sync {
    /// Opens 127.0.0.1:`port`. Returns at once.
    fn open(&self, port: u16) -> Result<Opened, PortProblem>;
    /// Opens 0.0.0.0:`port` as well. Returns once it listens, or once all is as before.
    #[allow(dead_code)] // the core opens the LAN once it has the switch and a key
    fn open_lan(&self, port: u16) -> Result<(), LanOpenFailure>;
    /// Closes 0.0.0.0, if it is open. An error says that 127.0.0.1 could not be put back.
    #[allow(dead_code)] // the core closes the LAN once it has the switch and a key
    fn close_lan(&self) -> Result<(), PortProblem>;
    /// Stops serving and drops what is in flight. Returns when the proxy has ended.
    fn stop(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(id: u32) -> ServedEngine {
        let (id, address, key) = (EngineId(id), Address::here(5123), Key::new("filler"));
        ServedEngine { id, address, key, kind: Kind::Other, models: Vec::new() }
    }

    #[test]
    fn port_problems_are_told_apart() {
        let of = |kind: ErrorKind| PortProblem::of(&kind.into());
        assert_eq!(of(ErrorKind::AddrInUse), PortProblem::InUse);
        assert_eq!(of(ErrorKind::PermissionDenied), PortProblem::NotAllowed);
        assert_eq!(of(ErrorKind::AddrNotAvailable), PortProblem::Other);
    }

    #[test]
    fn the_cell_starts_with_nothing_and_keeps_what_is_set() {
        let core = ServingCell::default();
        let proxy = core.clone();
        assert_eq!(*proxy.get(), []);
        let two = [engine(1), engine(2)];
        core.set(two.to_vec());
        let held = proxy.get();
        assert_eq!(*proxy.get(), two);
        core.set(two[1..].to_vec());
        assert_eq!(*proxy.get(), two[1..]);
        assert_eq!(*held, two, "a request goes on with what it has read");
    }

    #[test]
    fn whoever_follows_the_members_is_told_of_changes_only() {
        let core = MembersCell::default();
        let proxy = core.clone();
        let mut changes = proxy.watch();
        assert!(proxy.get().is_empty());
        let peer = PeerId::from_bytes(&[0, 1, 1]).unwrap();
        let anna = Member { peer, direct: false, rtt: None };
        core.set(vec![anna]);
        assert_eq!(proxy.get(), [anna]);
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        core.set(vec![anna]);
        assert!(!changes.has_changed().unwrap());
    }

    #[test]
    fn a_poisoned_cell_still_works() {
        let cell = ServingCell::default();
        let held = cell.clone();
        std::thread::spawn(move || {
            let _guard = held.0.lock().unwrap();
            // Unwinds without the panic hook, so the test output stays clean.
            std::panic::resume_unwind(Box::new(()));
        })
        .join()
        .unwrap_err();
        assert!(cell.0.is_poisoned());
        assert_eq!(*cell.get(), []);
        cell.set(vec![engine(1)]);
        assert_eq!(*cell.get(), [engine(1)]);
    }
}
