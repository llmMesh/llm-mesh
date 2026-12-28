//! The direct paths: which addresses are tried for one, whether a link is on the LAN, and what is
//! known of the paths from outside to this node.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::{Duration, Instant, SystemTime};

use libp2p::core::ConnectedPoint;
use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId};

use super::member::MOST_HOME_ADDRS;
use super::{TestSwitches, swarm};
use crate::addr::{ip_of, is_link_local, link_of, same_lan};
use crate::{Family, Link, PortMapping, Reachable};

/// LAN addresses of one member that are dialled.
const MOST_ON_LAN: usize = 4;
/// Without a port mapping by then, there is none as far as the status goes.
const MAPPED_WITHIN: Duration = Duration::from_secs(30);

/// Those of this node's addresses, as others see them, that a member is given to punch a hole to.
///
/// Others also report what is of no use to a member: this node's address in their own LAN or
/// container. Each of those would cost the hole punch a timeout.
pub(crate) fn punch_candidates(observed: &[Multiaddr], switches: TestSwitches) -> Vec<Multiaddr> {
    let useful = |addr: &&Multiaddr| swarm::open_to_all(addr, switches).is_some();
    observed.iter().filter(useful).cloned().collect()
}

/// Where to dial a member on the LAN: those of its own addresses that are on a LAN with one of
/// `own`, without its peer id.
///
/// A private subnet has the same numbers in many homes, so the member may be in another one. Then
/// nobody answers there, or somebody who is not the member: the dial fails, and that is all.
///
/// One address for each way to dial comes before a second one for any. Addresses that this machine
/// has too come last: bridges of virtual machines and containers are numbered alike everywhere.
/// Link-local ones are left out: they do not say which of this machine's networks they are on.
pub(crate) fn lan_targets(
    theirs: &[Multiaddr],
    own: &[IpAddr],
    switches: TestSwitches,
) -> Vec<Multiaddr> {
    if switches.no_lan {
        return Vec::new();
    }
    let mut targets: Vec<((usize, bool), Multiaddr)> = Vec::new();
    let mut of_kind: HashMap<_, usize> = HashMap::new();
    let (shared, not_shared): (Vec<_>, Vec<_>) = theirs
        .iter()
        .partition(|addr| ip_of(addr).is_some_and(|ip| own.contains(&ip)));
    for (is_shared, addr) in not_shared
        .into_iter()
        .map(|addr| (false, addr))
        .chain(shared.into_iter().map(|addr| (true, addr)))
    {
        let Link::Direct {
            transport, family, ..
        } = link_of(addr, own)
        else {
            continue;
        };
        let near = ip_of(addr).is_some_and(|ip| !is_link_local(ip) && is_near(ip, own, switches));
        let allowed = !switches.ipv4_only || family == Family::V4;
        let addr = swarm::without_peer(addr);
        if near && allowed && !targets.iter().any(|(_, known)| *known == addr) {
            let before = of_kind.entry((transport, family));
            let before = before.or_default();
            targets.push(((*before, is_shared), addr));
            *before += 1;
        }
    }
    targets.sort_by_key(|(rank, _)| *rank);
    targets.truncate(MOST_ON_LAN);
    targets.into_iter().map(|(_, addr)| addr).collect()
}

/// What the status says of port mapping, so long after the router was first asked.
pub(crate) fn mapping_state(enabled: bool, mapped: bool, since_asked: Duration) -> PortMapping {
    if !enabled {
        PortMapping::Off
    } else if mapped {
        PortMapping::Mapped
    } else if since_asked < MAPPED_WITHIN {
        PortMapping::Trying
    } else {
        PortMapping::Unavailable
    }
}

/// Whether `ip` is on a LAN with one of `own`.
fn is_near(ip: IpAddr, own: &[IpAddr], switches: TestSwitches) -> bool {
    let on_loopback = || ip.is_loopback() && own.iter().any(IpAddr::is_loopback);
    same_lan(ip, own) || (switches.lan_on_loopback() && on_loopback())
}

/// What a friend is told of `listening`, all addresses that this node listens on: those that may lead
/// to it through a home network, whichever the friend is on. That is for the friend to see.
///
/// One for each IP address and transport comes before a second one for any.
pub(crate) fn home_addrs(listening: &[Multiaddr], switches: TestSwitches) -> Vec<Multiaddr> {
    let mut told: Vec<(usize, &Multiaddr)> = Vec::new();
    let mut of_kind: HashMap<_, usize> = HashMap::new();
    for addr in listening {
        let (Link::Direct { transport, .. }, Some(ip)) = (link_of(addr, &[]), ip_of(addr)) else {
            continue;
        };
        let is_loopback = ip.is_loopback() && !switches.lan_on_loopback();
        if is_loopback || is_link_local(ip) || told.iter().any(|(_, known)| *known == addr) {
            continue;
        }
        let before = of_kind.entry((ip, transport)).or_default();
        told.push((*before, addr));
        *before += 1;
    }
    told.sort_by_key(|(rank, _)| *rank);
    told.truncate(MOST_HOME_ADDRS);
    told.into_iter().map(|(_, addr)| addr.clone()).collect()
}

/// This machine and the others on home networks: which of the others can be reached through one.
pub(super) struct Lan {
    switches: TestSwitches,
    /// This machine's addresses, sorted, each once.
    own: Vec<IpAddr>,
    /// What each connected peer last said of where it listens: it may be of use only once the peer has
    /// proven itself, or this machine has moved.
    told: HashMap<PeerId, Told>,
    /// The dials to such addresses that are under way.
    dials: HashMap<ConnectionId, (PeerId, Vec<Multiaddr>)>,
}

/// A list of addresses, as it came.
struct Told {
    number: u64,
    addrs: Vec<Multiaddr>,
    /// A connection to the peer has come up since it last sent this.
    is_old: bool,
}

impl Lan {
    pub(super) fn new(switches: TestSwitches) -> Self {
        Self {
            switches,
            own: Vec::new(),
            told: HashMap::new(),
            dials: HashMap::new(),
        }
    }

    /// `peer`, which is connected, says that it listens at `addrs`. Returns whether that is news. A
    /// list without a higher `number` than the last one was overtaken by it, or is the same.
    pub(super) fn told(&mut self, peer: PeerId, number: u64, addrs: Vec<Multiaddr>) -> bool {
        if let Some(last) = self.told.get_mut(&peer)
            && number <= last.number
        {
            if number == last.number {
                last.is_old = false;
            }
            return false;
        }
        let is_news = self.told.get(&peer).is_none_or(|last| last.addrs != addrs);
        let told = Told {
            number,
            addrs,
            is_old: false,
        };
        self.told.insert(peer, told);
        is_news
    }

    /// There is one more connection to `peer`.
    pub(super) fn connected(&mut self, peer: &PeerId) {
        if let Some(told) = self.told.get_mut(peer) {
            told.is_old = true;
        }
    }

    /// `peer` has proven itself. With each proof goes its list, before or after. So one that has not
    /// come again since the last connection is forgotten, with its number: the peer may have been
    /// started anew, and a dial to where nobody answers any more would hold up the one to where it is.
    pub(super) fn proven(&mut self, peer: &PeerId) {
        if self.told.get(peer).is_some_and(|told| told.is_old) {
            self.told.remove(peer);
        }
    }

    /// This machine has the addresses `own` now. Returns whether that is news, and everyone is to be
    /// looked at again.
    pub(super) fn moved(&mut self, own: &[IpAddr]) -> bool {
        let mut own = own.to_vec();
        own.sort_unstable();
        own.dedup();
        let is_news = own != self.own;
        self.own = own;
        is_news
    }

    /// Where to dial `peer` on the LAN now, by what it has said. Nowhere while it is being dialled:
    /// else a peer could cause any number of dials at once, with one list after the other.
    pub(super) fn targets(&self, peer: &PeerId) -> Vec<Multiaddr> {
        let Some(told) = self.told.get(peer) else {
            return Vec::new();
        };
        if self.dials.values().any(|(to, _)| to == peer) {
            return Vec::new();
        }
        lan_targets(&told.addrs, &self.own, self.switches)
    }

    /// `peer` is being dialled at `addrs`, until [`Self::ended`].
    pub(super) fn dialled(&mut self, dial: ConnectionId, peer: PeerId, addrs: Vec<Multiaddr>) {
        self.dials.insert(dial, (peer, addrs));
    }

    /// A dial, not necessarily one of these, has come through or failed. Returns the peer if there is
    /// an address for it by now that was not dialled, and it is to be looked at again.
    pub(super) fn ended(&mut self, dial: ConnectionId) -> Option<PeerId> {
        let (peer, dialled) = self.dials.remove(&dial)?;
        let targets = self.targets(&peer);
        let is_new = targets.iter().any(|addr| !dialled.contains(addr));
        is_new.then_some(peer)
    }

    /// The last connection to `peer` is closed.
    pub(super) fn gone(&mut self, peer: &PeerId) {
        self.told.remove(peer);
    }

    /// The link that an established connection to `peer` is.
    ///
    /// It is a LAN one if the other end's address is on a LAN with this machine and is known to be the
    /// peer's: this node dialled it there and met the peer, or the peer has said that it is its own,
    /// and has proven itself. If not, it may be the router's, which puts its own address on what it
    /// forwards from outside.
    pub(super) fn link(&self, peer: &PeerId, endpoint: &ConnectedPoint, is_proven: bool) -> Link {
        if endpoint.is_relayed() {
            return Link::Relayed;
        }
        let addr = endpoint.get_remote_address();
        let link = link_of(addr, &self.own);
        let (
            Link::Direct {
                transport, family, ..
            },
            Some(ip),
        ) = (link, ip_of(addr))
        else {
            return link;
        };
        let told = self.told.get(peer).filter(|_| is_proven);
        let mut told = told
            .into_iter()
            .flat_map(|told| &told.addrs)
            .filter_map(ip_of);
        Link::Direct {
            transport,
            family,
            lan: is_near(ip, &self.own, self.switches)
                && (endpoint.is_dialer() || told.any(|theirs| theirs == ip)),
        }
    }
}

/// The number of a list of addresses that comes after the one with the number `last`, 0 for none.
///
/// It is the time, so that it is higher also after a new start, which remembers no number: a peer may
/// not have noticed yet that the connections from before are gone, and still know the last one.
pub(super) fn next_number(last: u64, wall: SystemTime) -> u64 {
    let since = wall.duration_since(SystemTime::UNIX_EPOCH);
    let millis = since.map_or(0, |since| since.as_millis());
    let time = u64::try_from(millis).unwrap_or(u64::MAX);
    time.max(last.saturating_add(1))
}

/// How this node can be reached from outside.
pub(super) struct Reach {
    /// Whether the router is asked to open ports.
    mapping: bool,
    /// Since when the router is asked: the start, or the last change of network.
    asked: Instant,
    mapped: HashSet<Multiaddr>,
    /// What tests from outside came to, by address without this node's peer id.
    tests: HashMap<Multiaddr, bool>,
}

impl Reach {
    pub(super) fn new(mapping: bool, now: Instant) -> Self {
        Self {
            mapping,
            asked: now,
            mapped: HashSet::new(),
            tests: HashMap::new(),
        }
    }

    /// The router says that it forwards from `addr`.
    pub(super) fn mapped(&mut self, addr: Multiaddr) {
        self.mapped.insert(addr);
    }

    /// The router no longer does.
    pub(super) fn unmapped(&mut self, addr: &Multiaddr) {
        self.mapped.remove(addr);
        self.tests.remove(addr);
    }

    /// Somebody outside tried to dial this node at `addr`.
    pub(super) fn tested(&mut self, addr: &Multiaddr, reached: bool) {
        self.tests.insert(swarm::without_peer(addr), reached);
    }

    /// This machine no longer has the address `ip`. Returns the addresses at which this node was
    /// reached there.
    pub(super) fn lost(&mut self, ip: IpAddr) -> Vec<Multiaddr> {
        let at_ip = |addr: &Multiaddr| ip_of(addr) == Some(ip);
        let gone = self.tests.extract_if(|addr, _| at_ip(addr));
        gone.filter_map(|(addr, reached)| reached.then_some(addr))
            .collect()
    }

    /// The network of this machine changed: nothing is known of how it is reached there, and the
    /// router is asked anew.
    pub(super) fn forget(&mut self, now: Instant) {
        *self = Self::new(self.mapping, now);
    }

    /// By tests alone: a mapping is no more than the router's word.
    pub(super) fn reachable(&self) -> Reachable {
        if self.tests.is_empty() {
            Reachable::Unknown
        } else if self.tests.values().any(|reached| *reached) {
            Reachable::Yes
        } else {
            Reachable::No
        }
    }

    pub(super) fn port_mapping(&self, now: Instant) -> PortMapping {
        let since_asked = now.saturating_duration_since(self.asked);
        mapping_state(self.mapping, !self.mapped.is_empty(), since_asked)
    }

    /// When [`Self::port_mapping`] changes by itself.
    pub(super) fn deadline(&self, now: Instant) -> Option<Instant> {
        (self.port_mapping(now) == PortMapping::Trying).then_some(self.asked + MAPPED_WITHIN)
    }
}

#[cfg(test)]
mod tests;
