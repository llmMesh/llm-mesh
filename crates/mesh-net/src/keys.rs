//! What a network's secret is turned into, and the proof that a machine holds it.

use std::fmt;
use std::str::FromStr;

use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

const SALT: &[u8] = b"mesh-net/v1";
const PROOF_LABEL: &[u8] = b"mesh-net/v1/proof";
/// Multihash header: SHA-256, 32 bytes.
const MULTIHASH_SHA256: [u8; 2] = [0x12, 0x20];

/// Names a network on this machine. Says nothing about its secret. Between machines a [`hello`]
/// names it, so that strangers do not even learn this.
///
/// Written and read as 16 lower-case hex digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetworkId(pub(crate) [u8; 8]);

/// The text is not 16 lower-case hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkIdError;

/// Everything derived from a network's secret. `Debug` shows the id only.
pub(crate) struct NetworkKeys {
    pub id: NetworkId,
    /// Announced and looked up on the DHT, as [`dht_key`].
    pub discovery: [u8; 32],
    /// Keys the proof of membership. Never leaves the machine.
    pub membership: [u8; 32],
    /// Seals the addresses that are announced. Never leaves the machine.
    pub announcement: [u8; 32],
    /// Keys the [`hello`] that names the network. Never leaves the machine.
    pub hello: [u8; 32],
}

impl NetworkKeys {
    pub(crate) fn derive(secret: &[u8; 16]) -> Self {
        let hkdf = Hkdf::<Sha256>::new(Some(SALT), secret);
        Self {
            id: NetworkId(expand(&hkdf, b"network-id")),
            discovery: expand(&hkdf, b"discovery"),
            membership: expand(&hkdf, b"membership"),
            announcement: expand(&hkdf, b"announcement"),
            hello: expand(&hkdf, b"hello"),
        }
    }
}

fn expand<const N: usize>(hkdf: &Hkdf<Sha256>, info: &[u8]) -> [u8; N] {
    let mut key = [0; N];
    hkdf.expand(info, &mut key)
        .expect("HKDF-SHA256 gives up to 8160 bytes");
    key
}

/// The discovery key as a SHA-256 multihash, the form IPFS DHT servers accept.
pub(crate) fn dht_key(discovery: &[u8; 32]) -> [u8; 34] {
    let mut key = [0; 34];
    key[..2].copy_from_slice(&MULTIHASH_SHA256);
    key[2..].copy_from_slice(discovery);
    key
}

/// What `answerer` sends back to `challenger` to show that it holds the membership key. Both are
/// peer ids as bytes.
pub(crate) fn proof(
    membership: &[u8; 32],
    answerer: &[u8],
    challenger: &[u8],
    nonce: &[u8; 32],
) -> [u8; 32] {
    mac(membership, PROOF_LABEL, answerer, challenger, nonce)
        .finalize()
        .into_bytes()
        .into()
}

/// Whether `given` is that proof. Takes the same time wherever the two differ.
pub(crate) fn proof_matches(
    membership: &[u8; 32],
    answerer: &[u8],
    challenger: &[u8],
    nonce: &[u8; 32],
    given: &[u8],
) -> bool {
    mac(membership, PROOF_LABEL, answerer, challenger, nonce)
        .verify_slice(given)
        .is_ok()
}

/// What a machine says with a [`hello`]. Neither can be taken for the other.
#[derive(Clone, Copy)]
pub(crate) enum Says {
    /// It is in the network, and asks whether the other is.
    Hello,
    /// It has left the network.
    Left,
}

impl Says {
    fn label(self) -> &'static [u8] {
        match self {
            Self::Hello => b"mesh-net/v1/hello",
            Self::Left => b"mesh-net/v1/left",
        }
    }
}

/// Names a network to `to`, in a message of `from`, and tells nothing to who does not hold the
/// network's `hello` key. Both are peer ids as bytes.
pub(crate) fn hello(
    key: &[u8; 32],
    says: Says,
    from: &[u8],
    to: &[u8],
    nonce: &[u8; 32],
) -> [u8; 32] {
    mac(key, says.label(), from, to, nonce)
        .finalize()
        .into_bytes()
        .into()
}

/// Whether `given` is that name. Takes the same time wherever the two differ.
pub(crate) fn hello_matches(
    key: &[u8; 32],
    says: Says,
    from: &[u8],
    to: &[u8],
    nonce: &[u8; 32],
    given: &[u8],
) -> bool {
    mac(key, says.label(), from, to, nonce)
        .verify_slice(given)
        .is_ok()
}

/// Over the label, the two peer ids, each after its length, and the nonce.
fn mac(
    key: &[u8; 32],
    label: &[u8],
    first: &[u8],
    second: &[u8],
    nonce: &[u8; 32],
) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(label);
    for peer in [first, second] {
        let len = u16::try_from(peer.len()).expect("a peer id is far below 64 KiB");
        mac.update(&len.to_be_bytes());
        mac.update(peer);
    }
    mac.update(nonce);
    mac
}

impl fmt::Display for NetworkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for NetworkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NetworkId({self})")
    }
}

impl FromStr for NetworkId {
    type Err = NetworkIdError;

    fn from_str(text: &str) -> Result<Self, NetworkIdError> {
        // `from_str_radix` alone would also take upper case and a leading `+`.
        if text.len() != 16 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(NetworkIdError);
        }
        let value = u64::from_str_radix(text, 16).map_err(|_| NetworkIdError)?;
        Ok(Self(value.to_be_bytes()))
    }
}

impl fmt::Display for NetworkIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a network id is 16 lower-case hex digits")
    }
}

impl std::error::Error for NetworkIdError {}

impl fmt::Debug for NetworkKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NetworkKeys({})", self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::examples::{SECRET, hex, peer};

    const DISCOVERY: &str = "7eab94974fcdb40de7b3abe150cbb47c58fed80f38e37de30e20c495f1dbe3fc";
    const MEMBERSHIP: &str = "ba166c5c1eeb5bb96ed911071def117ecaf253a22105f8210ae259c477198f9e";
    const ANNOUNCEMENT: &str = "82139bd5c6dc76774af1baeda1a2e7ce0b7adb8dd94202b734025914f70fa889";
    const HELLO: &str = "be92a5110cf7ef304ee2c12115e62b7ccb92359df210cd4ef81874367eae18e1";
    const ID: &str = "afc215990d55843f";
    const ANSWERER: [u8; 38] = [0xaa; 38];
    const CHALLENGER: [u8; 38] = [0xbb; 38];
    const NONCE: [u8; 32] = [0xcc; 32];

    #[test]
    fn keys_fixed() {
        let keys = NetworkKeys::derive(&SECRET);
        assert_eq!(hex(&keys.discovery), DISCOVERY);
        assert_eq!(hex(&keys.membership), MEMBERSHIP);
        assert_eq!(hex(&keys.announcement), ANNOUNCEMENT);
        assert_eq!(hex(&keys.hello), HELLO);
        assert_eq!(keys.id.to_string(), ID);
        assert_eq!(hex(&dht_key(&keys.discovery)), format!("1220{DISCOVERY}"));
    }

    #[test]
    fn proof_fixed() {
        let membership = NetworkKeys::derive(&SECRET).membership;
        let made = proof(&membership, &ANSWERER, &CHALLENGER, &NONCE);
        assert_eq!(
            hex(&made),
            "f9f4b4a4cfb2bd7beeb2db2a9f41bb5fcdc61364611152eb1864b22236e49a40"
        );
        assert!(proof_matches(
            &membership,
            &ANSWERER,
            &CHALLENGER,
            &NONCE,
            &made
        ));
    }

    #[test]
    fn proof_binds_roles() {
        let membership = NetworkKeys::derive(&SECRET).membership;
        let made = proof(&membership, &ANSWERER, &CHALLENGER, &NONCE);
        let swapped = proof(&membership, &CHALLENGER, &ANSWERER, &NONCE);
        assert_ne!(made, swapped);
        assert!(!proof_matches(
            &membership,
            &ANSWERER,
            &CHALLENGER,
            &NONCE,
            &swapped
        ));
    }

    #[test]
    fn proof_binds_key_nonce_and_id_boundary() {
        let membership = NetworkKeys::derive(&SECRET).membership;
        let made = proof(&membership, b"ab", b"c", &NONCE);
        assert!(proof_matches(&membership, b"ab", b"c", &NONCE, &made));
        assert!(!proof_matches(&[7; 32], b"ab", b"c", &NONCE, &made));
        assert!(!proof_matches(&membership, b"ab", b"c", &[0; 32], &made));
        // The same bytes split elsewhere between the two ids.
        assert!(!proof_matches(&membership, b"a", b"bc", &NONCE, &made));
    }

    #[test]
    fn proof_of_wrong_size_or_content_is_refused() {
        let membership = NetworkKeys::derive(&SECRET).membership;
        let made = proof(&membership, &ANSWERER, &CHALLENGER, &NONCE);
        let matches =
            |given: &[u8]| proof_matches(&membership, &ANSWERER, &CHALLENGER, &NONCE, given);
        assert!(!matches(&[]));
        assert!(!matches(&made[..31]));
        assert!(!matches(&[&made[..], &[0]].concat()));
        for index in 0..made.len() {
            let mut changed = made;
            changed[index] ^= 1;
            assert!(!matches(&changed), "byte {index}");
        }
    }

    fn assert_hello(says: Says, expected: &str) {
        let key = NetworkKeys::derive(&SECRET).hello;
        let (a, b) = (peer(1).to_bytes(), peer(2).to_bytes());
        let made = hello(&key, says, &a, &b, &[9; 32]);
        assert_eq!(hex(&made), expected);
        assert!(hello_matches(&key, says, &a, &b, &[9; 32], &made));
    }

    #[test]
    fn hello_fixed() {
        assert_hello(
            Says::Hello,
            "dcc845638e3f0fd413e7b86e711898baaf36afc4df73d9a3b114411680a8aab9",
        );
    }

    #[test]
    fn left_fixed() {
        assert_hello(
            Says::Left,
            "dbdcdf701a7e58db07be96e389746303ea766e360e5b2776f8d3abe411e4bf75",
        );
    }

    #[test]
    fn hello_binds_key_label_both_ids_and_nonce() {
        let key = NetworkKeys::derive(&SECRET).hello;
        let made = hello(&key, Says::Hello, b"ab", b"c", &NONCE);
        let matches = |key: &[u8; 32], says, from: &[u8], to: &[u8], nonce: &[u8; 32]| {
            hello_matches(key, says, from, to, nonce, &made)
        };
        assert!(matches(&key, Says::Hello, b"ab", b"c", &NONCE));
        assert!(!matches(&[7; 32], Says::Hello, b"ab", b"c", &NONCE));
        assert!(!matches(&key, Says::Left, b"ab", b"c", &NONCE));
        assert!(!matches(&key, Says::Hello, b"xb", b"c", &NONCE));
        assert!(!matches(&key, Says::Hello, b"ab", b"x", &NONCE));
        assert!(!matches(&key, Says::Hello, b"c", b"ab", &NONCE));
        // The same bytes split elsewhere between the two ids.
        assert!(!matches(&key, Says::Hello, b"a", b"bc", &NONCE));
        assert!(!matches(&key, Says::Hello, b"ab", b"c", &[0; 32]));
    }

    #[test]
    fn hello_of_wrong_size_or_content_is_refused() {
        let key = NetworkKeys::derive(&SECRET).hello;
        let made = hello(&key, Says::Hello, b"a", b"b", &NONCE);
        let matches = |given: &[u8]| hello_matches(&key, Says::Hello, b"a", b"b", &NONCE, given);
        assert!(matches(&made));
        assert!(!matches(&[]));
        assert!(!matches(&made[..31]));
        assert!(!matches(&[&made[..], &[0]].concat()));
        for index in 0..made.len() {
            let mut changed = made;
            changed[index] ^= 1;
            assert!(!matches(&changed), "byte {index}");
        }
    }

    #[test]
    fn debug_shows_the_id_only() {
        let keys = NetworkKeys::derive(&SECRET);
        assert_eq!(format!("{keys:?}"), format!("NetworkKeys({ID})"));
        assert_eq!(format!("{keys:#?}"), format!("NetworkKeys({ID})"));
        assert_eq!(format!("{:?}", keys.id), format!("NetworkId({ID})"));
    }

    #[test]
    fn network_id_reads_what_it_writes() {
        let id = NetworkKeys::derive(&SECRET).id;
        assert_eq!(ID.parse(), Ok(id));
        assert_eq!(
            "0000000000000001".parse(),
            Ok(NetworkId([0, 0, 0, 0, 0, 0, 0, 1]))
        );
        for wrong in [
            "",
            "afc215990d55843",
            "afc215990d55843f0",
            "AFC215990D55843F",
            "+fc215990d55843f",
            "afc215990d55843g",
            "afc215990d5584\u{e9}",
            " afc215990d55843",
        ] {
            assert_eq!(wrong.parse::<NetworkId>(), Err(NetworkIdError), "{wrong:?}");
        }
    }
}
