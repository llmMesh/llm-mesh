//! Finding strangers who share a key. The rest of the node does not know which network answers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::{Instant, SystemTime};

use libp2p::swarm::SwarmEvent;
use libp2p::{Multiaddr, PeerId, Swarm, identify, kad};

use super::TestSwitches;
use super::dht::{Budget, Courier, Request, Return, Search};
use super::machines::Machines;
use super::swarm::{self, Behaviour, BehaviourEvent};
use crate::addr::is_relayed;
use crate::keys::{NetworkKeys, dht_key};
use crate::seal::{Minutes, minutes, seal};
use crate::status::{Requests, StepKind};

/// What is announced and looked up: see [`crate::keys::dht_key`].
pub(super) type Key = [u8; 34];

/// What a network is announced under, and what seals and opens the addresses there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct AnnounceKeys {
    pub key: Key,
    pub announcement: [u8; 32],
}

/// A network on which nodes announce themselves under keys.
pub(super) trait Discovery {
    /// Tells the network that this node is to be found under the key, at `addrs`, which only
    /// holders of the keys can read. `at` is now. [`Found::Announced`] tells how it went. `None`
    /// if it could not be begun. If one for the same key is still looking for whom to tell, that
    /// one takes `addrs` and no other is begun.
    fn announce(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        keys: &AnnounceKeys,
        addrs: &[Multiaddr],
        at: Minutes,
    ) -> Option<QueryRef>;

    /// Asks who announces the key. Ends with [`Found::LookupDone`]. `None` if it could not be
    /// begun. While one for the same key is under way, that one is returned and no other begun.
    fn lookup(&mut self, swarm: &mut Swarm<Behaviour>, keys: &AnnounceKeys) -> Option<QueryRef>;

    /// Whether there is anyone to ask. If not, a lookup ends at once with nobody.
    fn can_look_up(&mut self, swarm: &mut Swarm<Behaviour>) -> bool;

    /// Whether a search for servers is under way, which may need whoever is connected.
    fn is_busy(&self, swarm: &Swarm<Behaviour>) -> bool;

    /// The servers of which an answer is awaited, also once the search is over.
    fn in_flight(&self) -> HashSet<PeerId>;

    /// Ends what the network does by itself to meet servers. As long as `relays_missing` it may
    /// look for servers near this node, on the way to which it meets some that relay.
    fn limit_walk(&mut self, swarm: &mut Swarm<Behaviour>, relays_missing: bool);

    /// Goes on with every announce and lookup. To be called after every event, after a new one was
    /// begun, and at [`Self::deadline`].
    fn advance(&mut self, swarm: &mut Swarm<Behaviour>, now: Instant) -> Vec<Found>;

    /// When to call [`Self::advance`] if nothing happens before.
    fn deadline(&mut self, now: Instant) -> Option<Instant>;

    /// What began, given as `None`, and what ended since the last call.
    fn steps(&mut self, swarm: &Swarm<Behaviour>) -> Vec<(StepKind, Option<Requests>)>;

    /// Ends an announce and a lookup of `key` that are under way without another word. The network
    /// keeps what it was told for as long as it does.
    fn withdraw(&mut self, key: Key);

    /// To be called with every event of `swarm`, before the next one is taken from it. Takes out of
    /// it what is meant for this.
    fn on_event(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        event: &mut SwarmEvent<BehaviourEvent>,
        now: Instant,
    ) -> Vec<Found>;
}

/// An announce or a lookup under way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct QueryRef(u64);

/// `Debug` shows no key and no address.
#[derive(PartialEq)]
pub(super) enum Found {
    /// An announce has worked, `ok`, or has not. Said once, as soon as it is certain, while others
    /// may still be told. It has worked if half of the servers that were to be told have taken it,
    /// or 10: beside a liar half of them may be invented.
    Announced { key: Key, ok: bool },
    /// `peer`, never this node, announces `key`. `addrs` are the best that the lookup has given for
    /// it so far, one at least, each with the time at which it was announced. Said again when there
    /// are others, or later times. May come after the end of the lookup.
    Machine {
        key: Key,
        peer: PeerId,
        addrs: Vec<(Multiaddr, Minutes)>,
    },
    /// A lookup ended, having found this many machines, and this many entries that no holder of the
    /// keys has made for the machine that they name.
    LookupDone {
        key: Key,
        machines: usize,
        ignored: usize,
    },
}

/// Addresses in an announcement: as many as a reader keeps.
const ANNOUNCED_AT_MOST: usize = 8;
/// Of the servers nearest to a key that this node knows, a search begins with this many. They are one
/// line: who has chosen its names for the key may be all of them.
const NEAR_SEEDS: usize = 20;
/// It begins with this many others too, each a line of its own. They are drawn by lot, so nobody can
/// see to it that they are its own without being most of the servers that this node knows.
const OTHER_SEEDS: usize = 5;
/// The library's walk is ended after as many answers. It is after the 20 servers nearest to this
/// node, and while one of them is silent, for up to 10 s, it asks all it hears of, farther and
/// farther away.
const ENOUGH_FOR_A_WALK: u32 = 100;
/// An announce that so many servers have taken has worked, however many others were told.
const ENOUGH_TOLD: usize = 10;

/// The public IPFS network's DHT, through its provider records.
pub(super) struct IpfsDht {
    switches: TestSwitches,
    /// Each announce and lookup, in the order in which they began.
    jobs: BTreeMap<u64, Job>,
    next_job: u64,
    courier: Courier<Purpose>,
    /// Not told by [`Discovery::steps`] yet.
    steps: Vec<(StepKind, Option<Requests>)>,
    /// The library's queries under way at the last look, or that an event has told of since.
    walks: HashMap<kad::QueryId, Walk>,
}

/// What a server is asked or told for: which job, and which part of it.
#[derive(Clone, Copy)]
struct Purpose {
    job: u64,
    part: Part,
}

#[derive(Clone, Copy)]
enum Part {
    Search,
    Tell,
}

struct Job {
    keys: AnnounceKeys,
    /// From the first [`Discovery::advance`] on.
    search: Option<Search>,
    /// It asks nobody any more. Answers may still come.
    has_searched: bool,
    aim: Aim,
}

enum Aim {
    LookUp {
        budget: Budget,
        machines: Machines,
        ignored: usize,
    },
    Announce {
        /// Sealed.
        addrs: Vec<Multiaddr>,
        /// The search included.
        requests: Requests,
        /// Servers that were to be told.
        told: usize,
        /// Those of them that have neither taken it nor failed yet.
        open: usize,
        /// Those that have taken it.
        took: usize,
        /// [`Found::Announced`] was said.
        is_said: bool,
    },
}

#[cfg(test)]
impl IpfsDht {
    /// Tells a server something that belongs to no announce.
    pub(super) fn tell_raw(&mut self, swarm: &mut Swarm<Behaviour>, to: PeerId, at: Multiaddr) {
        let purpose = Purpose {
            job: u64::MAX,
            part: Part::Tell,
        };
        let request = Request::Tell {
            key: [1; 34],
            addrs: vec![at.clone()],
        };
        assert!(self.courier.send(swarm, to, vec![at], request, purpose));
    }
}

/// The library's own search for servers near this node.
#[derive(Default)]
struct Walk {
    requests: Requests,
    /// [`Discovery::steps`] has told of its beginning.
    told: bool,
    /// Its last event has come. One that is cut short leaves the library's list before that.
    done: bool,
}

impl AnnounceKeys {
    pub(super) fn of(keys: &NetworkKeys) -> Self {
        Self {
            key: dht_key(&keys.discovery),
            announcement: keys.announcement,
        }
    }
}

impl fmt::Debug for AnnounceKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AnnounceKeys")
    }
}

impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Announced { ok, .. } => write!(f, "Announced({ok})"),
            Self::Machine { peer, addrs, .. } => write!(f, "Machine({peer}, {})", addrs.len()),
            Self::LookupDone {
                machines, ignored, ..
            } => write!(f, "LookupDone({machines}, {ignored})"),
        }
    }
}

impl Job {
    fn kind(&self) -> StepKind {
        match self.aim {
            Aim::LookUp { .. } => StepKind::Lookup,
            Aim::Announce { .. } => StepKind::Announce,
        }
    }

    /// What it has cost so far, unless its end was told already.
    fn unfinished(&self) -> Option<Requests> {
        if !self.has_searched {
            let search = self.search.as_ref();
            return Some(search.map(Search::requests).unwrap_or_default());
        }
        match self.aim {
            Aim::Announce { requests, open, .. } if open > 0 => Some(requests),
            _ => None,
        }
    }

    fn question(&self) -> Request {
        let AnnounceKeys { key, announcement } = self.keys;
        match &self.aim {
            Aim::LookUp { budget, .. } => Request::Ask {
                key,
                announcement,
                budget: budget.clone(),
            },
            Aim::Announce { .. } => Request::Nearer { key },
        }
    }
}

impl IpfsDht {
    pub(super) fn new(switches: TestSwitches) -> Self {
        Self {
            switches,
            jobs: BTreeMap::new(),
            next_job: 0,
            courier: Courier::new(),
            steps: Vec::new(),
            walks: HashMap::new(),
        }
    }

    fn begin(&mut self, keys: AnnounceKeys, aim: Aim) -> QueryRef {
        let id = self.next_job;
        self.next_job += 1;
        let job = Job {
            keys,
            search: None,
            has_searched: false,
            aim,
        };
        self.steps.push((job.kind(), None));
        self.jobs.insert(id, job);
        QueryRef(id)
    }

    /// The one for `key` that still searches.
    fn searching(&mut self, key: Key, kind: StepKind) -> Option<(QueryRef, &mut Job)> {
        let mut jobs = self.jobs.iter_mut();
        let (&id, job) =
            jobs.find(|(_, job)| job.keys.key == key && job.kind() == kind && !job.has_searched)?;
        Some((QueryRef(id), job))
    }

    /// Lets Kademlia know where else a server can be reached: by itself it knows only the address
    /// that was dialled. Without the names in the addresses, which may be anybody's: it adds the
    /// server's own.
    fn learn(&self, swarm: &mut Swarm<Behaviour>, peer: &PeerId, info: &identify::Info) {
        if info.protocols.contains(&swarm::KAD) {
            for addr in open_to_all(&info.listen_addrs, self.switches) {
                swarm
                    .behaviour_mut()
                    .kad
                    .add_address(peer, swarm::without_peer(addr));
            }
        }
    }

    fn count_walk(&mut self, id: kad::QueryId, stats: &kad::QueryStats, is_last: bool) {
        // Each event has the figures of one part of the walk.
        let walk = self.walks.entry(id).or_default();
        walk.requests.sent += stats.num_requests();
        walk.requests.answered += stats.num_successes();
        walk.done = is_last;
    }

    /// Asks whoever is next, and ends the search if there is nobody left to wait for.
    fn go_on(&mut self, swarm: &mut Swarm<Behaviour>, id: u64, now: Instant) -> Option<Found> {
        let job = self.jobs.get_mut(&id)?;
        if job.has_searched {
            return None;
        }
        let question = job.question();
        let (key, switches) = (job.keys.key, self.switches);
        let search = job
            .search
            .get_or_insert_with(|| Search::new(&key, seeds(swarm, &key, switches), switches, now));
        while let Some((peer, addrs)) = search.next(now) {
            let purpose = Purpose {
                job: id,
                part: Part::Search,
            };
            let courier = &mut self.courier;
            if !courier.send(swarm, peer, addrs, question.clone(), purpose) {
                search.failed(peer, now);
            }
        }
        if !search.is_over(now) {
            return None;
        }
        job.has_searched = true;
        match &mut job.aim {
            Aim::LookUp {
                machines, ignored, ..
            } => {
                self.steps.push((StepKind::Lookup, Some(search.requests())));
                Some(Found::LookupDone {
                    key,
                    machines: machines.count(),
                    ignored: *ignored,
                })
            }
            Aim::Announce {
                addrs,
                requests,
                told,
                open,
                is_said,
                ..
            } => {
                *requests = search.requests();
                let to_tell = search.to_tell();
                *told = to_tell.len();
                for (peer, at) in to_tell {
                    let addrs = addrs.clone();
                    let purpose = Purpose {
                        job: id,
                        part: Part::Tell,
                    };
                    let courier = &mut self.courier;
                    if courier.send(swarm, peer, at, Request::Tell { key, addrs }, purpose) {
                        *open += 1;
                        requests.sent += 1;
                    }
                }
                if *open == 0 {
                    self.steps.push((StepKind::Announce, Some(*requests)));
                } else if *open >= enough(*told) {
                    return None;
                }
                // Too few can be told, whatever they answer.
                *is_said = true;
                Some(Found::Announced { key, ok: false })
            }
        }
    }

    /// A server has answered, or will not.
    fn ended(&mut self, me: &PeerId, back: Return<Purpose>, now: Instant) -> Vec<Found> {
        let Return {
            what_for,
            from,
            answer,
        } = back;
        let Some(job) = self.jobs.get_mut(&what_for.job) else {
            return Vec::new();
        };
        let key = job.keys.key;
        match (what_for.part, &mut job.aim) {
            (Part::Search, aim) => {
                let Some(search) = &mut job.search else {
                    return Vec::new();
                };
                let Some(mut answer) = answer else {
                    search.failed(from, now);
                    return Vec::new();
                };
                search.answered(from, answer.nearer, now);
                let Aim::LookUp {
                    machines, ignored, ..
                } = aim
                else {
                    return Vec::new();
                };
                *ignored += answer.ignored;
                // What this node announces opens like that of the others.
                answer.found.retain(|announcer| announcer.peer != *me);
                let news = machines.add(answer.found, minutes(SystemTime::now()));
                let machine = |(peer, addrs)| Found::Machine { key, peer, addrs };
                news.into_iter().map(machine).collect()
            }
            (
                Part::Tell,
                Aim::Announce {
                    requests,
                    told,
                    open,
                    took,
                    is_said,
                    ..
                },
            ) => {
                *open -= 1;
                if answer.is_some() {
                    requests.answered += 1;
                    *took += 1;
                }
                if *open == 0 {
                    self.steps.push((StepKind::Announce, Some(*requests)));
                }
                let enough = enough(*told);
                let ok = *took >= enough;
                let is_certain = ok || *took + *open < enough;
                if !is_certain || std::mem::replace(is_said, true) {
                    return Vec::new();
                }
                vec![Found::Announced { key, ok }]
            }
            (Part::Tell, Aim::LookUp { .. }) => Vec::new(),
        }
    }
}

/// How many have to take an announce that `told` servers were to be told.
fn enough(told: usize) -> usize {
    told.div_ceil(2).min(ENOUGH_TOLD)
}

fn open_to_all(addrs: &[Multiaddr], switches: TestSwitches) -> impl Iterator<Item = &Multiaddr> {
    let open = move |addr: &&Multiaddr| swarm::open_to_all(addr, switches).is_some();
    addrs.iter().filter(open)
}

/// Whether a server is known that everybody can dial.
fn knows_a_server(swarm: &mut Swarm<Behaviour>, switches: TestSwitches) -> bool {
    let kad = &mut swarm.behaviour_mut().kad;
    kad.kbuckets().any(|bucket| {
        let mut servers = bucket.iter();
        servers.any(|server| {
            let mut addrs = server.node.value.iter();
            addrs.any(|addr| swarm::open_to_all(addr, switches).is_some())
        })
    })
}

/// Servers to begin a search for `key` with, line by line, at the addresses that everybody can dial.
fn seeds(
    swarm: &mut Swarm<Behaviour>,
    key: &Key,
    switches: TestSwitches,
) -> Vec<Vec<(PeerId, Vec<Multiaddr>)>> {
    let key = kad::KBucketKey::new(kad::RecordKey::new(key));
    let mut known = Vec::new();
    for bucket in swarm.behaviour_mut().kad.kbuckets() {
        for server in bucket.iter() {
            let addrs = server.node.value.iter();
            let open = |addr: &&Multiaddr| swarm::open_to_all(addr, switches).is_some();
            let addrs: Vec<_> = addrs.filter(open).cloned().collect();
            if !addrs.is_empty() {
                let peer = server.node.key;
                known.push((peer.distance(&key), (*peer.preimage(), addrs)));
            }
        }
    }
    known.sort_by_key(|(distance, _)| *distance);
    in_lines(known.into_iter().map(|(_, server)| server).collect())
}

/// Of `known`, the nearest first, those that a search begins with. If there are few, they have lines of
/// their own before any share one: at a first search they are the bootstrap peers.
fn in_lines<T>(mut known: Vec<T>) -> Vec<Vec<T>> {
    let near = known.len().saturating_sub(OTHER_SEEDS).min(NEAR_SEEDS);
    let mut others = known.split_off(near);
    let mut lines = vec![known];
    while lines.len() <= OTHER_SEEDS && !others.is_empty() {
        let any = getrandom::u64().expect("the operating system provides random bytes");
        lines.push(vec![
            others.swap_remove((any % others.len() as u64) as usize),
        ]);
    }
    lines.retain(|line| !line.is_empty());
    lines
}

/// What this node tells of itself: the addresses, relayed ones chosen first, each sealed by itself.
/// What cannot be sealed is left out.
pub(super) fn sealed(
    keys: &AnnounceKeys,
    me: &PeerId,
    addrs: &[Multiaddr],
    at: Minutes,
) -> Vec<Multiaddr> {
    let (relayed, direct): (Vec<_>, Vec<_>) = addrs.iter().partition(|addr| is_relayed(addr));
    let mut sealed: Vec<_> = relayed
        .into_iter()
        .chain(direct)
        .filter_map(|addr| seal(&keys.announcement, me, at, addr))
        .take(ANNOUNCED_AT_MOST)
        .collect();
    // In the order in which they were chosen they would tell which are relayed. Each begins with
    // random bytes, so this order tells nothing.
    sealed.sort_unstable();
    sealed
}

impl Discovery for IpfsDht {
    fn announce(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        keys: &AnnounceKeys,
        addrs: &[Multiaddr],
        at: Minutes,
    ) -> Option<QueryRef> {
        let new = sealed(keys, swarm.local_peer_id(), addrs, at);
        if new.is_empty() {
            return None;
        }
        if let Some((query, job)) = self.searching(keys.key, StepKind::Announce)
            && let Aim::Announce { addrs, .. } = &mut job.aim
        {
            *addrs = new;
            return Some(query);
        }
        let aim = Aim::Announce {
            addrs: new,
            requests: Requests::default(),
            told: 0,
            open: 0,
            took: 0,
            is_said: false,
        };
        Some(self.begin(*keys, aim))
    }

    fn lookup(&mut self, _: &mut Swarm<Behaviour>, keys: &AnnounceKeys) -> Option<QueryRef> {
        if let Some((query, _)) = self.searching(keys.key, StepKind::Lookup) {
            return Some(query);
        }
        let aim = Aim::LookUp {
            budget: Budget::new(),
            machines: Machines::default(),
            ignored: 0,
        };
        Some(self.begin(*keys, aim))
    }

    fn can_look_up(&mut self, swarm: &mut Swarm<Behaviour>) -> bool {
        knows_a_server(swarm, self.switches)
    }

    fn is_busy(&self, swarm: &Swarm<Behaviour>) -> bool {
        // The library does not tell which peers its walk still counts on.
        self.jobs.values().any(|job| !job.has_searched)
            || swarm.behaviour().kad.iter_queries().next().is_some()
    }

    fn in_flight(&self) -> HashSet<PeerId> {
        self.courier.servers().collect()
    }

    /// The library starts a bootstrap query whenever a server enters a table of fewer than 20. The
    /// query's first part looks for this node's own neighbours. The others, one for each bucket,
    /// serve nodes that others ask: on the public network they are some 3000 requests, and the
    /// lookup of a key finds its own way without them.
    fn limit_walk(&mut self, swarm: &mut Swarm<Behaviour>, relays_missing: bool) {
        for mut query in swarm.behaviour_mut().kad.iter_queries_mut() {
            let kad::QueryInfo::Bootstrap { remaining, .. } = query.info() else {
                continue;
            };
            // Its next part begins after the event of this one, and is ended here in turn.
            let is_over = remaining.is_some() || !relays_missing;
            if is_over || query.stats().num_successes() >= ENOUGH_FOR_A_WALK {
                query.finish();
            }
        }
    }

    fn advance(&mut self, swarm: &mut Swarm<Behaviour>, now: Instant) -> Vec<Found> {
        let mut found = Vec::new();
        for id in self.jobs.keys().copied().collect::<Vec<_>>() {
            found.extend(self.go_on(swarm, id, now));
        }
        // A late answer may still name somebody.
        let awaited: HashSet<_> = self
            .courier
            .purposes()
            .map(|what_for| what_for.job)
            .collect();
        self.jobs
            .retain(|id, job| !job.has_searched || awaited.contains(id));
        found
    }

    fn deadline(&mut self, now: Instant) -> Option<Instant> {
        let searching = self.jobs.values_mut().filter(|job| !job.has_searched);
        let due = |job: &mut Job| match &mut job.search {
            Some(search) => search.next_due(now),
            None => Some(now),
        };
        searching.filter_map(due).min()
    }

    fn steps(&mut self, swarm: &Swarm<Behaviour>) -> Vec<(StepKind, Option<Requests>)> {
        let mut steps = std::mem::take(&mut self.steps);
        let queries = swarm.behaviour().kad.iter_queries();
        let walks =
            queries.filter(|query| matches!(query.info(), kad::QueryInfo::Bootstrap { .. }));
        let running: HashSet<_> = walks.map(|query| query.id()).collect();
        for &id in &running {
            self.walks.entry(id).or_default();
        }
        self.walks.retain(|id, walk| {
            if !std::mem::replace(&mut walk.told, true) {
                steps.push((StepKind::Walk, None));
            }
            let runs = running.contains(id) || !walk.done;
            if !runs {
                steps.push((StepKind::Walk, Some(walk.requests)));
            }
            runs
        });
        steps
    }

    fn withdraw(&mut self, key: Key) {
        let jobs = self.jobs.extract_if(.., |_, job| job.keys.key == key);
        for (id, job) in jobs.collect::<Vec<_>>() {
            self.courier.drop_all(|what_for| what_for.job == id);
            if let Some(requests) = job.unfinished() {
                self.steps.push((job.kind(), Some(requests)));
            }
        }
    }

    fn on_event(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        event: &mut SwarmEvent<BehaviourEvent>,
        now: Instant,
    ) -> Vec<Found> {
        match event {
            SwarmEvent::Behaviour(BehaviourEvent::Introduction(identify::Event::Received {
                peer_id,
                info,
                ..
            })) => self.learn(swarm, peer_id, info),
            SwarmEvent::Behaviour(BehaviourEvent::Kad(kad::Event::OutboundQueryProgressed {
                id,
                result: kad::QueryResult::Bootstrap(_),
                stats,
                step,
            })) => self.count_walk(*id, stats, step.last),
            _ => {}
        }
        let me = *swarm.local_peer_id();
        let mut found = Vec::new();
        for back in self.courier.on_event(swarm, event) {
            found.extend(self.ended(&me, back, now));
        }
        found
    }
}

#[cfg(test)]
mod tests;
