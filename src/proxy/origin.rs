//! Who may call: programs on this machine, and web pages served from it. A page on another
//! site is told by its `Origin`, or by its own name in `Host` if it points that name here.

use std::net::{IpAddr, SocketAddr};

/// Whether a connection's other end is not on this machine. An IPv4 address written as IPv6
/// counts as IPv4.
pub fn from_lan(peer: SocketAddr) -> bool {
    let ip = match peer.ip() {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        ip => ip,
    };
    !ip.is_loopback()
}

/// Whether a `Host` header names this machine's loopback, with or without a port.
pub fn host_allowed(host: Option<&str>) -> bool {
    host.is_some_and(is_loopback)
}

#[derive(Clone, Debug, PartialEq)]
pub enum OriginCheck {
    /// A program, not a page.
    Absent,
    /// The value to echo in `Access-Control-Allow-Origin`.
    Allowed(String),
    Forbidden,
}

/// With the key, any origin may call: it comes back as it came.
pub fn check_any_origin(origin: Option<&str>) -> OriginCheck {
    match origin {
        None => OriginCheck::Absent,
        Some(origin) => OriginCheck::Allowed(origin.into()),
    }
}

/// Checks an `Origin` header: only `http` or `https` on a loopback name, any port.
pub fn check_origin(origin: Option<&str>) -> OriginCheck {
    let Some(origin) = origin else { return OriginCheck::Absent };
    let host = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
    match host {
        Some(host) if is_loopback(host) => OriginCheck::Allowed(origin.into()),
        _ => OriginCheck::Forbidden,
    }
}

/// `host` is exactly a loopback name, in any case, and at most a port after it.
fn is_loopback(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|name| match host.strip_prefix(name) {
        Some("") => true,
        Some(rest) => rest.strip_prefix(':').is_some_and(is_port),
        None => false,
    })
}

fn is_port(text: &str) -> bool {
    // `parse` alone would take a leading `+`.
    text.bytes().all(|b| b.is_ascii_digit()) && text.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_names_are_hosts() {
        for host in [
            "127.0.0.1",
            "127.0.0.1:4010",
            "localhost",
            "localhost:80",
            "LOCALHOST",
            "[::1]",
            "[::1]:4010",
        ] {
            assert!(host_allowed(Some(host)), "{host}");
        }
        assert!(!host_allowed(None));
        for host in [
            "",
            "example.com",
            "127.0.0.1.example.com",
            "localhost.example.com",
            "127.0.0.2",
            "[::2]",
            "::1",
            "localhost:",
            "localhost:port",
            "localhost:+80",
            "localhost:65536",
            "localhost:80:80",
            "localhost@example.com",
            "example.com:80@localhost",
        ] {
            assert!(!host_allowed(Some(host)), "{host}");
        }
    }

    #[test]
    fn a_page_on_this_machine_may_call() {
        for origin in ["http://localhost:3000", "https://127.0.0.1", "http://[::1]:8080"] {
            assert_eq!(check_origin(Some(origin)), OriginCheck::Allowed(origin.into()));
        }
    }

    #[test]
    fn other_origins_and_null_are_refused() {
        for origin in [
            "https://example.com",
            "null",
            "",
            "file://",
            "ftp://localhost",
            "localhost:3000",
            "http://localhost.example.com",
            "http://localhost:3000/path",
        ] {
            assert_eq!(check_origin(Some(origin)), OriginCheck::Forbidden, "{origin}");
        }
    }

    #[test]
    fn no_origin_is_a_program() {
        assert_eq!(check_origin(None), OriginCheck::Absent);
    }

    #[test]
    fn only_loopback_peers_are_local() {
        use std::net::{Ipv4Addr, Ipv6Addr};
        let peer = |ip: IpAddr| from_lan(SocketAddr::new(ip, 50000));
        for local in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 1)),
        ] {
            assert!(!peer(local), "{local}");
        }
        for lan in [
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
            IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xc0a8, 0x0132)),
        ] {
            assert!(peer(lan), "{lan}");
        }
    }

    #[test]
    fn with_the_key_any_origin_is_echoed() {
        assert_eq!(check_any_origin(None), OriginCheck::Absent);
        for origin in ["https://example.com", "null", ""] {
            assert_eq!(check_any_origin(Some(origin)), OriginCheck::Allowed(origin.into()));
        }
    }
}
