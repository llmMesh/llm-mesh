//! The LAN endpoint: its key, its listeners, and what a connection from elsewhere may ask.

use std::io::{BufRead, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::http::{HeaderMap, HeaderName, HeaderValue};

use super::asking::{Far, whole};
use super::*;

const LAN_PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)), 50000);
const FOREIGN_HOST: &str = "Host: example.com\r\n";
const FOREIGN_ORIGIN: &str = "Origin: https://example.com\r\n";
const JSON: &str = "Content-Type: application/json\r\n";

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    map
}

fn lan_client(proxy: &Proxy) -> Client<Piped> {
    let (here, there) = duplex(64 * 1024);
    proxy.talk_from(there, LAN_PEER);
    Client(BufReader::new(Piped::new(here)))
}

fn ask_lan(proxy: &Proxy, raw: impl AsRef<[u8]>) -> Answer {
    let mut client = lan_client(proxy);
    client.send(raw);
    client.answer().unwrap()
}

/// Sends one request to an address of this machine on `port`.
fn request_on(address: (&str, u16), raw: impl AsRef<[u8]>) -> Answer {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream.set_write_timeout(Some(PATIENCE)).unwrap();
    let mut client = Client(BufReader::new(stream));
    client.send(raw);
    client.answer().unwrap()
}

/// Sends a request from the LAN and expects the refusal to close its connection.
fn refused_lan(proxy: &Proxy, raw: impl AsRef<[u8]>) -> Answer {
    let mut client = lan_client(proxy);
    client.send(raw);
    let answer = client.answer().unwrap();
    client.assert_closed();
    answer
}

fn get_with(path: &str, headers: &str) -> String {
    raw(&format!("GET {path}"), &format!("{FOREIGN_HOST}{headers}"))
}

fn post_lan(headers: &str, body: &str) -> String {
    let lines = format!(
        "{FOREIGN_HOST}{JSON}Content-Length: {}\r\n{headers}",
        body.len()
    );
    raw("POST /v1/chat/completions", &lines) + body
}

fn head_of(client: &mut Client<Piped>) -> (String, Vec<(String, String)>) {
    let mut first = String::new();
    client.0.read_line(&mut first).unwrap();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        client.0.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim_end().split_once(':') else { break };
        headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
    }
    (first.trim_end().to_string(), headers)
}

// The key

#[test]
fn a_new_key_is_sk_and_64_lower_hex_digits() {
    let first = LanKey::new().unwrap();
    let second = LanKey::new().unwrap();
    assert_ne!(first, second);
    let text = first.reveal();
    assert_eq!(text.len(), 3 + 64);
    assert!(text.starts_with("sk-"));
    assert!(text[3..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    assert_eq!(LanKey::parse(text), Some(first.clone()));
    assert_eq!(format!("{first:?}"), "…");
    assert!(!format!("{first:?}").contains(&text[3..]));
}

#[test]
fn only_sk_and_64_lower_hex_digits_parse() {
    let valid = format!("sk-{}", "0123456789abcdef".repeat(4));
    assert!(LanKey::parse(&valid).is_some());
    let good = valid.strip_prefix("sk-").unwrap();
    for (case, bad) in [
        format!("sk-{}", good.to_ascii_uppercase()),
        format!("sk-{}", &good[..63]),
        format!("sk-{good}0"),
        format!("SK-{good}"),
        good.to_owned(),
        format!("sk-{}", "g".repeat(64)),
        "sk-".to_owned(),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(LanKey::parse(&bad).is_none(), "rejected case {case}");
    }
}

#[test]
fn a_key_lets_in_through_both_headers() {
    let cell = LanCell::default();
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    let bearer = format!("Bearer {text}");
    let lower = format!("bearer {text}");
    let mixed = format!("BeArEr {text}");
    let accepted: Vec<Vec<(&str, &str)>> = vec![
        vec![("authorization", &bearer)],
        vec![("authorization", &lower)],
        vec![("authorization", &mixed)],
        vec![("x-api-key", &text)],
        vec![("authorization", &bearer), ("x-api-key", &text)],
    ];
    assert!(!cell.lets_in(&headers(&accepted[0])));
    cell.set(None);
    assert!(!cell.lets_in(&headers(&accepted[0])));
    cell.set(Some(key));
    for (case, pairs) in accepted.iter().enumerate() {
        assert!(cell.lets_in(&headers(pairs)), "accepted case {case}");
    }

    let wrong = format!("sk-{}", "0".repeat(64));
    let wrong_bearer = format!("Bearer {wrong}");
    let short = "sk-1234".to_owned();
    let short_bearer = format!("Bearer {short}");
    let long = format!("{text}0");
    let long_bearer = format!("Bearer {long}");
    let basic = format!("Basic {text}");
    let rejected: Vec<Vec<(&str, &str)>> = vec![
        vec![],
        vec![("authorization", &wrong_bearer)],
        vec![("x-api-key", &wrong)],
        vec![("authorization", &short_bearer)],
        vec![("x-api-key", &short)],
        vec![("authorization", &long_bearer)],
        vec![("x-api-key", &long)],
        vec![("authorization", &text)],
        vec![("authorization", &basic)],
        vec![("authorization", &bearer), ("authorization", &bearer)],
        vec![("x-api-key", &text), ("x-api-key", &text)],
    ];
    for (case, pairs) in rejected.iter().enumerate() {
        assert!(!cell.lets_in(&headers(pairs)), "rejected case {case}");
    }
}

// Who may ask over the LAN

#[test]
fn a_lan_request_needs_its_key_on_every_route() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    rig.lan.set(Some(key));
    let wrong = format!("sk-{}", "0".repeat(64));
    let short = "sk-1234".to_owned();
    let long = format!("{text}0");
    let authorization = |value: &str| format!("Authorization: Bearer {value}\r\n");
    let api_key = |value: &str| format!("x-api-key: {value}\r\n");
    let variants = vec![
        String::new(),
        authorization(&wrong),
        api_key(&wrong),
        authorization(&short),
        api_key(&short),
        authorization(&long),
        api_key(&long),
        authorization("not-a-key"),
        format!("Authorization: Basic {text}\r\n"),
        format!("{}{}", authorization(&text), authorization(&text)),
        format!("{}{}", api_key(&text), api_key(&text)),
    ];
    for (case, headers) in variants.iter().enumerate() {
        for (name, raw_request) in [
            ("/health", get_with("/health", headers)),
            ("/v1/models", get_with("/v1/models", headers)),
            ("/v1/chat/completions", post_lan(headers, r#"{"messages":[]}"#)),
        ] {
            let answer = refused_lan(&rig.proxy, raw_request);
            assert_eq!(answer.status, 401, "{name}, case {case}");
            assert_eq!(answer.header("www-authenticate"), Some("Bearer"), "{name}");
            assert_eq!(answer.code(), json!("invalid_api_key"), "{name}");
            assert_eq!(
                answer.json()["error"]["message"],
                "This endpoint needs its key.",
                "{name}"
            );
            assert_eq!(answer.header("connection"), Some("close"), "{name}");
        }
    }
    assert!(engine.got().is_empty(), "no request reached the engine");
}

#[test]
fn the_right_key_opens_every_route_anywhere() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    rig.lan.set(Some(key));
    let bearer = format!("Authorization: Bearer {text}\r\n");
    let api_key = format!("x-api-key: {text}\r\n");
    let origin = "https://example.com";
    let with_origin = |headers: String| format!("{headers}Origin: {origin}\r\n");
    for (case, headers) in [
        with_origin(bearer.clone()),
        with_origin(api_key.clone()),
        with_origin(format!("{bearer}{api_key}")),
        with_origin(format!("Authorization: bearer {text}\r\n")),
    ]
    .into_iter()
    .enumerate()
    {
        let answer = ask_lan(&rig.proxy, get_with("/health", &headers));
        assert_eq!(answer.status, 200, "case {case}");
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin));
        let answer = ask_lan(&rig.proxy, get_with("/v1/models", &headers));
        assert_eq!(answer.status, 200, "case {case}");
        assert_eq!(answer.json()["data"][0]["id"], MODEL);
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin));
        let answer = ask_lan(&rig.proxy, post_lan(&headers, r#"{"messages":[]}"#));
        assert_eq!(answer.status, 200, "case {case}");
        assert_eq!(answer.body, WHOLE);
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin));
    }
}

#[test]
fn options_passes_without_a_key() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    rig.lan.set(Some(LanKey::new().unwrap()));
    let origin = "https://web.example";
    for path in ["/health", "/v1/models", "/v1/chat/completions"] {
        let headers = format!(
            "{FOREIGN_HOST}Origin: {origin}\r\nAccess-Control-Request-Method: POST\r\n"
        );
        let answer = ask_lan(&rig.proxy, raw(&format!("OPTIONS {path}"), &headers));
        assert_eq!(answer.status, 204, "{path}");
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin), "{path}");
    }
    let answer = ask_lan(&rig.proxy, raw("OPTIONS /health", FOREIGN_HOST));
    assert_eq!(answer.status, 204);
    assert!(!answer.has_cors_headers());
}

#[test]
fn loopback_keeps_its_own_rules() {
    let rig = Rig::new(&StandIn::whole());
    rig.lan.set(Some(LanKey::new().unwrap()));
    assert_eq!(request(rig.port, local("GET /health")).status, 200);
    let answer = request(rig.port, raw("GET /health", FOREIGN_HOST));
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_host")));
    let foreign_origin = format!("Host: localhost\r\n{FOREIGN_ORIGIN}");
    let answer = request(rig.port, raw("GET /health", &foreign_origin));
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_origin")));
}

#[test]
fn the_key_never_reaches_an_engine() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    rig.lan.set(Some(key));
    let headers = format!(
        "Authorization: Bearer {text}\r\nx-api-key: {text}\r\n{FOREIGN_ORIGIN}"
    );
    let answer = ask_lan(&rig.proxy, post_lan(&headers, r#"{"messages":[]}"#));
    assert_eq!(answer.status, 200);
    let got = engine.got()[0].clone();
    assert!(got.header("x-api-key").is_none());
    let engine_key = format!("Bearer key-{}", engine.port);
    assert!(got.header("authorization") == Some(&*engine_key), "the engine gets its own key");
    assert!(!format!("{got:?}").contains(&text));
}

#[test]
fn the_key_never_reaches_a_member() {
    let rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    rig.lan.set(Some(key));
    let headers = format!("Authorization: Bearer {text}\r\nx-api-key: {text}\r\n");
    let mut client = lan_client(&rig.proxy);
    client.send(post_lan(&headers, r#"{"messages":[]}"#));
    let (_, mut member) = far.next();
    let (line, member_headers) = head_of(&mut member);
    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1");
    assert!(
        member_headers
            .iter()
            .all(|(name, _)| name != "authorization" && name != "x-api-key"),
        "no key header reaches the member"
    );
    assert!(!format!("{member_headers:?}").contains(&text));
    member.send(whole(200, JSON, WHOLE));
    assert_eq!(client.answer().unwrap().status, 200);
}

// The key changes while a connection is open

#[test]
fn a_lan_connection_loses_its_key_at_once() {
    let rig = Rig::new(&StandIn::whole());
    let first = LanKey::new().unwrap();
    let first_text = first.reveal().to_owned();
    let second = LanKey::new().unwrap();
    let second_text = second.reveal().to_owned();
    rig.lan.set(Some(first.clone()));

    let old = format!("Authorization: Bearer {first_text}\r\n");
    let mut client = lan_client(&rig.proxy);
    client.send(get_with("/health", &old));
    assert_eq!(client.answer().unwrap().status, 200);
    rig.lan.set(None);
    client.send(get_with("/health", &old));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (401, json!("invalid_api_key")));
    client.assert_closed();

    rig.lan.set(Some(first));
    let mut open = lan_client(&rig.proxy);
    open.send(get_with("/health", &old));
    assert_eq!(open.answer().unwrap().status, 200);
    rig.lan.set(Some(second));
    open.send(get_with("/health", &old));
    let answer = open.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (401, json!("invalid_api_key")));
    open.assert_closed();

    let fresh = format!("x-api-key: {second_text}\r\n");
    assert_eq!(ask_lan(&rig.proxy, get_with("/health", &fresh)).status, 200);
}

#[test]
fn an_answer_that_runs_arrives_whole_when_the_key_changes() {
    let engine = StandIn::held();
    let rig = Rig::new(&engine);
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    rig.lan.set(Some(key));
    let mut client = lan_client(&rig.proxy);
    let headers = format!("Authorization: Bearer {text}\r\n");
    client.send(post_lan(&headers, r#"{"messages":[]}"#));
    engine.wait_for_requests(1);
    rig.lan.set(None);
    rig.lan.set(Some(LanKey::new().unwrap()));
    engine.release();
    let answer = client.answer().unwrap();
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, WHOLE);
}

// Listeners

#[test]
fn open_lan_listens_and_close_lan_leaves_loopback() {
    let (proxy, port, _events) = proxy(ready());
    assert_eq!(request(port, local("GET /health")).status, 200);
    proxy.open_lan(port).unwrap();
    let addresses = proxy.opened();
    assert!(
        addresses.iter().any(|address| address.port() == port && address.ip().is_unspecified()),
        "{addresses:?}"
    );
    assert_eq!(request(port, local("GET /health")).status, 200);
    // A loopback address other than 127.0.0.1 reaches the wide listener and no other.
    assert_eq!(request_on(("127.0.0.2", port), local("GET /health")).status, 200);
    proxy.close_lan().unwrap();
    assert_eq!(request(port, local("GET /health")).status, 200);
    wait_until("only 127.0.0.1 listens", || {
        TcpStream::connect(("127.0.0.2", port))
            .is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
    });
    proxy.open_lan(port).unwrap();
    assert_eq!(request(port, local("GET /health")).status, 200);
    proxy.close_lan().unwrap();
}

#[test]
fn open_lan_again_on_the_wide_port_changes_nothing() {
    let (proxy, port, _events) = proxy(ready());
    proxy.open_lan(port).unwrap();
    let opened = proxy.opened();
    proxy.open_lan(port).unwrap();
    assert_eq!(proxy.opened(), opened);
    assert_eq!(request(port, local("GET /health")).status, 200);
    assert_eq!(request_on(("127.0.0.2", port), local("GET /health")).status, 200);
    proxy.close_lan().unwrap();
}

#[cfg(not(windows))]
#[test]
fn a_failed_open_lan_gives_loopback_back_on_the_port_it_had() {
    let (proxy, first, _events) = proxy(ready());
    proxy.open_lan(first).unwrap();
    let holder = TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let second = holder.local_addr().unwrap().port();
    assert_ne!(first, second);
    let problem = proxy.open_lan(second).expect_err("the port is taken");
    assert_eq!(problem.lan, PortProblem::InUse);
    assert_eq!(problem.loopback, None);
    assert_eq!(request(first, local("GET /health")).status, 200);
    wait_until("only loopback listens again", || {
        TcpStream::connect(("127.0.0.2", first))
            .is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
    });
    drop(holder);
}

#[test]
fn another_port_replaces_the_narrow_and_wide_listeners() {
    let (proxy, first, _events) = proxy(ready());
    proxy.open_lan(first).unwrap();
    let (opened, second) = open_any(&proxy);
    opened();
    assert_eq!(request(second, local("GET /health")).status, 200);
    wait_until("the old port refuses", || {
        TcpStream::connect(("127.0.0.1", first))
            .is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
    });
    proxy.open_lan(second).unwrap();
    assert_eq!(request(second, local("GET /health")).status, 200);
    proxy.close_lan().unwrap();
}

#[test]
fn a_taken_lan_port_is_an_error_and_loopback_still_answers() {
    let (proxy, port, _events) = proxy(ready());
    let holder = block_any_other(port);
    for _ in 0..2 {
        let problem = proxy.open_lan(port).expect_err("the port is taken");
        assert_eq!(problem.lan, PortProblem::InUse);
        assert_eq!(problem.loopback, None);
        assert_eq!(request(port, local("GET /health")).status, 200);
    }
    let failures = proxy.listen_failures();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].contains(&format!("0.0.0.0:{port}")), "{failures:?}");
    drop(holder);
    proxy.open_lan(port).unwrap();
    assert_eq!(request(port, local("GET /health")).status, 200);
    proxy.close_lan().unwrap();
}

/// Holds `port` on an address other than 127.0.0.1, so that 0.0.0.0 cannot take it.
fn block_any_other(port: u16) -> TcpListener {
    for ip in [IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))] {
        if let Ok(listener) = TcpListener::bind((ip, port)) {
            return listener;
        }
    }
    panic!("no address to hold port {port}");
}

#[test]
fn forty_eight_lan_connections_leave_room_for_loopback() {
    let rig = Rig::with(ready(), LIMITS);
    let key = LanKey::new().unwrap();
    let text = key.reveal().to_owned();
    rig.lan.set(Some(key));
    let headers = format!("Authorization: Bearer {text}\r\n");
    let mut clients = Vec::new();
    for _ in 0..48 {
        let mut client = lan_client(&rig.proxy);
        client.send(get_with("/health", &headers));
        assert_eq!(client.answer().unwrap().status, 200);
        clients.push(client);
    }
    let mut extra = lan_client(&rig.proxy);
    let sent = extra.0.get_mut().write_all(get_with("/health", &headers).as_bytes());
    assert!(sent.is_err() || extra.head().is_err(), "the 49th LAN connection is closed");
    assert_eq!(request(rig.port, local("GET /health")).status, 200);
    drop(clients);
}
