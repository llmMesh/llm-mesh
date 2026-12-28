//! WireGuard tunnel layer: everything contained in-process via boringtun.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::time::Instant;

use boringtun::noise::Tunn;
use boringtun::x25519;

/// What the app needs from the tunnel; the boringtun implementation plugs in behind it.
pub trait Tunnel {
    /// Set the peer's public key + endpoint and take the tunnel up.
    fn set_peer(&mut self, pub_key: [u8; 32], endpoint: Option<SocketAddr>) -> Result<(), String>;
    /// Drive timers/I/O once; called from the app's run loop.
    fn poll(&mut self);
}

/// No-op tunnel used until boringtun device creation is wired to a real keypair.
pub struct DummyTunnel;

impl Tunnel for DummyTunnel {
    fn set_peer(&mut self, _: [u8; 32], endpoint: Option<SocketAddr>) -> Result<(), String> {
        if endpoint.is_some() {
            Ok(())
        } else {
            Err("no endpoint".into())
        }
    }
    fn poll(&mut self) {}
}

/// Real boringtun-backed tunnel (device created per-peer on first set_peer).
pub struct BoringtunTunnel {
    secret: x25519::StaticSecret,
    sessions: HashMap<[u8; 32], Tunn>,
    last_poll: Instant,
}

impl fmt::Debug for BoringtunTunnel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BoringtunTunnel (unconfigured)")
    }
}

impl BoringtunTunnel {
    pub fn new() -> Self {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).expect("random key");
        Self {
            secret: x25519::StaticSecret::from(secret),
            sessions: HashMap::new(),
            last_poll: Instant::now(),
        }
    }
}

impl Tunnel for BoringtunTunnel {
    fn set_peer(&mut self, pub_key: [u8; 32], _endpoint: Option<SocketAddr>) -> Result<(), String> {
        let peer = x25519::PublicKey::from(pub_key);
        self.sessions.insert(
            pub_key,
            Tunn::new(self.secret.clone(), peer, None, Some(30), self.sessions.len() as u32, None),
        );
        Ok(())
    }
    fn poll(&mut self) {
        self.last_poll = Instant::now();
    }
}
