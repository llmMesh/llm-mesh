//! What the rest of the program holds of a running node.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{Sender, UnboundedSender, channel};

use super::streams::{Incoming, MAX_UNTAKEN, MemberStream, Streams, Wish};
use crate::keys::NetworkKeys;
use crate::status::Step;
use crate::{Friend, InviteCode, Memory, NetworkId, Status, Way};

/// [`Handle::shutdown`] returns within this, whatever the thread does.
const SHUTDOWN: Duration = Duration::from_secs(5);

/// Kept for `Handle::take_steps`, which not everyone calls, and not every build has.
const MOST_STEPS: usize = 256;

/// A running node. Dropping it shuts the node down.
#[derive(Debug)]
pub struct Handle {
    pub(super) shared: Arc<Shared>,
    pub(super) commands: UnboundedSender<Command>,
    pub(super) thread: Option<JoinHandle<()>>,
}

#[derive(Debug)]
pub(super) enum Command {
    Stop,
    Join(NetworkKeys, Vec<Friend>),
    Leave(NetworkId),
    Open(Wish),
    #[cfg(any(test, feature = "test-net"))]
    Panic,
    /// Until the other end is dropped.
    #[cfg(any(test, feature = "test-net"))]
    Freeze(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>),
    #[cfg(test)]
    Raw(super::tests::Raw),
}

impl Handle {
    pub fn status(&self) -> Arc<Status> {
        self.shared.status()
    }

    /// What to start the next run with: [`Options::ports`](super::Options::ports) and
    /// [`Options::relay`](super::Options::relay), and for each network that is joined whom to give to
    /// [`Self::join`]. A change of it is one of the status too. The last one there is comes with the end
    /// of the node, and [`Self::shutdown`] returns it.
    pub fn memory(&self) -> Arc<Memory> {
        self.shared.lock().memory.clone()
    }

    /// Where this node is, for whoever is invited: up to 3 of the addresses that it announces, those
    /// through a relay first. `None` while it is offline, or has none that everybody can dial. A change of
    /// it is one of the status too.
    pub fn way(&self) -> Option<Way> {
        self.shared.lock().way.clone()
    }

    /// Waits for a status later than `after_revision`. `None` when there is none within
    /// `timeout`, or once the node has ended. Changes that follow each other closely may come as
    /// one.
    pub fn next(&self, after_revision: u64, timeout: Duration) -> Option<Arc<Status>> {
        self.shared.next(after_revision, timeout)
    }

    /// Whether the node's thread is over, which it is without having been asked to if it panicked.
    /// [`Self::status`] then gives the last status there will be, which shows no connection. Tells
    /// the two reasons for a `None` of [`Self::next`] apart.
    pub fn has_ended(&self) -> bool {
        self.shared.lock().ended
    }

    /// Every status published after `after_revision`, oldest first, waiting for one as
    /// [`Self::next`] does. None is left out, however late this is called.
    #[cfg(test)]
    pub(crate) fn all_after(&self, after_revision: u64, timeout: Duration) -> Vec<Arc<Status>> {
        self.next(after_revision, timeout);
        let log = self.log().into_iter().map(|(status, ..)| status);
        log.filter(|status| status.revision > after_revision)
            .collect()
    }

    /// Everything that was published, each status with the memory and the way of the same moment.
    #[cfg(test)]
    pub(crate) fn log(&self) -> Vec<(Arc<Status>, Arc<Memory>, Option<Way>)> {
        self.shared.lock().log.clone()
    }

    /// What the node began and ended on the DHT since the last call, oldest first. Only the last
    /// 256 are kept for it. For checks only: with the feature `checks`.
    #[cfg(any(test, feature = "checks"))]
    pub fn take_steps(&self) -> Vec<Step> {
        std::mem::take(&mut self.shared.lock().steps).into()
    }

    /// Makes the node a member of the network that `code` is for. Does nothing if it is one, or if
    /// the node has ended. Shows in [`Status::networks`] a moment later.
    ///
    /// `friends` are those that [`Self::memory`] had of the network in an earlier run. They are members
    /// from the start and are dialled at once, but have to prove that they hold the code. One made of the
    /// [`Way`] in an invitation is too, but [`Self::memory`] has it only once it has proven that.
    pub fn join(&self, code: InviteCode, friends: Vec<Friend>) {
        self.send(Command::Join(code.keys(), friends));
    }

    /// The same, for keys that need not come from one code.
    #[cfg(test)]
    pub(crate) fn join_keys(&self, keys: NetworkKeys) {
        self.send(Command::Join(keys, Vec::new()));
    }

    /// Ends the membership. Does nothing if there is none, or if the node has ended.
    ///
    /// Returns at once. The members that are connected are told, within 1 s, and forget this node.
    /// The node may be stopped right after: it finishes that first.
    pub fn leave(&self, id: NetworkId) {
        self.send(Command::Leave(id));
    }

    /// What opens streams to members. Outlives the handle, and then says that the node has ended.
    pub fn streams(&self) -> Streams {
        Streams {
            commands: self.commands.clone(),
        }
    }

    /// The streams that members open to this node, for the first who asks; `None` for the others.
    /// Until then, and once it is dropped, such streams are dropped too.
    pub fn take_incoming(&self) -> Option<Incoming> {
        let mut state = self.shared.lock();
        if std::mem::replace(&mut state.incoming_taken, true) {
            return None;
        }
        let (sender, incoming) = channel(MAX_UNTAKEN);
        if !state.ended {
            state.incoming = Some(sender);
        }
        Some(Incoming(incoming))
    }

    /// Returns once the node has ended, within 5 s. The same as dropping the handle.
    ///
    /// Members are not told: this node is still one, and offline. But those of a network that was
    /// just left are, see [`Self::leave`]. The node takes up to 1 s for that, and no time if there is
    /// nobody to tell.
    ///
    /// Returns what to start the next run with, as [`Self::memory`] has it at the very end: with the time
    /// of now for whoever was connected, and without a network that was left before. If the node ended by
    /// itself, or does not end in time, it is what it remembered last.
    pub fn shutdown(self) -> Arc<Memory> {
        let shared = self.shared.clone();
        // This ends the node.
        drop(self);
        shared.memory()
    }

    /// Refused by a node that has ended, which is as well.
    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// See [`Self::shutdown`].
    pub(super) fn stop(&self) {
        self.send(Command::Stop);
        self.shared.wait_ended(SHUTDOWN);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop();
        // A thread that hangs is left behind rather than waited for.
        if self.shared.lock().ended
            && let Some(thread) = self.thread.take()
        {
            // Its panic was reported when it happened.
            let _ = thread.join();
        }
    }
}

/// What the thread tells the holders of the handle.
#[derive(Debug)]
pub(super) struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    started: Instant,
}

#[derive(Debug)]
struct State {
    status: Arc<Status>,
    memory: Arc<Memory>,
    way: Option<Way>,
    steps: VecDeque<Step>,
    /// Everything that was published.
    #[cfg(test)]
    log: Vec<(Arc<Status>, Arc<Memory>, Option<Way>)>,
    /// Where the streams that members open go. `None` before anyone takes them, and at the end.
    incoming: Option<Sender<MemberStream>>,
    incoming_taken: bool,
    /// The thread has ended or is about to.
    ended: bool,
}

impl Shared {
    pub(super) fn new(status: Status, memory: Memory) -> Self {
        Self {
            state: Mutex::new(State {
                status: Arc::new(status),
                memory: Arc::new(memory),
                way: None,
                steps: VecDeque::new(),
                #[cfg(test)]
                log: Vec::new(),
                incoming: None,
                incoming_taken: false,
                ended: false,
            }),
            changed: Condvar::new(),
            started: Instant::now(),
        }
    }

    /// The state is whole at every moment, so a panic elsewhere does not spoil it.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn status(&self) -> Arc<Status> {
        self.lock().status.clone()
    }

    pub(super) fn memory(&self) -> Arc<Memory> {
        self.lock().memory.clone()
    }

    fn next(&self, after: u64, timeout: Duration) -> Option<Arc<Status>> {
        let waiting = |state: &mut State| !state.ended && state.status.revision <= after;
        let (state, _) = self
            .changed
            .wait_timeout_while(self.lock(), timeout, waiting)
            .unwrap_or_else(PoisonError::into_inner);
        (!state.ended && state.status.revision > after).then(|| state.status.clone())
    }

    /// Makes `status` the current one if it says anything new, or if `memory` or `way` is another one than
    /// before. Its revision is set here.
    pub(super) fn publish(&self, status: Status, memory: &Arc<Memory>, way: Option<Way>) {
        if self.lock().replace(status, memory.clone(), way) {
            self.changed.notify_all();
        }
    }

    /// Wakes nobody.
    pub(super) fn note(&self, step: Step) {
        let steps = &mut self.lock().steps;
        if steps.len() >= MOST_STEPS {
            steps.pop_front();
        }
        steps.push_back(step);
    }

    /// Gives a stream to whoever takes them. Drops it if nobody does, or not fast enough.
    pub(super) fn deliver(&self, stream: MemberStream) {
        let incoming = self.lock().incoming.clone();
        if let Some(incoming) = incoming {
            let _ = incoming.try_send(stream);
        }
    }

    fn wait_ended(&self, timeout: Duration) {
        let running = |state: &mut State| !state.ended;
        let _ = self
            .changed
            .wait_timeout_while(self.lock(), timeout, running);
    }
}

impl State {
    /// Returns whether there is anything new.
    fn replace(&mut self, mut status: Status, memory: Arc<Memory>, way: Option<Way>) -> bool {
        status.revision = self.status.revision;
        if status == *self.status && Arc::ptr_eq(&memory, &self.memory) && way == self.way {
            return false;
        }
        self.memory = memory;
        self.way = way;
        status.revision += 1;
        self.status = Arc::new(status);
        #[cfg(test)]
        let now = (self.status.clone(), self.memory.clone(), self.way.clone());
        #[cfg(test)]
        self.log.push(now);
        true
    }
}

/// Tells everyone who waits that the thread is over, and leaves a status without a connection. In
/// one step, so that nobody sees one without the other.
pub(super) struct Ended<'a>(pub(super) &'a Shared);

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        // The thread may be panicking: nothing here may panic too.
        let mut state = self.0.lock();
        let mut last = Status::clone(&state.status);
        last.end(self.0.started.elapsed());
        let memory = state.memory.clone();
        state.replace(last, memory, None);
        state.ended = true;
        state.incoming = None;
        drop(state);
        self.0.changed.notify_all();
    }
}
