//! `/mesh-net/member/3`: one peer asks another to prove that it is in a network, and gets a proof
//! or a no; or it tells the other that it has left one. The network is named by a hello, which only
//! those recognise who hold the code. What a hello and a proof are made of is in [`crate::keys`].
//!
//! Who has proven itself is also told where this machine is at home.

use std::fmt;
use std::io;
use std::time::Duration;

use async_trait::async_trait;
use futures::{AsyncRead, AsyncReadExt, AsyncWrite};
use libp2p::StreamProtocol;
use libp2p::request_response::{self, Codec, ProtocolSupport, cbor};
use serde::{Deserialize, Serialize};

use super::TestSwitches;
use crate::OtherVersion;

/// Whoever changes what machines say so that older copies cannot follow raises this number, also
/// for a change to `STATUS_PATH` or to how announcements and proofs are made.
const PROTOCOL: StreamProtocol = StreamProtocol::new("/mesh-net/member/3");
/// Of a request, and of an answer.
pub(super) const MAX_LEN: usize = 4096;
/// Addresses in one [`Request::Home`].
pub(super) const MOST_HOME_ADDRS: usize = 32;
/// A challenge without an answer by then has none.
pub(super) const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// What the protocols of a peer's introduction say of its version, against ours: `None` if it
/// names neither of our protocols, `Some(None)` if it speaks ours, and the other version otherwise.
/// If the member protocols name other numbers only, their verdict decides; if they name ours or
/// none, `/mesh-net/http/` decides when it is named. Among numbers that are not ours the highest
/// decides. What after the prefix is no number is ignored.
pub(super) fn fits(protocols: &[StreamProtocol]) -> Option<Option<OtherVersion>> {
    let member = version(protocols, &PROTOCOL);
    let http = version(protocols, &super::streams::PROTOCOL);
    match member {
        Some(Some(version)) => Some(Some(version)),
        Some(None) => Some(http.flatten()),
        None => http,
    }
}

fn version(protocols: &[StreamProtocol], ours: &StreamProtocol) -> Option<Option<OtherVersion>> {
    let ours = ours.as_ref();
    let at = ours.rfind('/')? + 1;
    let (prefix, digits) = ours.split_at(at);
    let ours = parse_number(digits)?;
    let mut highest: Option<u32> = None;
    for protocol in protocols {
        let Some(number) = protocol
            .as_ref()
            .strip_prefix(prefix)
            .and_then(parse_number)
        else {
            continue;
        };
        if number == ours {
            return Some(None);
        }
        highest = Some(highest.map_or(number, |seen| seen.max(number)));
    }
    let highest = highest?;
    let version = if highest > ours {
        OtherVersion::Newer
    } else {
        OtherVersion::Older
    };
    Some(Some(version))
}

fn parse_number(digits: &str) -> Option<u32> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Request {
    Challenge(Challenge),
    /// Whoever sends this is no longer in the network that it names.
    Left {
        /// A [`hello`](crate::keys::hello) that says [`Left`](crate::keys::Says::Left).
        hello: [u8; 32],
        /// Fresh for every message.
        nonce: [u8; 32],
    },
    /// Where the sender listens, for whoever is on the same home network. Takes the place of what it
    /// said before.
    Home {
        /// Higher with each change, also after the sender has been started anew: messages can overtake
        /// each other.
        number: u64,
        /// Each in the binary form of a multiaddr, without the sender's id.
        addrs: Vec<Vec<u8>>,
    },
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Challenge {
    /// A [`hello`](crate::keys::hello) that says [`Hello`](crate::keys::Says::Hello).
    pub hello: [u8; 32],
    /// Fresh for every challenge. For the hello and for the proof.
    pub nonce: [u8; 32],
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Answer {
    Proof([u8; 32]),
    /// The one asked is in no network that the hello fits.
    NotMember,
    /// To [`Request::Left`], whether that network is known here or not, and to [`Request::Home`],
    /// whether that is of use here or not.
    Noted,
}

// Their bytes are not to get into a log, so `Debug` says only which message it is.

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Challenge(challenge) => challenge.fmt(f),
            Self::Left { .. } => f.write_str("Left"),
            Self::Home { .. } => f.write_str("Home"),
        }
    }
}

impl fmt::Debug for Challenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Challenge")
    }
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Proof(_) => "Proof",
            Self::NotMember => "NotMember",
            Self::Noted => "Noted",
        })
    }
}

pub(super) type Behaviour = request_response::Behaviour<MemberCodec>;
pub(super) type Event = request_response::Event<Request, Answer>;

pub(super) fn behaviour(#[allow(unused_variables)] switches: TestSwitches) -> Behaviour {
    let config = request_response::Config::default().with_request_timeout(ANSWER_WITHIN);
    let codec = MemberCodec {
        #[cfg(any(test, feature = "test-net"))]
        answers_after: switches.proves_after,
        ..Default::default()
    };
    request_response::Behaviour::with_codec(codec, [(PROTOCOL, ProtocolSupport::Full)], config)
}

/// The library's CBOR codec behind a limit. Its own limit cuts a longer message off, and takes
/// what is left if that decodes.
#[derive(Clone, Default)]
pub(super) struct MemberCodec {
    cbor: cbor::codec::Codec<Request, Answer>,
    #[cfg(any(test, feature = "test-net"))]
    answers_after: Duration,
}

/// Everything up to the end of the stream. Fails after reading one byte more than is allowed.
async fn read_all<T: AsyncRead + Unpin + Send>(io: &mut T) -> io::Result<Vec<u8>> {
    let mut message = Vec::new();
    io.take(MAX_LEN as u64 + 1)
        .read_to_end(&mut message)
        .await?;
    if message.len() > MAX_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "too long"));
    }
    Ok(message)
}

#[async_trait]
impl Codec for MemberCodec {
    type Protocol = StreamProtocol;
    type Request = Request;
    type Response = Answer;

    async fn read_request<T>(
        &mut self,
        protocol: &StreamProtocol,
        io: &mut T,
    ) -> io::Result<Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        let message = read_all(io).await?;
        self.cbor
            .read_request(protocol, &mut message.as_slice())
            .await
    }

    async fn read_response<T>(
        &mut self,
        protocol: &StreamProtocol,
        io: &mut T,
    ) -> io::Result<Answer>
    where
        T: AsyncRead + Unpin + Send,
    {
        let message = read_all(io).await?;
        self.cbor
            .read_response(protocol, &mut message.as_slice())
            .await
    }

    async fn write_request<T>(
        &mut self,
        protocol: &StreamProtocol,
        io: &mut T,
        request: Request,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        self.cbor.write_request(protocol, io, request).await
    }

    async fn write_response<T>(
        &mut self,
        protocol: &StreamProtocol,
        io: &mut T,
        answer: Answer,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        #[cfg(any(test, feature = "test-net"))]
        if !self.answers_after.is_zero() {
            tokio::time::sleep(self.answers_after).await;
        }
        self.cbor.write_response(protocol, io, answer).await
    }
}

/// For tests that speak the protocol by hand.
#[cfg(test)]
pub(super) mod wire {
    use futures::executor::block_on;

    use super::*;

    pub fn of_request(request: Request) -> Vec<u8> {
        let mut bytes = Vec::new();
        block_on(MemberCodec::default().write_request(&PROTOCOL, &mut bytes, request)).unwrap();
        bytes
    }

    pub fn of_challenge(challenge: Challenge) -> Vec<u8> {
        of_request(Request::Challenge(challenge))
    }

    pub fn of_answer(answer: Answer) -> Vec<u8> {
        let mut bytes = Vec::new();
        block_on(MemberCodec::default().write_response(&PROTOCOL, &mut bytes, answer)).unwrap();
        bytes
    }

    pub fn to_request(mut from: impl AsyncRead + Unpin + Send) -> io::Result<Request> {
        block_on(MemberCodec::default().read_request(&PROTOCOL, &mut from))
    }

    pub fn to_answer(mut from: impl AsyncRead + Unpin + Send) -> io::Result<Answer> {
        block_on(MemberCodec::default().read_response(&PROTOCOL, &mut from))
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use super::*;

    const CHALLENGE: Challenge = Challenge {
        hello: [0xaa; 32],
        nonce: [0xff; 32],
    };

    const LEFT: Request = Request::Left {
        hello: [0xaa; 32],
        nonce: [0xff; 32],
    };

    fn home() -> Request {
        Request::Home {
            number: 300,
            addrs: vec![vec![4, 192, 168, 1, 5, 6, 0xff, 0xee], vec![1, 2]],
        }
    }

    /// The longest that this node listens at are over QUIC on IPv6.
    #[test]
    fn as_many_addresses_as_are_told_fit_into_a_message() {
        let addr: libp2p::Multiaddr =
            "/ip6/ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff/udp/65535/quic-v1"
                .parse()
                .unwrap();
        // Bytes as great as these take two each.
        let longest = vec![0xff; addr.to_vec().len()];
        let request = Request::Home {
            number: u64::MAX,
            addrs: vec![longest; MOST_HOME_ADDRS],
        };
        let bytes = wire::of_request(request.clone());
        assert!(bytes.len() <= MAX_LEN, "{}", bytes.len());
        assert_eq!(wire::to_request(&bytes[..]).unwrap(), request);
    }

    #[test]
    fn messages_are_read_as_they_were_written() {
        for request in [Request::Challenge(CHALLENGE), LEFT, home()] {
            let bytes = wire::of_request(request.clone());
            assert!(bytes.len() < MAX_LEN, "{}", bytes.len());
            assert_eq!(wire::to_request(&bytes[..]).unwrap(), request);
        }
        for answer in [Answer::Proof([0xff; 32]), Answer::NotMember, Answer::Noted] {
            let bytes = wire::of_answer(answer);
            assert!(bytes.len() < MAX_LEN, "{}", bytes.len());
            assert_eq!(wire::to_answer(&bytes[..]).unwrap(), answer);
        }
    }

    /// Other programs may speak this too, so the bytes are settled.
    #[test]
    fn the_bytes_on_the_wire() {
        // A map of one: what it is, with a map of the fields by name, each a list of numbers.
        let fields = {
            let mut bytes = vec![0xa2, 0x65];
            bytes.extend(b"hello");
            bytes.extend([0x98, 32]);
            bytes.extend([0x18, 0xaa].repeat(32));
            bytes.push(0x65);
            bytes.extend(b"nonce");
            bytes.extend([0x98, 32]);
            bytes.extend([0x18, 0xff].repeat(32));
            bytes
        };
        let mut expected = vec![0xa1, 0x64];
        expected.extend(b"Left");
        expected.extend(&fields);
        assert_eq!(wire::of_request(LEFT), expected);

        let mut expected = vec![0xa1, 0x64];
        expected.extend(b"Home");
        expected.extend([0xa2, 0x66]);
        expected.extend(b"number");
        expected.extend([0x19, 1, 44]);
        expected.push(0x65);
        expected.extend(b"addrs");
        // Two addresses, each a list of numbers.
        expected.push(0x82);
        expected.extend([
            0x88, 4, 0x18, 192, 0x18, 168, 1, 5, 6, 0x18, 0xff, 0x18, 0xee,
        ]);
        expected.extend([0x82, 1, 2]);
        assert_eq!(wire::of_request(home()), expected);

        let mut expected = vec![0xa1, 0x69];
        expected.extend(b"Challenge");
        expected.extend(&fields);
        assert_eq!(wire::of_challenge(CHALLENGE), expected);

        let mut expected = vec![0x69];
        expected.extend(b"NotMember");
        assert_eq!(wire::of_answer(Answer::NotMember), expected);

        let mut expected = vec![0x65];
        expected.extend(b"Noted");
        assert_eq!(wire::of_answer(Answer::Noted), expected);

        let mut expected = vec![0xa1, 0x65];
        expected.extend(b"Proof");
        expected.extend([0x98, 32]);
        expected.extend([1; 32]);
        assert_eq!(wire::of_answer(Answer::Proof([1; 32])), expected);
    }

    #[test]
    fn debug_shows_which_message_it_is_and_none_of_its_bytes() {
        let shown = [
            format!("{:?} {LEFT:?} {:?}", Request::Challenge(CHALLENGE), home()),
            format!("{:#?} {LEFT:#?} {:#?}", CHALLENGE, home()),
        ];
        assert_eq!(shown, ["Challenge Left Home"; 2]);
        let answers = [Answer::Proof([0xff; 32]), Answer::NotMember, Answer::Noted];
        assert_eq!(format!("{answers:?}"), "[Proof, NotMember, Noted]");
    }

    #[test]
    fn junk_is_refused() {
        let proof = wire::of_answer(Answer::Proof([1; 32]));
        for junk in [
            &[][..],
            &[0xde, 0xad, 0xbe, 0xef],
            &proof[..proof.len() - 1],
        ] {
            assert!(wire::to_answer(junk).is_err(), "{junk:x?}");
            assert!(wire::to_request(junk).is_err(), "{junk:x?}");
        }
    }

    /// `start`, then zeros for ever. Counts what is taken.
    struct Endless {
        start: Vec<u8>,
        taken: usize,
    }

    impl AsyncRead for &mut Endless {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buffer: &mut [u8],
        ) -> Poll<io::Result<usize>> {
            for byte in &mut *buffer {
                *byte = self.start.get(self.taken).copied().unwrap_or(0);
                self.taken += 1;
            }
            Poll::Ready(Ok(buffer.len()))
        }
    }

    /// Also when what comes first would be sound by itself.
    #[test]
    fn a_long_message_is_refused_and_not_read_on() {
        let answer = wire::of_answer(Answer::NotMember);
        let challenge = wire::of_challenge(CHALLENGE);
        let endless = |start: &[u8]| Endless {
            start: start.to_vec(),
            taken: 0,
        };
        let mut long = endless(&answer);
        assert!(wire::to_answer(&mut long).is_err());
        assert_eq!(long.taken, MAX_LEN + 1);
        let mut long = endless(&challenge);
        assert!(wire::to_request(&mut long).is_err());
        assert_eq!(long.taken, MAX_LEN + 1);

        for (len, sound) in [(MAX_LEN, true), (MAX_LEN + 1, false), (2 * MAX_LEN, false)] {
            let mut padded = answer.clone();
            padded.resize(len, 0);
            assert_eq!(wire::to_answer(&padded[..]).is_ok(), sound, "{len}");
        }
    }

    fn protocols(names: &[&'static str]) -> Vec<StreamProtocol> {
        names.iter().map(|name| StreamProtocol::new(name)).collect()
    }

    #[test]
    fn a_member_protocol_of_our_number_fits() {
        assert_eq!(fits(&protocols(&["/mesh-net/member/3"])), Some(None));
    }

    #[test]
    fn a_member_protocol_below_ours_is_older() {
        assert_eq!(
            fits(&protocols(&["/mesh-net/member/2"])),
            Some(Some(OtherVersion::Older))
        );
    }

    #[test]
    fn a_member_protocol_above_ours_is_newer() {
        assert_eq!(
            fits(&protocols(&["/mesh-net/member/4"])),
            Some(Some(OtherVersion::Newer))
        );
    }

    #[test]
    fn two_member_protocols_below_and_above_are_judged_by_the_highest() {
        assert_eq!(
            fits(&protocols(&["/mesh-net/member/2", "/mesh-net/member/4"])),
            Some(Some(OtherVersion::Newer))
        );
    }

    #[test]
    fn our_member_protocol_among_another_fits() {
        assert_eq!(
            fits(&protocols(&["/mesh-net/member/3", "/mesh-net/member/4"])),
            Some(None)
        );
    }

    #[test]
    fn no_mesh_protocol_says_nothing() {
        assert_eq!(fits(&[]), None);
    }

    #[test]
    fn a_member_protocol_that_is_no_number_is_ignored() {
        assert_eq!(fits(&protocols(&["/mesh-net/member/x"])), None);
    }

    #[test]
    fn a_member_that_fits_leaves_an_http_of_another_number_to_decide() {
        assert_eq!(
            fits(&protocols(&["/mesh-net/member/3", "/mesh-net/http/2"])),
            Some(Some(OtherVersion::Newer))
        );
        assert_eq!(
            fits(&protocols(&["/mesh-net/member/3", "/mesh-net/http/0"])),
            Some(Some(OtherVersion::Older))
        );
    }

    #[test]
    fn a_member_that_fits_and_http_of_our_number_fit() {
        let protocols = protocols(&["/mesh-net/member/3", "/mesh-net/http/1"]);
        assert_eq!(fits(&protocols), Some(None));
    }

    #[test]
    fn when_member_and_http_both_differ_member_decides() {
        let protocols = protocols(&["/mesh-net/member/2", "/mesh-net/http/3"]);
        assert_eq!(fits(&protocols), Some(Some(OtherVersion::Older)));
    }

    #[test]
    fn without_a_member_protocol_http_decides() {
        assert_eq!(fits(&protocols(&["/mesh-net/http/1"])), Some(None));
        assert_eq!(
            fits(&protocols(&["/mesh-net/http/2"])),
            Some(Some(OtherVersion::Newer))
        );
        assert_eq!(
            fits(&protocols(&["/mesh-net/http/0"])),
            Some(Some(OtherVersion::Older))
        );
    }
}
