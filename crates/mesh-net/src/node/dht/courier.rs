//! Takes questions and announcements to servers, and makes the connection where there is none.
//!
//! The library does not make it for this. It would also dial addresses that it has kept for a
//! server, whoever can reach them, and it dials a server once at a time: false addresses that take
//! long to fail would keep this node from the right ones, however often it tries. For the same
//! reason nothing here waits for a dial that another part of the node has under way. Only a server at
//! which this node is to reserve is left alone for a moment, see
//! [`RelayDials`](crate::node::relay_dials::RelayDials).

use std::collections::HashMap;

use libp2p::request_response::{Event, Message, OutboundFailure, OutboundRequestId};
use libp2p::swarm::dial_opts::{DialOpts, PeerCondition};
use libp2p::swarm::{ConnectionId, SwarmEvent};
use libp2p::{Multiaddr, PeerId, Swarm};

use super::codec::{Answer, Request};
use crate::node::relay_dials;
use crate::node::swarm::{Behaviour, BehaviourEvent};

/// `T` says what an errand is for.
pub(in crate::node) struct Courier<T> {
    /// Until there is a connection.
    waiting: Vec<Errand<T>>,
    /// Until there is an answer.
    sent: HashMap<OutboundRequestId, Errand<T>>,
    /// Those under way that were made here.
    dials: HashMap<ConnectionId, Dial>,
}

struct Errand<T> {
    to: PeerId,
    at: Vec<Multiaddr>,
    request: Request,
    what_for: T,
    /// Those made here that may bring the connection. While it waits for one there is one at least, or the
    /// server is not to be dialled yet.
    dials: Vec<ConnectionId>,
    /// It has waited for a connection, or lost one. The first one that it finds may be on its way
    /// out, and only then it is worth another try.
    has_waited: bool,
}

struct Dial {
    to: PeerId,
    at: Vec<Multiaddr>,
}

/// An errand that is over. Without an answer it has failed.
pub(in crate::node) struct Return<T> {
    pub what_for: T,
    pub from: PeerId,
    pub answer: Option<Answer>,
}

impl<T> Courier<T> {
    pub fn new() -> Self {
        Self {
            waiting: Vec::new(),
            sent: HashMap::new(),
            dials: HashMap::new(),
        }
    }

    /// Sends `request` to the server `to`, dialled at `at` and nowhere else if it is not connected.
    /// [`Self::on_event`] tells how that ends. `false` if it could not be begun.
    pub fn send(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        to: PeerId,
        at: Vec<Multiaddr>,
        request: Request,
        what_for: T,
    ) -> bool {
        let errand = Errand {
            to,
            at,
            request,
            what_for,
            dials: Vec::new(),
            has_waited: false,
        };
        self.go(swarm, errand).is_none()
    }

    /// Gives the errand back if there is no way.
    fn go(&mut self, swarm: &mut Swarm<Behaviour>, mut errand: Errand<T>) -> Option<Errand<T>> {
        if swarm.is_connected(&errand.to) {
            let dht = &mut swarm.behaviour_mut().dht;
            let id = dht.send_request(&errand.to, errand.request.clone());
            self.sent.insert(id, errand);
            return None;
        }
        errand.has_waited = true;
        if !self.dial(swarm, &mut errand) {
            return Some(errand);
        }
        self.waiting.push(errand);
        None
    }

    /// Sees to it that the server is being dialled at all addresses of `errand`.
    fn dial(&mut self, swarm: &mut Swarm<Behaviour>, errand: &mut Errand<T>) -> bool {
        // Those of an earlier connection say nothing any more.
        errand.dials.clear();
        if swarm.behaviour().relay_dials.is_kept_from(&errand.to) {
            return true;
        }
        let mut missing = errand.at.clone();
        // Several searches may want the same server at the same moment.
        for (&id, dial) in self.dials.iter().filter(|(_, dial)| dial.to == errand.to) {
            if dial.at.iter().any(|addr| errand.at.contains(addr)) {
                errand.dials.push(id);
                missing.retain(|addr| !dial.at.contains(addr));
            }
        }
        if missing.is_empty() {
            return !errand.dials.is_empty();
        }
        let options = DialOpts::peer_id(errand.to)
            .condition(PeerCondition::Always)
            .addresses(missing.clone())
            .build();
        let id = options.connection_id();
        match swarm.dial(options) {
            Ok(()) => {
                let (to, at) = (errand.to, missing);
                self.dials.insert(id, Dial { to, at });
                errand.dials.push(id);
                true
            }
            Err(_) => !errand.dials.is_empty(),
        }
    }

    /// To be called with every event of `swarm`. Takes the answer out of it.
    pub fn on_event(
        &mut self,
        swarm: &mut Swarm<Behaviour>,
        event: &mut SwarmEvent<BehaviourEvent>,
    ) -> Vec<Return<T>> {
        match event {
            SwarmEvent::ConnectionEstablished {
                peer_id,
                connection_id,
                ..
            } => {
                self.dials.remove(connection_id);
                let connected = |errand: &mut Errand<T>| errand.to == *peer_id;
                let ready: Vec<_> = self.waiting.extract_if(.., connected).collect();
                self.go_all(swarm, ready)
            }
            SwarmEvent::OutgoingConnectionError { connection_id, .. } => {
                if self.dials.remove(connection_id).is_none() {
                    return Vec::new();
                }
                let was_the_last = |errand: &mut Errand<T>| {
                    let had_one = !errand.dials.is_empty();
                    errand.dials.retain(|dial| dial != connection_id);
                    had_one && errand.dials.is_empty()
                };
                let left = self.waiting.extract_if(.., was_the_last);
                left.map(Errand::fail).collect()
            }
            SwarmEvent::Behaviour(BehaviourEvent::RelayDials(relay_dials::Event::Free(server))) => {
                let has_waited =
                    |errand: &mut Errand<T>| errand.to == *server && errand.dials.is_empty();
                let ready: Vec<_> = self.waiting.extract_if(.., has_waited).collect();
                self.go_all(swarm, ready)
            }
            SwarmEvent::Behaviour(BehaviourEvent::Dht(Event::Message {
                message:
                    Message::Response {
                        request_id,
                        response,
                    },
                ..
            })) => {
                let errand = self.sent.remove(request_id);
                let answer = std::mem::take(response);
                errand
                    .map(|errand| Return {
                        answer: Some(answer),
                        ..errand.fail()
                    })
                    .into_iter()
                    .collect()
            }
            SwarmEvent::Behaviour(BehaviourEvent::Dht(Event::OutboundFailure {
                request_id,
                error,
                ..
            })) => {
                let Some(mut errand) = self.sent.remove(request_id) else {
                    return Vec::new();
                };
                if matches!(error, OutboundFailure::ConnectionClosed) && !errand.has_waited {
                    errand.has_waited = true;
                    return self.go_all(swarm, vec![errand]);
                }
                vec![errand.fail()]
            }
            _ => Vec::new(),
        }
    }

    /// Returns those that cannot go.
    fn go_all(&mut self, swarm: &mut Swarm<Behaviour>, errands: Vec<Errand<T>>) -> Vec<Return<T>> {
        let mut failed = Vec::new();
        for errand in errands {
            failed.extend(self.go(swarm, errand).map(Errand::fail));
        }
        failed
    }

    /// The servers of all errands that are not over.
    pub fn servers(&self) -> impl Iterator<Item = PeerId> {
        self.errands().map(|errand| errand.to)
    }

    /// What the errands that are not over are for.
    pub fn purposes(&self) -> impl Iterator<Item = &T> {
        self.errands().map(|errand| &errand.what_for)
    }

    fn errands(&self) -> impl Iterator<Item = &Errand<T>> {
        self.waiting.iter().chain(self.sent.values())
    }

    /// Drops all errands that are for this: those that wait are not sent any more, and of the
    /// others nothing more is told.
    pub fn drop_all(&mut self, for_this: impl Fn(&T) -> bool) {
        self.waiting.retain(|errand| !for_this(&errand.what_for));
        self.sent.retain(|_, errand| !for_this(&errand.what_for));
    }
}

impl<T> Errand<T> {
    fn fail(self) -> Return<T> {
        Return {
            what_for: self.what_for,
            from: self.to,
            answer: None,
        }
    }
}
