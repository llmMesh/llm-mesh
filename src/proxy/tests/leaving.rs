//! The gate lets the endpoint close only when nobody is owed an answer: a request in keeps it
//! closed, one that comes after it is closed gets 503 `restarting`, and no answer is cut off.

use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::thread;

use futures::FutureExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::future::BoxFuture;
use futures::stream::StreamExt;
use mesh_net::PeerId;
use mesh_net::wire::{PeerStatus, StatusLines};
use tokio::io::DuplexStream;

use super::members::{CHAT, NAMED, member, refused_to};
use super::*;

const GET_STATUS: &str = "GET /peer/v2/status HTTP/1.1\r\n\r\n";

struct Nobody;

impl Peers for Nobody {
    fn open(&self, _: PeerId, _: bool) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>> {
        async { Err(NotReached) }.boxed()
    }
}

/// The members' way to a proxy, with a pipe of any size.
struct Members(UnboundedSender<PeerStream>);

impl Members {
    fn new() -> (Self, PeersLink) {
        let (streams, incoming) = unbounded();
        let link = PeersLink { peers: Arc::new(Nobody), incoming: incoming.boxed() };
        (Self(streams), link)
    }

    fn open(&self, number: u8, capacity: usize) -> (DuplexStream, Arc<AtomicUsize>) {
        let (here, there) = duplex(capacity);
        let held = Arc::new(AtomicUsize::new(0));
        let count = held.clone();
        let hold = Box::new(move || {
            count.fetch_add(1, SeqCst);
        });
        let stream = PeerStream { peer: member(number), io: Box::new(there), hold };
        self.0.unbounded_send(stream).expect("the way is open");
        (here, held)
    }

    fn client(&self, number: u8) -> Client<Piped> {
        let (stream, _) = self.open(number, 64 * 1024);
        Client(BufReader::new(Piped::new(stream)))
    }

    fn send(&self, number: u8, raw: impl AsRef<[u8]>) -> Client<Piped> {
        let mut client = self.client(number);
        client.send(raw);
        client
    }

    fn ask(&self, number: u8, raw: impl AsRef<[u8]>) -> Answer {
        self.send(number, raw).answer().unwrap()
    }
}

fn linked(rig: &Rig) -> Members {
    let (members, link) = Members::new();
    rig.proxy.link(Some(link));
    members
}

fn chat(body: &str) -> String {
    post_to(CHAT, NAMED, body)
}

/// Waits until some request has passed the gate.
fn wait_until_busy(gate: &Gate) {
    let deadline = Instant::now() + PATIENCE;
    while gate.is_idle() {
        assert!(Instant::now() < deadline, "no request came in");
        thread::sleep(Duration::from_millis(10));
    }
}

fn assert_restarting(answer: &Answer) {
    assert_eq!((answer.status, answer.code()), (503, json!("restarting")), "{answer:?}");
    assert_eq!(answer.header("retry-after"), Some("10"));
    assert_eq!(answer.header("connection"), Some("close"));
    assert_eq!(answer.json()["error"]["type"], "service_unavailable");
    assert_eq!(
        answer.json()["error"]["message"],
        "The app is restarting. Try again in a moment."
    );
}

/// A connection that counts what was read from it, to tell an answer that never came from a part
/// of one.
struct Counted {
    stream: TcpStream,
    read: Arc<AtomicUsize>,
}

impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.stream.read(buf)?;
        self.read.fetch_add(n, SeqCst);
        Ok(n)
    }
}

impl Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

enum Ended {
    Whole,
    Restarting,
    Nothing,
}

/// Sends one request while the proxy may be stopped: a whole answer, a whole `restarting`
/// refusal, or not one byte of an answer.
fn send_while_stopping(port: u16, expected: &str) -> Ended {
    let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return Ended::Nothing;
    };
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream.set_write_timeout(Some(PATIENCE)).unwrap();
    let read = Arc::new(AtomicUsize::new(0));
    let mut client = Client(BufReader::new(Counted { stream, read: read.clone() }));
    let request = post("{}");
    if let Err(error) = client.0.get_mut().write_all(request.as_bytes()) {
        return match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                panic!("the request could not be written: {error}")
            }
            _ => Ended::Nothing,
        };
    }
    match client.answer() {
        Ok(answer) => {
            if answer.status == 200 {
                assert_eq!(answer.body, expected);
                Ended::Whole
            } else {
                assert_restarting(&answer);
                Ended::Restarting
            }
        }
        Err(error) if read.load(SeqCst) == 0 => match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                panic!("no answer came and the connection stayed open: {error}")
            }
            _ => Ended::Nothing,
        },
        Err(error) => panic!("a part of an answer arrived: {error}"),
    }
}

// What keeps the gate from closing

#[test]
fn a_streamed_answer_keeps_the_gate_closed_until_the_client_has_its_end() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for piece in [ROLE, WORD, LAST] {
            call.piece(piece)?;
            call.hold()?;
        }
        call.piece(DONE)?;
        call.hold()?;
        call.end()
    });
    let rig = Rig::new(&engine);
    let mut client = rig.send(r#"{"stream":true}"#);
    assert_eq!(client.head().unwrap().status, 200);
    for (nth, piece) in [ROLE, WORD, LAST].into_iter().enumerate() {
        engine.release();
        assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
        if nth < 2 {
            assert!(!rig.gate.close_if_idle(), "the answer is not over");
        }
    }
    assert_eq!(client.piece().unwrap().as_deref(), Some(DONE));
    assert!(!rig.gate.close_if_idle(), "after [DONE] alone the gate does not close");
    engine.release();
    assert_eq!(client.piece().unwrap(), None);
    wait_until("the gate is idle once the body has ended", || {
        rig.gate.close_if_idle()
    });
}

#[test]
fn a_chunked_event_stream_ends_only_when_the_client_has_the_end_of_the_body() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for piece in [ROLE, WORD, LAST, DONE] {
            call.piece(piece)?;
        }
        call.hold()?;
        call.end()
    });
    let rig = Rig::new(&engine);
    let mut client = rig.pipe(1);
    client.send(post(r#"{"stream":true}"#));
    assert_eq!(client.head().unwrap().status, 200);
    for piece in [ROLE, WORD, LAST, DONE] {
        assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
    }
    assert!(!rig.gate.close_if_idle(), "the end of the body is not with the client yet");
    engine.release();
    thread::sleep(Duration::from_millis(100));
    assert!(!rig.gate.close_if_idle(), "the end of the body is still not read");
    assert_eq!(client.piece().unwrap(), None);
    wait_until("the gate is idle once the end of the body is read", || {
        rig.gate.close_if_idle()
    });
}

#[test]
fn a_chunked_answer_that_is_no_event_stream_ends_only_when_the_client_has_the_end() {
    let engine = StandIn::start(|call| {
        call.finish();
        call.send(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
             Transfer-Encoding: chunked\r\n\r\n",
        )?;
        call.piece(r#"{"answer":"filler"}"#)?;
        call.hold()?;
        call.end()
    });
    let rig = Rig::new(&engine);
    let mut client = rig.pipe(1);
    client.send(post("{}"));
    assert_eq!(client.head().unwrap().status, 200);
    assert_eq!(client.piece().unwrap().as_deref(), Some(r#"{"answer":"filler"}"#));
    assert!(!rig.gate.close_if_idle(), "the end of the body is not with the client yet");
    engine.release();
    thread::sleep(Duration::from_millis(100));
    assert!(!rig.gate.close_if_idle(), "the end of the body is still not read");
    assert_eq!(client.piece().unwrap(), None);
    wait_until("the gate is idle once the end of the body is read", || {
        rig.gate.close_if_idle()
    });
}

#[test]
fn a_client_that_reads_slowly_of_an_answer_that_is_ready_keeps_the_gate_closed() {
    let answer = format!(r#"{{"answer":"{}"}}"#, "x".repeat(80));
    let sent = answer.clone();
    let engine = StandIn::start(move |call| call.json(200, &sent));
    let rig = Rig::new(&engine);
    let mut client = rig.pipe(8);
    client.send(post("{}"));
    let head = client.head().unwrap();
    assert_eq!(head.status, 200);
    let length: usize = head.header("content-length").unwrap().parse().unwrap();
    assert_eq!(length, answer.len());
    // The answer is ready at the engine, and cannot all be out: the client takes none of it yet.
    assert!(!rig.gate.close_if_idle());
    let mut got = Vec::new();
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(10));
        let mut byte = [0; 1];
        client.0.read_exact(&mut byte).unwrap();
        got.push(byte[0]);
    }
    assert!(!rig.gate.close_if_idle(), "the answer is still on its way");
    for _ in 10..length {
        thread::sleep(Duration::from_millis(10));
        let mut byte = [0; 1];
        client.0.read_exact(&mut byte).unwrap();
        got.push(byte[0]);
    }
    assert_eq!(String::from_utf8(got).unwrap(), answer);
    wait_until("the gate is idle once the answer is flushed", || rig.gate.close_if_idle());
}

#[test]
fn an_answer_that_is_not_streamed_keeps_the_gate_closed_until_it_is_flushed() {
    let engine = StandIn::held();
    let rig = Rig::new(&engine);
    let mut client = rig.send("{}");
    engine.wait_for_requests(1);
    assert!(!rig.gate.close_if_idle());
    engine.release();
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    wait_until("the gate is idle", || rig.gate.close_if_idle());
}

#[test]
fn each_answer_on_a_connection_that_stays_open_lets_the_gate_close() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let mut client = Client::connect(rig.port);
    for nth in 0..2 {
        client.send(post("{}"));
        let answer = client.answer().unwrap();
        assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE), "answer {nth}");
        wait_until("the gate is idle after an answer", || rig.gate.close_if_idle());
        rig.gate.open();
    }
    assert_eq!(engine.got().len(), 2, "both went over the one connection");
}

#[test]
fn a_refusal_with_an_unread_body_holds_the_gate_until_the_connection_ends() {
    let engine = StandIn::whole();
    let limits = Limits { body: 1024, drain: Duration::from_secs(1), ..LIMITS };
    let rig = Rig::with(ready_on(engine.port), limits);
    let mut client = Client::connect(rig.port);
    let headers = "Host: localhost\r\nContent-Length: 5000\r\n";
    client.send(raw("POST /v1/chat/completions", headers));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (413, json!("request_too_large")));
    assert_eq!(answer.header("connection"), Some("close"));
    // The body behind the answer was never sent; the connection still drains.
    assert!(!rig.gate.close_if_idle(), "the connection has not ended yet");
    wait_until("the connection is over and the gate is idle", || rig.gate.close_if_idle());
    client.assert_closed();
}

#[test]
fn a_request_whose_body_is_still_come_keeps_the_gate_closed() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let request = post(r#"{"messages":[{"content":"filler"}]}"#);
    let (first, rest) = request.split_at(request.len() - 5);
    let mut client = Client::connect(rig.port);
    client.send(first);
    wait_until_busy(&rig.gate);
    assert!(!rig.gate.close_if_idle(), "the body is not all here");
    assert!(engine.got().is_empty());
    client.send(rest);
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    wait_until("the gate is idle", || rig.gate.close_if_idle());
}

#[test]
fn a_request_waiting_in_the_queue_keeps_the_gate_closed() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let mut first = rig.send("{}");
    engine.wait_for_requests(1);
    let mut second = rig.send(r#"{"user":"2"}"#);
    rig.wait_until_queued(2);
    assert!(!rig.gate.close_if_idle());
    engine.release();
    assert_eq!(first.answer().unwrap().body, WHOLE);
    assert!(!rig.gate.close_if_idle(), "the second still waits");
    engine.release();
    assert_eq!(second.answer().unwrap().body, WHOLE);
    wait_until("the gate is idle", || rig.gate.close_if_idle());
}

#[test]
fn an_embeddings_request_keeps_the_gate_closed_until_its_answer_is_flushed() {
    const EMBEDDED: &str = r#"{"data":[{"embedding":[1,2]}]}"#;
    let engine = StandIn::start(|call| {
        call.hold()?;
        call.json(200, EMBEDDED)
    });
    let rig = Rig::new(&engine);
    let body = r#"{"model":"Qwen3.5-2B-Q4_K_M","input":"filler"}"#;
    let mut client = Client::connect(rig.port);
    client.send(post_to("/v1/embeddings", "", body));
    engine.wait_for_requests(1);
    assert_eq!(engine.got()[0].path, "/v1/embeddings");
    assert!(!rig.gate.close_if_idle());
    engine.release();
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, EMBEDDED));
    wait_until("the gate is idle", || rig.gate.close_if_idle());
}

#[test]
fn a_client_that_leaves_frees_the_gate() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let client = rig.send("{}");
    engine.wait_for_requests(1);
    assert!(!rig.gate.close_if_idle());
    drop(client);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
    engine.wait_until_abandoned(0);
    wait_until("the gate is idle", || rig.gate.close_if_idle());
}

// Members

#[test]
fn a_member_s_answer_keeps_the_gate_closed_until_the_member_closes_its_end() {
    const ANSWER: &str = r#"{"answer":"filler words"}"#;
    let engine = StandIn::start(|call| call.json(200, ANSWER));
    let rig = Rig::new(&engine);
    let members = linked(&rig);
    let mut client = members.client(1);
    client.send(chat("{}"));
    engine.wait_for_requests(1);
    // The member has not taken any of it yet.
    thread::sleep(Duration::from_millis(300));
    assert!(!rig.gate.close_if_idle(), "the member has not its answer yet");
    let head = client.head().unwrap();
    assert_eq!(head.status, 200);
    let length: usize = head.header("content-length").unwrap().parse().unwrap();
    assert_eq!(length, ANSWER.len());
    let mut got = vec![0; length];
    for byte in &mut got {
        thread::sleep(Duration::from_millis(10));
        client.0.read_exact(std::slice::from_mut(byte)).unwrap();
    }
    assert_eq!(String::from_utf8(got).unwrap(), ANSWER);
    // All of it is with the member, but the member has not closed its end.
    assert!(!rig.gate.close_if_idle());
    drop(client);
    wait_until("the gate is idle once the member closes its end", || {
        rig.gate.close_if_idle()
    });
}

#[test]
fn a_member_that_has_not_closed_by_the_end_of_drain_keeps_the_gate_closed_until_the_linger() {
    const ANSWER: &str = r#"{"answer":"filler words"}"#;
    let engine = StandIn::start(|call| call.json(200, ANSWER));
    let limits = Limits {
        drain: Duration::from_millis(100),
        linger_after_drain: Duration::from_secs(1),
        ..LIMITS
    };
    let rig = Rig::with(ready_on(engine.port), limits);
    let members = linked(&rig);
    let mut client = members.client(1);
    client.send(chat("{}"));
    engine.wait_for_requests(1);
    // The stream is given up after `drain`, and what was sent can still be on its way.
    thread::sleep(Duration::from_millis(300));
    assert!(!rig.gate.close_if_idle(), "the pass is held for the linger");
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, ANSWER));
    // The member never closes its end, but the linger ends and the gate can close.
    assert!(!rig.gate.close_if_idle());
    wait_until("the gate is idle once the linger is over", || rig.gate.close_if_idle());
    drop(client);
}

#[test]
fn a_member_that_waits_when_leaving_begins_still_gets_its_answer() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = linked(&rig);
    let mut own = rig.send("{}");
    engine.wait_for_requests(1);
    let mut waiting = members.send(1, chat("{}"));
    rig.wait_until_queued(2);
    rig.own.set_leaving(true);
    assert!(rig.own.is_leaving());
    assert!(rig.own.is_sharing(), "the user's switch is another thing");
    engine.release();
    assert_eq!(own.answer().unwrap().body, WHOLE);
    engine.release();
    let answer = waiting.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    assert_eq!(rig.end_of(2).0, Outcome::Done);
    drop(waiting);
}

#[test]
fn a_new_member_request_while_leaving_gets_not_sharing() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let members = linked(&rig);
    rig.own.set_leaving(true);
    let answer = members.ask(2, chat("{}"));
    assert_eq!((answer.status, answer.code()), (503, json!("not_sharing")));
    assert_eq!(answer.json()["error"]["type"], "service_unavailable");
    assert_eq!(
        answer.json()["error"]["message"],
        "This machine does not answer for its networks now"
    );
    assert_eq!(answer.header("connection"), Some("close"));
    assert!(engine.got().is_empty());
    rig.wait_for_kind(1, refused_to(2, Some(MODEL), 503));

    rig.own.set_leaving(false);
    assert!(!rig.own.is_leaving());
    let answer = members.ask(2, chat("{}"));
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    assert_eq!(engine.got().len(), 1);
}

#[test]
fn a_member_refused_while_leaving_does_not_hold_the_gate_when_its_end_stays_open() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let members = linked(&rig);
    rig.own.set_leaving(true);
    let mut client = members.send(1, chat("{}"));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (503, json!("not_sharing")));
    assert_eq!(answer.header("connection"), Some("close"));
    assert!(engine.got().is_empty());
    // The member keeps its end open.
    assert!(rig.gate.close_if_idle(), "a refusal before a pass holds nothing");
    drop(client);
}

// The status stream

#[test]
fn the_status_stream_alone_does_not_keep_the_gate_open() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let members = linked(&rig);
    let mut status = members.client(1);
    status.send(GET_STATUS);
    let head = status.head().unwrap();
    assert_eq!(head.status, 200);
    let mut lines = StatusLines::default();
    let line = status.piece().unwrap().unwrap();
    assert_eq!(lines.push(line.as_bytes()).unwrap(), vec![own_status()]);
    assert!(rig.gate.close_if_idle(), "a status stream is no request in progress");
    rig.gate.open();
    assert!(engine.got().is_empty());
}

#[test]
fn leaving_reaches_members_and_leaving_off_brings_the_status_back() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let members = linked(&rig);
    let mut status = members.client(1);
    status.send(GET_STATUS);
    assert_eq!(status.head().unwrap().status, 200);
    let mut lines = StatusLines::default();
    let line = status.piece().unwrap().unwrap();
    assert_eq!(lines.push(line.as_bytes()).unwrap(), vec![own_status()]);

    rig.own.set_leaving(true);
    assert!(rig.own.is_leaving());
    let line = status.piece().unwrap().unwrap();
    let told = lines.push(line.as_bytes()).unwrap();
    let leaving = PeerStatus { sharing: false, models: vec![], ..own_status() };
    assert_eq!(told, vec![leaving.clone()]);

    // What the core sets meanwhile does not end the leaving.
    let changed = PeerStatus { running: 9, ..own_status() };
    rig.own.set(changed.clone());
    assert!(rig.own.is_leaving());
    let line = status.piece().unwrap().unwrap();
    let told = lines.push(line.as_bytes()).unwrap();
    assert_eq!(told, vec![PeerStatus { running: 9, ..leaving }]);

    // Leaving off brings back what the switch says, with what was set meanwhile.
    rig.own.set_leaving(false);
    assert!(!rig.own.is_leaving());
    let line = status.piece().unwrap().unwrap();
    let told = lines.push(line.as_bytes()).unwrap();
    assert_eq!(told, vec![changed]);
}

// Closing

#[test]
fn the_closed_gate_answers_with_the_endpoint_s_error_on_every_path() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    assert!(rig.gate.close_if_idle());
    for path in ["/v1/chat/completions", "/v1/completions", "/v1/responses", "/v1/messages", "/v1/embeddings"] {
        let answer = rig_ask(&rig, path);
        assert_restarting(&answer);
    }
    assert!(engine.got().is_empty());
}

fn rig_ask(rig: &Rig, path: &str) -> Answer {
    request(rig.port, post_to(path, "", "{}"))
}

/// All fifty answers are already in flight when the gate is closed: none is cut off when the
/// proxy then stops.
#[test]
fn no_answer_is_cut_off_when_the_proxy_stops() {
    let engine = StandIn::start(|call| {
        if call.index == 0 {
            call.hold()?;
        }
        call.stream()?;
        for piece in [ROLE, WORD, LAST, DONE] {
            call.piece(piece)?;
        }
        call.end()
    });
    let limits = Limits { waiting: 64, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let whole = [ROLE, WORD, LAST, DONE].concat();

    // One is in progress before the gate is asked to close.
    let mut first = rig.send("{}");
    wait_until_busy(&rig.gate);
    let gate = rig.gate.clone();
    let proxy = rig.proxy.clone();
    let closer = thread::spawn(move || {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if gate.close_if_idle() {
                // The app stops the proxy as soon as the gate says it is idle.
                crate::proxy::Endpoint::stop(&proxy);
                return true;
            }
            thread::sleep(Duration::from_millis(1));
        }
        false
    });
    // The rest send while the gate is being closed, and the proxy is stopped as soon as it is.
    let clients: Vec<_> = (0..49)
        .map(|_| {
            let port = rig.port;
            let whole = whole.clone();
            thread::spawn(move || send_while_stopping(port, &whole))
        })
        .collect();
    rig.wait_for("all fifty are in", |seen| {
        seen.iter().filter(|event| matches!(event.kind, EventKind::Queued { .. })).count() == 50
    });
    engine.release();
    let answer = first.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, whole.as_str()));
    let mut answered = 1;
    let mut nothing = 0;
    for handle in clients {
        match handle.join().expect("a client") {
            Ended::Whole => answered += 1,
            Ended::Restarting | Ended::Nothing => nothing += 1,
        }
    }
    assert_eq!(answered + nothing, 50);
    assert!(closer.join().unwrap(), "the gate never closed");
}

#[test]
fn nothing_slips_in() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for piece in [ROLE, WORD, LAST, DONE] {
            call.piece(piece)?;
        }
        call.end()
    });
    let whole = [ROLE, WORD, LAST, DONE].concat();
    let mut rounds = 0;
    let mut met_closed_or_stopped = 0;
    let all = Instant::now();
    while rounds < 20 && all.elapsed() < Duration::from_secs(10) {
        let rig = Rig::with(ready_on(engine.port), LIMITS);
        let port = rig.port;
        let answered = Arc::new(AtomicUsize::new(0));
        let met = Arc::new(AtomicUsize::new(0));
        // Set when the gate has had its chance to close between requests, and when it has closed.
        let (pause, over) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let clients: Vec<_> = (0..4)
            .map(|_| {
                let whole = whole.clone();
                let answered = answered.clone();
                let met = met.clone();
                let (pause, over) = (pause.clone(), over.clone());
                thread::spawn(move || {
                    let mut turn = 0usize;
                    loop {
                        match send_while_stopping(port, &whole) {
                            Ended::Whole => {
                                answered.fetch_add(1, SeqCst);
                                thread::sleep(Duration::from_millis((turn % 6) as u64 * 10));
                                turn += 1;
                                while pause.load(SeqCst) && !over.load(SeqCst) {
                                    thread::sleep(Duration::from_millis(1));
                                }
                            }
                            Ended::Restarting | Ended::Nothing => {
                                met.fetch_add(1, SeqCst);
                                return;
                            }
                        }
                    }
                })
            })
            .collect();
        let deadline = Instant::now() + PATIENCE;
        while answered.load(SeqCst) < 20 {
            assert!(Instant::now() < deadline, "never twenty requests were answered");
            thread::sleep(Duration::from_millis(1));
        }
        let gate = rig.gate.clone();
        let proxy = rig.proxy.clone();
        let closer = thread::spawn(move || {
            let begun = Instant::now();
            while begun.elapsed() < PATIENCE {
                if gate.close_if_idle() {
                    crate::proxy::Endpoint::stop(&proxy);
                    return true;
                }
                // On a loaded machine one of the four is always in. They pause then, and the gate
                // has to close: a request that is answered holds it no longer.
                pause.store(begun.elapsed() > Duration::from_secs(1), SeqCst);
                thread::yield_now();
            }
            false
        });
        let closed = closer.join().unwrap();
        over.store(true, SeqCst);
        if !closed {
            crate::proxy::Endpoint::stop(&rig.proxy);
        }
        for handle in clients {
            handle.join().expect("a client");
        }
        assert!(closed, "round {rounds}: the gate never closed");
        met_closed_or_stopped += met.load(SeqCst);
        rounds += 1;
    }
    assert!(rounds > 0, "not one round ran");
    assert!(
        met_closed_or_stopped > 0,
        "no client met the closed gate or the stopped proxy"
    );
}

#[test]
fn opening_the_gate_answers_requests_again() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    assert!(rig.gate.close_if_idle());
    assert_restarting(&rig.ask("{}"));
    assert!(engine.got().is_empty());
    rig.gate.open();
    let answer = rig.ask("{}");
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    assert_eq!(engine.got().len(), 1);
}
