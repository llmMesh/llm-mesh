//! Where an engine is: a host and a port on this computer or in the home network, never beyond.

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::{Instant, timeout, timeout_at};

/// How long connecting may take, with looking the name up: to this computer, and to another.
const HERE_WITHIN: Duration = Duration::from_secs(1);
const AT_HOME_WITHIN: Duration = Duration::from_secs(3);
/// When the system asks another computer that says nothing whether it is there: after how long, how
/// often then, and how many times without an answer until the connection is broken.
const QUIET_FOR: Duration = Duration::from_secs(20);
const ASKED_EVERY: Duration = Duration::from_secs(10);
const UNANSWERED: u32 = 4;
/// The one name that is not looked up.
const LOCALHOST: &str = "localhost";

/// An engine's address. What it is made of can stand in a `Host` header as it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    host: Host,
    port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Host {
    /// At home, and never an IPv4 address inside an IPv6 one.
    Ip(IpAddr),
    /// In lower case. Where it leads is seen each time that it is connected to.
    Name(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AddressProblem {
    NotAnAddress,
    /// It is one, but of a public place, or for `https`, which engines at home do not speak.
    NotAtHome,
}

/// Where an address leads now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leads {
    /// To this computer, if not only there.
    Here,
    /// To others of the home network.
    Home,
    /// Also out of the home network, so that it is never connected to.
    Elsewhere,
    /// Nobody could say in time.
    Nowhere,
}

impl Address {
    /// Reads what somebody typed or pasted: a port, or a host and a port, also as the address of a
    /// web page or of the API below it.
    pub fn read(typed: &str) -> Result<Self, AddressProblem> {
        let typed = typed.trim().to_ascii_lowercase();
        let (is_https, rest) = match typed.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, typed.strip_prefix("http://").unwrap_or(&typed)),
        };
        let (place, path) = rest.split_once('/').unwrap_or((rest, ""));
        if !matches!(path, "" | "v1" | "v1/") {
            return Err(AddressProblem::NotAnAddress);
        }
        let (host, port) = match place.rsplit_once(':') {
            Some((host, port)) => (read_host(host), port),
            // Those of services have no port. They are to be told what is wrong with them.
            None if is_https => (read_host(place), "443"),
            None => (Some(Host::Ip(Ipv4Addr::LOCALHOST.into())), place),
        };
        let (Some(host), Some(port)) = (host, read_port(port)) else {
            return Err(AddressProblem::NotAnAddress);
        };
        let is_elsewhere = matches!(host, Host::Ip(ip) if !is_at_home(ip));
        if is_https || is_elsewhere {
            return Err(AddressProblem::NotAtHome);
        }
        Ok(Self { host, port })
    }

    /// A port of this computer.
    pub fn here(port: u16) -> Self {
        Self { host: Host::Ip(Ipv4Addr::LOCALHOST.into()), port }
    }

    /// Whether it is certain to be of this computer, whatever a name leads to.
    pub fn is_here(&self) -> bool {
        match &self.host {
            Host::Ip(ip) => ip.is_loopback(),
            Host::Name(name) => name == LOCALHOST,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whether only looking its name up shows where it leads.
    pub fn has_to_be_looked_up(&self) -> bool {
        matches!(&self.host, Host::Name(name) if name != LOCALHOST)
    }

    pub async fn leads(&self) -> Leads {
        self.leads_by(look_up).await
    }

    async fn leads_by<F>(&self, look_up: impl FnOnce(String, u16) -> F) -> Leads
    where
        F: Future<Output = io::Result<Vec<SocketAddr>>>,
    {
        match timeout(AT_HOME_WITHIN, self.places(look_up)).await {
            Ok(Ok(places)) if places.is_empty() => Leads::Nowhere,
            Ok(Ok(places)) if places.iter().any(|place| place.ip().is_loopback()) => Leads::Here,
            Ok(Ok(_)) => Leads::Home,
            Ok(Err(e)) if e.kind() == io::ErrorKind::PermissionDenied => Leads::Elsewhere,
            _ => Leads::Nowhere,
        }
    }

    /// Whether both lead to the same engine, as far as can be told without looking a name up.
    pub fn is_same_place(&self, other: &Address) -> bool {
        self.port == other.port
            && (self.host == other.host || (self.is_here() && other.is_here()))
    }

    /// Connects to it, unless its name leads anywhere outside the home network.
    /// `ConnectionRefused`: nothing listens there, or not in one of the places that the name leads
    /// to. `TimedOut`: it did not answer in time.
    pub async fn connect(&self) -> io::Result<TcpStream> {
        self.connect_by(look_up).await
    }

    async fn connect_by<F>(&self, look_up: impl FnOnce(String, u16) -> F) -> io::Result<TcpStream>
    where
        F: Future<Output = io::Result<Vec<SocketAddr>>>,
    {
        let limit = if self.is_here() { HERE_WITHIN } else { AT_HOME_WITHIN };
        let until = Instant::now() + limit;
        let places = timeout_at(until, self.places(look_up)).await??;
        let mut failure = io::Error::new(io::ErrorKind::NotFound, "the name leads nowhere");
        let mut is_refused = false;
        for (tried, place) in places.iter().enumerate() {
            let left = until.saturating_duration_since(Instant::now());
            let part = part_of(left, places.len() - tried);
            failure = match timeout(part, TcpStream::connect(place)).await {
                Ok(Ok(stream)) => {
                    watch_over(&stream, *place);
                    return Ok(stream);
                }
                Ok(Err(e)) => e,
                // Windows tries a closed port again for 2 s before it says that it is closed.
                // Linux says so at once. There, the engine's queue of connections can be full.
                Err(_) if cfg!(windows) && place.ip().is_loopback() => {
                    io::ErrorKind::ConnectionRefused.into()
                }
                Err(slow) => slow.into(),
            };
            is_refused |= failure.kind() == io::ErrorKind::ConnectionRefused;
        }
        // It says more than what is wrong with the other places, such as `::1` without IPv6.
        Err(if is_refused { io::ErrorKind::ConnectionRefused.into() } else { failure })
    }

    /// Every place that it leads to, in the order in which they are tried.
    async fn places<F>(&self, look_up: impl FnOnce(String, u16) -> F) -> io::Result<Vec<SocketAddr>>
    where
        F: Future<Output = io::Result<Vec<SocketAddr>>>,
    {
        let mut places = match &self.host {
            Host::Ip(ip) => vec![SocketAddr::new(*ip, self.port)],
            Host::Name(name) if name == LOCALHOST => {
                let both = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
                both.map(|ip| SocketAddr::new(ip, self.port)).into()
            }
            Host::Name(name) => look_up(name.clone(), self.port).await?,
        };
        // One of them elsewhere is enough to refuse the name: next time it could be the only one.
        if !places.iter().all(|place| is_at_home(place.ip())) {
            let message = "the name leads outside the home network";
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, message));
        }
        for place in &mut places {
            place.set_ip(place.ip().to_canonical()); // an IPv6 one keeps the network card it is for
        }
        Ok(places)
    }
}

/// The text to save, to show and to send as `Host`.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            Host::Ip(ip) => SocketAddr::new(*ip, self.port).fmt(f), // IPv6 in brackets
            Host::Name(name) => write!(f, "{name}:{}", self.port),
        }
    }
}

/// Whether an address is of this computer or of a home network. An IPv4 address inside an IPv6 one
/// counts as what it is.
pub fn is_at_home(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// Has the system find out within about a minute that the other computer is gone. One that goes to
/// sleep closes nothing, and an engine may think for as long as it likes, so that nobody else would
/// notice: the requests behind this one would wait for ever.
fn watch_over(stream: &TcpStream, place: SocketAddr) {
    if place.ip().is_loopback() {
        return;
    }
    let often = TcpKeepalive::new().with_time(QUIET_FOR).with_interval(ASKED_EVERY);
    // Without it the engine still answers.
    let _ = SockRef::from(stream).set_tcp_keepalive(&often.with_retries(UNANSWERED));
}

async fn look_up(name: String, port: u16) -> io::Result<Vec<SocketAddr>> {
    Ok(lookup_host((name, port)).await?.collect())
}

/// How long the next place may take when so many are left to try, it included. So one that says
/// nothing leaves the others their part of the time.
fn part_of(left: Duration, places: usize) -> Duration {
    left / places as u32
}

fn read_port(text: &str) -> Option<u16> {
    let is_number = text.bytes().all(|b| b.is_ascii_digit()); // `parse` would take a sign too
    text.parse().ok().filter(|port| is_number && *port != 0)
}

fn read_host(text: &str) -> Option<Host> {
    if let Some(ip) = text.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        let ip: Ipv6Addr = ip.parse().ok()?;
        return Some(Host::Ip(ip.to_canonical()));
    }
    if let Ok(ip) = text.parse::<Ipv4Addr>() {
        return Some(Host::Ip(ip.into()));
    }
    is_name(text).then(|| Host::Name(text.into()))
}

/// Whether a text can be the name of a computer. One that ends in a number is none: systems take
/// `127.1`, `010.0.0.1` and `0x7f000001` for addresses, and not all of them for the same.
fn is_name(text: &str) -> bool {
    let is_part = |part: &str| {
        let is_fit = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        (1..=63).contains(&part.len()) && part.bytes().all(is_fit)
    };
    let last = text.rsplit('.').next().unwrap_or(text);
    let is_number = match last.strip_prefix("0x") {
        Some(digits) => digits.bytes().all(|b| b.is_ascii_hexdigit()),
        None => last.bytes().all(|b| b.is_ascii_digit()),
    };
    text.len() <= 253 && text.split('.').all(is_part) && !is_number
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::future::pending;

    use tokio::net::{TcpListener, TcpSocket};

    use super::AddressProblem::{NotAnAddress, NotAtHome};
    use super::*;

    fn address(typed: &str) -> Address {
        Address::read(typed).unwrap_or_else(|problem| panic!("{typed}: {problem:?}"))
    }

    fn at(place: &str) -> SocketAddr {
        place.parse().unwrap()
    }

    /// A port of 127.0.0.1 that nobody listens on, nor can while the socket is there.
    fn closed_port() -> (TcpSocket, u16) {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(at("127.0.0.1:0")).unwrap();
        let port = socket.local_addr().unwrap().port();
        (socket, port)
    }

    /// Whether anybody has connected, without waiting: a connection is there once `connect` ends.
    fn was_reached(listener: TcpListener) -> bool {
        listener.into_std().unwrap().accept().is_ok()
    }

    /// A computer that goes to sleep closes nothing. No test reaches one, so this is only about
    /// what the system is told of the connection.
    #[tokio::test]
    async fn a_connection_to_another_computer_is_watched_over() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let place = listener.local_addr().unwrap();
        let stream = Address::here(place.port()).connect().await.unwrap();
        let is_watched = || SockRef::from(&stream).keepalive().unwrap();
        assert!(!is_watched(), "this computer cannot be gone");
        for here in ["127.0.0.1:1", "127.0.0.2:1", "[::1]:1"] {
            watch_over(&stream, at(here));
            assert!(!is_watched(), "{here}");
        }
        for home in ["192.168.1.20:1", "10.0.0.5:1", "[fd00::1]:1", "[fe80::1]:1"] {
            let stream = Address::here(place.port()).connect().await.unwrap();
            watch_over(&stream, at(home));
            let socket = SockRef::from(&stream);
            assert!(socket.keepalive().unwrap(), "{home}");
            assert_eq!(socket.tcp_keepalive_retries().unwrap(), 4);
            // Windows tells no times.
            #[cfg(not(windows))]
            {
                assert_eq!(socket.tcp_keepalive_time().unwrap(), Duration::from_secs(20));
                assert_eq!(socket.tcp_keepalive_interval().unwrap(), Duration::from_secs(10));
            }
        }
    }

    #[test]
    fn an_address_is_read_as_people_write_it() {
        for (typed, read) in [
            ("8080", "127.0.0.1:8080"),
            (" localhost:8080 ", "localhost:8080"),
            ("LocalHost:8080", "localhost:8080"),
            ("http://127.0.0.1:8080/v1", "127.0.0.1:8080"),
            ("HTTP://127.0.0.1:8080/v1/", "127.0.0.1:8080"),
            ("http://nas:8080/", "nas:8080"),
            ("my_nas-2.lan:8080", "my_nas-2.lan:8080"),
            ("0xnas:8080", "0xnas:8080"),
            ("0x1.lan:8080", "0x1.lan:8080"),
            ("192.168.1.20:11434", "192.168.1.20:11434"),
            ("10.0.0.5:80", "10.0.0.5:80"),
            ("[::1]:8080", "[::1]:8080"),
            ("[FD00:0:0::1]:8080", "[fd00::1]:8080"),
            ("[::ffff:192.168.1.20]:80", "192.168.1.20:80"),
            // Where it leads is seen when it is connected to.
            ("localhost.example.com:80", "localhost.example.com:80"),
        ] {
            let address = address(typed);
            assert_eq!(address.to_string(), read, "of {typed:?}");
            assert_eq!(Address::read(read), Ok(address), "what is saved of {typed:?}");
        }
        assert_eq!(address("nas:8081").port(), 8081);
        assert_eq!(Address::here(8080), address("8080"));
    }

    #[test]
    fn an_address_elsewhere_is_told_from_none() {
        for typed in [
            "8.8.8.8:80",
            "https://127.0.0.1:1",
            "https://nas:8443/v1",
            "https://api.example.com/v1",
            "100.64.0.1:80",
            "172.32.0.1:80",
            "[2001:db8::1]:80",
            "[::ffff:8.8.8.8]:80",
            "[::]:80",
            "0.0.0.0:80",
            "224.0.0.1:80",
            "255.255.255.255:80",
        ] {
            assert_eq!(Address::read(typed), Err(NotAtHome), "{typed:?}");
        }
    }

    #[test]
    fn what_is_no_address_is_said_to_be_none() {
        let long = format!("{}:80", "a".repeat(64));
        for typed in [
            "",
            " ",
            "localhost",
            "127.0.0.1",
            "http://nas",
            "http://",
            ":80",
            "a b:80",
            "a..b:80",
            "nas\r\nx:80",
            "müller:80",
            "host:0",
            "0",
            "host:70000",
            "host:+80",
            "host:",
            "host:80:80",
            "ftp://nas:80",
            // Systems would make 127.0.0.1, 10.0.0.1 or 8.0.0.1 of these.
            "127.1:80",
            "012.0.0.1:80",
            "2130706433:80",
            "0x7f000001:80",
            "0X7F000001:80",
            "http://0x7f000001:80/v1",
            "0x08080808:80",
            "127.0.0.0x1:80",
            "127.0.0.0x:80",
            "0x7f000001.:80",
            "127.0.0.1.:80",
            "::1:80",
            "[::1]",
            "[::1:80",
            "[127.0.0.1]:80",
            "http://user:pw@127.0.0.1:80",
            "https://user:pw@127.0.0.1:80",
            "127.0.0.1:80/other?x=1",
            "127.0.0.1:80/v1?x=1",
            "127.0.0.1:80?x=1",
            "127.0.0.1:80/v1/models",
            &long,
        ] {
            assert_eq!(Address::read(typed), Err(NotAnAddress), "{typed:?}");
        }
    }

    #[test]
    fn home_is_this_computer_and_the_private_networks() {
        for ip in [
            "127.0.0.1", "127.255.255.254", "10.0.0.0", "10.255.255.255", "172.16.0.0",
            "172.31.255.255", "192.168.0.0", "192.168.255.255", "169.254.0.1", "::1", "fc00::1",
            "fdff::1", "fe80::1", "febf::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1",
            "::ffff:172.16.0.1", "::ffff:192.168.0.1", "::ffff:169.254.0.1",
        ] {
            assert!(is_at_home(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0", "8.8.8.8", "9.255.255.255", "11.0.0.0", "100.64.0.1", "126.255.255.255",
            "128.0.0.1", "169.253.255.255", "169.255.0.0", "172.15.255.255", "172.32.0.0",
            "192.167.255.255", "192.169.0.0", "224.0.0.1", "255.255.255.255", "::", "::2",
            "::127.0.0.1", "::ffff:0.0.0.0", "::ffff:8.8.8.8", "2001:db8::1", "64:ff9b::a00:1",
            "fbff::1", "fe00::1", "fec0::1", "ff02::1",
        ] {
            assert!(!is_at_home(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn hosts_of_this_computer_are_one_place() {
        let here = ["localhost:80", "127.0.0.1:80", "127.0.0.2:80", "[::1]:80"].map(address);
        for one in &here {
            assert!(one.is_here(), "{one}");
            assert!(here.iter().all(|other| one.is_same_place(other)), "{one}");
            assert!(!one.is_same_place(&Address::here(81)), "{one}");
        }
        let nas = address("nas:80");
        for other in ["192.168.0.2:80", "nas.lan:80", "localhost.lan:80", "nas:81"].map(address) {
            assert!(!other.is_here(), "{other}");
            assert!(!other.is_same_place(&nas) && !nas.is_same_place(&other), "{other}");
            assert!(!other.is_same_place(&here[0]), "{other}");
        }
        assert!(nas.is_same_place(&address("http://NAS:80/v1")));
    }

    #[tokio::test]
    async fn it_connects_to_where_the_name_leads() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let place = listener.local_addr().unwrap();
        let nas = address(&format!("nas:{}", place.port()));
        let stream = nas.connect_by(async |name, port| {
            assert_eq!((name.as_str(), port), ("nas", place.port()));
            // As a system may give an IPv4 address.
            Ok(vec![at(&format!("[::ffff:127.0.0.1]:{port}"))])
        });
        assert_eq!(stream.await.unwrap().peer_addr().unwrap(), place);
        assert!(was_reached(listener));
    }

    #[tokio::test]
    async fn a_name_that_also_leads_elsewhere_connects_to_nobody() {
        let nas = address("nas:80");
        for found in [
            &["192.168.0.2:80", "8.8.8.8:80"][..],
            &["8.8.8.8:80", "192.168.0.2:80"],
            &["[::1]:80", "[2001:db8::1]:80"],
            &["[::ffff:8.8.8.8]:80"],
            &["0.0.0.0:80"],
        ] {
            let places = nas.places(async |_, _| Ok(found.iter().map(|ip| at(ip)).collect()));
            let error = places.await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{found:?}");
        }
        // Nor to the one that is at home.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let place = listener.local_addr().unwrap();
        let stream = nas.connect_by(async |_, _| Ok(vec![place, at("8.8.8.8:80")]));
        assert_eq!(stream.await.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!was_reached(listener));
    }

    #[tokio::test]
    async fn a_name_is_followed_to_all_its_places() {
        let nas = address("nas:80");
        assert!(nas.has_to_be_looked_up());
        for (found, leads) in [
            (&["192.168.0.2:80", "[fe80::1]:80"][..], Leads::Home),
            (&["192.168.0.2:80", "127.0.0.1:80"], Leads::Here),
            (&["[::1]:80"], Leads::Here),
            (&["[::ffff:127.0.0.2]:80"], Leads::Here),
            (&["127.0.0.1:80", "8.8.8.8:80"], Leads::Elsewhere),
            (&["[::ffff:8.8.8.8]:80"], Leads::Elsewhere),
            (&[], Leads::Nowhere),
        ] {
            let places = found.iter().map(|ip| at(ip)).collect();
            assert_eq!(nas.leads_by(async |_, _| Ok(places)).await, leads, "{found:?}");
        }
        let unknown = nas.leads_by(async |_, _| Err(io::Error::other("no such host"))).await;
        assert_eq!(unknown, Leads::Nowhere);
        for typed in ["80", "localhost:80", "[::1]:80", "192.168.0.2:80"] {
            assert!(!address(typed).has_to_be_looked_up(), "{typed}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_that_nobody_knows_in_time_leads_nowhere() {
        let started = Instant::now();
        assert_eq!(address("nas:80").leads_by(|_, _| pending()).await, Leads::Nowhere);
        assert_eq!(started.elapsed().as_secs(), 3);
    }

    #[tokio::test]
    async fn only_names_of_other_computers_are_looked_up() {
        let is_looked_up = Cell::new(false);
        for (typed, places) in [
            ("localhost:80", &["127.0.0.1:80", "[::1]:80"][..]),
            ("127.0.0.1:80", &["127.0.0.1:80"]),
            ("[fe80::1]:80", &["[fe80::1]:80"]),
        ] {
            let address = address(typed);
            let found = address.places(async |_, _| {
                is_looked_up.set(true);
                Ok(vec![])
            });
            assert_eq!(found.await.unwrap(), places.iter().map(|ip| at(ip)).collect::<Vec<_>>());
            assert!(!is_looked_up.get(), "{typed}");
        }
    }

    #[tokio::test]
    async fn a_name_that_leads_nowhere_is_an_error() {
        let nas = address("nas:80");
        let error = nas.connect_by(async |_, _| Ok(vec![])).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let unknown = nas.connect_by(async |_, _| Err(io::Error::other("no such host"))).await;
        assert_eq!(unknown.unwrap_err().to_string(), "no such host");
    }

    #[tokio::test]
    async fn a_refusal_is_told_before_any_other_failure() {
        let (_socket, port) = closed_port();
        let closed = at(&format!("127.0.0.1:{port}"));
        // Windows has another error for port 0, as it has for `::1` where there is no IPv6.
        let unusable = at("127.0.0.1:0");
        for places in [vec![closed, unusable], vec![unusable, closed]] {
            let error = address("nas:80").connect_by(async |_, _| Ok(places)).await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        }
    }

    #[test]
    fn each_place_leaves_the_others_their_part_of_the_time() {
        let millis = Duration::from_millis;
        assert_eq!(part_of(millis(1000), 2), millis(500));
        assert_eq!(part_of(millis(500), 1), millis(500));
        assert_eq!(part_of(millis(3000), 3), millis(1000));
        // What the first one did not use is for the others.
        assert_eq!(part_of(millis(2900), 2), millis(1450));
        assert_eq!(part_of(Duration::ZERO, 2), Duration::ZERO);
    }

    /// Both by the clock of the test, which goes on when there is nothing else to do.
    #[tokio::test(start_paused = true)]
    async fn looking_a_name_up_is_part_of_the_time() {
        let started = Instant::now();
        let error = address("nas:80").connect_by(|_, _| pending()).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed().as_secs(), 3);
    }

    /// Windows takes 2 s to say so by itself.
    #[tokio::test]
    async fn a_closed_port_of_this_computer_is_refused() {
        let (_socket, port) = closed_port();
        for typed in [format!("127.0.0.1:{port}"), format!("[::ffff:127.0.0.1]:{port}")] {
            let error = address(&typed).connect().await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused, "{typed}");
        }
    }

    #[tokio::test]
    async fn localhost_is_127_0_0_1_before_it_is_1_of_ipv6() {
        // The same port is not always free in both.
        let (four, six) = loop {
            let four = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = four.local_addr().unwrap().port();
            if let Ok(six) = TcpListener::bind(("::1", port)).await {
                break (four, six);
            }
        };
        let place = four.local_addr().unwrap();
        let localhost = address(&format!("localhost:{}", place.port()));
        // As the proxy does it: on a task that can move between threads.
        let stream = tokio::spawn(async move { localhost.connect().await }).await.unwrap();
        assert_eq!(stream.unwrap().peer_addr().unwrap(), place);
        assert!(!was_reached(six));
    }

    #[tokio::test]
    async fn an_engine_that_listens_only_on_ipv6_is_reached_by_localhost() {
        let (_socket, six) = loop {
            let (socket, port) = closed_port();
            if let Ok(six) = TcpListener::bind(("::1", port)).await {
                break (socket, six);
            }
        };
        let place = six.local_addr().unwrap();
        let localhost = address(&format!("localhost:{}", place.port()));
        assert_eq!(localhost.connect().await.unwrap().peer_addr().unwrap(), place);
    }
}
