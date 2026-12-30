//! The local endpoint: an HTTP server on 127.0.0.1 that passes requests to an engine of this
//! machine, or to a member of its networks that has the model. It answers those members too, over
//! streams that others open for it.

mod answer;
mod bodies;
mod body;
mod choose;
mod contract;
mod conversation;
mod elsewhere;
mod errors;
mod gate;
mod generate;
mod lan;
mod members;
mod model_name;
mod origin;
mod outgoing;
mod queue;
mod reader;
mod remembered;
mod report;
mod server;
mod socket;
mod statuses;
#[cfg(test)]
pub(crate) mod tests;

pub use choose::{can_be_asked_for, compared, offered};
pub use contract::{
    Asker, Endpoint, Event, EventKind, Figures, LanOpenFailure, Member, MembersCell,
    NewsSink, NotReached, Opened, Outcome, OwnStatus, PeerNews, PeerStream, Peers, PeersLink,
    PortProblem, RequestId, ServedEngine, Server, ServingCell, Sink,
};
pub use gate::Gate;
pub use generate::shortened;
pub use lan::LanCell;
#[allow(unused_imports)] // the core's LAN commands will use it
pub use lan::LanKey;
pub use queue::Standing;
pub use socket::Io;
pub use server::{Limits, Proxy, Wiring, start};
