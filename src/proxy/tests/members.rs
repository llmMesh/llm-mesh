//! What members can ask of this machine, over pipes in place of the streams between machines.

use axum::body::{Body, BodyDataStream};
use axum::extract::Request;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt, stream};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use mesh_net::PeerId;
use mesh_net::wire::{self, StatusLines};
use tokio::time::{Instant as Clock, sleep};

use super::*;
use crate::proxy::members::answer;
use crate::proxy::server::App;

/// The header with which a member names the model that is ready here.
pub const NAMED: &str = "Mesh-Model: Qwen3.5-2B-Q4_K_M\r\n";
pub const CHAT: &str = "/v1/chat/completions";
const GET_STATUS: &str = "GET /peer/v2/status HTTP/1.1\r\n\r\n";

pub fn member(number: u8) -> PeerId {
    // The shortest ids there are: a number in place of a key.
    PeerId::from_bytes(&[0, 1, number]).unwrap()
}

struct Nobody;

impl Peers for Nobody {
    fn open(&self, _: PeerId, _: bool) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>> {
        async { Err(NotReached) }.boxed()
    }
}

/// The members' way to a proxy.
pub struct Members(UnboundedSender<PeerStream>);

impl Members {
    fn new() -> (Self, PeersLink) {
        Self::with(Arc::new(Nobody))
    }

    /// `peers`: how this machine reaches the others.
    pub fn with(peers: Arc<dyn Peers>) -> (Self, PeersLink) {
        let (streams, incoming) = unbounded();
        (Self(streams), PeersLink { peers, incoming: incoming.boxed() })
    }

    /// The member's end of a new stream, and how often the other end was told to hold it.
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

    fn client(&self, number: u8) -> (Client<Piped>, Arc<AtomicUsize>) {
        let (stream, held) = self.open(number, 64 * 1024);
        (Client(BufReader::new(Piped::new(stream))), held)
    }

    /// Sends a request on a stream of its own and leaves its answer to be read.
    pub fn send(&self, number: u8, raw: impl AsRef<[u8]>) -> Client<Piped> {
        let (mut client, _) = self.client(number);
        client.send(raw);
        client
    }

    fn ask(&self, number: u8, raw: impl AsRef<[u8]>) -> Answer {
        self.send(number, raw).answer().unwrap()
    }

    /// Whether a new stream is answered, and not dropped at once.
    fn is_served(&self, number: u8) -> bool {
        let (mut client, _) = self.client(number);
        client.0.get_mut().write_all(GET_STATUS.as_bytes()).is_ok() && client.head().is_ok()
    }
}

impl Rig {
    pub fn members(&self) -> Members {
        let (members, link) = Members::new();
        self.proxy.link(Some(link));
        members
    }
}

fn chat(body: &str) -> String {
    post_to(CHAT, NAMED, body)
}

/// A body of so many bytes, all of which an engine gets.
fn stopping_at(bytes: usize) -> String {
    let body = named_in(r#"{"stop":""}"#);
    body.replace(r#""""#, &format!("\"{}\"", "x".repeat(bytes - body.len())))
}

pub fn queued_by(number: u8) -> EventKind {
    let asker = Asker::Member(member(number));
    EventKind::Queued { model: MODEL.into(), asker, server: HERE }
}

pub fn refused_to(number: u8, model: Option<&str>, status: u16) -> EventKind {
    let asker = Asker::Member(member(number));
    EventKind::Refused { model: model.map(Into::into), status, asker }
}

// Requests

#[test]
fn a_member_is_answered_as_the_engine_answers() {
    let engine = StandIn::start(|call| {
        if call.index == 1 {
            return call.json(200, WHOLE);
        }
        call.stream()?;
        for piece in [ROLE, WORD, LAST, DONE] {
            call.piece(piece)?;
            call.hold()?;
        }
        call.end()
    });
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let body = "{ \"zeta\":1.50,\"messages\" : [ {\"content\":\"f\\u0069ller é\"} ],\n\"a\":null }";
    let (mut client, held) = members.client(1);
    let others = "Authorization: Bearer filler\r\nAccept: text/event-stream\r\nCookie: a=b\r\n";
    client.send(post_to(CHAT, &format!("{NAMED}{others}"), body));
    let body = named_in(r#"{"messages":[{"content":"filler é"}]}"#); // what is known of it
    let head = client.head().unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-type"), Some("text/event-stream"));
    assert_eq!(head.header("transfer-encoding"), Some("chunked"));
    assert_eq!(head.header("connection"), Some("close"));
    assert_eq!(head.header("server"), None);
    // Each has been read before the engine may send the next.
    for piece in [ROLE, WORD, LAST, DONE] {
        assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
        engine.release();
    }
    assert_eq!(client.piece().unwrap(), None);
    client.assert_closed();
    assert_eq!(held.load(SeqCst), 1);

    let got = engine.got()[0].clone();
    assert_eq!((got.path.as_str(), &got.body), (CHAT, &body));
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert_eq!(got.header("content-length"), Some(&*body.len().to_string()));
    assert_eq!(got.header("host"), Some(&*format!("127.0.0.1:{}", engine.port)));
    assert_eq!(got.header("authorization"), Some(&*format!("Bearer key-{}", engine.port)));
    assert_eq!(got.header("mesh-net-asked"), Some("1"));
    assert_eq!(got.headers.len(), 5, "nothing else is sent on: {got:?}");

    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
    assert_eq!(rig.kinds_of(1)[..2], [queued_by(1), EventKind::Started]);

    // One that is not streamed, on another path, of another member.
    let answer = members.ask(2, post_to("/v1/messages", NAMED, "{}"));
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    assert_eq!(answer.header("content-length"), Some(&*WHOLE.len().to_string()));
    assert_eq!(engine.got()[1].path, "/v1/messages");
    rig.wait_for_kind(2, queued_by(2));
}

#[test]
fn a_member_and_the_engine_get_nothing_of_each_other_that_they_do_not_need() {
    let engine = StandIn::start(|call| {
        call.finish();
        call.send(
            "HTTP/1.1 503 Status\r\nServer: llama.cpp\r\nX-Build: b13368\r\nDate: filler\r\n\
             Cache-Control: no-cache\r\nAccess-Control-Allow-Origin: \r\nRetry-After: 7\r\n\
             Content-Type: text/plain\r\nContent-Length: 2\r\n\r\nno",
        )
    });
    let rig = Rig::new(&engine);
    let answer = rig.members().ask(1, post_to(&format!("{CHAT}?a=b&c=../x"), NAMED, "{}"));
    assert_eq!((answer.status, answer.code()), (503, json!("engine_failed")));
    let mut names: Vec<_> = answer.headers.iter().map(|(name, _)| name.as_str()).collect();
    names.sort();
    // The date is this proxy's.
    assert_eq!(names, ["connection", "content-length", "content-type", "date"]);
    assert_ne!(answer.header("date"), Some("filler"));
    assert_eq!(engine.got()[0].path, CHAT);
}

#[test]
fn an_error_of_the_engine_keeps_its_status() {
    let engine = StandIn::start(|call| match call.index {
        0 => call.json(400, ERROR),
        1 => call.json(401, ERROR),
        _ => {
            call.stream()?;
            call.piece(WORD)
        }
    });
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let refusal = members.ask(1, chat("{}"));
    assert_eq!((refusal.status, refusal.code()), (400, json!("engine_refused")));
    // That it does not take our key is no business of theirs.
    let unreachable = members.ask(1, chat("{}"));
    assert_eq!((unreachable.status, unreachable.code()), (502, json!("engine_unreachable")));
    // One that breaks off does not look whole.
    let mut broken = members.send(1, chat("{}"));
    broken.head().unwrap();
    assert_eq!(broken.piece().unwrap().as_deref(), Some(WORD));
    broken.assert_closed();
    assert_eq!(rig.end_of(3).0, Outcome::CutOff);
}

/// Before that, a better connection could come up and take this one's place.
#[test]
fn a_stream_is_held_from_the_head_of_its_request() {
    let rig = Rig::with(ready(), LIMITS);
    let members = rig.members();
    let (mut client, held) = members.client(1);
    client.send(raw(&format!("POST {CHAT}"), &format!("{NAMED}Content-Length: 100\r\n")));
    wait_until("the stream is held", || held.load(SeqCst) == 1);

    // One that is refused at its head is held too, for the refusal.
    let (mut client, held) = members.client(1);
    client.send(raw(&format!("POST {CHAT}"), "Content-Length: 100\r\n"));
    assert_eq!(client.answer().unwrap().status, 400);
    assert_eq!(held.load(SeqCst), 1);

    let (mut client, held) = members.client(1);
    client.send(GET_STATUS);
    assert!(client.head().is_ok() && client.piece().is_ok());
    assert_eq!(held.load(SeqCst), 0);
}

#[test]
fn the_model_rule() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let named = |name: &str| format!("Mesh-Model: {name}\r\n");
    let mut id = 0;
    let mut ask = |headers: &str, body: &str| {
        id += 1;
        (members.ask(1, post_to(CHAT, headers, body)), id)
    };

    // None is named: there is no such header, or nothing that can be read, or two of them.
    let twice = NAMED.repeat(2);
    for headers in ["", "Mesh-Model:\r\n", "Mesh-Model:  \r\n", &twice] {
        let (answer, id) = ask(headers, "{}");
        assert_eq!((answer.status, answer.code()), (400, json!("model_required")), "{headers:?}");
        rig.wait_for_kind(id, refused_to(1, None, 400));
    }
    let request = post_to(CHAT, "Mesh-Model: X\r\n", "{}").into_bytes();
    let not_text: Vec<_> = request.into_iter().map(|b| if b == b'X' { 0xFF } else { b }).collect();
    assert_eq!(members.ask(1, not_text).code(), "model_required");
    ask("", "{}");

    // Another one is, in the head or in the body.
    for (headers, body, told) in [
        (named("Qwen 9B"), "{}", "Qwen 9B"),
        (named("Qwen 9B"), r#"{"model":"Qwen3.5-2B-Q4_K_M"}"#, "Qwen 9B"),
    ] {
        let (answer, _) = ask(&headers, body);
        assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")), "{body}");
        let message = format!("The model '{told}' is not served here. Served: {MODEL}");
        assert_eq!(answer.json()["error"]["message"], json!(message));
        assert_eq!(answer.json()["error"]["available_models"], json!([MODEL]));
    }
    // Both may well be served here.
    rig.serving.set(vec![super::engine(1, engine.port, vec![loaded(MODEL), loaded("other")])]);
    for body in [r#"{"model":"gpt-4o"}"#, r#"{"model":"other"}"#] {
        let (answer, id) = ask(NAMED, body);
        assert_eq!((answer.status, answer.code()), (400, json!("model_mismatch")), "{body}");
        let message = "'model' and the header 'mesh-model' name two different models";
        assert_eq!(answer.json()["error"]["message"], message);
        assert_eq!(answer.json()["error"]["available_models"], Value::Null);
        let asked: Value = serde_json::from_str(body).unwrap();
        // One came before that was not counted.
        rig.wait_for_kind(id + 1, refused_to(1, asked["model"].as_str(), 400));
    }
    assert!(engine.got().is_empty());
    rig.serving.set(ready_on(engine.port));

    // Neither letter case nor space around a name matters.
    for (headers, body) in [
        (NAMED.to_string(), "{}"),
        (NAMED.to_string(), r#"{"model":null}"#),
        (NAMED.to_string(), r#"{"model":" "}"#),
        (named("qwen3.5-2b-q4_k_m"), r#"{"model":"QWEN3.5-2B-Q4_K_M"}"#),
        (named("  Qwen3.5-2B-Q4_K_M "), r#"{"model":" Qwen3.5-2B-Q4_K_M\n"}"#),
    ] {
        assert_eq!(ask(&headers, body).0.status, 200, "{headers} {body}");
    }
    assert_eq!(engine.bodies(), [(); 5].map(|()| named_in("{}")));
    rig.serving.set(serving(" MODÈLE-é", engine.port));
    engine.lists(&[(" MODÈLE-é", "loaded")]);
    assert_eq!(ask(&named("modèle-É"), "{}").0.status, 200);

    rig.serving.set(vec![]);
    let (answer, _) = ask(NAMED, "{}");
    assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")));
    assert_eq!(answer.json()["error"]["available_models"], json!([]));
}

#[test]
fn a_member_is_answered_by_the_engine_s_own_id_for_a_wide_name() {
    let engine = StandIn::whole();
    let its_id = "its/own-id";
    let model = Listed {
        id: its_id.into(),
        name: "gemma-3-27b".into(),
        loaded: Loaded::Yes,
        is_embedding: false,
    };
    engine.lists(&[(its_id, "loaded")]);
    let rig = Rig::with(vec![super::engine(1, engine.port, vec![model])], LIMITS);
    let members = rig.members();
    let body = json!({"model": "gemma3:27b", "messages": []}).to_string();
    let answer = members.ask(1, post_to(CHAT, "Mesh-Model: gemma3:27b\r\n", &body));
    assert_eq!(answer.status, 200);
    let got: Value = serde_json::from_str(&engine.bodies()[0]).unwrap();
    assert_eq!(got["model"], its_id);
}

#[test]
fn a_member_s_request_is_checked_again_at_its_turn() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut first = members.send(1, chat("{}"));
    engine.wait_for_requests(1);
    let mut second = members.send(1, chat("{}"));
    rig.wait_until_queued(2);
    rig.serving.set(serving("other", 1));
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    let answer = second.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")));
    assert_eq!(rig.end_of(2), (Outcome::Refused { status: 404 }, None));
}

#[test]
fn only_the_five_routes() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut requests: Vec<String> = [
        "/v1/embeddings",
        "/v1/models",
        "/peer/v2/status",
        "/v1/chat/completions/",
        "/v1/chat%2Fcompletions",
        "/v1/Completions",
        "/completion",
        "/",
    ]
    .map(|path| post_to(path, NAMED, "{}"))
    .into();
    for what in [
        "GET /v1/models",
        "GET /health",
        "GET /v1/chat/completions",
        "GET /peer/v1/status",
        "GET /peer/v2/status/",
        "GET /",
        "OPTIONS /v1/chat/completions",
        "DELETE /peer/v2/status",
    ] {
        requests.push(raw(what, NAMED));
    }
    // Its answer could not say how long it is, and so not that it is cut off.
    requests.push(GET_STATUS.replace("HTTP/1.1", "HTTP/1.0"));
    for request in requests {
        let (mut client, held) = members.client(1);
        client.send(&request);
        let answer = client.answer().unwrap();
        assert_eq!((answer.status, answer.code()), (404, json!("not_found")), "{request}");
        assert_eq!(answer.header("connection"), Some("close"));
        assert!(!answer.has_cors_headers() && answer.header("server").is_none(), "{answer:?}");
        assert_eq!(held.load(SeqCst), 0);
        client.assert_closed();
    }
    for path in wire::GENERATION_PATHS {
        // Who may call is settled by the stream: these headers mean nothing here.
        let foreign = format!("{NAMED}Origin: https://example.com\r\n");
        let request = post_to(path, &foreign, "{}").replace("localhost", "example.com");
        let answer = members.ask(1, request);
        assert_eq!(answer.status, 200);
        assert!(!answer.has_cors_headers(), "{answer:?}");
        assert_eq!(engine.got().last().unwrap().path, path);
    }
    rig.stop();
    let ids: std::collections::BTreeSet<_> = rig.seen.iter().map(|event| event.id).collect();
    assert_eq!(ids.len(), 4, "the others are no requests that count");
}

// The switch

#[test]
fn sharing_off() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut runs = members.send(1, chat("{}"));
    engine.wait_for_requests(1);
    let mut waits = members.send(2, chat("{}"));
    rig.wait_until_queued(2);
    let mut own = rig.send("{}");
    rig.wait_until_queued(3);

    rig.own.set(PeerStatus { sharing: false, ..own_status() });
    let assert_not_sharing = |answer: Answer| {
        assert_eq!((answer.status, answer.code()), (503, json!("not_sharing")));
        assert_eq!(answer.json()["error"]["type"], "service_unavailable");
    };
    // It is told while the one before it still runs.
    assert_not_sharing(waits.answer().unwrap());
    assert_eq!(rig.end_of(2), (Outcome::Refused { status: 503 }, None));
    assert!(!rig.kinds_of(2).contains(&EventKind::Started));
    assert_not_sharing(members.ask(2, chat("{}")));
    rig.wait_for_kind(4, refused_to(2, Some(MODEL), 503));
    // Nor is a member told anything else, whatever it asks.
    assert_not_sharing(members.ask(2, post_to(CHAT, "", "filler")));

    engine.release();
    assert_eq!(runs.answer().unwrap().body, WHOLE);
    assert_eq!(rig.end_of(1).0, Outcome::Done);
    engine.release();
    assert_eq!(own.answer().unwrap().body, WHOLE, "it is not for this machine's own");

    rig.own.set(own_status());
    engine.release();
    assert_eq!(members.ask(2, chat("{}")).status, 200);
}

/// The switch is turned while the body is on its way.
#[test]
fn sharing_off_before_the_body_is_there() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let members = rig.members();
    let (mut client, held) = members.client(1);
    let request = chat(r#"{"messages":[]}"#);
    let (first, rest) = request.split_at(request.len() - 5);
    client.send(first);
    wait_until("its head is there", || held.load(SeqCst) == 1);
    rig.own.set(PeerStatus { sharing: false, ..own_status() });
    client.send(rest);
    assert_eq!(client.answer().unwrap().code(), "not_sharing");
    assert!(engine.got().is_empty());
}

// Members that go away

#[test]
fn a_member_that_leaves_frees_the_engine() {
    // Before the engine has said anything, and in the middle of its answer. What follows the
    // request, and more of it than is ever read ahead, hides nothing.
    for has_begun in [false, true] {
        for more in [0, 600 * 1024] {
            leaves_and_frees_the_engine(has_begun, &"x".repeat(more));
        }
    }
}

fn leaves_and_frees_the_engine(has_begun: bool, more: &str) {
    let engine = StandIn::start(move |call| {
        if call.index == 0 {
            if has_begun {
                call.stream()?;
                call.piece(WORD)?;
            }
            call.hold()?;
        }
        call.json(200, WHOLE)
    });
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let send = || {
        let (stream, _) = members.open(1, 1024 * 1024);
        let mut client = Client(BufReader::new(Piped::new(stream)));
        client.send(chat("{}") + more);
        client
    };
    let mut runs = send();
    engine.wait_for_requests(1);
    if has_begun {
        runs.head().unwrap();
        assert_eq!(runs.piece().unwrap().as_deref(), Some(WORD));
    }
    let waits = send();
    rig.wait_until_queued(2);
    let mut next = members.send(2, chat("{}"));
    rig.wait_until_queued(3);
    let mut own = rig.send("{}");
    rig.wait_until_queued(4);

    let begun = Instant::now();
    drop(waits);
    assert_eq!(rig.end_of(2), (Outcome::Cancelled, None));
    drop(runs);
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
    // Else it was only given up on, like one that is there and has its answer.
    assert!(begun.elapsed() < LIMITS.drain, "after {:?}", begun.elapsed());
    assert_eq!(own.answer().unwrap().body, WHOLE);
    assert_eq!(next.answer().unwrap().body, WHOLE);
    assert_eq!(engine.got().len(), 3, "the one that left while waiting never got there");
}

/// A request that is followed by more bytes than anybody can read. It takes every answer.
struct Endless(io::Cursor<Vec<u8>>);

impl AsyncRead for Endless {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let room = buf.initialize_unfilled();
        let read = match Read::read(&mut self.0, room)? {
            0 => {
                room.fill(b'x');
                room.len()
            }
            read => read,
        };
        buf.advance(read);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Endless {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// All of the proxy runs on one thread.
#[test]
fn a_member_that_sends_without_end_does_not_keep_the_others_from_their_answers() {
    let engine = StandIn::held();
    let limits = Limits { drain: Duration::from_millis(200), one_member_streams: 1, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let send = |number, request: String| {
        let io = Box::new(Endless(io::Cursor::new(request.into())));
        let stream = PeerStream { peer: member(number), io, hold: Box::new(|| {}) };
        members.0.unbounded_send(stream).unwrap();
    };
    // Once while its answer is made, once after it.
    send(1, chat("{}"));
    assert!(is_served(rig.port));
    assert_eq!(rig.end_of(1).0, Outcome::Cancelled);
    send(2, raw("GET /", ""));
    assert!(is_served(rig.port));
    wait_until("the second is given up on", || members.is_served(2));
}

/// It would else have all of it read for as long as its answer takes.
#[test]
fn a_member_that_sends_more_than_1_mib_after_its_request_has_left() {
    const MIB: usize = 1024 * 1024;
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut client = members.send(1, chat("{}"));
    engine.wait_for_requests(1);
    client.send("x".repeat(MIB));
    engine.release();
    assert_eq!(client.answer().unwrap().body, WHOLE);

    let mut client = members.send(1, chat("{}"));
    engine.wait_for_requests(2);
    // Part of it can be in the pipe still, or with hyper.
    client.0.get_mut().write_all(&vec![b'x'; MIB + MIB / 4]).ok();
    client.assert_closed();
    engine.wait_until_abandoned(1);
    assert_eq!(rig.end_of(2), (Outcome::Cancelled, None));
}

#[test]
fn a_new_link_drops_the_streams_of_the_old_one() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let old = rig.members();
    let mut runs = old.send(1, chat("{}"));
    engine.wait_for_requests(1);
    let mut waits = old.send(1, chat("{}"));
    rig.wait_until_queued(2);
    let mut status = old.send(1, GET_STATUS);
    assert!(status.head().is_ok() && status.piece().is_ok());
    let mut own = rig.send("{}");
    rig.wait_until_queued(3);

    let new = rig.members();
    for client in [&mut runs, &mut waits, &mut status] {
        client.assert_closed();
    }
    engine.wait_until_abandoned(0);
    for id in [1, 2] {
        assert_eq!(rig.end_of(id), (Outcome::Cancelled, None));
    }
    // This machine's own is not touched, and gets the engine.
    engine.release();
    assert_eq!(own.answer().unwrap().status, 200);
    engine.release();
    assert_eq!(new.ask(1, chat("{}")).status, 200);

    // Without a link there is nobody to answer.
    let mut runs = new.send(1, chat("{}"));
    engine.wait_for_requests(4);
    rig.proxy.link(None);
    runs.assert_closed();
    engine.wait_until_abandoned(3);
    assert_eq!(rig.end_of(5), (Outcome::Cancelled, None));
    wait_until("nobody takes streams any more", || new.0.is_closed());
}

/// The node has ended by itself: what has been begun is not for this to end.
#[test]
fn an_answer_goes_on_when_no_more_streams_can_come() {
    let engine = StandIn::held();
    let rig = Rig::new(&engine);
    let members = rig.members();
    let mut client = members.send(1, chat("{}"));
    engine.wait_for_requests(1);
    drop(members);
    engine.release();
    assert_eq!(client.answer().unwrap().body, WHOLE);
}

// Limits

#[test]
fn a_member_s_body_is_at_most_16_mib() {
    let engine = StandIn::whole();
    let Limits { member_body, members_bodies, .. } = Limits::APP;
    let limits = Limits { member_body, members_bodies, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let longest = 16 * 1024 * 1024;
    // One that says how long it is need not be sent.
    let headers = format!("{NAMED}Content-Length: {}\r\n", longest + 1);
    let answer = members.ask(1, raw(&format!("POST {CHAT}"), &headers));
    assert_eq!((answer.status, answer.code()), (413, json!("request_too_large")));
    rig.wait_for_kind(1, refused_to(1, Some(MODEL), 413));
    assert_eq!(members.ask(1, chat(&stopping_at(longest))).status, 200);
    assert_eq!(engine.got()[0].body.len(), longest);

    // The limit of this machine's own is another.
    let limits = Limits { member_body: 10, ..LIMITS };
    let rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let body = "{         }";
    assert_eq!(members.ask(1, chat(body)).status, 413);
    let chunked = format!("{NAMED}Transfer-Encoding: chunked\r\n");
    let chunked = raw(&format!("POST {CHAT}"), &chunked) + "b\r\n" + body + "\r\n0\r\n\r\n";
    assert_eq!(members.ask(1, chunked).status, 413);
    assert_eq!(rig.ask(body).status, 200);
}

/// So that members who only send bodies cannot have this machine's own requests refused.
#[test]
fn members_bodies_leave_room_for_this_machine_s_own() {
    let engine = StandIn::held();
    let limits = Limits { bodies: 200, members_bodies: 100, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let filler = stopping_at;
    let mut runs = rig.send("{}");
    engine.wait_for_requests(1);
    let mut waiting = Vec::new();
    for id in 2..=3 {
        waiting.push(members.send(1, chat(&filler(50))));
        rig.wait_until_queued(id);
    }
    let answer = members.ask(2, chat("{}"));
    assert_eq!((answer.status, answer.code()), (503, json!("busy")));
    assert_eq!(answer.header("retry-after"), Some("5"));
    rig.wait_for_kind(4, refused_to(2, Some(MODEL), 503));
    let mut own = rig.send(&filler(100));
    rig.wait_until_queued(5);

    // One that leaves gives its share back.
    drop(waiting.pop());
    rig.end_of(3);
    waiting.push(members.send(2, chat(&filler(40))));
    // Not in the members' part, but in the whole: that is full.
    let answer = rig.ask(&filler(51));
    assert_eq!(answer.code(), "busy");
    (0..4).for_each(|_| engine.release());
    assert_eq!((runs.answer().unwrap().status, own.answer().unwrap().status), (200, 200));
    for client in &mut waiting {
        assert_eq!(client.answer().unwrap().status, 200);
    }
}

/// The owner of this machine waits behind it.
#[test]
fn a_member_that_takes_its_answer_a_little_at_a_time_loses_its_turn() {
    let engine = StandIn::start(|call| {
        if call.index > 0 {
            return call.json(200, WHOLE);
        }
        call.stream()?;
        let piece = format!("data: {{\"a\":\"{}\"}}\n\n", "x".repeat(64 * 1024));
        loop {
            call.piece(&piece)?;
        }
    });
    let limits = Limits { member_stall: Duration::from_millis(300), ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let (stream, _) = rig.members().open(1, 64);
    let mut client = Client(BufReader::with_capacity(1, Piped::new(stream)));
    client.send(chat("{}"));
    assert_eq!(client.head().unwrap().status, 200);
    let mut own = rig.send("{}");
    let reader = thread::spawn(move || {
        while client.0.read_exact(&mut [0]).is_ok() {
            thread::sleep(Duration::from_millis(20));
        }
    });
    assert_eq!(own.answer().unwrap().body, WHOLE);
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
    reader.join().unwrap();
}

/// While the engine thinks there is nothing that the member could take.
#[test]
fn a_member_that_reads_at_once_is_given_a_slow_answer_whole() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(20));
            call.piece(WORD)?;
        }
        call.piece(DONE)?;
        call.end()
    });
    let limit = Duration::from_millis(50);
    let limits = Limits { write_stall: limit, member_stall: limit, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let begun = Instant::now();
    assert_eq!(rig.members().ask(1, chat("{}")).body, WORD.repeat(30) + DONE);
    assert!(begun.elapsed() > 10 * limit);
    assert_eq!(rig.end_of(1).0, Outcome::Done);
}

#[test]
fn a_member_s_body_that_trickles_gives_its_share_back() {
    let engine = StandIn::whole();
    let time = Duration::from_millis(500);
    let limits = Limits { members_bodies: 1000, member_body_time: time, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let begun = Instant::now();
    let headers = format!("{NAMED}Content-Length: 1000\r\n");
    let mut client = members.send(1, raw(&format!("POST {CHAT}"), &headers) + &" ".repeat(300));
    let over = Arc::new(AtomicBool::new(false));
    let stop = over.clone();
    let sender = thread::spawn(move || {
        while !stop.load(SeqCst) {
            client.send(" ");
            thread::sleep(Duration::from_millis(20));
        }
        client
    });
    rig.wait_for_kind(1, refused_to(1, Some(MODEL), 400));
    assert!(begun.elapsed() >= time, "given up on too early");
    assert_eq!(members.ask(2, chat(&sized("a", 1000))).status, 200);
    over.store(true, SeqCst);
    let answer = sender.join().unwrap().answer().unwrap();
    assert_eq!((answer.status, answer.code()), (400, json!("incomplete_body")));
}

#[test]
fn members_wait_in_places_of_their_own() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut clients = vec![members.send(1, chat("{}"))];
    engine.wait_for_requests(1);
    for id in 2..=5 {
        clients.push(members.send(1, chat("{}")));
        rig.wait_until_queued(id);
    }
    let fifth = members.ask(1, chat("{}"));
    assert_eq!((fifth.status, fifth.code()), (429, json!("queue_full")));
    rig.wait_for_kind(6, refused_to(1, Some(MODEL), 429));
    let mut own = rig.send(r#"{"user":"own"}"#);
    rig.wait_until_queued(7);
    (0..6).for_each(|_| engine.release());
    assert_eq!(own.answer().unwrap().status, 200);
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
    assert_eq!(engine.bodies()[1], named_in(r#"{"user":"own"}"#));
}

#[test]
fn one_stream_too_many_is_dropped() {
    let rig = Rig::with(ready(), LIMITS);
    let members = rig.members();
    // Of one member: whether it has asked for something yet or not.
    let mut streams: Vec<_> = (0..4).map(|_| members.client(1).0).collect();
    for _ in 0..4 {
        let mut client = members.send(1, GET_STATUS);
        assert_eq!(client.head().unwrap().status, 200);
        streams.push(client);
    }
    members.client(1).0.assert_closed();
    streams.pop();
    wait_until("there is room again", || members.is_served(1));

    // Of all.
    wait_until("the last one is gone", || {
        let (mut client, _) = members.client(1);
        client.send(GET_STATUS);
        let is_served = client.head().is_ok();
        if is_served {
            streams.push(client);
        }
        is_served
    });
    for number in 2..=8 {
        for _ in 0..8 {
            let mut client = members.send(number, GET_STATUS);
            assert_eq!(client.head().unwrap().status, 200);
            streams.push(client);
        }
    }
    assert_eq!(streams.len(), 64);
    members.client(9).0.assert_closed();
    streams.swap_remove(20);
    wait_until("there is room for another member", || members.is_served(9));
}

#[test]
fn a_panic_gives_the_place_of_its_stream_back() {
    let engine = StandIn::whole();
    let limits = Limits { one_member_streams: 1, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    rig.panics.store(true, SeqCst);
    members.send(1, chat("{}")).assert_closed();
    assert_eq!(rig.end_of(1).0, Outcome::Cancelled);
    wait_until("there is room again", || members.is_served(1));
}

#[test]
fn a_stream_is_for_one_request() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let members = rig.members();
    let mut client = members.send(1, chat("{}").repeat(2));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.header("connection")), (200, Some("close")));
    client.assert_closed();
    assert_eq!(engine.got().len(), 1);
}

#[test]
fn a_stream_on_which_nothing_is_asked_is_given_up_on() {
    let limits = Limits { headers: Duration::from_millis(100), ..LIMITS };
    let rig = Rig::with(ready(), limits);
    rig.members().client(1).0.assert_closed();
}

// The status

/// A member that reads the statuses, on a clock that jumps to the next thing that happens.
struct Statuses {
    pieces: BodyDataStream,
    lines: StatusLines,
    begun: Clock,
    _sender: http1::SendRequest<Body>,
}

impl Statuses {
    async fn open(members: &Members) -> Self {
        let (stream, _) = members.open(1, 64);
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
        tokio::spawn(connection);
        let request = Request::get(wire::STATUS_PATH).body(Body::empty()).unwrap();
        let answer = sender.send_request(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.headers()["transfer-encoding"], "chunked");
        let pieces = Body::new(answer.into_body()).into_data_stream();
        Self { pieces, lines: StatusLines::default(), begun: Clock::now(), _sender: sender }
    }

    /// The next one, and the tenths of a second since the start.
    async fn next(&mut self) -> (u128, PeerStatus) {
        loop {
            let piece = self.pieces.next().await.expect("it stays open").unwrap();
            let mut statuses = self.lines.push(&piece).unwrap();
            assert!(statuses.len() <= 1);
            if let Some(status) = statuses.pop() {
                return ((self.begun.elapsed().as_millis() + 50) / 100, status);
            }
        }
    }
}

fn running(running: u32) -> PeerStatus {
    PeerStatus { running, ..own_status() }
}

/// Runs `test` beside a proxy's work for members, on a clock that jumps to the next thing that
/// happens.
fn on_a_paused_clock<T: Future>(limits: Limits, test: impl FnOnce(OwnStatus, Members) -> T) {
    let runtime =
        runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
    runtime.block_on(async {
        let own = OwnStatus::new(running(0));
        let app = App::new(wiring(ServingCell::default(), own.clone(), Arc::new(|_| {})), limits);
        let (members, link) = Members::new();
        tokio::spawn(answer(link.incoming, app));
        test(own, members).await;
    });
}

#[test]
fn the_status_stream() {
    on_a_paused_clock(LIMITS, |own, members| async move {
        let mut statuses = Statuses::open(&members).await;
        assert_eq!(statuses.next().await, (0, running(0)));
        // A change, long after the last line.
        sleep(Duration::from_secs(3)).await;
        own.set(running(1));
        assert_eq!(statuses.next().await, (30, running(1)));
        // Five in a tenth of a second.
        sleep(Duration::from_secs(2)).await;
        for number in 2..=6 {
            own.set(running(number));
            sleep(Duration::from_millis(20)).await;
        }
        // The first came at 5.0 s and is read now.
        assert_eq!(statuses.next().await, (51, running(2)));
        assert_eq!(statuses.next().await, (60, running(6)));
        // What is set again is no change.
        sleep(Duration::from_secs(5)).await;
        own.set(running(6));
        assert_eq!(statuses.next().await, (210, running(6)));
        assert_eq!(statuses.next().await, (360, running(6)));
    });
}

#[test]
fn a_status_tells_no_model_when_not_sharing_and_none_that_cannot_be_named() {
    on_a_paused_clock(LIMITS, |own, members| async move {
        let mut statuses = Statuses::open(&members).await;
        statuses.next().await;
        own.set(PeerStatus { sharing: false, ..own_status() });
        let not_sharing = PeerStatus { sharing: false, models: vec![], ..own_status() };
        assert_eq!(statuses.next().await.1, not_sharing);
        let long = idle(&"m".repeat(wire::MAX_MODEL_NAME + 1));
        own.set(PeerStatus { models: vec![long, idle(MODEL)], ..own_status() });
        assert_eq!(statuses.next().await.1, own_status());
    });
}

#[test]
fn a_member_that_reads_no_status_has_one_waiting_at_most() {
    let long = Duration::from_secs(1000);
    let limits = Limits { write_stall: long, member_stall: long, ..LIMITS };
    on_a_paused_clock(limits, |own, members| async move {
        // Less than a line fits into it.
        let (mut stream, _) = members.open(1, 64);
        stream.write_all(GET_STATUS.as_bytes()).await.unwrap();
        for number in 1..=200 {
            sleep(Duration::from_millis(100)).await;
            own.set(running(number));
        }
        let mut read = vec![0; 64 * 1024];
        let mut length = 0;
        let silence = Duration::from_secs(5);
        while let Ok(more) = timeout(silence, stream.read(&mut read[length..])).await {
            let more = more.unwrap();
            assert!(more > 0, "it stays open");
            length += more;
        }
        let text = String::from_utf8(read[..length].to_vec()).unwrap();
        let running: Vec<_> = text
            .split("],\"running\":") // the machine's, which is behind its models
            .skip(1)
            .map(|rest| rest.split(',').next().unwrap())
            .collect();
        assert_eq!(running, ["0", "200"]);
    });
}

#[test]
fn a_member_that_reads_no_status_is_given_up_on() {
    let Limits { write_stall, member_stall, .. } = Limits::APP;
    let limits = Limits { write_stall, member_stall, one_member_streams: 1, ..LIMITS };
    on_a_paused_clock(limits, |own, members| async move {
        let begun = Clock::now();
        let (mut stream, _) = members.open(1, 64);
        stream.write_all(GET_STATUS.as_bytes()).await.unwrap();
        while begun.elapsed() < Duration::from_secs(29) {
            sleep(Duration::from_millis(500)).await;
            own.set(running(begun.elapsed().as_secs() as u32));
        }
        let (mut early, _) = members.open(1, 64);
        assert_eq!(early.read(&mut [0; 8]).await.unwrap(), 0, "the place is still taken");
        sleep(Duration::from_secs(2)).await;
        // What is in the pipe is all that comes.
        let mut read = Vec::new();
        stream.read_to_end(&mut read).await.unwrap();
        assert_eq!(read.len(), 64);
        Statuses::open(&members).await.next().await;
    });
}

// The real network

/// A stand-in for what the app will be made of, only to show that it fits: a stream between
/// machines can be answered on, and held from wherever it is by then.
#[allow(dead_code)]
fn what_the_network_has_fits(
    streams: mesh_net::Streams,
    incoming: mesh_net::Incoming,
) -> PeersLink {
    struct Node(mesh_net::Streams);

    impl Peers for Node {
        fn open(
            &self,
            peer: PeerId,
            direct: bool,
        ) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>> {
            let streams = self.0.clone();
            let need = if direct { mesh_net::Need::Direct } else { mesh_net::Need::Any };
            async move {
                let stream = streams.open(peer, need).await.map_err(|_| NotReached)?;
                Ok(Box::new(stream) as Box<dyn Io>)
            }
            .boxed()
        }
    }

    let incoming = stream::unfold(incoming, |mut incoming| async {
        let stream = incoming.next().await?;
        let (peer, holder) = (stream.peer(), stream.holder());
        let hold = Box::new(move || holder.hold());
        Some((PeerStream { peer, io: Box::new(stream), hold }, incoming))
    });
    PeersLink { peers: Arc::new(Node(streams)), incoming: incoming.boxed() }
}
