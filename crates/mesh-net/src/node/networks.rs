//! The networks this node has joined: who is in each, and what the node is to do about it.
//!
//! Socket-free. The node tells what happened and carries out what [`Networks::next`] gives. The
//! deciding is done by one [`Book`] per network; this keeps what the book counts on:
//!
//! - every dial it asks for ends in `link_up` or `dial_failed`, whatever becomes of it;
//! - every challenge ends in `answer`, at the latest when [`ANSWER_WITHIN`] is over;
//! - every connection is reported to every book, and its end with the link it began with.
//!
//! A connection that a book wants closed (there is a better one, or another as good, or it is relayed
//! and the hole punch failed) stays for as long as a stream on it holds it. The book is not told: to
//! it the connection is on its way out, and no stream is opened on it any more. If the better one goes
//! first, this one stays after all, and the book is told that. One that is to go because its peer does
//! not answer, is no member or is left goes at once.
//!
//! The books of the two ends mean the one that leads to close connections first. But it also waits
//! for an answered ping, and where streams hold connections, their ends decide when: that can be at
//! both ends at the same moment. If the ends did not mean the same connection, none would be left.
//! So the end that does not lead closes a direct one for another only if the ends cannot disagree
//! ([`DIALS_CROSS`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use libp2p::multiaddr::Protocol;
use libp2p::request_response::OutboundRequestId;
use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId, StreamProtocol};
use tokio::sync::Notify;

use super::discovery::{AnnounceKeys, Key};
use super::friends::Friends;
use super::machines::{Addrs, best_of};
use super::member::{ANSWER_WITHIN, Answer, Challenge, Request};
use super::places::Places;
use super::proven::Proven;
use super::streams::{Need, OpenError, Place, Side, Trunk};
use super::{TestSwitches, swarm};
use crate::addr::is_relayed;
use crate::book::{Action, Book, Outcome, leads};
use crate::keys::{NetworkKeys, Says, hello, hello_matches, proof, proof_matches};
use crate::memory::{Friend, NO_TIME};
use crate::schedule::lookup_due;
use crate::seal::{Minutes, minutes};
use crate::{Link, Lookup, MemberState, NetworkId, NetworkStatus, OtherVersion, Way};

/// Announcers taken from one lookup. Whoever holds the code can announce any number.
const MAX_ANNOUNCERS: usize = 64;
/// A peer that did not prove to be a member is disconnected this long after its challenge ended,
/// even if it holds the connection open: the book has no room for any number of those.
const UNPROVEN_LASTS: Duration = Duration::from_secs(20);
/// How long the peers of a network that was left have to take note of it before they are
/// disconnected.
const TELL_WITHIN: Duration = Duration::from_secs(1);
/// A connection is closed after this many pings in a row without an answer. The library keeps the
/// first one to itself, so one less is seen here.
const FAILED_PINGS: u32 = 3;
/// Two connections that come up within this time may have been begun, and told of, in another order
/// at the other end: a dial is given up after 10 s. The other end may also have found only one of
/// them to be on the LAN, for want of the peer's addresses. Of connections further apart both ends
/// say the same.
const DIALS_CROSS: Duration = Duration::from_secs(15);
/// How long a direct connection stays for a stream that has just been given out. Whoever takes the
/// stream holds it once the head of the request is there, a round trip after the stream. And of two
/// connections that came up at once the other end may open streams on the one that this end closes.
/// A stream that still waits for the proof of its peer keeps nothing.
const HELD_WITHIN: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_secs(1);
/// So many networks are tried for whoever names one, joined or not. The program joins no more.
const TRIED: usize = 8;
/// In place of the key of a network. What is made with it names none.
const NO_NETWORK: [u8; 32] = [0; 32];

pub(super) struct Networks {
    me: PeerId,
    /// Books and the status count from here.
    started: Instant,
    /// What this PC takes for the time.
    clock: SystemTime,
    switches: TestSwitches,
    joined: BTreeMap<NetworkId, Joined>,
    connections: HashMap<ConnectionId, Connection>,
    /// Told when a connection is no longer held.
    freed: Arc<Notify>,
    /// Those for a book that have not ended. Those that are to be begun are in the order of `todo`.
    dials: Vec<Dial>,
    /// Those without an answer yet.
    challenges: HashMap<OutboundRequestId, Sent>,
    /// Who has shown that it holds a network's code.
    proven: Proven,
    /// What each peer said of its version in its introduction, of another than ours.
    other_versions: HashMap<PeerId, OtherVersion>,
    /// When to disconnect the peers whose last challenge ended without a proof, or that have left.
    unproven: HashMap<PeerId, Instant>,
    /// One for each peer of each network that was left, until it knows.
    partings: Vec<Parting>,
    next_tick: Instant,
    todo: VecDeque<Todo>,
    is_online: bool,
    /// A network was joined or left since [`Self::has_friends_news`] was asked.
    has_other_networks: bool,
}

/// What the node is to do.
#[derive(PartialEq)]
pub(super) enum Todo {
    /// To be answered with [`Networks::dialled`]. There may be no address.
    Dial(PeerId, Vec<Multiaddr>),
    /// To be answered with [`Networks::sent`].
    Challenge(PeerId, NetworkId),
    /// Tell the peer that this node has left the network. To be answered with
    /// [`Networks::telling`].
    TellLeft(PeerId, NetworkId),
    /// The peer has just proven that it holds the code of a network, if not for the first time.
    Proven(PeerId),
    Close(ConnectionId),
}

/// Without the addresses, which are a friend's.
impl fmt::Debug for Todo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dial(peer, addrs) => write!(f, "Dial({peer}, {})", addrs.len()),
            Self::Challenge(peer, network) => write!(f, "Challenge({peer}, {network})"),
            Self::TellLeft(peer, network) => write!(f, "TellLeft({peer}, {network})"),
            Self::Proven(peer) => write!(f, "Proven({peer})"),
            Self::Close(connection) => write!(f, "Close({connection})"),
        }
    }
}

struct Joined {
    keys: NetworkKeys,
    book: Book,
    since: Instant,
    /// When the last one was started, counted from `since`.
    last_lookup: Option<Duration>,
    /// Do not wait for the schedule.
    lookup_now: bool,
    /// One is under way. It may have passed by what the next one is asked for, so that one waits
    /// for its end.
    looking_up: bool,
    /// Counted from `since`.
    first_announce: Option<Duration>,
    announced: Option<Duration>,
    looked_up: Option<Lookup>,
    /// Those taken from the lookup under way.
    taken: HashSet<PeerId>,
    /// Where members can be dialled. Each network has its own, for whoever holds the code of one can
    /// say there what they like of anybody.
    places: HashMap<PeerId, Places>,
    friends: Friends,
}

struct Connection {
    peer: PeerId,
    link: Link,
    /// Where this node dialled it, if the peer can be dialled there again from anywhere.
    reached: Option<Multiaddr>,
    since: Instant,
    /// When the last ping was sent on it that was answered.
    heard: Option<Instant>,
    /// In a row, as far as the library tells.
    failed_pings: u32,
    fate: Fate,
    trunk: Trunk,
}

/// Whether a connection is to stay.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fate {
    Stays,
    /// To be closed once no stream holds it, unless the better one goes first.
    Spared,
    /// The node was asked to close it.
    Closing,
}

impl Connection {
    /// For whatever reason.
    fn close(&mut self) {
        self.fate = Fate::Closing;
        self.trunk.end();
    }

    /// Whether it is to be closed now for being lesser or extra. If a stream holds it, it is later,
    /// and if it is `left_to_peer`, the other end does it.
    fn close_unless_held(&mut self, left_to_peer: bool, now: Instant) -> bool {
        let is_free = !left_to_peer && self.trunk.free_at().is_some_and(|at| at <= now);
        // One that is closing already is not kept by a stream that comes too late.
        if is_free || self.fate == Fate::Closing {
            self.close();
            return true;
        }
        self.fate = Fate::Spared;
        false
    }
}

/// A dial to a peer at what one network has of it. A dial ends with whoever answers first, and whoever
/// holds the code of a network can say there that a member is where somebody else is. So no network
/// dials at the addresses of another, nor waits for its dials.
struct Dial {
    peer: PeerId,
    /// Those whose books are told how it ends: more than one if they have the same addresses.
    networks: Vec<NetworkId>,
    /// Once it is under way.
    connection: Option<ConnectionId>,
    /// The peer is dialled at all of these, but for those in `left_out`.
    addrs: Vec<Multiaddr>,
    /// Where somebody else has answered.
    left_out: Vec<Multiaddr>,
    asked: Instant,
}

impl Dial {
    fn goes_to(&self, addrs: &[Multiaddr]) -> bool {
        self.addrs.len() == addrs.len() && addrs.iter().all(|addr| self.addrs.contains(addr))
    }
}

/// A challenge on its way.
struct Sent {
    peer: PeerId,
    network: NetworkId,
    nonce: [u8; 32],
    until: Instant,
}

/// A peer that is being told that this node has left a network.
struct Parting {
    peer: PeerId,
    network: NetworkId,
    /// The network's key for a hello. Its others are gone.
    hello: [u8; 32],
    /// Once it is on its way.
    request: Option<OutboundRequestId>,
    /// When it counts as told.
    until: Instant,
}

impl Joined {
    fn announce_keys(&self) -> AnnounceKeys {
        AnnounceKeys::of(&self.keys)
    }

    fn key(&self) -> Key {
        self.announce_keys().key
    }

    fn lookup_due(&self, now: Instant) -> bool {
        let since_join = now.saturating_duration_since(self.since);
        let is_due = lookup_due(since_join, self.last_lookup, self.first_announce);
        !self.looking_up && (self.lookup_now || is_due)
    }
}

impl Networks {
    pub(super) fn new(me: PeerId, switches: TestSwitches, now: Instant, clock: SystemTime) -> Self {
        Self {
            me,
            started: now,
            clock,
            switches,
            joined: BTreeMap::new(),
            connections: HashMap::new(),
            freed: Arc::default(),
            dials: Vec::new(),
            challenges: HashMap::new(),
            proven: Proven::default(),
            other_versions: HashMap::new(),
            unproven: HashMap::new(),
            partings: Vec::new(),
            next_tick: now,
            todo: VecDeque::new(),
            is_online: false,
            has_other_networks: false,
        }
    }

    /// Returns the keys to announce under, or `None` if the network was joined already. The `friends`
    /// are from an earlier run, or from an invitation: they are listed from now on and dialled at once.
    pub(super) fn join(
        &mut self,
        keys: NetworkKeys,
        friends: Vec<Friend>,
        now: Instant,
    ) -> Option<AnnounceKeys> {
        let id = keys.id;
        if self.joined.contains_key(&id) {
            return None;
        }
        let mut book = Book::new(self.me);
        let at = self.at(now);
        book.set_online(self.is_online, at);
        for connection in self.connections.values() {
            // Nobody is in the book yet, so it asks for nothing.
            book.link_up(connection.peer, connection.link, at);
        }
        for peer in self.proven.peers() {
            book.proven(peer, at);
        }
        let joined = Joined {
            keys,
            book,
            since: now,
            last_lookup: None,
            lookup_now: false,
            looking_up: false,
            first_announce: None,
            announced: None,
            looked_up: None,
            taken: HashSet::new(),
            places: HashMap::new(),
            friends: Friends::default(),
        };
        let keys = joined.announce_keys();
        self.joined.insert(id, joined);
        self.has_other_networks = true;
        self.remember(id, friends, now);
        // Whoever has not been told yet that this node left would forget it now that it is back.
        self.partings.retain(|parting| parting.network != id);
        self.todo
            .retain(|todo| !matches!(todo, Todo::TellLeft(_, network) if *network == id));
        Some(keys)
    }

    /// Has the network `id`, which was just joined, begin with these friends. Of the addresses that they
    /// had, only those are used and kept that would be dialled if they were announced now. One that has yet
    /// to prove itself is no more than dialled, and not even that if none of its addresses is left.
    fn remember(&mut self, id: NetworkId, mut friends: Vec<Friend>, now: Instant) {
        let Some(joined) = self.joined.get_mut(&id) else {
            return;
        };
        friends.retain(|friend| friend.peer_id != self.me);
        for friend in &mut friends {
            let peer = friend.peer_id;
            friend.said = dialable(peer, &friend.said, self.switches);
            let reached = friend.reached.take().map(|addr| (addr, NO_TIME));
            let reached = dialable(peer, reached.as_slice(), self.switches).pop();
            let reached = reached.map(|(addr, _)| addr);
            friend.reached = reached.filter(|addr| !is_relayed(addr));
        }
        let (friends, mut invite): (Vec<_>, Vec<_>) =
            friends.into_iter().partition(|friend| friend.has_proven);
        invite.retain(|friend| !friend.said.is_empty());
        joined.friends = Friends::from_memory(friends, self.clock);
        let (clock, at) = (
            minutes(self.clock),
            now.saturating_duration_since(self.started),
        );
        let mut actions = Vec::new();
        for friend in joined.friends.list().into_iter().chain(invite) {
            let reached = friend.reached.map(|addr| (addr, NO_TIME));
            let addrs: Addrs = friend.said.into_iter().chain(reached).collect();
            if !addrs.is_empty() {
                let places = joined.places.entry(friend.peer_id).or_default();
                places.add(addrs, clock, now);
            }
            actions.extend(joined.book.remembered(friend.peer_id, at));
        }
        self.act(id, actions, now);
    }

    /// Returns the key that is no longer to be announced and looked up, or `None` if the network
    /// was not joined.
    ///
    /// Every connected peer of the network is told: also one that is not verified, for it may have
    /// verified this node, and one that asked when the list had no place left for it. Then those that
    /// no other network needs are disconnected. The others keep their connection with the streams on
    /// it. (Before there was a message for it, all members were disconnected, for only a new connection
    /// had the other end ask again, and so learn of it.)
    pub(super) fn leave(&mut self, id: NetworkId, now: Instant) -> Option<Key> {
        let left = self.joined.remove(&id)?;
        self.has_other_networks = true;
        self.todo
            .retain(|todo| !matches!(todo, Todo::Challenge(_, network) if *network == id));
        self.challenges.retain(|_, sent| sent.network != id);
        for dial in &mut self.dials {
            dial.networks.retain(|network| *network != id);
        }
        let listed = left.book.members().into_iter().map(|member| member.peer_id);
        let told: BTreeSet<_> = listed.chain(self.proven.of(id)).collect();
        self.proven.network_left(id);
        self.tell_who_is_proven();
        let connected: HashSet<_> = self.peers().collect();
        for peer in told.into_iter().filter(|peer| connected.contains(peer)) {
            self.partings.push(Parting {
                peer,
                network: id,
                hello: left.keys.hello,
                request: None,
                until: now + TELL_WITHIN,
            });
            self.todo.push_back(Todo::TellLeft(peer, id));
        }
        self.forget_unneeded_versions();
        Some(left.key())
    }

    /// What this PC takes for the time from now on. Friends are remembered with it.
    pub(super) fn set_clock(&mut self, clock: SystemTime) {
        self.clock = clock;
    }

    /// The connection `id` was made by this node, to `addr`.
    pub(super) fn reached(&mut self, id: ConnectionId, addr: &Multiaddr) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let addr = swarm::without_peer(addr);
        if !matches!(connection.link, Link::Direct { lan: false, .. })
            || swarm::open_to_all(&addr, self.switches).is_none()
        {
            return;
        }
        let peer = connection.peer;
        for (network, joined) in &mut self.joined {
            if self.proven.has_shown_for(&peer, *network) {
                joined.friends.reached(peer, &addr);
            }
        }
        connection.reached = Some(addr);
    }

    /// The node is about to end: whoever is connected has been met until now.
    pub(super) fn ends(&mut self) {
        for (id, joined) in &mut self.joined {
            for peer in self.proven.of(*id) {
                joined.friends.met(peer, self.clock, |_| true);
            }
        }
    }

    /// Whether [`Self::friends`] says anything new since the last call.
    pub(super) fn has_friends_news(&mut self) -> bool {
        let mut has_news = std::mem::take(&mut self.has_other_networks);
        for joined in self.joined.values_mut() {
            has_news |= joined.friends.has_news();
        }
        has_news
    }

    /// Who is to be remembered of each network that is joined.
    pub(super) fn friends(&self) -> BTreeMap<NetworkId, Vec<Friend>> {
        let joined = self.joined.iter();
        joined
            .map(|(id, joined)| (*id, joined.friends.list()))
            .collect()
    }

    /// Whether there is anyone left to tell of a network that was left.
    pub(super) fn is_parting(&self) -> bool {
        !self.partings.is_empty()
    }

    /// The message for [`Todo::TellLeft`], or `None` if the peer is not to be told any more.
    pub(super) fn farewell(
        &self,
        peer: PeerId,
        network: NetworkId,
        nonce: [u8; 32],
    ) -> Option<Request> {
        let mut partings = self.partings.iter();
        let parting =
            partings.find(|parting| (parting.peer, parting.network) == (peer, network))?;
        let (me, peer) = (self.me.to_bytes(), peer.to_bytes());
        let hello = hello(&parting.hello, Says::Left, &me, &peer, &nonce);
        Some(Request::Left { hello, nonce })
    }

    /// The outcome of [`Todo::TellLeft`]. How it ends is told to [`Self::answered`].
    pub(super) fn telling(&mut self, request: OutboundRequestId, peer: PeerId, network: NetworkId) {
        let waits = |parting: &&mut Parting| {
            (parting.peer, parting.network) == (peer, network) && parting.request.is_none()
        };
        if let Some(parting) = self.partings.iter_mut().find(waits) {
            parting.request = Some(request);
        }
    }

    /// Disconnects the peers that were told of the leaving, or could not be in time, unless a network
    /// needs them.
    fn part(&mut self, now: Instant, is_relay: impl Fn(&PeerId) -> bool) {
        let (over, left): (Vec<_>, _) = std::mem::take(&mut self.partings)
            .into_iter()
            .partition(|parting| parting.until <= now);
        self.partings = left;
        for Parting { peer, .. } in over {
            // It may still have to be told of another network.
            let is_told = self.partings.iter().all(|parting| parting.peer != peer);
            if is_told && !self.is_needed(&peer) && !is_relay(&peer) {
                self.disconnect(peer);
            }
        }
    }

    /// `peer` says that it has left a network. Only that one forgets it, and nobody but itself.
    pub(super) fn left(&mut self, peer: PeerId, hello: &[u8; 32], nonce: &[u8; 32], now: Instant) {
        let Some(joined) = self.named_by(peer, Says::Left, hello, nonce) else {
            return;
        };
        let id = joined.keys.id;
        joined.book.left(peer);
        joined.friends.forget(peer);
        self.proven.has_left(peer, id);
        self.tell_who_is_proven();
        self.todo.retain(|todo| *todo != Todo::Challenge(peer, id));
        // What it answers now proves nothing any more.
        self.challenges
            .retain(|_, sent| (sent.peer, sent.network) != (peer, id));
        // It closes the connection itself, unless it does not.
        if !self.is_needed(&peer) && self.peers().any(|connected| connected == peer) {
            self.unproven.entry(peer).or_insert(now + UNPROVEN_LASTS);
        }
        self.forget_unneeded_versions();
    }

    /// The machines that announce `key`, one at a time, as a lookup finds them. Each address comes with
    /// the time at which it was announced; `clock` is what this PC takes for the time.
    pub(super) fn found(
        &mut self,
        key: Key,
        peer: PeerId,
        addrs: &[(Multiaddr, Minutes)],
        clock: Minutes,
        now: Instant,
    ) {
        let addrs = dialable(peer, addrs, self.switches);
        // One that can neither be dialled nor asked is of no use yet. More of its addresses may
        // still come, and a dial that fails for lack of them would put it off by 30 s.
        if addrs.is_empty() && !self.peers().any(|connected| connected == peer) {
            return;
        }
        let at = self.at(now);
        let Some(joined) = self.by_key(key) else {
            return;
        };
        if !joined.taken.contains(&peer) && joined.taken.len() >= MAX_ANNOUNCERS {
            return;
        }
        joined.taken.insert(peer);
        let mut is_news = false;
        if !addrs.is_empty() {
            let places = joined.places.entry(peer).or_default();
            places.add(addrs, clock, now);
            is_news = places.has_news();
            joined.friends.is_at(peer, places);
        }
        let actions = joined.book.found(peer, is_news, at);
        let id = joined.keys.id;
        self.act(id, actions, now);
        // One that came by itself and was never dialled.
        if let Some(joined) = self.joined.get_mut(&id)
            && let Some(places) = joined.places.get_mut(&peer)
            && !places.was_dialled()
        {
            places.take_as_known();
        }
    }

    pub(super) fn lookup_done(&mut self, key: Key, machines: usize, ignored: usize, now: Instant) {
        let at = self.at(now);
        if let Some(joined) = self.by_key(key) {
            joined.looking_up = false;
            joined.looked_up = Some(Lookup {
                at,
                machines,
                ignored,
            });
            joined.taken.clear();
            let members: HashSet<_> = joined.book.members().iter().map(|m| m.peer_id).collect();
            joined.places.retain(|peer, _| members.contains(peer));
        }
    }

    pub(super) fn announced(&mut self, key: Key, now: Instant) {
        let at = self.at(now);
        if let Some(joined) = self.by_key(key) {
            joined.announced = Some(at);
            let since_join = now.saturating_duration_since(joined.since);
            joined.first_announce.get_or_insert(since_join);
        }
    }

    pub(super) fn is_lookup_due(&self, now: Instant) -> bool {
        self.joined.values().any(|joined| joined.lookup_due(now))
    }

    /// Look every network up without waiting for the schedule. One that is being looked up is looked
    /// up once more right after.
    pub(super) fn look_up_now(&mut self) {
        for joined in self.joined.values_mut() {
            joined.lookup_now = true;
        }
    }

    /// What kept this node from its members may be gone. Every network is looked up now, and a
    /// member without a connection that this names is dialled without the wait that earlier failures
    /// have left it. That is so once: if a dial was due anyway and began before the member was named,
    /// it was the one, and the next comes by the schedule. See [`Book::start_over`].
    pub(super) fn start_over(&mut self, now: Instant) {
        self.look_up_now();
        self.every_book(now, |book, at| {
            book.start_over(at);
            Vec::new()
        });
    }

    /// Whether this node is connected to anybody outside. See [`Book::set_online`].
    pub(super) fn set_online(&mut self, is_online: bool, now: Instant) {
        if is_online == self.is_online {
            return;
        }
        self.is_online = is_online;
        self.every_book(now, |book, at| {
            book.set_online(is_online, at);
            Vec::new()
        });
    }

    #[cfg(test)]
    pub(super) fn fail_dials(&mut self, peer: PeerId, times: u32, now: Instant) {
        let joined = self.joined.values_mut();
        joined
            .filter_map(|joined| joined.places.get_mut(&peer))
            .for_each(Places::dialled);
        self.every_book(now, |book, at| {
            book.fail_dials(peer, times, at);
            Vec::new()
        });
    }

    /// What to look up now. Each counts as being looked up until [`Self::lookup_done`].
    pub(super) fn begin_lookups(&mut self, now: Instant) -> Vec<AnnounceKeys> {
        let mut keys = Vec::new();
        for joined in self.joined.values_mut() {
            if joined.lookup_due(now) {
                joined.last_lookup = Some(now.saturating_duration_since(joined.since));
                joined.lookup_now = false;
                joined.looking_up = true;
                keys.push(joined.announce_keys());
            }
        }
        keys
    }

    pub(super) fn connected(&mut self, id: ConnectionId, peer: PeerId, link: Link, now: Instant) {
        let connection = Connection {
            peer,
            link,
            reached: None,
            since: now,
            heard: None,
            failed_pings: 0,
            fate: Fate::Stays,
            trunk: Trunk::new(id, self.freed.clone(), now),
        };
        self.connections.insert(id, connection);
        let dial = self.end_dial(id);
        if link != Link::None {
            self.every_book(now, |book, at| book.link_up(peer, link, at));
        } else if let Some(dial) = dial {
            self.tell_dial_failed(&dial, now);
        }
    }

    pub(super) fn disconnected(&mut self, id: ConnectionId, now: Instant) {
        let Some(Connection { peer, link, .. }) = self.connections.remove(&id) else {
            return;
        };
        self.every_book(now, |book, at| book.link_down(peer, link, at));
        self.keep_lesser(peer, (link, id), now);
        if !self.peers().any(|connected| connected == peer) {
            // The books take these for ended.
            self.challenges.retain(|_, sent| sent.peer != peer);
            for (network, joined) in &mut self.joined {
                if self.proven.has_shown_for(&peer, *network) {
                    let is_connected = |peer: &PeerId| self.proven.has_shown_for(peer, *network);
                    joined.friends.met(peer, self.clock, is_connected);
                }
            }
            self.proven.gone(peer);
            self.unproven.remove(&peer);
        }
        self.forget_unneeded_versions();
    }

    /// The connection `gone` to `peer` has ended. If one that was spared is now the best there is, it
    /// is no longer to be closed.
    fn keep_lesser(&mut self, peer: PeerId, gone: (Link, ConnectionId), now: Instant) {
        // A relayed one is not the reason why another is to be closed.
        if !matches!(gone.0, Link::Direct { .. }) {
            return;
        }
        let best = self
            .connections
            .iter_mut()
            .filter(|(_, open)| open.peer == peer && open.link != Link::None)
            .filter(|(_, open)| open.fate != Fate::Closing)
            .max_by_key(|(id, open)| (open.link, **id));
        if let Some((id, best)) = best
            && best.fate == Fate::Spared
            && gone > (best.link, *id)
        {
            best.fate = Fate::Stays;
            let link = best.link;
            self.every_book(now, |book, at| {
                book.stays(peer, link, at);
                Vec::new()
            });
        }
    }

    /// The outcome of the first [`Todo::Dial`] for `peer` that has none yet: under way, or `None` if it
    /// could not be begun.
    pub(super) fn dialled(&mut self, peer: PeerId, connection: Option<ConnectionId>, now: Instant) {
        let is_next = |dial: &Dial| dial.peer == peer && dial.connection.is_none();
        let Some(at) = self.dials.iter().position(is_next) else {
            return;
        };
        if connection.is_some() {
            self.dials[at].connection = connection;
        } else {
            let dial = self.dials.remove(at);
            self.tell_dial_failed(&dial, now);
        }
    }

    /// A dial, not necessarily one of these, failed.
    pub(super) fn dial_failed(&mut self, connection: ConnectionId, now: Instant) {
        if let Some(dial) = self.end_dial(connection) {
            self.tell_dial_failed(&dial, now);
        }
    }

    /// The same, because somebody else answered at `addr`. That ends the whole dial, so the peer is
    /// dialled at once at the others. There is one less each time.
    pub(super) fn wrong_peer(&mut self, connection: ConnectionId, addr: &Multiaddr, now: Instant) {
        let Some(mut dial) = self.end_dial(connection) else {
            return;
        };
        dial.left_out.push(addr.clone());
        let left = dial.addrs.iter();
        let left = left.filter(|addr| !dial.left_out.contains(addr));
        let left: Vec<_> = left.cloned().collect();
        let is_shorter = left.len() + dial.left_out.len() == dial.addrs.len();
        if !is_shorter || left.is_empty() || dial.networks.is_empty() || self.is_linked(dial.peer) {
            self.tell_dial_failed(&dial, now);
            return;
        }
        dial.connection = None;
        self.todo.push_back(Todo::Dial(dial.peer, left));
        // Behind those that are to be begun before it.
        self.dials.push(dial);
    }

    /// Takes out the dial that led to `connection`, or to nothing.
    fn end_dial(&mut self, connection: ConnectionId) -> Option<Dial> {
        let mut dials = self.dials.iter();
        let at = dials.position(|dial| dial.connection == Some(connection))?;
        Some(self.dials.remove(at))
    }

    /// The hole punch to `peer` failed for good.
    pub(super) fn punch_failed(&mut self, peer: PeerId, now: Instant) {
        self.every_book(now, |book, at| book.punch_failed(peer, at));
    }

    /// One attempt of it failed.
    pub(super) fn punch_failing(&mut self, peer: PeerId, now: Instant) {
        self.every_book(now, |book, _| {
            book.punch_failing(peer);
            Vec::new()
        });
    }

    /// The message for [`Todo::Challenge`], or `None` if this node is not in the network any more.
    pub(super) fn challenge(
        &self,
        peer: PeerId,
        network: NetworkId,
        nonce: [u8; 32],
    ) -> Option<Challenge> {
        let key = &self.joined.get(&network)?.keys.hello;
        let (me, peer) = (self.me.to_bytes(), peer.to_bytes());
        let hello = hello(key, Says::Hello, &me, &peer, &nonce);
        Some(Challenge { hello, nonce })
    }

    /// The outcome of [`Todo::Challenge`].
    pub(super) fn sent(
        &mut self,
        request: OutboundRequestId,
        peer: PeerId,
        network: NetworkId,
        nonce: [u8; 32],
        now: Instant,
    ) {
        let until = now + ANSWER_WITHIN;
        let sent = Sent {
            peer,
            network,
            nonce,
            until,
        };
        self.challenges.insert(request, sent);
    }

    /// What came back for a challenge or for the news that a network was left; `None` for nothing
    /// that can be read. Too late, it is ignored.
    pub(super) fn answered(
        &mut self,
        request: OutboundRequestId,
        answer: Option<Answer>,
        now: Instant,
    ) {
        let Some(sent) = self.challenges.remove(&request) else {
            // Whatever it says: more cannot be done for it to be told.
            let mut partings = self.partings.iter_mut();
            if let Some(told) = partings.find(|parting| parting.request == Some(request)) {
                told.until = now;
            }
            return;
        };
        let (peer, at) = (sent.peer, self.at(now));
        let Some(joined) = self.joined.get_mut(&sent.network) else {
            return;
        };
        let outcome = match answer {
            Some(Answer::Proof(given)) => Outcome::Proof(proof_matches(
                &joined.keys.membership,
                &peer.to_bytes(),
                &self.me.to_bytes(),
                &sent.nonce,
                &given,
            )),
            Some(Answer::NotMember) => Outcome::NotMember,
            // That is no answer to a challenge.
            Some(Answer::Noted) | None => Outcome::NoAnswer,
        };
        let actions = joined.book.answer(peer, outcome, at);
        if matches!(outcome, Outcome::Proof(false) | Outcome::NotMember) {
            joined.friends.forget(peer);
        }
        match outcome {
            Outcome::Proof(true) => self.has_proven(peer, sent.network, now),
            Outcome::Proof(false) | Outcome::NotMember => {
                self.proven.has_left(peer, sent.network);
                self.tell_who_is_proven();
            }
            Outcome::NoAnswer => {}
        }
        self.act(sent.network, actions, now);
        if self.is_verified(&peer) {
            self.unproven.remove(&peer);
        } else {
            self.unproven.insert(peer, now + UNPROVEN_LASTS);
        }
    }

    /// The connection that the message went out on has closed. That may be a dead one, which the
    /// library has no way to pass over while it is closing. The peer has not had the challenge
    /// then, and gets it on the connection that it has now. So it is with the news that a network was
    /// left, which gets no more time for it.
    pub(super) fn cut_off(&mut self, request: OutboundRequestId, now: Instant) {
        let connected: HashSet<_> = self.peers().collect();
        let sent = self.challenges.get(&request);
        if let Some(sent) = sent.filter(|sent| connected.contains(&sent.peer)) {
            let again = Todo::Challenge(sent.peer, sent.network);
            self.challenges.remove(&request);
            self.todo.push_back(again);
            return;
        }
        let mut partings = self.partings.iter_mut();
        let parting = partings.find(|parting| parting.request == Some(request));
        if let Some(parting) = parting.filter(|parting| connected.contains(&parting.peer)) {
            parting.request = None;
            let again = Todo::TellLeft(parting.peer, parting.network);
            self.todo.push_back(again);
            return;
        }
        self.answered(request, None, now);
    }

    /// `peer` sent a challenge. Returns what to answer. One that fits none of the networks is
    /// noted nowhere: whoever sent it holds no code.
    pub(super) fn challenged(
        &mut self,
        peer: PeerId,
        challenge: &Challenge,
        now: Instant,
    ) -> Answer {
        let Challenge { hello, nonce } = challenge;
        let (me, at) = (self.me.to_bytes(), self.at(now));
        let Some(joined) = self.named_by(peer, Says::Hello, hello, nonce) else {
            return Answer::NotMember;
        };
        let id = joined.keys.id;
        let answer = Answer::Proof(proof(&joined.keys.membership, &me, &peer.to_bytes(), nonce));
        let actions = joined.book.challenged_by(peer, at);
        self.has_proven(peer, id, now);
        self.act(id, actions, now);
        answer
    }

    /// The keys to try on what may name a network, each with the network that it is of. There are
    /// never fewer than [`TRIED`].
    fn hello_keys(&self) -> Vec<(Option<NetworkId>, [u8; 32])> {
        let joined = self.joined.iter();
        let mut keys: Vec<_> = joined
            .map(|(id, joined)| (Some(*id), joined.keys.hello))
            .collect();
        keys.resize(keys.len().max(TRIED), (None, NO_NETWORK));
        keys
    }

    /// The network that `hello` names in a message of `peer`. All are tried, also when one fits: the
    /// time that a no takes would else tell a stranger how many there are.
    fn named_by(
        &mut self,
        peer: PeerId,
        says: Says,
        hello: &[u8; 32],
        nonce: &[u8; 32],
    ) -> Option<&mut Joined> {
        let (from, to) = (peer.to_bytes(), self.me.to_bytes());
        let mut named = None;
        for (network, key) in self.hello_keys() {
            if hello_matches(&key, says, &from, &to, nonce, hello) {
                named = named.or(network);
            }
        }
        self.joined.get_mut(&named?)
    }

    /// `peer` has just answered a challenge rightly, or sent a right one: it holds the code of
    /// `network`. Every such moment comes by here, also when it is known already, and has the node do
    /// again what it does for whoever has proven itself: the peer may have been started anew.
    fn has_proven(&mut self, peer: PeerId, network: NetworkId, now: Instant) {
        // What still comes in on a connection that counts as ended is of no use, and nothing would
        // take it back.
        if !self.peers().any(|connected| connected == peer) {
            return;
        }
        self.proven.has_shown(peer, network);
        self.has_met(peer, network);
        self.every_book(now, |book, at| {
            book.proven(peer, at);
            Vec::new()
        });
        let news = Todo::Proven(peer);
        if !self.todo.contains(&news) {
            self.todo.push_back(news);
        }
    }

    /// Remembers `peer`, which has proven itself for `network`, and where it is.
    fn has_met(&mut self, peer: PeerId, network: NetworkId) {
        let Some(joined) = self.joined.get_mut(&network) else {
            return;
        };
        let is_connected = |peer: &PeerId| self.proven.has_shown_for(peer, network);
        joined.friends.met(peer, self.clock, is_connected);
        if let Some(places) = joined.places.get(&peer) {
            joined.friends.is_at(peer, places);
        }
        let to_peer = self
            .connections
            .iter()
            .filter(|(_, open)| open.peer == peer);
        let reached = to_peer.filter_map(|(id, open)| Some((*id, open.reached.as_ref()?)));
        if let Some((_, addr)) = reached.max_by_key(|(id, _)| *id) {
            joined.friends.reached(peer, addr);
        }
    }

    /// To be called when a proof may be good no more.
    fn tell_who_is_proven(&mut self) {
        for joined in self.joined.values_mut() {
            joined.book.retain_proven(|peer| self.proven.contains(peer));
        }
    }

    /// Whether `peer`, which is connected, has shown that it holds the code of a network that this
    /// node is in.
    pub(super) fn is_proven(&self, peer: &PeerId) -> bool {
        self.proven.contains(peer)
    }

    /// Everyone of whom [`Self::is_proven`] is true.
    pub(super) fn proven(&self) -> impl Iterator<Item = PeerId> {
        self.proven.peers()
    }

    /// Whether there is a link to `peer` through the home network. One that a newer connection of
    /// another kind puts in doubt does not count before it has answered a ping: when the peer's machine
    /// has crashed and comes back, the link from before looks alive for the best part of a minute.
    pub(super) fn is_at_home(&self, peer: &PeerId) -> bool {
        let open = || self.connections.values().filter(|open| open.peer == *peer);
        let is_lan = |open: &&Connection| matches!(open.link, Link::Direct { lan: true, .. });
        let newest = open().filter(|open| !is_lan(open)).map(|open| open.since);
        let newest = newest.max();
        let mut at_home = open().filter(is_lan);
        at_home.any(|open| {
            open.fate != Fate::Closing
                && (Some(open.since) >= newest || open.heard.is_some_and(|at| Some(at) >= newest))
        })
    }

    /// The direct connection `id` turns out to be on the LAN: the peer has said that the address which
    /// it came from is its own. For any other `link` nothing changes.
    pub(super) fn relink(&mut self, id: ConnectionId, link: Link, now: Instant) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let (peer, before) = (connection.peer, connection.link);
        if !matches!(before, Link::Direct { lan: false, .. })
            || !matches!(link, Link::Direct { lan: true, .. })
            // The books take it for ended, or nearly.
            || connection.fate != Fate::Stays
        {
            return;
        }
        connection.link = link;
        if let Some(addr) = connection.reached.take() {
            for joined in self.joined.values_mut() {
                joined.friends.reached_at_home(peer, &addr);
            }
        }
        // In this order, for with the last link the peer would be lost.
        self.every_book(now, |book, at| book.link_up(peer, link, at));
        self.every_book(now, |book, at| book.link_down(peer, before, at));
    }

    pub(super) fn ping_answered(&mut self, id: ConnectionId, rtt: Duration, now: Instant) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        connection.failed_pings = 0;
        connection.heard = connection.heard.max(now.checked_sub(rtt));
        let (peer, link) = (connection.peer, connection.link);
        self.every_book(now, |book, at| {
            book.heard(peer, link, at.saturating_sub(rtt));
            Vec::new()
        });
        let others = self.connections.values().filter(|other| other.peer == peer);
        // The status shows the best link, so this is to be its time.
        if others.map(|other| other.link).max() == Some(link) {
            self.every_book(now, |book, _| {
                book.rtt(peer, rtt);
                Vec::new()
            });
        }
    }

    /// After too many of them the link is dead: it counts as ended from then on, and its streams end.
    /// That it is closed may be told seconds later, and finds nothing left to do.
    pub(super) fn ping_failed(&mut self, id: ConnectionId, now: Instant) {
        if let Some(connection) = self.connections.get_mut(&id) {
            connection.failed_pings += 1;
            if connection.failed_pings == FAILED_PINGS - 1 {
                self.todo.push_back(Todo::Close(id));
                self.disconnected(id, now);
            }
        }
    }

    /// Does what has come due. To be called after every event.
    pub(super) fn tick(&mut self, now: Instant, is_relay: impl Fn(&PeerId) -> bool) {
        self.part(now, &is_relay);
        self.close_spared(now);
        if now < self.next_tick {
            return;
        }
        self.next_tick = now + TICK;
        let late: Vec<_> = self
            .challenges
            .iter()
            .filter(|(_, sent)| sent.until <= now)
            .map(|(request, _)| *request)
            .collect();
        for request in late {
            self.answered(request, None, now);
        }
        let due: Vec<_> = self
            .unproven
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(peer, _)| *peer)
            .collect();
        for peer in due {
            if is_relay(&peer) {
                // Until it is none.
                self.unproven.insert(peer, now + UNPROVEN_LASTS);
                continue;
            }
            self.unproven.remove(&peer);
            // The end of a challenge under way brings it back here.
            if !self.is_needed(&peer) {
                self.disconnect(peer);
            }
        }
        for (id, joined) in &mut self.joined {
            for peer in self.proven.of(*id) {
                joined.friends.still_met(peer, self.clock);
            }
        }
        self.every_book(now, Book::tick);
        self.forget_unneeded_versions();
    }

    /// When to call [`Self::tick`] if nothing happens before.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let ticks = !self.joined.is_empty() || !self.unproven.is_empty();
        let spared = self.connections.values().filter(|c| c.fate == Fate::Spared);
        let spared = spared.filter(|connection| !self.is_left_to_peer(connection));
        // The end of a hold is told by itself.
        let free = spared.filter_map(|connection| connection.trunk.free_at());
        let partings = self.partings.iter().map(|parting| parting.until);
        let ticks = ticks.then_some(self.next_tick);
        free.chain(partings).chain(ticks).min()
    }

    /// Returns when a connection is no longer held by any stream. [`Self::tick`] is due then.
    pub(super) async fn freed(&self) {
        self.freed.notified().await;
    }

    /// The connection on which to open a stream to `peer`: the best there is, and of equal ones the
    /// newest, which is the one that stays. With the stream's place on it, held already if the
    /// stream needs a direct one.
    pub(super) fn route(
        &self,
        peer: &PeerId,
        need: Need,
    ) -> Result<(ConnectionId, Place), OpenError> {
        if !self.is_verified(peer) {
            return Err(OpenError::NotMember);
        }
        let (id, best) = self.best(peer).ok_or(OpenError::NotConnected)?;
        let place = best.trunk.place(Side::Opener);
        if need == Need::Direct {
            if !matches!(best.link, Link::Direct { .. }) {
                return Err(OpenError::NoDirectLink);
            }
            place.hold();
        }
        Ok((id, place))
    }

    /// Of the connections to `peer` that are to stay.
    fn best(&self, peer: &PeerId) -> Option<(ConnectionId, &Connection)> {
        self.connections
            .iter()
            .filter(|(_, open)| open.peer == *peer && open.fate == Fate::Stays)
            .filter(|(_, open)| open.link != Link::None)
            .max_by_key(|(id, open)| (open.link, **id))
            .map(|(id, open)| (*id, open))
    }

    /// Whether only the other end may close `lesser` because there is a better one, or another as
    /// good: it leads, and may want to keep just this one. If it does not close it, there is one too
    /// many, which does no harm.
    fn is_left_to_peer(&self, lesser: &Connection) -> bool {
        let is_direct = |open: &Connection| matches!(open.link, Link::Direct { .. });
        !leads(self.me, lesser.peer)
            && is_direct(lesser)
            && self.best(&lesser.peer).is_some_and(|(_, best)| {
                let (first, last) = (best.since.min(lesser.since), best.since.max(lesser.since));
                is_direct(best) && last - first < DIALS_CROSS
            })
    }

    /// For a stream that came in on `connection`. `None` if that is gone or on its way.
    pub(super) fn place_on(&self, connection: ConnectionId) -> Option<Place> {
        let connection = self.connections.get(&connection)?;
        (connection.fate != Fate::Closing).then(|| connection.trunk.place(Side::Accepter))
    }

    /// A stream that came in on `connection` is given out now, and may be held soon. Does nothing for
    /// a peer that is not verified, nor for a relayed connection: what needs to last does not go there.
    pub(super) fn given_out(&self, connection: ConnectionId, now: Instant) {
        if let Some(open) = self.connections.get(&connection)
            && matches!(open.link, Link::Direct { .. })
            && self.is_verified(&open.peer)
        {
            open.trunk.stay_until(now + HELD_WITHIN);
        }
    }

    #[cfg(test)]
    pub(super) fn links_to(&self, peer: &PeerId) -> Vec<(ConnectionId, Link)> {
        let to_peer = self.connections.iter().filter(|(_, c)| c.peer == *peer);
        to_peer.map(|(id, open)| (*id, open.link)).collect()
    }

    /// The next thing to do, if any.
    pub(super) fn next(&mut self) -> Option<Todo> {
        self.todo.pop_front()
    }

    /// The peers whose connections are to stay open: members, and those that are being asked. The
    /// library keeps a relay's by itself, and only the one that the reservation is on.
    pub(super) fn kept(&self) -> HashSet<PeerId> {
        self.peers().filter(|peer| self.is_needed(peer)).collect()
    }

    /// Whoever is listed in some network and not as rejected.
    pub(super) fn members(&self) -> HashSet<PeerId> {
        let books = self.joined.values().map(|joined| &joined.book);
        books
            .flat_map(Book::members)
            .filter(|member| !matches!(member.state, MemberState::Rejected(_)))
            .map(|member| member.peer_id)
            .collect()
    }

    /// Whoever is listed in some network.
    pub(super) fn listed(&self) -> HashSet<PeerId> {
        let books = self.joined.values().map(|joined| &joined.book);
        books
            .flat_map(Book::members)
            .map(|member| member.peer_id)
            .collect()
    }

    /// Whether `peer` is one of [`Self::listed`].
    pub(super) fn is_listed(&self, peer: &PeerId) -> bool {
        let mut books = self.joined.values().map(|joined| &joined.book);
        books.any(|book| book.lists(peer))
    }

    /// Whoever is connected, or may be, for the sake of a network: [`Self::members`], and those that
    /// have just left one or are being told that this node did. They may be on the LAN, so a
    /// connection to one of them is no sign of the internet.
    pub(super) fn met(&self) -> HashSet<PeerId> {
        let mut met = self.members();
        met.extend(self.partings.iter().map(|parting| parting.peer));
        let listed = self.listed();
        // The others among these are rejected.
        met.extend(self.unproven.keys().filter(|peer| !listed.contains(peer)));
        met
    }

    /// Whether the node was asked to close this connection.
    pub(super) fn is_closing(&self, connection: ConnectionId) -> bool {
        let connection = self.connections.get(&connection);
        connection.is_some_and(|connection| connection.fate == Fate::Closing)
    }

    /// The peers being dialled or asked.
    pub(super) fn in_flight(&self) -> HashSet<PeerId> {
        let asked = self.challenges.values().map(|sent| sent.peer);
        let dialled = self.dials.iter().map(|dial| dial.peer);
        dialled.chain(asked).collect()
    }

    /// `peer` said in its introduction what it speaks. What is kept of its version lasts while it
    /// is connected or listed in a book.
    pub(super) fn introduced(&mut self, peer: PeerId, protocols: &[StreamProtocol]) {
        match super::member::fits(protocols) {
            None => {}
            Some(None) => {
                self.other_versions.remove(&peer);
            }
            Some(Some(version)) => {
                let is_known =
                    self.peers().any(|connected| connected == peer) || self.is_listed(&peer);
                if is_known {
                    self.other_versions.insert(peer, version);
                } else {
                    self.other_versions.remove(&peer);
                }
            }
        }
    }

    /// What `peer` said of its version, if it is of another one than ours.
    #[cfg(test)]
    pub(super) fn other_version(&self, peer: &PeerId) -> Option<OtherVersion> {
        self.other_versions.get(peer).copied()
    }

    /// Drops what is known of a version that is no longer of a peer that is connected or listed.
    fn forget_unneeded_versions(&mut self) {
        if self.other_versions.is_empty() {
            return;
        }
        let connected: HashSet<_> = self.peers().collect();
        let joined = &self.joined;
        let is_listed = |peer: &PeerId| joined.values().any(|joined| joined.book.lists(peer));
        self.other_versions
            .retain(|peer, _| connected.contains(peer) || is_listed(peer));
    }

    /// Sorted by network id.
    pub(super) fn status(&self) -> Vec<NetworkStatus> {
        let status = |(id, joined): (&NetworkId, &Joined)| {
            let mut members = joined.book.members();
            for member in &mut members {
                member.other_version = self.other_versions.get(&member.peer_id).copied();
            }
            NetworkStatus {
                id: *id,
                announced: joined.announced,
                looked_up: joined.looked_up,
                members,
            }
        };
        self.joined.iter().map(status).collect()
    }

    fn at(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started)
    }

    fn by_key(&mut self, key: Key) -> Option<&mut Joined> {
        self.joined.values_mut().find(|joined| joined.key() == key)
    }

    /// Whoever is connected. A peer comes once for each connection.
    fn peers(&self) -> impl Iterator<Item = PeerId> {
        self.connections.values().map(|connection| connection.peer)
    }

    /// Whether there is a connection to `peer` that a book counts.
    fn is_linked(&self, peer: PeerId) -> bool {
        let mut open = self.connections.values();
        open.any(|open| open.peer == peer && open.link != Link::None)
    }

    pub(super) fn is_verified(&self, peer: &PeerId) -> bool {
        let mut books = self.joined.values().map(|joined| &joined.book);
        books.any(|book| book.is_verified(peer))
    }

    /// Whether some network has it as a verified member, or is having it prove that it is one, or is
    /// about to.
    fn is_needed(&self, peer: &PeerId) -> bool {
        let is_to_ask = |todo: &Todo| matches!(todo, Todo::Challenge(asked, _) if asked == peer);
        self.is_verified(peer)
            || self.challenges.values().any(|sent| sent.peer == *peer)
            || self.todo.iter().any(is_to_ask)
    }

    /// Whether streams hold the connections or not.
    fn disconnect(&mut self, peer: PeerId) {
        for (id, connection) in &mut self.connections {
            if connection.peer == peer {
                connection.close();
                self.todo.push_back(Todo::Close(*id));
            }
        }
    }

    /// Closes those of `ids` that no stream holds, and has the others closed later.
    fn close_unless_held(&mut self, ids: impl IntoIterator<Item = ConnectionId>, now: Instant) {
        for id in ids {
            let open = self.connections.get(&id);
            let left_to_peer = open.is_some_and(|open| self.is_left_to_peer(open));
            if let Some(connection) = self.connections.get_mut(&id)
                && connection.close_unless_held(left_to_peer, now)
            {
                self.todo.push_back(Todo::Close(id));
            }
        }
    }

    /// Closes the connections that were spared for a stream and no longer have to be.
    fn close_spared(&mut self, now: Instant) {
        let spared = |(id, connection): (&ConnectionId, &Connection)| {
            (connection.fate == Fate::Spared).then_some(*id)
        };
        let spared: Vec<_> = self.connections.iter().filter_map(spared).collect();
        self.close_unless_held(spared, now);
    }

    fn tell_dial_failed(&mut self, dial: &Dial, now: Instant) {
        let (asked, at) = (self.at(dial.asked), self.at(now));
        for id in &dial.networks {
            if let Some(joined) = self.joined.get_mut(id) {
                joined.book.dial_failed(dial.peer, asked, at);
            }
        }
    }

    fn every_book(&mut self, now: Instant, tell: impl Fn(&mut Book, Duration) -> Vec<Action>) {
        let at = self.at(now);
        let actions: Vec<_> = self
            .joined
            .iter_mut()
            .map(|(id, joined)| (*id, tell(&mut joined.book, at)))
            .collect();
        for (id, actions) in actions {
            self.act(id, actions, now);
        }
    }

    /// Dials `peer` for the network `id`, or shares a dial that goes to the same addresses.
    fn dial(&mut self, peer: PeerId, id: NetworkId, now: Instant) {
        let Some(joined) = self.joined.get_mut(&id) else {
            return;
        };
        let places = joined.places.entry(peer).or_default();
        let addrs = places.addrs();
        let position = |which: &dyn Fn(&Dial) -> bool| {
            let mut dials = self.dials.iter();
            dials.position(|dial| dial.peer == peer && which(dial))
        };
        // Its own may still be under way: a connection has come and gone since.
        let there = position(&|dial| dial.networks.contains(&id));
        let there = there.or_else(|| position(&|dial| dial.goes_to(&addrs)));
        let Some(there) = there else {
            places.dialled();
            self.todo.push_back(Todo::Dial(peer, addrs.clone()));
            self.dials.push(Dial {
                peer,
                networks: vec![id],
                connection: None,
                addrs,
                left_out: Vec::new(),
                asked: now,
            });
            return;
        };
        let dial = &mut self.dials[there];
        if !dial.networks.contains(&id) {
            dial.networks.push(id);
        }
        let has_begun = dial.connection.is_some() || !dial.left_out.is_empty();
        let is_news = places.has_news();
        if dial.goes_to(&addrs) && !(has_begun && is_news) {
            places.dialled();
        } else if is_news || !places.was_dialled() {
            joined.book.dial_again(peer);
        }
    }

    /// Turns what the book of `id` asks for into things to do.
    fn act(&mut self, id: NetworkId, actions: Vec<Action>, now: Instant) {
        for action in actions {
            match action {
                Action::Dial(peer) => self.dial(peer, id, now),
                Action::Challenge(peer) => self.todo.push_back(Todo::Challenge(peer, id)),
                Action::Close { peer, link } => {
                    let closes = |(id, connection): (&ConnectionId, &Connection)| {
                        ((connection.peer, connection.link) == (peer, link)).then_some(*id)
                    };
                    let ids: Vec<_> = self.connections.iter().filter_map(closes).collect();
                    self.close_unless_held(ids, now);
                }
                // The one begun last is kept: when a member restarts, the connection from before
                // may be dead without this end knowing yet. Ids go up from one to the next. Several
                // books may ask, and must mean the same one.
                Action::CloseExtra { peer, link } => {
                    let same = |(_, connection): &(&ConnectionId, &Connection)| {
                        (connection.peer, connection.link) == (peer, link)
                    };
                    let ids = self.connections.iter().filter(same).map(|(id, _)| *id);
                    let mut ids: Vec<_> = ids.collect();
                    ids.sort_unstable();
                    ids.pop();
                    self.close_unless_held(ids, now);
                }
                Action::LookupNow => {
                    if let Some(joined) = self.joined.get_mut(&id) {
                        joined.lookup_now = true;
                    }
                }
            }
        }
    }
}

/// Those of `addrs`, which were announced for `peer`, that it is worth dialling on: directly at an
/// address that everyone can dial, or through a relay at such an address. Without the peer's own
/// id.
fn dialable(peer: PeerId, addrs: &[(Multiaddr, Minutes)], switches: TestSwitches) -> Addrs {
    let mut worth_it = Addrs::new();
    for (addr, at) in addrs {
        let mut parts: Vec<_> = addr.iter().collect();
        if parts.last() == Some(&Protocol::P2p(peer)) {
            parts.pop();
        }
        let is_relayed = parts.last() == Some(&Protocol::P2pCircuit);
        let mut hop = parts.clone();
        if is_relayed {
            hop.pop();
        }
        let allowed = if is_relayed {
            switches.for_servers()
        } else {
            switches
        };
        // The relay is named, and nobody else is.
        let named = matches!(hop.last(), Some(Protocol::P2p(_)));
        let names = hop.iter().filter(|part| matches!(part, Protocol::P2p(_)));
        let names = names.count();
        let hop: Multiaddr = hop.into_iter().collect();
        if (named, names) != (is_relayed, usize::from(is_relayed))
            || swarm::open_to_all(&hop, allowed).is_none()
            // The book dials only those that it has no link to.
            || (switches.relay_first && !is_relayed)
        {
            continue;
        }
        worth_it.push((parts.into_iter().collect(), *at));
    }
    worth_it
}

/// Where `me` is by its `own` addresses, for somebody else who judges them by the same rules.
pub(super) fn way_to<'a>(
    me: PeerId,
    own: impl Iterator<Item = &'a Multiaddr>,
    switches: TestSwitches,
) -> Option<Way> {
    let own: Addrs = own.map(|addr| (addr.clone(), NO_TIME)).collect();
    let best = best_of(dialable(me, &own, switches), NO_TIME);
    Way::new(me, best.into_iter().map(|(addr, _)| addr))
}

#[cfg(test)]
mod tests;
