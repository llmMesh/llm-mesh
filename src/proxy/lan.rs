//! The key that opens the endpoint to the LAN, and the cell that holds it. The core writes the
//! cell; the proxy reads it for each request that came from elsewhere.

use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::http::{HeaderMap, HeaderName, header};
use sha2::{Digest, Sha256};

use super::server::{Unreadable, only_value};

const API_KEY: HeaderName = HeaderName::from_static("x-api-key");

/// The key that a client on the LAN sends. `Debug` writes `…`.
#[derive(Clone, PartialEq, Eq)]
pub struct LanKey(String);

impl LanKey {
    /// `sk-` and 32 random bytes as 64 lower-case hex digits.
    #[allow(dead_code)] // the core makes a key when the LAN is turned on
    pub fn new() -> io::Result<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(3 + 64);
        text.push_str("sk-");
        for byte in bytes {
            text.push(char::from(HEX[usize::from(byte >> 4)]));
            text.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        Ok(Self(text))
    }

    /// `sk-` and exactly 64 lower-case hex digits.
    #[allow(dead_code)] // the core reads its key from the settings folder
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("sk-")?;
        let is_hex = hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        (hex.len() == 64 && is_hex).then(|| Self(text.to_owned()))
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for LanKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("…")
    }
}

/// There is a key, or there is none. The core writes it, the proxy reads it for each request;
/// clones share it.
#[derive(Clone, Default)]
pub struct LanCell(Arc<Mutex<Option<LanKey>>>);

impl LanCell {
    #[allow(dead_code)] // the core writes the cell when the LAN changes
    pub fn set(&self, key: Option<LanKey>) {
        *self.lock() = key;
    }

    /// Whether these headers carry the key that is in the cell now. No key lets nobody in.
    pub fn lets_in(&self, headers: &HeaderMap) -> bool {
        let key = self.lock();
        let Some(key) = key.as_ref() else { return false };
        let authorization = match only_value(headers, header::AUTHORIZATION) {
            Ok(Some(value)) => bearer(value),
            Ok(None) => None,
            Err(Unreadable) => return false,
        };
        let api_key = match only_value(headers, API_KEY) {
            Ok(api_key) => api_key,
            Err(Unreadable) => return false,
        };
        if authorization.is_none() && api_key.is_none() {
            return false;
        }
        let known: [u8; 32] = Sha256::digest(key.reveal().as_bytes()).into();
        authorization.is_some_and(|token| same(token, &known))
            || api_key.is_some_and(|token| same(token, &known))
    }

    fn lock(&self) -> MutexGuard<'_, Option<LanKey>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The token of `Authorization: Bearer <token>`, with the scheme in any case.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, rest) = value.split_once(' ')?;
    let token = rest.trim_start_matches(' ');
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && !token.contains(' '))
        .then_some(token)
}

/// Both sides are hashed, and the digests compared without an early end.
fn same(presented: &str, known: &[u8; 32]) -> bool {
    let digest: [u8; 32] = Sha256::digest(presented.as_bytes()).into();
    let mut difference = 0u8;
    for (left, right) in digest.iter().zip(known) {
        difference |= left ^ right;
    }
    difference == 0
}
