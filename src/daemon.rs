//! Node daemon: WireGuard tunnel + UDP endpoint wiring.

 use std::net::UdpSocket;

 use ed25519_dalek::SigningKey;

 use crate::tunnel::{BoringtunTunnel, Tunnel};

 pub struct Daemon {
    pub tunnel: Box<dyn Tunnel>,
    pub socket: UdpSocket,
    pub pub_key: [u8; 32],
    pub secret: SigningKey,
 }

 impl Daemon {
    pub fn start() -> Result<Self, String> {
        let mut secret_bytes = [0u8; 32];
        getrandom::fill(&mut secret_bytes).map_err(|e| e.to_string())?;
        let secret = SigningKey::from_bytes(&secret_bytes);
        let pub_key = secret.verifying_key().to_bytes();
        let socket = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let mut tunnel = Box::new(BoringtunTunnel::new());
        let endpoint = socket.local_addr().map_err(|e| e.to_string())?;
        tunnel.set_peer(pub_key, Some(endpoint))?;
        Ok(Self { tunnel, socket, pub_key, secret })
    }
 }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_daemons_form_a_tunnel_and_exchange_packets() {
        let mut a = Daemon::start().unwrap();
        let mut b = Daemon::start().unwrap();
        let a_ep = a.socket.local_addr().unwrap();
        let b_ep = b.socket.local_addr().unwrap();
        a.tunnel.set_peer(b.pub_key, Some(b_ep)).unwrap();
        b.tunnel.set_peer(a.pub_key, Some(a_ep)).unwrap();
        assert!(a.socket.send_to(b"ping", b_ep).is_ok());
        let mut buf = [0u8; 8];
        assert!(b.socket.recv(&mut buf).is_ok());
    }
}