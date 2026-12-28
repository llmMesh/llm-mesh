//! The invite code: what a person copies to let another machine into their network.
//!
//! 20 bytes (version, 16-byte secret, 3 check bytes) written in Crockford base32 as 8 groups
//! of 4 characters.

use std::fmt;

use sha2::{Digest, Sha256};

use crate::base32;
use crate::keys::{NetworkId, NetworkKeys};

const VERSION: u8 = 1;
/// Versions that a code found in other text may have: this one and some to come. Others are not
/// looked for, which spares most text the work of the check.
const FOUND_VERSIONS: std::ops::Range<u8> = 1..8;
const SECRET_LEN: usize = 16;
const CHECK_LEN: usize = 3;
const CODE_LEN: usize = 1 + SECRET_LEN + CHECK_LEN;
const CODE_CHARS: usize = CODE_LEN * 8 / 5;
const GROUP_CHARS: usize = 4;
const CHECK_LABEL: &[u8] = b"mesh-net/v1/invite";

/// A network's shared secret. Whoever has the code is a member.
///
/// `Display` writes the code itself; `Debug` writes the network id only, so a code that ends up
/// in a log by accident gives nothing away.
#[derive(Clone)]
pub struct InviteCode {
    secret: [u8; SECRET_LEN],
}

/// Why a text is not an invite code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteError {
    /// Not 32 characters, spaces and dashes not counted.
    Length { found: usize },
    /// A character no code contains. `position` counts the characters as typed, from 0.
    Character { position: usize, found: char },
    /// The check bytes do not match: mistyped, or not an invite code.
    Check,
    /// A sound code of a version this program does not know.
    Version(u8),
}

impl InviteCode {
    /// A new network.
    ///
    /// # Panics
    /// When the operating system has no random numbers to give.
    pub fn generate() -> Self {
        let mut secret = [0; SECRET_LEN];
        getrandom::fill(&mut secret).expect("the operating system provides random bytes");
        Self { secret }
    }

    /// Reads a code as people paste it: any case, spaces, line ends and `-` ignored, `O` read as
    /// `0`, `I` and `L` read as `1`.
    pub fn parse(typed: &str) -> Result<Self, InviteError> {
        let mut bytes = [0u8; CODE_LEN];
        let mut found = 0;
        for (position, typed_char) in typed.chars().enumerate() {
            if matches!(typed_char, ' ' | '\t' | '\r' | '\n' | '-') {
                continue;
            }
            let value = base32::value(typed_char).ok_or(InviteError::Character {
                position,
                found: typed_char,
            })?;
            // Past the end only the count and the alphabet still matter.
            if found < CODE_CHARS {
                for bit in 0..5 {
                    let at = found * 5 + bit;
                    bytes[at / 8] |= (value >> (4 - bit) & 1) << (7 - at % 8);
                }
            }
            found += 1;
        }
        if found != CODE_CHARS {
            return Err(InviteError::Length { found });
        }

        let version = bytes[0];
        let mut secret = [0; SECRET_LEN];
        secret.copy_from_slice(&bytes[1..1 + SECRET_LEN]);
        if bytes[1 + SECRET_LEN..] != check(version, &secret) {
            return Err(InviteError::Check);
        }
        if version != VERSION {
            return Err(InviteError::Version(version));
        }
        Ok(Self { secret })
    }

    /// Where the first code in `text` begins, in bytes: 32 characters whose check holds, of this
    /// version or a newer one. They count as [`Self::parse`] reads them, and between them may be
    /// anything that no code contains. What is around them does not matter. Ordinary text is taken
    /// for a code less than once in 100 million places.
    pub fn find_in(text: &str) -> Option<usize> {
        // The last characters of a code that were seen, as a code has them, and where each was.
        let mut bytes = [0u8; CODE_LEN];
        let mut places = [0; CODE_CHARS];
        let known = |(at, typed)| Some((at, base32::value(typed)?));
        for (seen, (at, value)) in text.char_indices().filter_map(known).enumerate() {
            places[seen % CODE_CHARS] = at;
            for index in 0..CODE_LEN {
                let next = bytes.get(index + 1).map_or(value << 3, |next| *next);
                bytes[index] = bytes[index] << 5 | next >> 3;
            }
            let (coded, checked) = bytes.split_at(1 + SECRET_LEN);
            let (version, secret) = (coded[0], coded[1..].try_into().expect("its length"));
            if seen + 1 >= CODE_CHARS
                && FOUND_VERSIONS.contains(&version)
                && checked == check(version, secret)
            {
                return Some(places[(seen + 1) % CODE_CHARS]);
            }
        }
        None
    }

    /// The network's name, safe to show and to log.
    pub fn network_id(&self) -> NetworkId {
        self.keys().id
    }

    pub(crate) fn keys(&self) -> NetworkKeys {
        NetworkKeys::derive(&self.secret)
    }

    #[cfg(test)]
    pub(crate) fn from_secret(secret: [u8; SECRET_LEN]) -> Self {
        Self { secret }
    }

    /// The text of a code of any version, with a check that holds.
    #[cfg(test)]
    pub(crate) fn from_parts(version: u8, secret: [u8; SECRET_LEN]) -> String {
        encode(version, &secret)
    }
}

impl fmt::Display for InviteCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&encode(VERSION, &self.secret))
    }
}

impl fmt::Debug for InviteCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "InviteCode({})", self.network_id())
    }
}

/// For the person who pasted the code.
impl fmt::Display for InviteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { found: 0 } => f.write_str("There is no code"),
            Self::Length { found } if *found < CODE_CHARS => write!(
                f,
                "The code is not complete: {found} of {CODE_CHARS} characters"
            ),
            Self::Length { found } => write!(
                f,
                "The code is too long: {found} characters instead of {CODE_CHARS}"
            ),
            Self::Character { position, found } => {
                write!(f, "Character {} of the text is ", position + 1)?;
                // Rust writes others that cannot be shown as a number.
                let is_invisible = found.is_whitespace()
                    || found.is_control()
                    || found.escape_debug().to_string().starts_with("\\u");
                if is_invisible {
                    f.write_str("an invisible one")?;
                } else {
                    write!(f, "{found}")?;
                }
                f.write_str(", which no code contains")
            }
            Self::Check => f.write_str("The code has a typing mistake, or is not an invite code"),
            Self::Version(version) => write!(
                f,
                "The code is of version {version}, which this program does not know: a newer one may"
            ),
        }
    }
}

impl std::error::Error for InviteError {}

fn check(version: u8, secret: &[u8; SECRET_LEN]) -> [u8; CHECK_LEN] {
    let hash = Sha256::new()
        .chain_update(CHECK_LABEL)
        .chain_update([version])
        .chain_update(secret)
        .finalize();
    [hash[0], hash[1], hash[2]]
}

fn encode(version: u8, secret: &[u8; SECRET_LEN]) -> String {
    let mut bytes = [0u8; CODE_LEN];
    bytes[0] = version;
    bytes[1..1 + SECRET_LEN].copy_from_slice(secret);
    bytes[1 + SECRET_LEN..].copy_from_slice(&check(version, secret));

    let mut text = String::with_capacity(CODE_CHARS + CODE_CHARS / GROUP_CHARS - 1);
    for (index, character) in base32::written(&bytes).chars().enumerate() {
        if index > 0 && index % GROUP_CHARS == 0 {
            text.push('-');
        }
        text.push(character);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::examples::SECRET;

    const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";

    #[test]
    fn a_code_is_found_wherever_it_is() {
        let plain = CODE.replace('-', "");
        let look_alikes = CODE.to_lowercase().replace('0', "o").replace('1', "l");
        let newer = InviteCode::from_parts(2, SECRET);
        let codes = [
            CODE.to_string(),
            plain.clone(),
            look_alikes,
            CODE.replace('-', " \u{2013}\n"),
            CODE.replace('-', ": "),
            plain.chars().flat_map(|c| [c, '\u{202E}']).collect(),
            newer,
        ];
        for code in &codes {
            assert_eq!(InviteCode::find_in(code), Some(0), "{code:?}");
            assert_eq!(
                InviteCode::find_in(&format!("é: {code}")),
                Some(4),
                "{code:?}"
            );
            // Letters that a code could have, right beside it.
            let within = format!("Friends{code}Friends{code}");
            assert_eq!(InviteCode::find_in(&within), Some(7), "{code:?}");
        }
    }

    #[test]
    fn what_is_no_code_is_not_found() {
        let missing = &CODE[..CODE.len() - 1];
        let mistyped = CODE.replace("P30D", "P30E");
        let name = "The network of all friends of Bernadette";
        for text in ["", "é", missing, &mistyped, name, &"0".repeat(1000)] {
            assert_eq!(InviteCode::find_in(text), None, "{text:?}");
        }
    }

    fn assert_reads_as_code(typed: &str) {
        match InviteCode::parse(typed) {
            Ok(code) => assert_eq!(code.to_string(), CODE, "typed: {typed:?}"),
            Err(error) => panic!("{typed:?}: {error:?}"),
        }
    }

    fn error_of(typed: &str) -> InviteError {
        InviteCode::parse(typed).expect_err(typed)
    }

    #[test]
    fn code_round_trip_fixed() {
        let made = InviteCode::from_secret(SECRET);
        assert_eq!(made.to_string(), CODE);
        let (read, made) = (InviteCode::parse(CODE).unwrap().keys(), made.keys());
        assert_eq!(read.id, made.id);
        assert_eq!(read.discovery, made.discovery);
        assert_eq!(read.membership, made.membership);
    }

    #[test]
    fn lenient() {
        assert_reads_as_code("0400 20g3 0g2g c1r8 1450 p30d 1r7m wrrp\n");
        assert_reads_as_code(&CODE.replace('-', ""));
        assert_reads_as_code("\t0400-20G3-0G2G-C1R8\r\n1450 - P30D - 1R7M - WRRP \r\n");
        for zero in ["O", "o"] {
            assert_reads_as_code(&CODE.replace('0', zero));
        }
        for one in ["I", "i", "L", "l"] {
            assert_reads_as_code(&CODE.replace('1', one));
        }
    }

    #[test]
    fn wrong_length() {
        assert_eq!(error_of(""), InviteError::Length { found: 0 });
        assert_eq!(error_of(" - \n"), InviteError::Length { found: 0 });
        assert_eq!(
            error_of(&CODE[..CODE.len() - 1]),
            InviteError::Length { found: 31 }
        );
        assert_eq!(
            error_of(&format!("{CODE}0")),
            InviteError::Length { found: 33 }
        );
        assert_eq!(
            error_of(&format!("{CODE}\n{CODE}")),
            InviteError::Length { found: 64 }
        );
    }

    #[test]
    fn character_outside_the_alphabet() {
        for found in ['U', 'u'] {
            let mut typed = CODE.to_string();
            typed.replace_range(5..6, &found.to_string());
            assert_eq!(
                error_of(&typed),
                InviteError::Character { position: 5, found }
            );
        }
        for found in ['\u{2013}', '\u{2014}', '\u{a0}', '\u{200b}', '\u{b}', '_'] {
            let typed = CODE.replacen('-', &found.to_string(), 1);
            assert_eq!(
                error_of(&typed),
                InviteError::Character { position: 4, found }
            );
        }
        // Positions count characters, not bytes, and the first bad one is reported.
        let typed = format!("0\u{200b}{}\u{2013}", &CODE[1..]);
        assert_eq!(
            error_of(&typed),
            InviteError::Character {
                position: 1,
                found: '\u{200b}'
            }
        );
    }

    #[test]
    fn character_is_reported_before_length() {
        assert_eq!(
            error_of("04!"),
            InviteError::Character {
                position: 2,
                found: '!'
            }
        );
        let typed = format!("{CODE}00*");
        assert_eq!(
            error_of(&typed),
            InviteError::Character {
                position: 41,
                found: '*'
            }
        );
    }

    #[test]
    fn check_does_not_match() {
        let typed = format!("{}Q", &CODE[..CODE.len() - 1]);
        assert_eq!(error_of(&typed), InviteError::Check);
        // One changed character anywhere, the version's two included, is a failed check.
        for (index, was) in CODE.char_indices().filter(|(_, c)| *c != '-') {
            let mut typed = CODE.to_string();
            typed.replace_range(index..index + 1, if was == 'Z' { "Y" } else { "Z" });
            assert_eq!(error_of(&typed), InviteError::Check, "index {index}");
        }
    }

    #[test]
    fn unknown_version() {
        for version in [0, 2, 255] {
            let typed = InviteCode::from_parts(version, SECRET);
            assert_eq!(error_of(&typed), InviteError::Version(version));
        }
        assert_eq!(InviteCode::from_parts(1, SECRET), CODE);
    }

    /// They are shown to whoever pasted the code.
    #[test]
    fn errors_say_what_is_wrong_with_the_code() {
        let character = |position, found| InviteError::Character { position, found };
        for (error, text) in [
            (InviteError::Length { found: 0 }, "There is no code"),
            (
                InviteError::Length { found: 31 },
                "The code is not complete: 31 of 32 characters",
            ),
            (
                InviteError::Length { found: 33 },
                "The code is too long: 33 characters instead of 32",
            ),
            // Counted from 1, spaces and dashes too: as a person would.
            (
                character(4, '_'),
                "Character 5 of the text is _, which no code contains",
            ),
            (
                character(0, '"'),
                "Character 1 of the text is \", which no code contains",
            ),
            (
                character(4, '\u{200b}'),
                "Character 5 of the text is an invisible one, which no code contains",
            ),
            (
                character(8, '\u{a0}'),
                "Character 9 of the text is an invisible one, which no code contains",
            ),
            (
                character(8, '\0'),
                "Character 9 of the text is an invisible one, which no code contains",
            ),
            (
                character(8, '\u{7f}'),
                "Character 9 of the text is an invisible one, which no code contains",
            ),
            (
                InviteError::Check,
                "The code has a typing mistake, or is not an invite code",
            ),
            (
                InviteError::Version(2),
                "The code is of version 2, which this program does not know: a newer one may",
            ),
        ] {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn debug_hides_secret() {
        let code = InviteCode::from_secret(SECRET);
        assert_eq!(format!("{code:?}"), "InviteCode(afc215990d55843f)");
        assert_eq!(format!("{code:#?}"), "InviteCode(afc215990d55843f)");
    }

    #[test]
    fn generate_differs() {
        let (a, b) = (InviteCode::generate(), InviteCode::generate());
        // `assert!`, not `assert_ne!`: a failure must not print a code.
        assert!(a.network_id() != b.network_id());
        assert!(a.to_string() != b.to_string());
        for code in [a, b] {
            let read = InviteCode::parse(&code.to_string()).unwrap();
            assert_eq!(read.network_id(), code.network_id());
        }
    }
}
