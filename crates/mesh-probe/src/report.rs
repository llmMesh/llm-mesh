//! What the runner prints. The format is described in `help.txt`; scripts rely on it.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mesh_net::{
    Family, InviteCode, Link, MemberState, MemberStatus, NetworkStatus, NodeStatus, PeerId, Phase,
    PortMapping, Reachable, Rejection, Status, Step, StepKind, Transport,
};

const TICK: Duration = Duration::from_secs(10);
const FIVE_MINUTES: Duration = Duration::from_secs(300);

/// Where the lines of a run go. Clones write to the same place.
#[derive(Clone)]
pub struct Lines {
    begun: Instant,
    write: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl Lines {
    /// `write` writes a line at once, and returns whether anyone still reads.
    pub fn new(begun: Instant, write: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        let write = Arc::new(write);
        Self { begun, write }
    }

    /// How long the run has lasted.
    pub fn now(&self) -> Duration {
        self.begun.elapsed()
    }

    /// Writes `what` with the time of now.
    pub fn say(&self, what: &str) -> bool {
        self.write(&line(self.now(), what))
    }

    /// Writes a line that has its time.
    pub fn write(&self, line: &str) -> bool {
        (self.write)(line)
    }
}

fn line(at: Duration, what: &str) -> String {
    format!("T+{} {what}", secs(at))
}

/// A text that came from a member, as a JSON string. A code is not shown, whoever wrote it: every
/// member could.
pub fn foreign(text: &str) -> String {
    if InviteCode::find_in(text).is_some() {
        return "\"(not shown: there is an invite code in it)\"".into();
    }
    quoted(text)
}

/// `text` as a JSON string. On one line, and without the characters that turn the text around them,
/// which `serde_json` leaves as they are.
pub fn quoted(text: &str) -> String {
    let mut quoted = String::from('"');
    for c in text.chars() {
        if c != '\n' && c.is_control() || breaks_or_turns(c) {
            // They are all short enough for one group of four digits.
            quoted.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            let one = serde_json::to_string(&c).expect("a character is always JSON");
            quoted.push_str(&one[1..one.len() - 1]);
        }
    }
    quoted.push('"');
    quoted
}

fn breaks_or_turns(c: char) -> bool {
    matches!(
        c,
        '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

pub fn start(label: Option<&str>, peer: &PeerId, identity: &str) -> String {
    let label = label.map(|label| format!("label={label} "));
    let label = label.unwrap_or_default();
    line(
        Duration::ZERO,
        &format!("START {label}peer={peer} identity={identity}"),
    )
}

/// What became of `friends.json`, and how many friends of the network it has.
pub fn memory(file: &str, friends: usize) -> String {
    let what = format!("MEMORY file={file} friends={friends}");
    line(Duration::ZERO, &what)
}

/// `friends.json` could not be written. The error's own text may have the system's language.
pub fn not_saved(error: &io::Error) -> String {
    format!("NOT_SAVED kind={:?}", error.kind())
}

/// What the DHT was asked for and what the node had spent by then.
pub fn step(step: &Step) -> String {
    let kind = match step.kind {
        StepKind::Walk => "walk",
        StepKind::Announce => "announce",
        StepKind::Lookup => "lookup",
    };
    let state = if step.requests.is_some() {
        "end"
    } else {
        "begin"
    };
    let requests = step.requests.unwrap_or_default();
    let what = format!(
        "STEP kind={kind} state={state} requests={} answered={} connections={} opened={} bytes_in={} bytes_out={}",
        requests.sent,
        requests.answered,
        step.connections,
        step.opened,
        step.bytes_in,
        step.bytes_out
    );
    line(step.at, &what)
}

/// What happened at any time during the run.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub online: bool,
    /// A lookup was completed.
    pub looked_up: bool,
    /// A member was listed, whatever its state. One that is there from an earlier run counts once
    /// anything was heard of it.
    pub found: bool,
    pub verified: bool,
}

/// Turns statuses into lines, and remembers what the summary needs.
#[derive(Default)]
pub struct Report {
    last: Option<Status>,
    ticks: u32,
    online: Option<Duration>,
    first_relay: Option<Duration>,
    first_announce: Option<Duration>,
    first_found: Option<Duration>,
    verified: Option<Duration>,
    direct: Option<Duration>,
    looked_up: bool,
    /// A lookup that has ended had found somebody.
    has_found: bool,
    connections_at_300s: Option<usize>,
    /// Those from an earlier run.
    remembered: HashSet<PeerId>,
    /// Whether each that was verified was met from memory.
    met: HashMap<PeerId, bool>,
}

impl Report {
    /// Of a node that remembers these from an earlier run.
    pub fn knowing(remembered: impl IntoIterator<Item = PeerId>) -> Self {
        Self {
            remembered: remembered.into_iter().collect(),
            ..Self::default()
        }
    }

    /// The lines for `status`, as it is at `now`. To be called on every change, and at
    /// [`Self::next_tick`].
    pub fn observe(&mut self, now: Duration, status: &Status) -> Vec<String> {
        self.note(now, status);
        let mut lines = Vec::new();
        let last = self.last.as_ref();
        let node = node_line(&status.node);
        if last.map(|last| node_line(&last.node)).as_ref() != Some(&node) {
            lines.push(node);
        }
        for network in &status.networks {
            let before = last.and_then(|last| last.networks.iter().find(|n| n.id == network.id));
            let new = network_line(network);
            if before.map(network_line).as_ref() != Some(&new) {
                lines.push(new);
            }
            let members_before = before.map_or(&[][..], |before| &before.members);
            for member in &network.members {
                let before = members_before.iter().find(|m| m.peer_id == member.peer_id);
                if !before.is_some_and(|before| looks_the_same(before, member)) {
                    lines.push(member_line(member, self.memory(member)));
                }
            }
            for gone in members_before {
                if !network.members.iter().any(|m| m.peer_id == gone.peer_id) {
                    lines.push(format!("MEMBER_GONE peer={}", gone.peer_id));
                }
            }
        }
        if self.next_tick() <= now {
            self.ticks = (now.as_secs() / TICK.as_secs()) as u32;
            lines.push(tick_line(status));
        }
        self.last = Some(status.clone());
        lines.iter().map(|what| line(now, what)).collect()
    }

    /// When the next `TICK` line is due.
    pub fn next_tick(&self) -> Duration {
        TICK * (self.ticks + 1)
    }

    fn note(&mut self, now: Duration, status: &Status) {
        let first = |moment: &mut Option<Duration>, is_so: bool| {
            if is_so {
                moment.get_or_insert(now);
            }
        };
        let networks = &status.networks;
        let members = || networks.iter().flat_map(|network| &network.members);
        let verified = |member: &MemberStatus| member.state == MemberState::Verified;
        let direct = |member: &MemberStatus| matches!(member.link, Link::Direct { .. });
        first(&mut self.online, status.node.phase == Phase::Online);
        first(&mut self.first_relay, status.node.relays > 0);
        let announced = networks.iter().any(|n| n.announced.is_some());
        first(&mut self.first_announce, announced);
        self.looked_up |= networks.iter().any(|n| n.looked_up.is_some());
        let found = |n: &NetworkStatus| n.looked_up.is_some_and(|lookup| lookup.machines > 0);
        self.has_found |= networks.iter().any(found);
        let is_heard_of = |member: &MemberStatus| {
            let is_silent = matches!(
                member.state,
                MemberState::Connecting | MemberState::Unreachable
            );
            !self.remembered.contains(&member.peer_id)
                || self.has_found
                || !is_silent
                || member.link != Link::None
        };
        first(&mut self.first_found, members().any(is_heard_of));
        for member in members().filter(|member| verified(member)) {
            let from_memory = self.remembered.contains(&member.peer_id) && !self.has_found;
            self.met.entry(member.peer_id).or_insert(from_memory);
        }
        first(&mut self.verified, members().any(verified));
        let verified_and_direct = members().any(|m| verified(m) && direct(m));
        first(&mut self.direct, verified_and_direct);
        if now >= FIVE_MINUTES {
            self.connections_at_300s
                .get_or_insert(status.node.connections);
        }
    }

    fn memory(&self, member: &MemberStatus) -> &'static str {
        if !self.remembered.contains(&member.peer_id) {
            return "no";
        }
        match self.met.get(&member.peer_id) {
            Some(true) => "met",
            _ => "listed",
        }
    }

    pub fn summary(&self) -> Vec<String> {
        let moments = [
            ("online", self.online),
            ("first_relay", self.first_relay),
            ("first_announce", self.first_announce),
            ("first_found", self.first_found),
            ("verified", self.verified),
            ("direct", self.direct),
        ];
        let moments = moments.map(|(what, at)| format!("{what}={}", or(at.map(secs), "never")));
        let mut lines = Vec::from(moments);
        let networks = self.last.iter().flat_map(|last| &last.networks);
        for member in networks.flat_map(|network| &network.members) {
            lines.push(format!(
                "member peer={} state={} memory={} link={}",
                member.peer_id,
                state(member.state),
                self.memory(member),
                link(member.link)
            ));
        }
        let node = self.last.as_ref().map(|last| &last.node);
        let (bytes_in, bytes_out) = node.map_or((0, 0), |node| (node.bytes_in, node.bytes_out));
        lines.push(format!(
            "connections_at_300s={}",
            or(self.connections_at_300s, "never")
        ));
        lines.push(format!("bytes_in={bytes_in}"));
        lines.push(format!("bytes_out={bytes_out}"));
        lines.iter().map(|line| format!("SUMMARY {line}")).collect()
    }

    pub fn outcome(&self) -> Outcome {
        Outcome {
            online: self.online.is_some(),
            looked_up: self.looked_up,
            found: self.first_found.is_some(),
            verified: self.verified.is_some(),
        }
    }
}

fn node_line(node: &NodeStatus) -> String {
    let phase = match node.phase {
        Phase::Starting => "starting",
        Phase::Online => "online",
        Phase::NoConnection => "no_connection",
    };
    let reachable = match node.reachable {
        Reachable::Unknown => "unknown",
        Reachable::No => "no",
        Reachable::Yes => "yes",
    };
    let mapping = match node.port_mapping {
        PortMapping::Off => "off",
        PortMapping::Trying => "trying",
        PortMapping::Mapped => "mapped",
        PortMapping::Unavailable => "unavailable",
    };
    let relays = node.relays;
    format!("NODE phase={phase} relays={relays} reachable={reachable} port_mapping={mapping}")
}

fn network_line(network: &NetworkStatus) -> String {
    let lookup = network.looked_up;
    format!(
        "NETWORK network={} announced={} looked_up={} machines={} ignored={}",
        network.id,
        or(network.announced.map(secs), "never"),
        or(lookup.map(|lookup| secs(lookup.at)), "never"),
        lookup.map_or(0, |lookup| lookup.machines),
        lookup.map_or(0, |lookup| lookup.ignored)
    )
}

fn member_line(member: &MemberStatus, memory: &str) -> String {
    format!(
        "MEMBER peer={} state={} memory={memory} failed_punches={} rtt_ms={} link={}",
        member.peer_id,
        state(member.state),
        member.failed_punches,
        or(member.rtt.map(|rtt| rtt.as_millis()), "unknown"),
        link(member.link)
    )
}

/// But for the round-trip time, which changes with every ping.
fn looks_the_same(one: &MemberStatus, other: &MemberStatus) -> bool {
    let shown = |member: &MemberStatus| (member.state, member.failed_punches, member.link);
    shown(one) == shown(other)
}

fn tick_line(status: &Status) -> String {
    let node = &status.node;
    let networks = status.networks.iter();
    let members: Vec<_> = networks.flat_map(|network| &network.members).collect();
    let verified = members.iter().filter(|m| m.state == MemberState::Verified);
    format!(
        "TICK connections={} relays={} members={} verified={} bytes_in={} bytes_out={}",
        node.connections,
        node.relays,
        members.len(),
        verified.count(),
        node.bytes_in,
        node.bytes_out
    )
}

fn state(state: MemberState) -> &'static str {
    match state {
        MemberState::Connecting => "connecting",
        MemberState::Verified => "verified",
        MemberState::Rejected(Rejection::WrongProof) => "rejected_wrong_proof",
        MemberState::Rejected(Rejection::NotMember) => "rejected_not_member",
        MemberState::Unreachable => "unreachable",
    }
}

fn link(link: Link) -> String {
    let (transport, family, lan) = match link {
        Link::None => return "none".into(),
        Link::Relayed => return "relayed".into(),
        Link::Direct {
            transport,
            family,
            lan,
        } => (transport, family, lan),
    };
    let transport = match transport {
        Transport::Quic => "quic",
        Transport::Tcp => "tcp",
    };
    let family = match family {
        Family::V4 => "v4",
        Family::V6 => "v6",
    };
    let lan = if lan { " lan" } else { "" };
    format!("direct {transport} {family}{lan}")
}

pub fn secs(at: Duration) -> String {
    format!("{:.1}", at.as_secs_f64())
}

fn or(value: Option<impl Display>, otherwise: &str) -> String {
    value.map_or_else(|| otherwise.into(), |value| value.to_string())
}

#[cfg(test)]
mod tests {
    use mesh_net::{InviteCode, Lookup};

    use super::*;

    /// The fixed public example of the design.
    const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";
    const PEERS: [&str; 3] = [
        "12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8",
        "QmaCpDMGvV2BGHeYERUEnRQAwe3N8SzbUtfsmvsqQLuvuJ",
        "QmcZf59bWwK5XFi76CZX8cbJ4BhTzzA3gU1ZjYZcYW3dwt",
    ];
    const DIRECT: Link = Link::Direct {
        transport: Transport::Quic,
        family: Family::V4,
        lan: false,
    };

    const fn at(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn peer(index: usize) -> PeerId {
        PEERS[index].parse().unwrap()
    }

    fn member(index: usize, state: MemberState, link: Link) -> MemberStatus {
        MemberStatus {
            peer_id: peer(index),
            state,
            link,
            rtt: None,
            failed_punches: 0,
            no_direct_link: false,
            other_version: None,
            since: at(1),
        }
    }

    /// Of a node that has just started and joined, with these members.
    fn status(members: Vec<MemberStatus>) -> Status {
        Status {
            revision: 1,
            node: NodeStatus {
                peer_id: peer(1),
                phase: Phase::Starting,
                relays: 0,
                reachable: Reachable::Unknown,
                port_mapping: PortMapping::Off,
                connections: 0,
                bytes_in: 0,
                bytes_out: 0,
            },
            networks: vec![NetworkStatus {
                id: InviteCode::parse(CODE).unwrap().network_id(),
                announced: None,
                looked_up: None,
                members,
            }],
        }
    }

    #[test]
    fn a_run_from_start_to_end() {
        let mut report = Report::default();
        let mut now = status(Vec::new());
        assert_eq!(
            report.observe(Duration::from_millis(40), &now),
            [
                "T+0.0 NODE phase=starting relays=0 reachable=unknown port_mapping=off",
                "T+0.0 NETWORK network=afc215990d55843f announced=never looked_up=never machines=0 ignored=0",
            ]
        );
        // Neither connections nor bytes bring a line.
        (now.node.connections, now.node.bytes_in) = (300, 5);
        assert_eq!(report.observe(at(1), &now), [] as [&str; 0]);

        (now.node.phase, now.node.relays) = (Phase::Online, 1);
        now.networks[0].announced = Some(Duration::from_millis(2_340));
        now.networks[0].looked_up = Some(Lookup {
            at: at(3),
            machines: 2,
            ignored: 5,
        });
        assert_eq!(
            report.observe(at(4), &now),
            [
                "T+4.0 NODE phase=online relays=1 reachable=unknown port_mapping=off",
                "T+4.0 NETWORK network=afc215990d55843f announced=2.3 looked_up=3.0 machines=2 ignored=5",
            ]
        );
        now.networks[0].members = vec![member(0, MemberState::Connecting, Link::Relayed)];
        let found = format!("T+5.0 MEMBER peer={} state=connecting", PEERS[0]);
        let found = format!("{found} memory=no failed_punches=0 rtt_ms=unknown link=relayed");
        assert_eq!(report.observe(at(5), &now), [found]);
        now.networks[0].members[0].state = MemberState::Verified;
        assert_eq!(report.observe(at(6), &now).len(), 1);
        now.networks[0].members[0].rtt = Some(Duration::from_micros(21_900));
        assert_eq!(report.observe(at(7), &now), [] as [&str; 0]);
        now.networks[0].members[0].link = DIRECT;
        let direct = format!("T+8.0 MEMBER peer={} state=verified", PEERS[0]);
        let direct = format!("{direct} memory=no failed_punches=0 rtt_ms=21 link=direct quic v4");
        assert_eq!(report.observe(at(8), &now), [direct]);

        now.node.bytes_out = 7;
        let tick = "TICK connections=300 relays=1 members=1 verified=1 bytes_in=5 bytes_out=7";
        assert_eq!(report.next_tick(), at(10));
        assert_eq!(report.observe(at(10), &now), [format!("T+10.0 {tick}")]);
        assert_eq!(report.next_tick(), at(20));
        // One is enough after a pause.
        assert_eq!(report.observe(at(299), &now), [format!("T+299.0 {tick}")]);
        now.node.connections = 9;
        assert_eq!(report.observe(at(300), &now).len(), 1);
        now.node.connections = 8;
        now.networks[0].members.remove(0);
        let gone = format!("T+301.0 MEMBER_GONE peer={}", PEERS[0]);
        assert_eq!(report.observe(at(301), &now), [gone]);
        now.networks[0].members = vec![member(2, MemberState::Unreachable, Link::None)];
        report.observe(at(302), &now);
        let last = format!(
            "SUMMARY member peer={} state=unreachable memory=no link=none",
            PEERS[2]
        );
        assert_eq!(
            report.summary(),
            [
                "SUMMARY online=4.0",
                "SUMMARY first_relay=4.0",
                "SUMMARY first_announce=4.0",
                "SUMMARY first_found=5.0",
                "SUMMARY verified=6.0",
                "SUMMARY direct=8.0",
                &last,
                "SUMMARY connections_at_300s=9",
                "SUMMARY bytes_in=5",
                "SUMMARY bytes_out=7",
            ]
        );
        let outcome = Outcome {
            online: true,
            looked_up: true,
            found: true,
            verified: true,
        };
        assert_eq!(report.outcome(), outcome);
    }

    #[test]
    fn a_run_in_which_nothing_happened() {
        let mut report = Report::default();
        report.observe(at(0), &status(Vec::new()));
        let summary = report.summary();
        assert_eq!(summary.len(), 9);
        assert!(summary[..7].iter().all(|line| line.ends_with("=never")));
        assert_eq!(report.outcome(), Outcome::default());
    }

    #[test]
    fn a_text_from_a_member_is_one_line_without_a_code() {
        assert_eq!(foreign("a\n\"b\"\u{202e}"), r#""a\n\"b\"\u202e""#);
        for text in [
            CODE.to_owned(),
            format!("so: {}!", CODE.to_lowercase().replace('-', " ")),
        ] {
            assert!(foreign(&text).contains("not shown"));
        }
    }

    /// A direct link to someone who proved nothing is no success.
    #[test]
    fn a_peer_that_is_rejected_counts_as_found_only() {
        let mut report = Report::default();
        let wrong = MemberState::Rejected(Rejection::WrongProof);
        report.observe(at(1), &status(vec![member(0, wrong, DIRECT)]));
        let outcome = Outcome {
            found: true,
            ..Outcome::default()
        };
        assert_eq!(report.outcome(), outcome);
        assert_eq!(report.summary()[5], "SUMMARY direct=never");
    }

    fn found(machines: usize) -> Option<Lookup> {
        Some(Lookup {
            at: at(3),
            machines,
            ignored: 0,
        })
    }

    #[test]
    fn who_was_met_from_memory_is_told_from_who_was_looked_up() {
        let memory_of = |lines: &[String]| {
            let line = lines.iter().find(|line| line.contains(" MEMBER "));
            let (_, after) = line?.split_once(" memory=")?;
            Some(after.split(' ').next()?.to_owned())
        };
        let connecting = |index| member(index, MemberState::Connecting, Link::None);
        let verified = |index| member(index, MemberState::Verified, DIRECT);
        // Peer 2 is no friend from before.
        let after = |lookup, who: usize| {
            let mut report = Report::knowing([peer(0)]);
            let mut now = status(vec![connecting(who)]);
            let first = memory_of(&report.observe(at(1), &now));
            now = status(vec![verified(who)]);
            now.networks[0].looked_up = lookup;
            let then = memory_of(&report.observe(at(4), &now));
            // What a lookup finds later changes nothing about how they met.
            now.networks[0].members[0].state = MemberState::Unreachable;
            now.networks[0].looked_up = found(1);
            assert_eq!(memory_of(&report.observe(at(5), &now)), then);
            let summary = report.summary();
            let end = format!("memory={} link=", then.as_ref().unwrap());
            assert!(
                summary.iter().any(|line| line.contains(&end)),
                "{summary:?}"
            );
            [first.unwrap(), then.unwrap()]
        };
        assert_eq!(after(None, 0), ["listed", "met"]);
        assert_eq!(after(found(0), 0), ["listed", "met"]);
        assert_eq!(after(found(1), 0), ["listed", "listed"]);
        assert_eq!(after(None, 2), ["no", "no"]);
    }

    /// Else `--expect-none` could never pass in a folder that has a friend.
    #[test]
    fn a_friend_that_is_only_remembered_does_not_count_as_found() {
        let mut report = Report::knowing([peer(0)]);
        for state in [MemberState::Connecting, MemberState::Unreachable] {
            let mut now = status(vec![member(0, state, Link::None)]);
            now.networks[0].looked_up = found(0);
            report.observe(at(1), &now);
            assert!(!report.outcome().found);
        }
        let not_member = MemberState::Rejected(Rejection::NotMember);
        report.observe(at(2), &status(vec![member(0, not_member, Link::None)]));
        assert!(report.outcome().found);
        let mut looked_up = Report::knowing([peer(0)]);
        let mut now = status(vec![member(0, MemberState::Unreachable, Link::None)]);
        now.networks[0].looked_up = found(1);
        looked_up.observe(at(1), &now);
        assert!(looked_up.outcome().found);
    }

    /// Whether `text` has what every address has: `1.2.`, or a colon beside a hex digit.
    fn has_address(text: &str) -> bool {
        let bytes = text.as_bytes();
        let digit = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_digit);
        let hex = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_hexdigit);
        (0..bytes.len()).any(|i| match bytes[i] {
            b'.' if digit(i.wrapping_sub(1)) => {
                let digits = (i + 1..).take_while(|&next| digit(next)).count();
                digits > 0 && bytes.get(i + 1 + digits) == Some(&b'.')
            }
            b':' => hex(i.wrapping_sub(1)) || hex(i + 1),
            _ => false,
        }) || text.contains("/ip")
    }

    #[test]
    fn probe_output_has_no_addresses() {
        for text in ["82.64.1.1", "x=2a01:e0a::1", "::1", "/ip4/", "a 10.0.0.1"] {
            assert!(has_address(text), "{text}");
        }
        assert!(!has_address("T+1.2 x=3.4 y=5."));

        let mut members = Vec::new();
        for state in [
            MemberState::Connecting,
            MemberState::Verified,
            MemberState::Rejected(Rejection::WrongProof),
            MemberState::Rejected(Rejection::NotMember),
            MemberState::Unreachable,
        ] {
            members.push(member(0, state, Link::None));
            members.push(member(2, state, Link::Relayed));
            for transport in [Transport::Quic, Transport::Tcp] {
                for (family, lan) in [(Family::V4, false), (Family::V6, true)] {
                    let link = Link::Direct {
                        transport,
                        family,
                        lan,
                    };
                    members.push(member(1, state, link));
                }
            }
        }
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        let mut lines = vec![
            start(Some("pc"), &peer(0), "created"),
            memory("loaded", 3),
            not_saved(&denied),
        ];
        for member in members {
            let mut report = Report::default();
            let mut now = status(vec![member]);
            now.node.phase = Phase::Online;
            now.networks[0].announced = Some(at(12));
            lines.extend(report.observe(at(300), &now));
            now.networks[0].members.clear();
            lines.extend(report.observe(at(301), &now));
            now = status(vec![self::member(0, MemberState::Verified, DIRECT)]);
            lines.extend(report.observe(at(302), &now));
            lines.extend(report.summary());
        }
        assert!(lines.len() > 100);
        let bare = |text: &str| text.replace('-', "").to_lowercase();
        for line in lines {
            assert!(!has_address(&line), "{line}");
            assert!(!bare(&line).contains(&bare(CODE)), "{line}");
            assert_eq!(line.trim(), line);
            assert!(!line.contains('\n'), "{line}");
        }
    }
}
