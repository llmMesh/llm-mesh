//! Finds the other holders of an invite code on the public IPFS network and connects to them.

mod addr;
mod base32;
mod book;
mod code;
#[cfg(test)]
mod examples;
mod identity;
mod kept;
mod keys;
mod memory;
mod node;
mod private_file;
mod route;
mod schedule;
mod seal;
mod status;
#[cfg(any(test, feature = "test-net"))]
mod testnet;
mod way;
pub mod wire;

pub use code::{InviteCode, InviteError};
pub use identity::{Identity, IdentityError, IdentityOrigin, IDENTITY_FILE};
pub use kept::{Kept, News};
pub use keys::{NetworkId, NetworkIdError};
pub use libp2p::{Multiaddr, PeerId};
pub use memory::{Friend, KnownRelay, Memory, Ports};
pub use node::{
    Handle, Holder, Incoming, MemberStream, Need, OpenError, Options, StartError, Streams,
    TestSwitches, public_bootstrap, start,
};
pub use private_file::write_private_file;
pub use status::{
    Family, Link, Lookup, MemberState, MemberStatus, NetworkStatus, NodeStatus, OtherVersion,
    Phase, PortMapping, Reachable, Rejection, Status, Transport,
};
#[cfg(any(test, feature = "checks"))]
pub use status::{Requests, Step, StepKind};
#[cfg(any(test, feature = "test-net"))]
pub use testnet::{Outsider, TestNet};
pub use way::{Way, WayError};
