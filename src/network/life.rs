//! The node's life: it runs while there is a network, and is tied to the proxy for as long.
//! Starting and stopping it can take seconds, so that is done on a thread of its own, `network`.

use std::collections::HashSet;
use std::fs::TryLockError;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::BoxFuture;
use futures::stream::{BoxStream, StreamExt, unfold};
use mesh_net::{
    Friend, Handle, Identity, IdentityOrigin, Incoming, InviteCode, KnownRelay, MemberStream,
    Memory, Need, NetworkId, OpenError, Options, PeerId, Ports, StartError, Status, Streams, Way,
};
use tokio::time::{sleep, timeout};

use super::friends::{Friends, Owed, SAVED_WITHIN};
use crate::file_lock::FileLock;
use crate::proxy::{Io, NotReached, PeerStream, Peers, PeersLink, Proxy};

/// Whoever has it locked runs the node of the settings folder that it is in. It stays there.
const LOCK_FILE: &str = "network.lock";
/// How long an order may wait while the thread waits for the node's next status.
const ORDERS_WAIT: Duration = Duration::from_millis(100);
/// How long the end of the app may wait for the end of the node.
const STOP_WITHIN: Duration = Duration::from_secs(5);
/// How long opening a stream to a member may take, a second try included.
const OPEN_WITHIN: Duration = Duration::from_secs(5);
/// How long before that second try. The node may be about to hear that a connection is gone.
const TRY_AGAIN_AFTER: Duration = Duration::from_millis(100);

/// What happens to the node. Each `Started` is followed by one `Stopped` or `Failed`, and between
/// the two come its statuses and its ways. A start that fails has a `Failed` only.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeNews {
    Started { peer: PeerId },
    /// Later than the one before. Not every one there was: only the newest counts.
    Status(Arc<Status>),
    /// Where this machine is from now on, for an invitation. Before the first there is `None`.
    Way(Option<Way>),
    Stopped,
    /// There is no node, and none is started until [`NodeControl::run`] is called again.
    Failed(NodeProblem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeProblem {
    /// Another copy of this app runs the node of this settings folder.
    InUse,
    /// There is no identity to be had in the settings folder, or no telling whether it is in use.
    Identity,
    /// It cannot listen, or have a thread, or the one before it has yet to end.
    Start,
    /// It ended by itself.
    Ended,
}

/// Is told what happens, on the network thread. It holds up what comes next until it returns, and
/// must not call [`NodeControl::stop`], which waits for that thread.
pub type NodeSink = Arc<dyn Fn(NodeNews) + Send + Sync>;

/// Starts a node. The app's is [`on_public_net`]; tests have theirs on a network of their own.
pub type StartNode = Box<dyn Fn(Identity, StartWith) -> Result<Handle, StartError> + Send>;

/// What a node is started with beside its identity.
pub struct StartWith {
    /// Whether to ask the router for a port.
    pub port_mapping: bool,
    /// Those of the last run, where friends may look for it.
    pub ports: Ports,
    /// The same.
    pub relay: Option<KnownRelay>,
}

/// Starts a node on the public network.
pub fn on_public_net(identity: Identity, with: StartWith) -> Result<Handle, StartError> {
    let mut options = Options::new(identity);
    options.port_mapping = with.port_mapping;
    options.ports = with.ports;
    options.relay = with.relay;
    mesh_net::start(options)
}

/// A network that the node is to be in.
#[derive(Clone)]
pub struct Membership {
    pub code: InviteCode,
    /// Who has invited this machine, and where that one is, if the invitation has said so.
    pub inviter: Option<Way>,
}

impl From<InviteCode> for Membership {
    fn from(code: InviteCode) -> Self {
        Self { code, inviter: None }
    }
}

/// The core's view of the node. The app's is [`node_control`]; tests use a fake.
pub trait NodeControl: Send + Sync {
    /// Has the node be in these networks and no others: starts it, has it join and leave, or stops
    /// it if there are none. Another `port_mapping` than before starts it anew. Does nothing if all
    /// is as it should be, and tries again if the node has failed.
    ///
    /// Returns at once. Of several calls that come while the network thread is busy only the last
    /// one counts.
    fn run(&self, networks: Vec<Membership>, port_mapping: bool);

    /// For the end of the app: ends the node. Members are not told, for it is still one of them;
    /// but those of a network that the last `run` left are. Waits for that, for 5 s at most; says
    /// whether it ended in time. After it `run` does nothing.
    fn stop(&self) -> bool;
}

/// Runs the node of the settings folder `dir`, and links it to `proxy` while it runs. Dropping what
/// this returns does the same as [`NodeControl::stop`].
pub fn node_control(
    dir: PathBuf,
    start: StartNode,
    proxy: Proxy,
    news: NodeSink,
) -> impl NodeControl {
    Control::new(Surroundings {
        dir,
        start,
        link: Box::new(move |link| proxy.link(link)),
        news,
        saved_within: SAVED_WITHIN,
    })
}

/// What the network thread works with.
struct Surroundings {
    dir: PathBuf,
    start: StartNode,
    link: Box<dyn Fn(Option<PeersLink>) + Send>,
    news: NodeSink,
    /// How long the last save of the friends may hold up what comes next.
    saved_within: Duration,
}

impl Surroundings {
    fn begin(self) -> Life {
        Life { surroundings: self, node: None, late: None, friends: None, owed: None }
    }
}

struct Control {
    shared: Arc<Shared>,
    /// Where to say that there is no thread, if there is none.
    without_thread: Option<NodeSink>,
}

/// Between the thread and those who give it orders.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// The newest that the thread has yet to follow.
    order: Option<Order>,
    /// Set once the app ends: until when that may wait.
    stop_by: Option<Instant>,
    /// The thread is over.
    ended: bool,
    /// The thread ended leaving nothing behind that still holds the settings folder.
    well: bool,
}

/// What `run` was called with.
struct Order {
    networks: Vec<Membership>,
    port_mapping: bool,
}

impl Shared {
    /// Whole at every moment, whoever panicked while holding it.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Tells whoever waits that the thread is over, however that came about.
struct EndOfThread(Arc<Shared>);

impl Drop for EndOfThread {
    fn drop(&mut self) {
        self.0.lock().ended = true;
        self.0.changed.notify_all();
    }
}

impl Control {
    fn new(surroundings: Surroundings) -> Self {
        let shared = Arc::<Shared>::default();
        let news = surroundings.news.clone();
        let end = EndOfThread(shared.clone());
        let spawned = thread::Builder::new().name("network".into()).spawn(move || {
            // Dropped last, after everything that the thread works with.
            let end = end;
            surroundings.begin().live(&end.0);
        });
        if spawned.is_err() {
            shared.lock().well = true;
        }
        let without_thread = spawned
            .inspect_err(|e| eprintln!("network: cannot start the thread: {e}"))
            .is_err()
            .then_some(news);
        Self { shared, without_thread }
    }
}

impl NodeControl for Control {
    fn run(&self, networks: Vec<Membership>, port_mapping: bool) {
        if let Some(news) = &self.without_thread {
            if !networks.is_empty() {
                news(NodeNews::Failed(NodeProblem::Start));
            }
            return;
        }
        self.shared.lock().order = Some(Order { networks, port_mapping });
        self.shared.changed.notify_all();
    }

    fn stop(&self) -> bool {
        let mut state = self.shared.lock();
        // A second call has only what is left of the first one's time.
        let by = *state.stop_by.get_or_insert_with(|| Instant::now() + STOP_WITHIN);
        self.shared.changed.notify_all();
        let left = by.saturating_duration_since(Instant::now());
        // A thread that takes longer is left behind.
        let (state, _) = self
            .shared
            .changed
            .wait_timeout_while(state, left, |state| !state.ended)
            .unwrap_or_else(PoisonError::into_inner);
        state.ended && state.well
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// The settings folder is this program's alone while what this returns is there. Creates it if it
/// is missing.
fn lock_folder(dir: &Path) -> Result<FileLock, NodeProblem> {
    let path = dir.join(LOCK_FILE);
    FileLock::take(&path).map_err(|e| match e {
        TryLockError::WouldBlock => NodeProblem::InUse,
        TryLockError::Error(e) => {
            eprintln!("network: cannot use {}: {e}", path.display());
            NodeProblem::Identity
        }
    })
}

/// A node that was started and has not been ended.
struct Node {
    handle: Handle,
    networks: HashSet<NetworkId>,
    port_mapping: bool,
    /// The revision of the last status that was passed on.
    told: u64,
    /// The way that was passed on last.
    way: Option<Way>,
}

impl Node {
    /// Leaves these networks, whose members are told, and ends. Returns what it remembered last, and what
    /// is left of it if it does not end in time. That one keeps `lock`.
    fn end(self, leaving: &[NetworkId], lock: Arc<FileLock>) -> (Arc<Memory>, Option<Late>) {
        let Self { handle, .. } = self;
        for id in leaving {
            handle.leave(*id);
        }
        let late = Late {
            streams: handle.streams(),
            me: handle.status().node.peer_id,
            lock: Some(lock),
        };
        // It gives up on a node that hangs, without saying so.
        let memory = handle.shutdown();
        if late.is_over() {
            return (memory, None);
        }
        eprintln!("network: the node does not end, and keeps the settings folder until it does");
        (memory, Some(late))
    }
}

/// A node that was to end. While it is not over the folder stays locked, for good if this is
/// dropped before: another node must not use the identity beside it.
struct Late {
    streams: Streams,
    me: PeerId,
    lock: Option<Arc<FileLock>>,
}

impl Late {
    /// Only a node that is over says at once that it is.
    fn is_over(&self) -> bool {
        let answer = self.streams.open(self.me, Need::Any).now_or_never();
        matches!(answer, Some(Err(OpenError::Stopped)))
    }
}

impl Drop for Late {
    fn drop(&mut self) {
        if !self.is_over() {
            std::mem::forget(self.lock.take());
        }
    }
}

fn ids_of(networks: &[Membership]) -> HashSet<NetworkId> {
    networks.iter().map(|network| network.code.network_id()).collect()
}

/// Joins with the friends from an earlier run. The inviter is one more, but `friends` has it only once
/// it has proven itself.
fn join(handle: &Handle, network: Membership, friends: &Friends) {
    let Membership { code, inviter } = network;
    let mut known = friends.of(&code.network_id());
    known.extend(inviter.map(Friend::from));
    handle.join(code, known);
}

/// What the network thread does.
struct Life {
    surroundings: Surroundings,
    node: Option<Node>,
    /// The one before, if it did not end in time.
    late: Option<Late>,
    /// While it is there the folder is locked. It is there for as long as there is one of the two above,
    /// or something is being written. Dropped after them.
    friends: Option<Friends>,
    /// What the file with the friends does not say yet, after they were let go.
    owed: Option<Owed>,
}

impl Life {
    /// Returns when the app ends. A panic is the end of the node, but not of the thread: the next
    /// order starts another.
    fn live(mut self, shared: &Shared) {
        while catch_unwind(AssertUnwindSafe(|| self.follow_orders(shared))).is_err() {
            // The same again must not get out either: nobody would unlink the node then.
            let failed = catch_unwind(AssertUnwindSafe(|| self.failed()));
            if failed.is_err() {
                eprintln!("network: cannot say that the node has failed");
            }
        }
    }

    fn follow_orders(&mut self, shared: &Shared) {
        loop {
            let mut state = shared.lock();
            if self.node.is_none() {
                let is_idle = |state: &mut State| state.order.is_none() && state.stop_by.is_none();
                state = if self.only_writes() {
                    let waited = shared.changed.wait_timeout_while(state, ORDERS_WAIT, is_idle);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                } else {
                    let waited = shared.changed.wait_while(state, is_idle);
                    waited.unwrap_or_else(PoisonError::into_inner)
                };
            }
            let (order, stops) = (state.order.take(), state.stop_by.is_some());
            drop(state);
            if stops {
                // What the last order leaves is left all the same: its members are to be told.
                let ids = order.map(|order| ids_of(&order.networks));
                let left = ids.as_ref().map(|ids| self.left_by(ids)).unwrap_or_default();
                // What could not be written has one more chance, but not over what another copy has
                // written since.
                self.owed.take_if(|owed| owed.is_out_of_date());
                if let Some(ids) = ids.or(self.owed.as_ref().map(|owed| owed.networks.clone())) {
                    self.keep_only(&ids);
                }
                self.stop(&left);
                self.late.take_if(|late| late.is_over());
                shared.lock().well = self.late.is_none();
                return;
            }
            if let Some(order) = order {
                self.follow(order);
            }
            self.watch();
        }
    }

    fn follow(&mut self, order: Order) {
        // Whoever gave the order did not know yet.
        if self.node.as_ref().is_some_and(|node| node.handle.has_ended()) {
            self.failed();
        }
        self.late.take_if(|late| late.is_over());
        let Order { networks, port_mapping } = order;
        let ids = ids_of(&networks);
        let left = self.left_by(&ids);
        if networks.is_empty() {
            self.keep_only(&ids);
            return self.stop(&left);
        }
        if let (Some(node), Some(friends)) = (&mut self.node, &mut self.friends) {
            friends.keep_only(&ids, Instant::now());
            if node.port_mapping == port_mapping {
                for id in left {
                    node.handle.leave(id);
                }
                for network in networks {
                    if !node.networks.contains(&network.code.network_id()) {
                        join(&node.handle, network, friends);
                    }
                }
                node.networks = ids;
                return;
            }
            // The folder stays locked for the next one.
            self.end_node(&left, false);
            self.tell(NodeNews::Stopped);
        }
        self.start(networks, ids, port_mapping);
    }

    /// Has the file with the friends say nothing of any other network than `ids`, also while no node
    /// runs. If another copy of this app has the folder, it is that one's file.
    fn keep_only(&mut self, ids: &HashSet<NetworkId>) {
        let is_there = self.friends.is_some() || Friends::are_in(&self.surroundings.dir);
        if is_there || self.owed.is_some() {
            self.open_friends(ids).ok();
        }
    }

    /// The same, and has the folder locked from then on.
    fn open_friends(&mut self, ids: &HashSet<NetworkId>) -> Result<(), NodeProblem> {
        let now = Instant::now();
        if let Some(friends) = &mut self.friends {
            friends.keep_only(ids, now);
            return Ok(());
        }
        // Whatever comes of the lock.
        if let Some(owed) = &mut self.owed {
            owed.networks.clone_from(ids);
        }
        let Surroundings { dir, saved_within, .. } = &self.surroundings;
        let lock = lock_folder(dir)?;
        let friends = Friends::open(dir, lock, ids, self.owed.take(), *saved_within, now);
        self.friends = Some(friends);
        Ok(())
    }

    /// The networks of the node that are not among `ids`.
    fn left_by(&self, ids: &HashSet<NetworkId>) -> Vec<NetworkId> {
        let networks = self.node.iter().flat_map(|node| &node.networks);
        networks.filter(|id| !ids.contains(id)).copied().collect()
    }

    fn start(&mut self, networks: Vec<Membership>, ids: HashSet<NetworkId>, port_mapping: bool) {
        let handle = match self.started(&ids, port_mapping) {
            Ok(handle) => handle,
            Err(problem) => {
                self.release();
                return self.tell(NodeNews::Failed(problem));
            }
        };
        // At once: to a friend that finds this machine without the network it is no member any more. One
        // that is there twice is joined once.
        for network in networks {
            let friends = self.friends.as_ref().expect("the node was started with them");
            join(&handle, network, friends);
        }
        let status = handle.status();
        let link = PeersLink {
            peers: Arc::new(NodePeers(handle.streams())),
            incoming: incoming(handle.take_incoming().expect("nobody else had the handle")),
        };
        let told = status.revision;
        // From here on whatever goes wrong ends it in the order that is right.
        self.node = Some(Node { handle, networks: ids, port_mapping, told, way: None });
        (self.surroundings.link)(Some(link));
        self.tell(NodeNews::Started { peer: status.node.peer_id });
        self.tell(NodeNews::Status(status));
    }

    /// Starts a node, which is in no network yet, for the networks `ids`. First the folder is locked, so
    /// that two copies of this app never use its identity at once.
    fn started(
        &mut self,
        ids: &HashSet<NetworkId>,
        port_mapping: bool,
    ) -> Result<Handle, NodeProblem> {
        self.open_friends(ids)?;
        // It has the folder locked, which must not be taken for another copy of this app.
        if self.late.is_some() {
            return Err(NodeProblem::Start);
        }
        let Surroundings { dir, start, .. } = &self.surroundings;
        let (identity, origin) = Identity::load_or_create(dir).map_err(|e| {
            eprintln!("network: {e}");
            NodeProblem::Identity
        })?;
        if origin == IdentityOrigin::Replaced {
            eprintln!("network: the identity file held no key; this machine has a new identity");
        }
        let kept = self.friends.as_ref().map(Friends::kept);
        let (ports, relay) = kept.map(|kept| (kept.ports, kept.relay.clone())).unwrap_or_default();
        let with = StartWith { port_mapping, ports, relay };
        start(identity, with).map_err(|e| {
            eprintln!("network: the node does not start: {e}");
            NodeProblem::Start
        })
    }

    /// Passes on the node's next status, if there is one soon, and its way if that is another one. Has
    /// the file keep what it remembers.
    fn watch(&mut self) {
        let Some(node) = &mut self.node else {
            if self.only_writes() && !self.friends.as_mut().is_some_and(Friends::is_writing) {
                // One that is slow and fails as well would else be tried again for ever.
                if self.friends.as_ref().is_some_and(Friends::has_failed) {
                    self.let_go();
                } else {
                    self.release();
                }
            }
            return;
        };
        let status = node.handle.next(node.told, ORDERS_WAIT);
        if status.is_none() && node.handle.has_ended() {
            return self.failed();
        }
        if let Some(friends) = &mut self.friends {
            let now = Instant::now();
            friends.take_in(&node.handle.memory(), now);
            friends.save_if_due(now);
        }
        if let Some(status) = status {
            node.told = status.revision;
            // A new one comes with a status.
            let way = node.handle.way();
            if way != node.way {
                node.way.clone_from(&way);
                self.tell(NodeNews::Way(way));
            }
            self.tell(NodeNews::Status(status));
        }
    }

    /// Ends the node as it was asked to, if there is one, and gives the folder free. It leaves the
    /// networks `leaving`.
    fn stop(&mut self, leaving: &[NetworkId]) {
        let has_run = self.node.is_some();
        self.end_node(leaving, true);
        self.release();
        if has_run {
            self.tell(NodeNews::Stopped);
        }
    }

    /// The node has ended by itself, or cannot go on.
    fn failed(&mut self) {
        self.end_node(&[], false);
        self.release();
        self.tell(NodeNews::Failed(NodeProblem::Ended));
    }

    /// Unlinks it before anything else, so that no request goes to a node that is ending. A request
    /// that is under way keeps what it asks members through, which does not keep the node. `is_wanted` if
    /// no other is to take its place.
    fn end_node(&mut self, leaving: &[NetworkId], is_wanted: bool) {
        if let (Some(node), Some(friends)) = (self.node.take(), &mut self.friends) {
            (self.surroundings.link)(None);
            friends.save_first(Instant::now());
            let is_clean = is_wanted && !node.handle.has_ended();
            let (memory, late) = node.end(leaving, friends.lock());
            friends.node_ended(&memory, is_clean && late.is_none(), Instant::now());
            self.late = late;
        }
    }

    /// Has the file with the friends written, and gives the folder free if no node is left in it. If the
    /// disk takes too long that comes once it is done, and if the node does, with a later order.
    fn release(&mut self) {
        let Some(friends) = &mut self.friends else { return };
        if friends.finish() && self.late.is_none() {
            self.let_go();
        }
    }

    fn let_go(&mut self) {
        self.owed = self.friends.take().and_then(Friends::let_go);
    }

    /// No node is left, and the folder is only locked for what is being written.
    fn only_writes(&self) -> bool {
        self.friends.is_some() && self.node.is_none() && self.late.is_none()
    }

    fn tell(&self, news: NodeNews) {
        (self.surroundings.news)(news);
    }
}

/// The members of a node's networks, for the proxy.
struct NodePeers(Streams);

impl Peers for NodePeers {
    fn open(
        &self,
        peer: PeerId,
        direct: bool,
    ) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>> {
        let streams = self.0.clone();
        // A stream that needs a direct connection holds it from the start.
        let need = if direct { Need::Direct } else { Need::Any };
        async move {
            let stream = opened(|| streams.open(peer, need)).await?;
            Ok(Box::new(stream) as Box<dyn Io>)
        }
        .boxed()
    }
}

/// What `open` gives, which is tried once more if the connection it was to use was just replaced.
async fn opened<T, F>(open: impl Fn() -> F) -> Result<T, NotReached>
where
    F: Future<Output = Result<T, OpenError>>,
{
    let tries = async {
        match open().await {
            // This end closed the connection, or the other one did. Over QUIC the latter shows on
            // the stream before it does on the connection, and is then called a refusal.
            Err(OpenError::NotConnected | OpenError::Refused) => {
                sleep(TRY_AGAIN_AFTER).await;
                open().await
            }
            tried => tried,
        }
    };
    timeout(OPEN_WITHIN, tries).await.ok().and_then(Result::ok).ok_or(NotReached)
}

/// The streams that members open, for the proxy. Ends with the node.
fn incoming(incoming: Incoming) -> BoxStream<'static, PeerStream> {
    unfold(incoming, |mut incoming| async {
        let stream = incoming.next().await?;
        Some((peer_stream(stream), incoming))
    })
    .boxed()
}

fn peer_stream(stream: MemberStream) -> PeerStream {
    let holder = stream.holder();
    PeerStream {
        peer: stream.peer(),
        io: Box::new(stream),
        hold: Box::new(move || holder.hold()),
    }
}

#[cfg(test)]
mod tests;
