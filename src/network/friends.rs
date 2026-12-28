//! `friends.json`: what the node is to begin with the next time it is started. Who the friends of each
//! network are and where they were, and the ports and the relay that this machine had itself, so that
//! friends meet again without the public servers.
//!
//! The network thread has it. The disk can take its time, so whatever is written is written on a thread
//! of its own, `friends`.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use mesh_net::{Friend, Kept, Memory, NetworkId, News};

use crate::file_lock::FileLock;
use crate::private_file::{self, Contents, Loaded};

const FILE: &str = "friends.json";
/// How long after a save the next one comes, unless there is a new friend or a network was left.
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// How long the last save may hold up what comes next, which can be the end of the app.
pub const SAVED_WITHIN: Duration = Duration::from_secs(1);

/// The file. It has peer ids, addresses and times, and no code and no name. `Debug` shows counts.
#[derive(Clone, Debug, Default)]
pub struct FriendsFile(Memory);

type Store = private_file::Store<FriendsFile>;

impl Contents for FriendsFile {
    const PART: &'static str = "friends";

    fn read(bytes: &[u8]) -> Result<Self, String> {
        Memory::read(bytes).map(Self)
    }

    fn written(&self) -> io::Result<Vec<u8>> {
        Ok(self.0.written())
    }

    /// As they are written: a time that is kept has parts of a second that the file has not.
    fn is_same(&self, other: &Self) -> bool {
        self.0.written() == other.0.written()
    }
}

/// The file of a settings folder, which stays locked for as long as this is there or writes.
pub struct Friends {
    store: Arc<Mutex<Store>>,
    lock: Arc<FileLock>,
    /// Those that this machine is in. Nothing is kept of any other.
    networks: HashSet<NetworkId>,
    /// What the file is to say.
    kept: Kept,
    /// It does not say so, and is not being written.
    is_behind: bool,
    /// When it is to be written, if that is still to come.
    save_at: Option<Instant>,
    last_save: Instant,
    /// Hears whether the file was written. While this is there nobody else touches the file.
    writing: Option<Receiver<bool>>,
    /// How long [`Self::finish`] may take. The app has [`SAVED_WITHIN`].
    saved_within: Duration,
}

/// What could not be written before the folder was given free. Another copy of the app may have used it
/// since.
pub struct Owed {
    store: Arc<Mutex<Store>>,
    kept: Kept,
    /// Those that this machine is in by now.
    pub networks: HashSet<NetworkId>,
}

impl Owed {
    /// Another copy of the app has written the file since. Its word counts.
    pub fn is_out_of_date(&self) -> bool {
        locked(&self.store).was_changed()
    }
}

impl Friends {
    pub fn are_in(dir: &Path) -> bool {
        dir.join(FILE).exists()
    }

    /// Reads the file of `dir`, for which `lock` is. If there is none, or one that is of no use and is
    /// moved away, nobody is remembered. What is still owed to the file is in there soon, but if another
    /// copy of the app has written it since, that one's word counts.
    pub fn open(
        dir: &Path,
        lock: FileLock,
        networks: &HashSet<NetworkId>,
        owed: Option<Owed>,
        saved_within: Duration,
        now: Instant,
    ) -> Self {
        let owed = owed.filter(|owed| !owed.is_out_of_date());
        let is_owed = owed.is_some();
        let (store, kept) = owed.map_or_else(
            || {
                let (store, loaded) = Store::open(dir.join(FILE));
                let kept = match loaded {
                    Loaded::Read(FriendsFile(memory)) => memory,
                    Loaded::Missing | Loaded::SetAside { .. } => Memory::default(),
                };
                (Arc::new(Mutex::new(store)), Kept::from(kept))
            },
            |owed| (owed.store, owed.kept),
        );
        let mut friends = Self {
            store,
            lock: Arc::new(lock),
            networks: HashSet::new(),
            kept,
            is_behind: false,
            save_at: None,
            last_save: now,
            writing: None,
            saved_within,
        };
        if is_owed {
            friends.save_by(now);
        }
        if friends.kept.tidy(SystemTime::now()) {
            friends.save_by(now + SAVE_EVERY);
        }
        friends.keep_only(networks, now);
        friends
    }

    /// What keeps the folder locked.
    pub fn lock(&self) -> Arc<FileLock> {
        self.lock.clone()
    }

    /// Ports and relay are what a node is to be started with, and the friends what it is to join with.
    pub fn kept(&self) -> &Memory {
        self.kept.memory()
    }

    pub fn of(&self, network: &NetworkId) -> Vec<Friend> {
        self.kept().networks.get(network).cloned().unwrap_or_default()
    }

    /// This machine is in these networks from now on. The friends of the others go out of the file at
    /// once, and what could not be written is tried again. Does not wait for it.
    pub fn keep_only(&mut self, networks: &HashSet<NetworkId>, now: Instant) {
        self.networks.clone_from(networks);
        let has_left = self.kept.keep_only(|id, _| networks.contains(id));
        if has_left || self.has_failed() {
            self.save_by(now);
        }
        self.save_if_due(now);
    }

    /// Takes in what a running node remembers.
    pub fn take_in(&mut self, memory: &Memory, now: Instant) {
        let news = self.kept.take_in(memory, |id| self.networks.contains(id));
        self.save_for(news, now);
    }

    /// Takes in what a node remembers that has ended: see [`Kept::node_ended`].
    pub fn node_ended(&mut self, memory: &Memory, is_clean: bool, now: Instant) {
        let news = self.kept.node_ended(memory, is_clean, |id| self.networks.contains(id));
        self.save_for(news, now);
    }

    fn save_for(&mut self, news: News, now: Instant) {
        match news {
            News::Nothing => {}
            News::Something => self.save_by(self.last_save + SAVE_EVERY),
            News::NewFriend => self.save_by(now),
        }
    }

    fn save_by(&mut self, at: Instant) {
        self.is_behind = true;
        self.save_at = Some(self.save_at.map_or(at, |before| before.min(at)));
    }

    /// Has the file written if that is due. Does not wait for it.
    pub fn save_if_due(&mut self, now: Instant) {
        self.hear(Duration::ZERO);
        if self.writing.is_none() && self.save_at.is_some_and(|at| at <= now) {
            self.save(now);
        }
    }

    /// The same before something that can take longer than the app has left. If a save is under way, waits
    /// for that one.
    pub fn save_first(&mut self, now: Instant) {
        if self.save_at.is_some_and(|at| at <= now) {
            self.hear(self.saved_within);
        }
        self.save_if_due(now);
    }

    /// The last save that ended did not get into the file, and there is nothing new since.
    pub fn has_failed(&self) -> bool {
        self.is_behind && self.save_at.is_none()
    }

    pub fn is_writing(&mut self) -> bool {
        self.hear(Duration::ZERO);
        self.writing.is_some()
    }

    /// Has the file say all that is kept, and waits for that, for a second at most. Returns whether
    /// nobody writes any more. It may have failed then: see [`Self::let_go`].
    pub fn finish(&mut self) -> bool {
        let by = Instant::now() + self.saved_within;
        let left = || by.saturating_duration_since(Instant::now());
        self.hear(left());
        if self.writing.is_none() && self.is_behind {
            self.save(Instant::now());
            self.hear(left());
        }
        if self.writing.is_some() {
            eprintln!("friends: the disk takes long, and is not waited for");
        }
        self.writing.is_none()
    }

    /// Gives the folder free. Returns what the file does not say yet, if there is something.
    pub fn let_go(self) -> Option<Owed> {
        let Self { store, kept, networks, is_behind, .. } = self;
        is_behind.then_some(Owed { store, kept, networks })
    }

    fn save(&mut self, now: Instant) {
        let (is_done, writing) = mpsc::channel();
        let (store, lock) = (self.store.clone(), self.lock.clone());
        let contents = FriendsFile(self.kept().clone());
        let write = move || {
            let mut store = locked(&store);
            let is_saved = store.save(contents).is_ok();
            drop(store);
            // Whoever hears that it is done may give the folder free.
            drop(lock);
            is_done.send(is_saved).ok();
        };
        if let Err(e) = thread::Builder::new().name("friends".into()).spawn(write) {
            eprintln!("friends: cannot start the thread: {e}");
        }
        (self.is_behind, self.save_at, self.last_save) = (false, None, now);
        self.writing = Some(writing);
    }

    /// Waits for so long to hear how the save went that is under way. One that failed is tried again
    /// with the next change, and at the end. Why it did is in the log, which gets no line a minute for a
    /// disk that is full.
    fn hear(&mut self, within: Duration) {
        let Some(writing) = &self.writing else { return };
        let heard = match writing.try_recv() {
            Err(TryRecvError::Empty) if !within.is_zero() => match writing.recv_timeout(within) {
                Err(mpsc::RecvTimeoutError::Timeout) => return,
                heard => heard.ok(),
            },
            Err(TryRecvError::Empty) => return,
            heard => heard.ok(),
        };
        self.writing = None;
        // Without a word the thread did not start, or has panicked.
        self.is_behind |= heard != Some(true);
    }
}

/// What it knows of the file is right at every moment, whoever panicked.
fn locked(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub mod tests;
