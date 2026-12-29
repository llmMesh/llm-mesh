//! Who is who in one network, and what to do next.
//!
//! The book is told what happened and answers with what to do. It opens no connection and reads no
//! clock: `now` is the time since the node started, and never goes back from one call to the next.
//! Calls may come in any order. What it counts on from the node:
//!
//! - every [`Action::Dial`] ends in `link_up` or `dial_failed`, and every [`Action::Challenge`] in
//!   `answer` or in the loss of the peer's last link. Until then the book does not ask again;
//! - `link_up` and `link_down` are called once for each connection, whoever the peer is.
//!
//! The two ends of a pair each have a book, and must not undo each other's work. They may even see
//! one connection differently: through a router that sends it back into the LAN it is a LAN link to
//! one end only. So one end, the one with the smaller peer id, leads: it closes what is too much,
//! and it is the first to dial again after a loss. The other does the same later, in case the first
//! does not.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

use libp2p::PeerId;

use crate::schedule::Retry;
use crate::{Link, MemberState, MemberStatus, Rejection};

const MAX_VERIFIED: usize = 64;
const MAX_REJECTED: usize = 64;
/// Members neither verified nor rejected. Past this many, no lookup adds another unless one gives
/// way: whoever holds the code can announce any number of machines that do not exist.
const MAX_UNPROVEN: usize = 64;
/// The same for one that asks this node itself, and so shows that it holds the code. It gets a place
/// whatever lookups have named.
const MAX_UNPROVEN_WITH_ASKERS: usize = 128;
/// Friends from an earlier run. They have places of their own: they take none of those that lookups
/// and askers fill, and none of these takes one of theirs.
const MAX_REMEMBERED: usize = 64;
/// Connected peers that are not in the network as far as is known: DHT servers, relays. More than
/// a node has connections; past it, the one connected longest is forgotten.
const MAX_STRANGERS: usize = 1024;

const REJECTION_LASTS: Duration = Duration::from_secs(3600);
/// How often a peer's own challenges can have it challenged.
const PROMPTED_EVERY: Duration = Duration::from_secs(60);
/// How long a better link is up before the lesser ones are closed. It must also have answered a ping
/// sent after the lesser one came up: when a member restarts or changes its network, the direct link
/// from before is dead without this end knowing it yet, and the new one is relayed.
const LESSER_LINK_LASTS: Duration = Duration::from_secs(5);
/// The same at the end that does not lead. A link must also be this old to be closed there, which
/// most often leaves it to the leading end. Not always: that one waits for an answered ping too, and
/// may come to it no sooner than this end. That the two do not then close different direct links, each
/// for the other's, is up to the node: of two that came up at about the same time it closes none at
/// the end that does not lead.
const LEFT_TO_THE_OTHER: Duration = Duration::from_secs(15);
/// How much later than the leading end the other one dials after a loss. Were both to dial at the
/// same moment, there would be two relayed links and two hole punches in each other's way.
const DIALS_LATER: Duration = Duration::from_secs(5);
/// A relayed link stays up this long after the peer has proven itself, even if its punch fails at
/// once: the other end may still wait for its proof, and the two may find each other on the LAN.
const RELAYED_LASTS: Duration = Duration::from_secs(5);
/// How long a hole punch may take once the peer has proven itself. The library reports most failures
/// sooner.
const PUNCH_LIMIT: Duration = Duration::from_secs(30);
/// Dials are made again because this node is online no more often than this. If its only connection is
/// to a stranger, that stranger says when it is.
const ONLINE_AGAIN: Duration = Duration::from_secs(30);

/// One network's members, and the links of every connected peer.
pub(crate) struct Book {
    me: PeerId,
    /// This node is connected to somebody outside.
    is_online: bool,
    /// When that last had somebody dialled once more.
    dialled_again: Option<Duration>,
    members: BTreeMap<PeerId, Member>,
    /// No entry is without a link.
    links: BTreeMap<PeerId, Links>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Dial(PeerId),
    Challenge(PeerId),
    /// Close every connection to the peer whose link has this value. The node may do so later, and
    /// then says so if it no longer does: [`Book::stays`].
    Close {
        peer: PeerId,
        link: Link,
    },
    /// Of the connections to the peer whose link has this value, close all but the newest.
    CloseExtra {
        peer: PeerId,
        link: Link,
    },
    /// Look the network up without waiting for the schedule.
    LookupNow,
}

/// What came of a challenge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A proof, and whether it is right.
    Proof(bool),
    NotMember,
    /// Nothing in time, or the stream broke. Not a rejection.
    NoAnswer,
}

struct Member {
    state: MemberState,
    /// When `state` became what it is.
    since: Duration,
    step: Step,
    retry: Retry,
    /// When it entered the book, or started over in it.
    found_at: Duration,
    /// Dials that failed and challenges without an answer, since its last right proof. Decides
    /// who gives way to another peer, and nothing else: `retry` has its own rule.
    failed_attempts: u32,
    /// Verified at some time since it entered the book, or in an earlier run, a rejection since then
    /// or not. Tells a member that is gone from a peer never known as one.
    was_verified: bool,
    /// It is a friend from an earlier run, and has not turned out to be no member since.
    is_remembered: bool,
    /// The last rejecting answer. Read only while rejected.
    rejected_at: Duration,
    /// When a challenge of its own last had it challenged.
    prompted: Option<Duration>,
    /// It sent a challenge that has not had it challenged yet, for it came too soon after another
    /// or while one was under way. A peer that is satisfied with this node's proof sends no more
    /// of them, so this one must not be lost if the peer is, or then gets, rejected.
    claims: bool,
    rtt: Option<Duration>,
    failed_punches: u32,
    /// How the last try to meet ended: true for a failed punch, false for a direct link or for a dial
    /// that reached nobody.
    no_direct_link: bool,
    /// When its last link went down.
    lost_at: Option<Duration>,
    /// When [`Book::start_over`] last had it start over, until that has brought it a dial, or it is
    /// connected again.
    started_over: Option<Duration>,
    /// There is more to dial than the dial under way goes to: a lookup had news of it since.
    dial_again: bool,
    /// The last dial began while this node was connected to nobody outside, and that has not changed since.
    dialled_offline: bool,
}

/// Where the book is with a member. Only a verified or rejected one is ever `Idle`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    /// Challenge it, or dial it if no link is up, at this moment or as soon after as there is a
    /// place for one more verified member.
    At(Duration),
    Dialling,
    Challenging,
}

/// The connections to one peer.
struct Links {
    first_up: Duration,
    /// Since when it is known to hold the code of a network.
    proven: Option<Duration>,
    /// One for each value.
    open: Vec<OpenLink>,
}

struct OpenLink {
    link: Link,
    connections: u32,
    /// When it came up, or for a relayed link when it was last left without a direct one.
    since: Duration,
    /// When the last of its connections came up.
    newest: Duration,
    /// When the last ping was sent over it that was answered.
    heard: Option<Duration>,
    /// The node was asked to close it.
    closing: bool,
    /// The node was asked to close all its connections but one.
    thinned: bool,
    punch: Punch,
}

/// The hole punch that starts from a relayed link.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Punch {
    UnderWay,
    /// This end has seen an attempt fail. The library tells only the other end when it gives up.
    Failing,
    /// It failed and was counted. The link is to be closed.
    Failed,
}

impl Book {
    pub fn new(me: PeerId) -> Self {
        Self {
            me,
            is_online: true,
            dialled_again: None,
            members: BTreeMap::new(),
            links: BTreeMap::new(),
        }
    }

    /// A lookup named this peer. `is_news` if with an address that was announced later than any it was
    /// dialled with: it may be there again, or elsewhere, so what failed before says nothing any more.
    /// Its waits begin anew then, and one that is under way ends now, or once the dial has failed that
    /// is.
    pub fn found(&mut self, peer: PeerId, is_news: bool, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        if peer == self.me {
            return actions;
        }
        self.end_rejection(peer, now, &mut actions);
        if let Some(member) = self.members.get_mut(&peer) {
            if self.links.contains_key(&peer) {
                return actions;
            }
            match member.step {
                Step::At(_) if is_news || member.started_over.is_some() => {
                    member.wait_anew(now + dials_later(self.me, peer));
                    self.proceed(peer, now, &mut actions);
                }
                Step::Dialling => member.dial_again |= is_news,
                _ => {}
            }
        } else if self.make_room() {
            self.members.insert(peer, Member::new(now));
            self.proceed(peer, now, &mut actions);
        }
        actions
    }

    /// The peer is a friend from an earlier run of this node. It is listed whatever a lookup says, and
    /// has to prove itself like any other.
    pub fn remembered(&mut self, peer: PeerId, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        let is_new = peer != self.me && !self.members.contains_key(&peer);
        if is_new && self.count(|member| member.is_remembered) < MAX_REMEMBERED {
            let mut member = Member::new(now);
            member.was_verified = true;
            member.is_remembered = true;
            self.members.insert(peer, member);
            self.proceed(peer, now, &mut actions);
        }
        actions
    }

    /// The dial under way does not go wherever the peer may be. If it fails, another is to follow.
    pub fn dial_again(&mut self, peer: PeerId) {
        if let Some(member) = self.members.get_mut(&peer)
            && member.step == Step::Dialling
        {
            member.dial_again = true;
        }
    }

    pub fn link_up(&mut self, peer: PeerId, link: Link, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        if link == Link::None {
            return actions;
        }
        self.links
            .entry(peer)
            .or_insert_with(|| Links::new(now))
            .add(link, now);
        self.forget_strangers(peer);
        self.end_rejection(peer, now, &mut actions);
        let Some(member) = self.members.get_mut(&peer) else {
            return actions;
        };
        member.started_over = None;
        member.dial_again = false;
        if is_direct(link) {
            member.retry.reset();
            member.failed_punches = 0;
            member.no_direct_link = false;
        }
        if member.is_unproven() {
            member.enter(MemberState::Connecting, now);
            if member.step != Step::Challenging {
                member.step = Step::At(now);
                self.proceed(peer, now, &mut actions);
            }
        }
        actions
    }

    pub fn link_down(&mut self, peer: PeerId, link: Link, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        let Some(links) = self.links.get_mut(&peer) else {
            return actions;
        };
        // The other end gave the punch up, and closed the link before this end came to that.
        let given_up = links.only_relayed().is_some_and(|relayed| {
            (relayed.link, relayed.connections, relayed.punch) == (link, 1, Punch::Failing)
        });
        if given_up
            && let Some(member) = self.members.get_mut(&peer)
            && !member.is_rejected()
        {
            member.punch_failed();
        }
        links.remove(link, now);
        if links.open.is_empty() {
            self.links.remove(&peer);
            self.lost(peer, now, &mut actions);
        }
        actions
    }

    /// A dial to the peer ended without a connection, whoever asked for it and when.
    pub fn dial_failed(&mut self, peer: PeerId, begun: Duration, now: Duration) {
        let Some(member) = self.members.get_mut(&peer) else {
            return;
        };
        // If they have met since it began, by a dial of the other end, that is the later try.
        let have_met = self.links.contains_key(&peer) || member.lost_at > Some(begun);
        if !have_met {
            member.no_direct_link = false;
        }
        if member.step == Step::Dialling {
            member.failed_attempts += 1;
            member.enter(MemberState::Unreachable, now);
            member.try_later(now + dials_later(self.me, peer));
            // One from before a change was made in the old network.
            if member.started_over > Some(begun) || member.dial_again {
                member.wait_anew(now + dials_later(self.me, peer));
            }
        }
    }

    /// What kept this node from its members may be gone: its network changed, or the internet is
    /// back. The waits after failures start over for all that are not connected directly, and end as
    /// soon as a lookup names the member, or when the relayed link is down whose punch belongs to the
    /// old network. Each has one dial of this; if it fails too, the schedule goes on from its start.
    pub fn start_over(&mut self, now: Duration) {
        for (peer, member) in &mut self.members {
            let links = self.links.get(peer);
            if member.is_rejected() || links.is_some_and(|links| is_direct(links.best())) {
                continue;
            }
            member.started_over = Some(now);
            member.retry.reset();
            if let Step::At(due) = member.step
                && links.is_none()
            {
                member.try_later(now + dials_later(self.me, *peer));
                member.due_by(due);
            }
        }
    }

    /// Whether this node is connected to anybody outside. As soon as it is, whoever was dialled before
    /// that is dialled once more, or when the dial under way has failed. At a start the first dial always
    /// goes out before, and so does that of a friend who starts at the same moment. Whoever is left out
    /// because it was so a moment ago has its turn when it is so again.
    pub fn set_online(&mut self, is_online: bool, now: Duration) {
        let has_come = is_online && !self.is_online;
        self.is_online = is_online;
        let is_too_soon = |last| now.saturating_sub(last) < ONLINE_AGAIN;
        if !has_come || self.dialled_again.is_some_and(is_too_soon) {
            return;
        }
        for (peer, member) in &mut self.members {
            let was_too_early = std::mem::take(&mut member.dialled_offline);
            if !was_too_early || member.is_rejected() || self.links.contains_key(peer) {
                continue;
            }
            member.dial_again |= member.step == Step::Dialling;
            member.wait_anew(now + dials_later(self.me, *peer));
            self.dialled_again = Some(now);
        }
    }

    /// As if dials to a peer without a link had failed so often in a row.
    #[cfg(test)]
    pub fn fail_dials(&mut self, peer: PeerId, times: u32, now: Duration) {
        for _ in 0..times {
            if let Some(member) = self.members.get_mut(&peer) {
                member.step = Step::Dialling;
            }
            self.dial_failed(peer, now, now);
        }
    }

    /// The peer sent a right challenge for this network, so it holds the code, and claims to be a
    /// member.
    pub fn challenged_by(&mut self, peer: PeerId, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        if peer == self.me {
            return actions;
        }
        self.proven(peer, now);
        self.end_rejection(peer, now, &mut actions);
        if let Some(member) = self.members.get_mut(&peer) {
            member.claims = member.state != MemberState::Verified;
            self.heed_claim(peer, now, &mut actions);
        } else if self.make_room() || self.unproven() < MAX_UNPROVEN_WITH_ASKERS {
            let mut member = Member::new(now);
            member.prompted = Some(now);
            self.members.insert(peer, member);
            self.proceed(peer, now, &mut actions);
        }
        actions
    }

    /// The peer has left the network, and says so itself. No lookup is asked for even if it was the
    /// last verified member: it is not lost, and a lookup would name it again, for what it announced
    /// stays for days.
    ///
    /// One that is rejected stays so. It is no member as it is, and could otherwise have itself
    /// challenged as often as it likes.
    pub fn left(&mut self, peer: PeerId) {
        if self
            .members
            .get(&peer)
            .is_some_and(|member| !member.is_rejected())
        {
            self.members.remove(&peer);
        }
    }

    pub fn answer(&mut self, peer: PeerId, outcome: Outcome, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        match outcome {
            Outcome::Proof(true) => {
                self.proven(peer, now);
                self.proved(peer, now);
            }
            Outcome::Proof(false) => self.reject(peer, Rejection::WrongProof, now, &mut actions),
            Outcome::NotMember => self.reject(peer, Rejection::NotMember, now, &mut actions),
            Outcome::NoAnswer => {
                if let Some(member) = self.members.get_mut(&peer)
                    && member.step == Step::Challenging
                {
                    if member.is_unproven() {
                        member.failed_attempts += 1;
                        member.try_later(now);
                    } else {
                        member.step = Step::Idle;
                    }
                }
            }
        }
        actions
    }

    /// The peer has proven that it holds the code of this network or of another one that the two
    /// ends share. A hole punch begins with that, and so does the time that it has. It is good until
    /// the peer's last link is down, or [`Self::retain_proven`] says otherwise.
    pub fn proven(&mut self, peer: PeerId, now: Duration) {
        if let Some(links) = self.links.get_mut(&peer) {
            links.proven.get_or_insert(now);
        }
    }

    pub fn retain_proven(&mut self, is_proven: impl Fn(&PeerId) -> bool) {
        for (peer, links) in &mut self.links {
            links.proven = links.proven.filter(|_| is_proven(peer));
        }
    }

    /// The node has not closed this link yet although it was asked to, and is not to any more: the
    /// better one is gone.
    pub fn stays(&mut self, peer: PeerId, link: Link, now: Duration) {
        let Some(links) = self.links.get_mut(&peer) else {
            return;
        };
        for open in &mut links.open {
            if open.link == link {
                open.closing = false;
            }
        }
        links.punch_again(now);
    }

    /// No direct connection could be made from the relayed one: it is given up. It is closed now or,
    /// if it is still needed for a proof, by a later [`Self::tick`]. Before the peer has proven itself
    /// there was no punch that could fail.
    pub fn punch_failed(&mut self, peer: PeerId, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.may_punch(&peer) {
            return actions;
        }
        if let Some(member) = self.members.get_mut(&peer)
            && !member.is_rejected()
            && let Some(relayed) = self.links.get_mut(&peer).and_then(Links::only_relayed)
            && relayed.punch != Punch::Failed
        {
            relayed.punch = Punch::Failed;
            member.punch_failed();
            self.close_given_up(peer, now, &mut actions);
        }
        actions
    }

    /// One attempt at a direct connection from the relayed one failed. There may be others.
    pub fn punch_failing(&mut self, peer: PeerId) {
        if self.may_punch(&peer)
            && let Some(relayed) = self.links.get_mut(&peer).and_then(Links::only_relayed)
            && relayed.punch == Punch::UnderWay
        {
            relayed.punch = Punch::Failing;
        }
    }

    /// The other end of this link answered a ping that was sent at `sent`.
    pub fn heard(&mut self, peer: PeerId, link: Link, sent: Duration) {
        let links = self.links.get_mut(&peer).into_iter();
        let mut open = links.flat_map(|links| &mut links.open);
        if let Some(open) = open.find(|open| open.link == link) {
            open.heard = open.heard.max(Some(sent));
        }
    }

    pub fn rtt(&mut self, peer: PeerId, rtt: Duration) {
        if self.links.contains_key(&peer)
            && let Some(member) = self.members.get_mut(&peer)
        {
            member.rtt = Some(rtt);
        }
    }

    /// Does what has come due: retries, the end of rejections, links to close, punches to give up.
    pub fn tick(&mut self, now: Duration) -> Vec<Action> {
        let mut actions = Vec::new();
        let peers: Vec<_> = self.members.keys().copied().collect();
        for peer in peers {
            self.end_rejection(peer, now, &mut actions);
            // The others are challenged again on their schedule.
            if self.members.get(&peer).is_some_and(Member::is_rejected) {
                self.heed_claim(peer, now, &mut actions);
            }
            self.close_lesser_links(peer, now, &mut actions);
            let begun = self.links.get_mut(&peer).and_then(Links::punch_begun);
            if begun.is_some_and(|begun| now.saturating_sub(begun) >= PUNCH_LIMIT) {
                actions.extend(self.punch_failed(peer, now));
            }
            self.close_given_up(peer, now, &mut actions);
            self.proceed(peer, now, &mut actions);
        }
        actions
    }

    pub fn is_verified(&self, peer: &PeerId) -> bool {
        self.members
            .get(peer)
            .is_some_and(|member| member.state == MemberState::Verified)
    }

    pub fn lists(&self, peer: &PeerId) -> bool {
        self.members.contains_key(peer)
    }

    /// Sorted by peer id.
    pub fn members(&self) -> Vec<MemberStatus> {
        let status = |(peer, member): (&PeerId, &Member)| MemberStatus {
            peer_id: *peer,
            state: member.state,
            link: self.links.get(peer).map_or(Link::None, Links::best),
            rtt: member.rtt,
            failed_punches: member.failed_punches,
            no_direct_link: member.no_direct_link,
            other_version: None,
            since: member.since,
        };
        self.members.iter().map(status).collect()
    }

    /// Challenges or dials the peer if that is due.
    fn proceed(&mut self, peer: PeerId, now: Duration, actions: &mut Vec<Action>) {
        let has_place = self.has_place();
        let links = self.links.get(&peer);
        let Some(member) = self.members.get_mut(&peer) else {
            return;
        };
        if !has_place || !matches!(member.step, Step::At(due) if due <= now) {
            return;
        }
        match links {
            None => {
                member.step = Step::Dialling;
                // Whatever this one is for, it is the dial that the change was to bring.
                member.started_over = None;
                member.dial_again = false;
                member.dialled_offline = !self.is_online;
                actions.push(Action::Dial(peer));
            }
            Some(links) if links.is_usable() => {
                member.step = Step::Challenging;
                actions.push(Action::Challenge(peer));
            }
            // The link is going away, and `lost` takes it from there.
            Some(_) => {}
        }
    }

    /// Challenges the peer if it claims to be a member and that can be done now.
    fn heed_claim(&mut self, peer: PeerId, now: Duration, actions: &mut Vec<Action>) {
        let has_place = self.has_place();
        let linked = self.links.get(&peer).is_some_and(Links::is_usable);
        let Some(member) = self.members.get_mut(&peer) else {
            return;
        };
        let too_soon = member
            .prompted
            .is_some_and(|at| now.saturating_sub(at) < PROMPTED_EVERY);
        let busy = member.step == Step::Challenging;
        if member.claims && has_place && linked && !busy && !too_soon {
            member.claims = false;
            member.prompted = Some(now);
            member.step = Step::Challenging;
            actions.push(Action::Challenge(peer));
        }
    }

    fn proved(&mut self, peer: PeerId, now: Duration) {
        let has_place = self.has_place();
        let Some(member) = self.members.get_mut(&peer) else {
            return;
        };
        member.failed_attempts = 0;
        // Verification lasts as long as a link.
        if !self.links.contains_key(&peer) {
            return;
        }
        if member.state == MemberState::Verified {
            return;
        }
        if has_place {
            member.enter(MemberState::Verified, now);
            member.was_verified = true;
            member.claims = false;
            member.step = Step::Idle;
        } else if member.is_rejected() {
            self.find_afresh(peer, now);
        } else {
            member.step = Step::At(now);
        }
    }

    fn reject(
        &mut self,
        peer: PeerId,
        reason: Rejection,
        now: Duration,
        actions: &mut Vec<Action>,
    ) {
        let Some(member) = self.members.get_mut(&peer) else {
            return;
        };
        let was_verified = member.state == MemberState::Verified;
        member.enter(MemberState::Rejected(reason), now);
        member.rejected_at = now;
        member.is_remembered = false;
        member.step = Step::Idle;
        if self.count(Member::is_rejected) > MAX_REJECTED {
            let others = self.members.iter().filter(|(other, _)| **other != peer);
            let oldest = others
                .filter(|(_, member)| member.is_rejected())
                .min_by_key(|(_, member)| member.rejected_at)
                .map(|(peer, _)| *peer);
            if let Some(oldest) = oldest {
                self.members.remove(&oldest);
            }
        }
        if was_verified {
            self.lookup_if_alone(actions);
        }
    }

    /// If the peer's rejection has run out: starts over with it if a link is up and there is a
    /// place, as for one that was found; else forgets it.
    /// If it still announces itself, the next lookup finds it again.
    fn end_rejection(&mut self, peer: PeerId, now: Duration, actions: &mut Vec<Action>) {
        let over = |member: &Member| {
            member.is_rejected() && now.saturating_sub(member.rejected_at) >= REJECTION_LASTS
        };
        if !self.members.get(&peer).is_some_and(over) {
            return;
        }
        if self.links.contains_key(&peer) && self.make_room() {
            self.find_afresh(peer, now);
            self.proceed(peer, now, actions);
        } else {
            self.members.remove(&peer);
        }
    }

    /// Turns a rejected peer into one just found. A challenge under way stays under way.
    fn find_afresh(&mut self, peer: PeerId, now: Duration) {
        if let Some(member) = self.members.get_mut(&peer) {
            member.enter(MemberState::Connecting, now);
            member.found_at = now;
            member.retry.reset();
            if member.step != Step::Challenging {
                member.step = Step::At(now);
            }
        }
    }

    /// The peer's last link is down.
    fn lost(&mut self, peer: PeerId, now: Duration, actions: &mut Vec<Action>) {
        let was_verified = self.is_verified(&peer);
        let Some(member) = self.members.get_mut(&peer) else {
            return;
        };
        member.rtt = None;
        member.lost_at = Some(now);
        // On its next connection it challenges again.
        member.claims = false;
        if member.is_rejected() {
            member.step = Step::Idle;
            return;
        }
        member.enter(
            if member.was_verified {
                MemberState::Unreachable
            } else {
                MemberState::Connecting
            },
            now,
        );
        // The answer can no longer come. If `NoAnswer` is still reported, it finds no challenge
        // under way and does not count again.
        if member.step == Step::Challenging {
            member.failed_attempts += 1;
        }
        // A retry still to come, after a challenge without an answer, serves for this too.
        if !matches!(member.step, Step::At(due) if due > now) {
            member.try_later(now + dials_later(self.me, peer));
        }
        // The try on this link was one of the old network.
        if member.started_over.take().is_some() {
            member.wait_anew(now + dials_later(self.me, peer));
        }
        if was_verified {
            self.lookup_if_alone(actions);
        }
    }

    fn may_punch(&self, peer: &PeerId) -> bool {
        let links = self.links.get(peer);
        links.is_some_and(|links| links.proven.is_some())
    }

    /// Closes the relayed link if its punch failed and no proof needs it any more.
    fn close_given_up(&mut self, peer: PeerId, now: Duration, actions: &mut Vec<Action>) {
        let stays = |member: &Member| member.is_rejected() || member.step == Step::Challenging;
        if self.members.get(&peer).is_none_or(stays) {
            return;
        }
        let Some(links) = self.links.get_mut(&peer) else {
            return;
        };
        let begun = links.punch_begun();
        if begun.is_some_and(|begun| now.saturating_sub(begun) >= RELAYED_LASTS)
            && let Some(relayed) = links.only_relayed()
            && relayed.punch == Punch::Failed
        {
            relayed.closing = true;
            let link = Link::Relayed;
            actions.push(Action::Close { peer, link });
        }
    }

    /// Leaves one link, and of a direct one, one connection.
    fn close_lesser_links(&mut self, peer: PeerId, now: Duration, actions: &mut Vec<Action>) {
        if self.members.get(&peer).is_none_or(Member::is_rejected) {
            return;
        }
        let Some(links) = self.links.get_mut(&peer) else {
            return;
        };
        let (lasts, youngest) = if leads(self.me, peer) {
            (LESSER_LINK_LASTS, Duration::ZERO)
        } else {
            (LEFT_TO_THE_OTHER, LEFT_TO_THE_OTHER)
        };
        let settled: Vec<_> = links
            .open
            .iter()
            // One on its way out is no reason to close another.
            .filter(|open| !open.closing)
            .filter(|open| now.saturating_sub(open.since) >= lasts)
            .map(|open| (open.link, open.heard))
            .collect();
        let best = settled.iter().map(|(link, _)| *link).max();
        for open in &mut links.open {
            if open.closing || now.saturating_sub(open.newest) < youngest {
                continue;
            }
            let came_up = Some(open.newest);
            let mut better = settled.iter().filter(|(link, _)| *link > open.link);
            if Some(open.link) == best {
                // Two relayed ones both go when a direct one is up, or when the punch fails.
                if is_direct(open.link) && open.connections > 1 && !open.thinned {
                    open.thinned = true;
                    actions.push(Action::CloseExtra {
                        peer,
                        link: open.link,
                    });
                }
            } else if better.any(|(_, heard)| *heard > came_up) {
                open.closing = true;
                actions.push(Action::Close {
                    peer,
                    link: open.link,
                });
            }
        }
    }

    /// Asks for a lookup if no verified member is left. Called when one was just lost.
    fn lookup_if_alone(&self, actions: &mut Vec<Action>) {
        if self.verified() == 0 {
            actions.push(Action::LookupNow);
        }
    }

    /// Whether one more unproven peer can enter. If all places are taken, the one with the most
    /// failed attempts gives way, the one found first among equals: what a machine announced stays
    /// for days after it is gone for good, and those must not keep the others out. A peer with a link
    /// up, or verified before, never gives way.
    fn make_room(&mut self) -> bool {
        if self.unproven() < MAX_UNPROVEN {
            return true;
        }
        let gives_way = |peer: &PeerId, member: &Member| {
            member.is_unproven()
                && !member.was_verified
                && member.failed_attempts > 0
                && !self.links.contains_key(peer)
        };
        let worst = self
            .members
            .iter()
            .filter(|(peer, member)| gives_way(peer, member))
            .min_by_key(|(_, member)| (Reverse(member.failed_attempts), member.found_at))
            .map(|(peer, _)| *peer);
        worst.is_some_and(|worst| self.members.remove(&worst).is_some())
    }

    /// Keeps the strangers within bounds after `newest` got a link.
    fn forget_strangers(&mut self, newest: PeerId) {
        let is_stranger = |peer: &PeerId| !self.members.contains_key(peer);
        let strangers = self.links.keys().filter(|peer| is_stranger(peer)).count();
        if strangers <= MAX_STRANGERS {
            return;
        }
        let mut oldest: Vec<_> = self
            .links
            .iter()
            .filter(|(peer, _)| is_stranger(peer) && **peer != newest)
            .map(|(peer, links)| (links.first_up, *peer))
            .collect();
        oldest.sort_unstable();
        for (_, peer) in oldest.into_iter().take(strangers - MAX_STRANGERS) {
            self.links.remove(&peer);
        }
    }

    fn count(&self, which: fn(&Member) -> bool) -> usize {
        self.members.values().filter(|member| which(member)).count()
    }

    fn verified(&self) -> usize {
        self.count(|member| member.state == MemberState::Verified)
    }

    /// The friends from an earlier run are not among them.
    fn unproven(&self) -> usize {
        self.count(|member| member.is_unproven() && !member.is_remembered)
    }

    /// Whether one more member can be verified. While not, nobody is challenged or dialled.
    fn has_place(&self) -> bool {
        self.verified() < MAX_VERIFIED
    }
}

impl Member {
    fn new(now: Duration) -> Self {
        Self {
            state: MemberState::Connecting,
            since: now,
            step: Step::At(now),
            retry: Retry::new(),
            found_at: now,
            failed_attempts: 0,
            was_verified: false,
            is_remembered: false,
            rejected_at: now,
            prompted: None,
            claims: false,
            rtt: None,
            failed_punches: 0,
            no_direct_link: false,
            lost_at: None,
            started_over: None,
            dial_again: false,
            dialled_offline: false,
        }
    }

    fn punch_failed(&mut self) {
        self.failed_punches += 1;
        self.no_direct_link = true;
    }

    fn is_rejected(&self) -> bool {
        matches!(self.state, MemberState::Rejected(_))
    }

    fn is_unproven(&self) -> bool {
        matches!(
            self.state,
            MemberState::Connecting | MemberState::Unreachable
        )
    }

    fn enter(&mut self, state: MemberState, now: Duration) {
        if self.state != state {
            self.state = state;
            self.since = now;
        }
    }

    /// After the next wait of the schedule, counted from `start`.
    fn try_later(&mut self, start: Duration) {
        self.step = Step::At(start + self.retry.next_delay());
    }

    /// The waits begin with the first one again, once the one under way is over: at `latest`.
    fn wait_anew(&mut self, latest: Duration) {
        self.retry.reset();
        self.due_by(latest);
    }

    /// If it waits, then no longer than until `latest`.
    fn due_by(&mut self, latest: Duration) {
        if let Step::At(due) = &mut self.step {
            *due = latest.min(*due);
        }
    }
}

impl Links {
    fn new(now: Duration) -> Self {
        Self {
            first_up: now,
            proven: None,
            open: Vec::new(),
        }
    }

    fn add(&mut self, link: Link, now: Duration) {
        let Some(open) = self.open.iter_mut().find(|open| open.link == link) else {
            self.open.push(OpenLink {
                link,
                connections: 1,
                since: now,
                newest: now,
                heard: None,
                closing: false,
                thinned: false,
                punch: Punch::UnderWay,
            });
            return;
        };
        open.connections += 1;
        open.newest = now;
        open.thinned = false;
        if open.closing || open.punch == Punch::Failed {
            // The node may have closed the others already, and this one is not among them. If it is
            // relayed, it brings a punch of its own.
            open.closing = false;
            open.since = now;
            open.punch = Punch::UnderWay;
        }
    }

    fn remove(&mut self, link: Link, now: Duration) {
        let Some(at) = self.open.iter().position(|open| open.link == link) else {
            return;
        };
        self.open[at].connections -= 1;
        if self.open[at].connections > 0 {
            return;
        }
        self.open.remove(at);
        if is_direct(link) {
            self.punch_again(now);
        }
    }

    /// A relayed link that is alone again gets the whole time for a new punch.
    fn punch_again(&mut self, now: Duration) {
        if let Some(relayed) = self.only_relayed() {
            relayed.since = now;
            relayed.punch = Punch::UnderWay;
        }
    }

    fn best(&self) -> Link {
        let links = self.open.iter().map(|open| open.link);
        links.max().unwrap_or(Link::None)
    }

    /// Whether something can still be sent: the best link is not being closed.
    fn is_usable(&self) -> bool {
        let best = self.open.iter().max_by_key(|open| open.link);
        best.is_some_and(|open| !open.closing)
    }

    /// Since when a direct link could have come of the relayed one, if that is all there is.
    fn punch_begun(&mut self) -> Option<Duration> {
        let proven = self.proven?;
        Some(self.only_relayed()?.since.max(proven))
    }

    /// The relayed link, if there is no direct one and it is not being closed.
    fn only_relayed(&mut self) -> Option<&mut OpenLink> {
        match self.open.as_mut_slice() {
            [open] if open.link == Link::Relayed && !open.closing => Some(open),
            _ => None,
        }
    }
}

/// Whether this end is the one of the two that acts first. The other says no.
pub(crate) fn leads(me: PeerId, peer: PeerId) -> bool {
    me < peer
}

/// How long to wait, beyond what the schedule says, before dialling `peer` after a loss.
fn dials_later(me: PeerId, peer: PeerId) -> Duration {
    if leads(me, peer) {
        Duration::ZERO
    } else {
        DIALS_LATER
    }
}

fn is_direct(link: Link) -> bool {
    matches!(link, Link::Direct { .. })
}

#[cfg(test)]
mod tests;
