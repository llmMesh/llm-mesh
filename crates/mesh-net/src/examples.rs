//! What the tests of several modules begin with.

use libp2p::PeerId;

/// Of the network whose keys, codes and proofs were computed apart from the code.
pub(crate) const SECRET: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The machine whose Ed25519 key is 32 times `byte`.
pub(crate) fn peer(byte: u8) -> PeerId {
    let id = [&[0x00, 0x24, 0x08, 0x01, 0x12, 0x20][..], &[byte; 32]].concat();
    PeerId::from_bytes(&id).expect("an id of the usual kind")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
