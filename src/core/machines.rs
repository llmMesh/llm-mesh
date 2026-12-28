//! The other machines of this machine's networks: who has proved to be one, what each last said,
//! and what is shown of it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use mesh_net::wire::{self, PeerModel, PeerStatus};
use mesh_net::{Link, MemberState, MemberStatus, NetworkId, NetworkStatus, PeerId};

use super::state::{LinkShown, Machine, MachineName, MachineState};
use crate::names::{is_blank, is_invisible, made_fit};
use crate::proxy::{self, Member, PeerNews, can_be_asked_for};

/// What a machine is called that has not said a name that can be shown.
const UNNAMED: &str = "Unnamed";
/// What this machine is called where others are listed too.
const YOU: &str = "You";
/// What this machine is called where it says who answered a request.
const THIS_MACHINE: &str = "This machine";
/// Between a name and the end of the id, where a name alone would not do. There is a blank on each
/// side of it.
const MARK_DOT: char = '·';
/// How much of the id that is, in characters.
const MARK_LENGTH: usize = 4;

#[derive(Default)]
pub struct Machines {
    /// Those that have proved to be members, and have not left or been rejected since.
    known: BTreeMap<PeerId, Known>,
    /// Everybody that the node of now lists in a network, and how it is connected there. One that
    /// was listed and is no more has left.
    listed: HashMap<(NetworkId, PeerId), Connection>,
    /// This machine's own name, as names are counted.
    own_name: String,
}

struct Known {
    /// Where it has proved to be a member. Never empty.
    networks: HashSet<NetworkId>,
    /// Fit to be shown. `None` until it says one.
    name: Option<String>,
    /// The end of its id goes behind the name. Once it does, it stays while the name does: names
    /// are not to change with every machine that comes or goes.
    is_marked: bool,
    connection: Connection,
    /// Since when it has said nothing over a direct connection, which is the only one it can be
    /// asked over: its last status, or the beginning of that connection. `None` without one.
    quiet_since: Option<Instant>,
    /// Its last status since it was verified, and when that came.
    heard: Option<(PeerStatus, Instant)>,
}

/// How a machine is connected, all networks taken together.
#[derive(Clone, Copy)]
struct Connection {
    link: Link,
    rtt: Option<Duration>,
    no_direct_link: bool,
    is_verified: bool,
}

const NO_CONNECTION: Connection =
    Connection { link: Link::None, rtt: None, no_direct_link: false, is_verified: false };

impl Machines {
    /// Takes in what the node says of the networks that are `joined`; of others it can still say
    /// something. `me` is this machine.
    pub fn follow(
        &mut self,
        networks: &[NetworkStatus],
        joined: impl Fn(NetworkId) -> bool,
        me: PeerId,
        now: Instant,
    ) {
        for network in networks.iter().filter(|network| joined(network.id)) {
            let id = network.id;
            let mut gone: HashSet<PeerId> =
                self.listed.extract_if(|(of, _), _| *of == id).map(|((_, peer), _)| peer).collect();
            for member in network.members.iter().filter(|member| member.peer_id != me) {
                let peer = member.peer_id;
                match member.state {
                    MemberState::Rejected(_) => {
                        gone.insert(peer);
                        continue;
                    }
                    MemberState::Verified => {
                        self.known.entry(peer).or_insert_with(Known::new).networks.insert(id);
                    }
                    MemberState::Connecting | MemberState::Unreachable => {}
                }
                gone.remove(&peer);
                self.listed.insert((id, peer), Connection::of(member));
            }
            self.forget_in(id, |peer| gone.contains(peer));
        }
        self.connect(now);
        self.mark_names();
    }

    /// Has each machine be connected as the networks it is listed in say.
    fn connect(&mut self, now: Instant) {
        let mut connections: HashMap<PeerId, Connection> = HashMap::new();
        for ((_, peer), listed) in &self.listed {
            let connection = connections.entry(*peer).or_insert(NO_CONNECTION);
            *connection = connection.and(*listed);
        }
        for (peer, known) in &mut self.known {
            known.connect(connections.get(peer).copied().unwrap_or(NO_CONNECTION), now);
        }
    }

    /// Takes in what a machine said. One that is no member now has nothing to say.
    pub fn hear(&mut self, news: PeerNews) {
        let (PeerNews::Status { peer, .. } | PeerNews::Silent { peer }) = news;
        let known = self.known.get_mut(&peer).filter(|known| known.connection.is_verified);
        let Some(known) = known else { return };
        // One that is silent is asked again. What it said last counts until it is stale.
        let PeerNews::Status { mut status, at, .. } = news else { return };
        status.models = askable(status.models);
        let name = fit(&status.name, wire::MAX_NAME);
        if name != known.name {
            known.name = name;
            known.is_marked = false;
        }
        known.quiet_since = known.quiet_since.map(|_| at);
        known.heard = Some((status, at));
        self.mark_names();
    }

    /// This machine is called `name` from now on.
    pub fn set_own_name(&mut self, name: &str) {
        self.own_name = counted(name);
        self.mark_names();
    }

    /// This machine is in the networks that are `joined`, and in no others any more.
    pub fn keep(&mut self, joined: impl Fn(NetworkId) -> bool, now: Instant) {
        self.listed.retain(|(id, _), _| joined(*id));
        self.known.retain(|_, known| {
            known.networks.retain(|id| joined(*id));
            !known.networks.is_empty()
        });
        self.connect(now);
    }

    /// There is no node any more, and so no connection and nobody to hear.
    pub fn disconnect(&mut self, now: Instant) {
        self.listed.clear();
        self.connect(now);
    }

    /// Those that are verified now, for the proxy.
    pub fn members(&self) -> Vec<Member> {
        let verified = self.known.iter().filter(|(_, known)| known.connection.is_verified);
        let member = |(peer, known): (&PeerId, &Known)| Member {
            peer: *peer,
            direct: known.connection.is_direct(),
            rtt: known.connection.rtt,
        };
        verified.map(member).collect()
    }

    /// What `peer` is called now. One without a name is told apart by its id.
    pub fn name_of(&self, peer: PeerId) -> MachineName {
        match self.known.get(&peer) {
            Some(known) if known.name.is_some() => known.shown_name(&peer),
            _ => marked(UNNAMED, &peer),
        }
    }

    /// What is shown at `now`, by name. `order` is that of the networks.
    pub fn shown(&self, order: &[NetworkId], now: Instant) -> Vec<Machine> {
        let shown = self.known.iter().map(|(peer, known)| known.shown(*peer, order, now));
        let mut machines: Vec<_> = shown.collect();
        machines.sort_by_cached_key(|machine| (compared(&machine.name), machine.peer));
        machines
    }

    fn forget_in(&mut self, id: NetworkId, which: impl Fn(&PeerId) -> bool) {
        self.known.retain(|peer, known| {
            if which(peer) {
                known.networks.remove(&id);
            }
            !known.networks.is_empty()
        });
    }

    /// Marks the names that are there twice, or that could be taken for this machine's, for a marked
    /// one, for two names, or for the dash that stands for nobody.
    fn mark_names(&mut self) {
        let taken = [self.own_name.clone(), counted(YOU), counted(THIS_MACHINE)];
        let mut counts: HashMap<_, u32> = taken.into_iter().map(|name| (name, 1)).collect();
        for known in self.known.values() {
            *counts.entry(counted(known.name())).or_default() += 1;
        }
        for known in self.known.values_mut() {
            let name = counted(known.name());
            let looks_marked = name.chars().rev().nth(MARK_LENGTH).is_some_and(is_dot);
            // Where several machines are named, there is a comma between them.
            let looks_like_two = name.contains(is_comma);
            if looks_marked || looks_like_two || is_wordless(&name) || counts[&name] > 1 {
                known.is_marked = true;
            }
        }
    }
}

impl Connection {
    fn of(member: &MemberStatus) -> Self {
        Self {
            link: member.link,
            rtt: member.rtt,
            no_direct_link: member.no_direct_link,
            is_verified: member.state == MemberState::Verified,
        }
    }

    /// Together with what another network says of the same machine.
    fn and(self, other: Self) -> Self {
        Self {
            link: self.link.max(other.link),
            rtt: self.rtt.into_iter().chain(other.rtt).min(),
            no_direct_link: self.no_direct_link || other.no_direct_link,
            is_verified: self.is_verified || other.is_verified,
        }
    }

    fn is_direct(&self) -> bool {
        matches!(self.link, Link::Direct { .. })
    }
}

impl Known {
    fn new() -> Self {
        Self {
            networks: HashSet::new(),
            name: None,
            is_marked: false,
            connection: NO_CONNECTION,
            quiet_since: None,
            heard: None,
        }
    }

    fn connect(&mut self, connection: Connection, now: Instant) {
        self.connection = connection;
        let is_reachable = connection.is_verified && connection.is_direct();
        self.quiet_since = is_reachable.then_some(self.quiet_since.unwrap_or(now));
        if !connection.is_verified {
            self.heard = None;
        }
    }

    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(UNNAMED)
    }

    fn shown_name(&self, peer: &PeerId) -> MachineName {
        if self.is_marked {
            marked(self.name(), peer)
        } else {
            MachineName { name: self.name().into(), mark: None }
        }
    }

    /// Its last status, if that is what its state comes from.
    fn telling(&self, now: Instant) -> Option<&PeerStatus> {
        let (status, at) = self.heard.as_ref().filter(|_| self.connection.is_direct())?;
        (!is_stale(*at, now)).then_some(status)
    }

    fn state(&self, now: Instant) -> MachineState {
        if let Some(status) = self.telling(now) {
            return match status.models.as_slice() {
                _ if !status.sharing => MachineState::NotSharing,
                [] => MachineState::NoModel,
                _ if status.running > 0 => MachineState::Answering,
                _ => MachineState::Ready,
            };
        }
        match (self.connection.link, self.quiet_since) {
            (Link::Direct { .. }, Some(since)) if is_stale(since, now) => {
                MachineState::NotResponding
            }
            (Link::Direct { .. }, Some(_)) => MachineState::Connecting,
            // It meets this machine again, and is about to prove that it is a member.
            (Link::Direct { .. }, None) => MachineState::Connecting,
            _ if self.connection.no_direct_link => MachineState::NoDirectLink,
            (Link::Relayed, _) => MachineState::Connecting,
            (Link::None, _) => MachineState::Offline,
        }
    }

    fn shown(&self, peer: PeerId, order: &[NetworkId], now: Instant) -> Machine {
        let status = self.telling(now);
        let sharing = status.filter(|status| status.sharing);
        let models = sharing.map_or(&[][..], |status| &status.models);
        let shown_model = |model: &PeerModel| {
            fit(&model.name, wire::MAX_MODEL_NAME).unwrap_or_else(|| UNNAMED.into())
        };
        let MachineName { name, mark } = self.shown_name(&peer);
        Machine {
            peer,
            name,
            mark,
            networks: order.iter().filter(|id| self.networks.contains(id)).copied().collect(),
            state: self.state(now),
            models: models.iter().map(shown_model).collect(),
            running: status.map_or(0, |status| status.running),
            waiting: status.map_or(0, |status| status.waiting),
            tokens_per_sec: average_speed(models),
            link: match self.connection.link {
                Link::None => LinkShown::Nothing,
                Link::Relayed => LinkShown::Relayed,
                Link::Direct { lan, .. } => {
                    let millis = self.connection.rtt.map(|rtt| rtt.as_millis());
                    let rtt_ms = millis.map(|ms| u32::try_from(ms).unwrap_or(u32::MAX));
                    LinkShown::Direct { lan, rtt_ms }
                }
            },
        }
    }
}

/// Those of a machine's models that can be asked for, each once. The proxy offers no other, so to
/// show it would promise what no request can get.
fn askable(mut models: Vec<PeerModel>) -> Vec<PeerModel> {
    let mut seen = HashSet::new();
    models.retain(|model| {
        can_be_asked_for(&model.name) && seen.insert(proxy::compared(&model.name))
    });
    models
}

/// Over those that have a speed. `None` if there are none.
fn average_speed(models: &[PeerModel]) -> Option<f32> {
    let speeds: Vec<_> = models.iter().filter_map(|model| model.tokens_per_sec).collect();
    // Summed up with more room, for another machine may say any speed.
    let sum: f64 = speeds.iter().copied().map(f64::from).sum();
    (!speeds.is_empty()).then(|| (sum / speeds.len() as f64) as f32)
}

/// As the proxy has it, which then no longer asks the machine.
fn is_stale(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) > wire::STATUS_STALE
}

/// `name` and the end of the id of `peer`, by which one of two machines of the same name is known.
fn marked(name: &str, peer: &PeerId) -> MachineName {
    let id = peer.to_base58(); // letters and digits only
    let mark = format!(" {MARK_DOT} {}", &id[id.len().saturating_sub(MARK_LENGTH)..]);
    MachineName { name: format!("{name}{mark}"), mark: Some(mark) }
}

/// `name` as it is put in order: by what can be seen of it, in one letter case and without the space
/// around it.
fn compared(name: &str) -> String {
    let seen = name.chars().filter(|c| !is_invisible(*c));
    let seen: String = seen.map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    seen.trim().to_lowercase()
}

/// `name` as it is counted: also without the blanks inside it, of which there are many widths. They
/// go first, for the small form of a letter can depend on what follows it.
fn counted(name: &str) -> String {
    let seen = name.chars().filter(|c| !is_invisible(*c) && !c.is_whitespace());
    seen.collect::<String>().to_lowercase()
}

/// Whether a character looks like the dot of a mark: one dot in the middle of the line.
fn is_dot(c: char) -> bool {
    matches!(
        c,
        MARK_DOT | '\u{387}' | '\u{1427}' | '\u{16EB}' | '\u{2022}' | '\u{2027}' | '\u{2219}'
            | '\u{22C5}' | '\u{2E31}' | '\u{2E33}' | '\u{30FB}' | '\u{A78F}' | '\u{FF65}'
            | '\u{10101}'
    )
}

/// Whether a character looks like a comma, or is one in some script.
fn is_comma(c: char) -> bool {
    matches!(
        c,
        ',' | '\u{B8}' | '\u{55D}' | '\u{60C}' | '\u{7F8}' | '\u{1363}' | '\u{1802}' | '\u{1808}'
            | '\u{201A}' | '\u{2E32}' | '\u{2E34}' | '\u{2E41}' | '\u{2E49}' | '\u{2E4C}'
            | '\u{3001}' | '\u{A4FE}' | '\u{A60D}' | '\u{A6F5}' | '\u{FE10}' | '\u{FE11}'
            | '\u{FE50}' | '\u{FE51}' | '\u{FF0C}' | '\u{FF64}'
    )
}

/// Whether a name, as it is counted, has no letter and no digit, and so could be taken for the dash.
/// There are too many signs that look like one to list them.
fn is_wordless(name: &str) -> bool {
    !name.chars().any(|c| c.is_alphanumeric() && !is_stroke(c))
}

/// Whether a letter or number is drawn as one horizontal stroke, as a dash is.
fn is_stroke(c: char) -> bool {
    matches!(
        c,
        '\u{2C9}' | '\u{2CD}' | '\u{640}' | '\u{7FA}' | '\u{C7C}' | '\u{1173}' | '\u{1428}'
            | '\u{1C7C}' | '\u{2CBA}' | '\u{2CBB}' | '\u{2D67}' | '\u{30FC}' | '\u{3127}'
            | '\u{3161}' | '\u{3192}' | '\u{4E00}' | '\u{A7F7}' | '\u{A8FB}' | '\u{FF70}'
            | '\u{FFDA}' | '\u{10110}' | '\u{11052}' | '\u{11067}' | '\u{12038}'
            | '\u{1BC03}' | '\u{1BC96}' | '\u{1D2E5}' | '\u{1D360}' | '\u{1D369}'
            | '\u{1D372}'
    )
}

/// A name that another machine has sent, as it can be shown: at most `limit` characters, and those
/// that break a line or turn the text around them replaced. `None` if there is nothing else in it.
fn fit(name: &str, limit: usize) -> Option<String> {
    let name = || name.trim().chars().take(limit);
    if is_blank(name()) {
        return None;
    }
    Some(made_fit(name()).trim_end().into())
}

#[cfg(test)]
mod tests {
    use mesh_net::{Family, InviteCode, MemberState, Transport};

    use super::*;

    const DIRECT: Link =
        Link::Direct { transport: Transport::Quic, family: Family::V4, lan: false };

    #[test]
    fn a_machine_has_45_s_to_say_something_once_it_is_direct() {
        let id = InviteCode::generate().network_id();
        let ids = [0, 1].map(|number| PeerId::from_bytes(&[0, 2, 1, number]).unwrap());
        let [me, peer] = ids;
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut machines = Machines::default();
        let mut follow = |link, seconds| {
            let member = MemberStatus {
                peer_id: peer,
                state: MemberState::Verified,
                link,
                rtt: None,
                failed_punches: 0,
                no_direct_link: false,
                since: Duration::ZERO,
            };
            let network =
                NetworkStatus { id, announced: None, looked_up: None, members: vec![member] };
            machines.follow(&[network], |_| true, me, at(seconds));
            [seconds, seconds + 45, seconds + 46].map(|s| machines.shown(&[id], at(s))[0].state)
        };
        use MachineState::{Connecting, NotResponding};
        assert_eq!(follow(Link::Relayed, 0), [Connecting; 3], "nobody can ask it anything");
        assert_eq!(follow(DIRECT, 100), [Connecting, Connecting, NotResponding]);
        assert_eq!(follow(DIRECT, 146), [NotResponding; 3], "the same connection");
        assert_eq!(follow(Link::Relayed, 150), [Connecting; 3]);
        assert_eq!(follow(DIRECT, 200), [Connecting, Connecting, NotResponding]);
    }
}
