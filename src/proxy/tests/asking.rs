//! Requests of this machine's own that a member answers, and the statuses that say which one can.
//! The members are at the other end of pipes.

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use futures::FutureExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::BoxFuture;
use hyper::service::Service;
use hyper_util::service::TowerToHyperService;
use mesh_net::{PeerId, wire};
use tokio::sync::watch;
use tokio::time::{Instant as Clock, sleep, sleep_until};

use super::members::{CHAT, Members, member};
use super::*;
use crate::proxy::server::{App, router};
use crate::proxy::statuses::{Link, keep};

pub const NINE: &str = "Qwen 9B é";
pub const STREAM_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                           Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
const STATUS_HEAD: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";

pub fn direct(number: u8) -> Member {
    Member { peer: member(number), direct: true, rtt: None }
}

fn relayed(number: u8) -> Member {
    Member { direct: false, ..direct(number) }
}

pub fn has(model: &str) -> PeerStatus {
    PeerStatus { models: vec![idle(model)], ..own_status() }
}

/// What a member says that has so many requests with the engine of its one model.
pub fn busy_with(running: u32, waiting: u32) -> PeerStatus {
    let models = vec![PeerModel { running, waiting, ..idle(NINE) }];
    PeerStatus { models, running, waiting, ..own_status() }
}

pub fn chunk(bytes: impl AsRef<[u8]>) -> Vec<u8> {
    let bytes = bytes.as_ref();
    [format!("{:x}\r\n", bytes.len()).as_bytes(), bytes, b"\r\n"].concat()
}

/// A whole answer with a length.
pub fn whole(status: u16, headers: &str, body: &str) -> String {
    let length = body.len();
    format!("HTTP/1.1 {status} Status\r\n{headers}Content-Length: {length}\r\n\r\n{body}")
}

/// A stream that the proxy has opened: the member's end of it.
pub struct Opening {
    pub peer: PeerId,
    pub direct: bool,
    pub stream: DuplexStream,
}

/// Opens pipes in place of streams, and hands over the other ends.
struct Pipes {
    openings: UnboundedSender<Opening>,
    gate: Gate,
    capacity: usize,
}

/// What becomes of the streams for requests. Clones share it.
#[derive(Clone)]
pub struct Gate {
    /// How many of the next ones cannot be opened.
    pub unreached: Arc<AtomicUsize>,
    /// Whether opening one goes on until this changes.
    pub held: watch::Sender<bool>,
}

impl Default for Gate {
    fn default() -> Self {
        Self { unreached: Arc::default(), held: watch::Sender::new(false) }
    }
}

impl Gate {
    async fn is_passed(self) -> bool {
        let _ = self.held.subscribe().wait_for(|held| !held).await;
        self.unreached.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_err()
    }
}

impl Peers for Pipes {
    fn open(
        &self,
        peer: PeerId,
        direct: bool,
    ) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>> {
        let (here, stream) = duplex(self.capacity);
        self.openings.unbounded_send(Opening { peer, direct, stream }).ok();
        // One piece at a time, as the streams between machines take it.
        let opened = Box::new(Plain::new(here)) as Box<dyn Io>;
        let gate = self.gate.clone();
        async move {
            if !direct || gate.is_passed().await { Ok(opened) } else { Err(NotReached) }
        }
        .boxed()
    }
}

// On the proxy's own thread

/// The members, as the test plays them.
pub struct Far {
    openings: UnboundedReceiver<Opening>,
    /// The status stream of each that has one.
    statuses: HashMap<PeerId, Client<Piped>>,
    /// Streams for requests that the test has yet to look at.
    asked: Vec<(PeerId, Client<Piped>)>,
    pub gate: Gate,
    pub members: Members,
}

/// A request as a member got it.
pub struct Heard {
    pub peer: PeerId,
    line: String,
    headers: Vec<(String, String)>,
    pub body: String,
    client: Client<Piped>,
}

impl Heard {
    /// Reads the request on a stream to `peer`.
    pub fn of(peer: PeerId, mut client: Client<Piped>) -> Self {
        let (line, headers) = head_of_request(&mut client);
        let length = headers.iter().find(|(name, _)| name == "content-length").unwrap();
        let mut body = vec![0; length.1.parse().unwrap()];
        client.0.read_exact(&mut body).unwrap();
        Self { peer, line, headers, body: String::from_utf8(body).unwrap(), client }
    }

    fn is_from(&self, number: u8) -> bool {
        self.peer == member(number)
    }

    fn named(&self) -> &str {
        let mut named = self.headers.iter().filter(|(name, _)| name == wire::MODEL_HEADER);
        let (Some((_, model)), None) = (named.next(), named.next()) else { panic!("one model") };
        model
    }

    pub fn answer(&mut self, raw: impl AsRef<[u8]>) {
        self.client.send(raw);
    }

    pub fn answer_whole(mut self) {
        self.answer(whole(200, "Content-Type: application/json\r\n", WHOLE));
    }
}

impl Far {
    /// Links `rig` to these members, which all have the model that is named beside them.
    pub fn new(rig: &Rig, with: &[(u8, &str)]) -> Self {
        let mut far = Self::linked(rig);
        rig.members.set(with.iter().map(|(number, _)| direct(*number)).collect());
        for (number, model) in with {
            far.tell(rig, *number, has(model));
        }
        far
    }

    /// Links `rig` to whichever members it has, in place of those it was linked to before.
    fn linked(rig: &Rig) -> Self {
        let (sender, openings) = unbounded();
        let gate = Gate::default();
        let pipes = Pipes { openings: sender, gate: gate.clone(), capacity: 64 * 1024 };
        let (members, link) = Members::with(Arc::new(pipes));
        rig.proxy.link(Some(link));
        let (statuses, asked) = (HashMap::new(), Vec::new());
        Self { openings, statuses, asked, gate, members }
    }

    /// Takes in the streams that have been opened.
    fn look(&mut self) {
        while let Ok(Opening { peer, direct, stream }) = self.openings.try_recv() {
            let mut client = Client(BufReader::new(Piped::new(stream)));
            if direct {
                self.asked.push((peer, client));
                continue;
            }
            let (line, headers) = head_of_request(&mut client);
            assert_eq!(line, "GET /peer/v2/status HTTP/1.1");
            assert_eq!(headers, [], "it tells nothing of the one who asks");
            client.send(STATUS_HEAD);
            self.statuses.insert(peer, client);
        }
    }

    /// The status stream of a member, once it has been opened.
    fn begin(&mut self, number: u8) -> &mut Client<Piped> {
        let peer = member(number);
        wait_until("its status is asked for", || {
            self.look();
            self.statuses.contains_key(&peer)
        });
        self.statuses.get_mut(&peer).unwrap()
    }

    /// Has a member send a status, and waits until it has been taken in.
    pub fn tell(&mut self, rig: &Rig, number: u8, status: PeerStatus) {
        let peer = member(number);
        self.begin(number).send(chunk(status.to_line()));
        loop {
            let news = rig.news.recv_timeout(PATIENCE).expect("news of the status");
            if matches!(&news, PeerNews::Status { peer: p, status: s, .. } if *p == peer && *s == status)
            {
                return;
            }
        }
    }

    /// The next stream for a request, whose request is left to be read.
    pub fn next(&mut self) -> (PeerId, Client<Piped>) {
        wait_until("a member is asked", || {
            self.look();
            !self.asked.is_empty()
        });
        self.asked.remove(0)
    }

    pub fn hear(&mut self) -> Heard {
        let (peer, client) = self.next();
        Heard::of(peer, client)
    }

    pub fn assert_nobody_is_asked(&mut self) {
        self.look();
        assert!(self.asked.is_empty(), "{:?} is asked", self.asked[0].0);
    }
}

/// The first line of a request, and its headers with their names in small letters.
fn head_of_request(client: &mut Client<Piped>) -> (String, Vec<(String, String)>) {
    let first = client.line().unwrap();
    let mut headers = Vec::new();
    loop {
        let line = client.line().unwrap();
        let Some((name, value)) = line.split_once(':') else { return (first, headers) };
        headers.push((name.to_lowercase(), value.trim().to_string()));
    }
}

pub fn named(model: &str) -> String {
    json!({"model": model}).to_string()
}

pub fn queued_for(number: u8, model: &str) -> EventKind {
    let server = Server::Member(member(number));
    EventKind::Queued { model: model.into(), asker: Asker::You, server }
}

pub fn listed(port: u16) -> Vec<String> {
    let list = request(port, local("GET /v1/models")).json();
    let models = list["data"].as_array().unwrap().iter();
    models.map(|model| model["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn the_member_s_answer_is_passed_on() {
    let mut rig = Rig::with(ready(), LIMITS);
    let mut far = Far::new(&rig, &[(1, "Qwen 4B"), (2, NINE)]);
    assert_eq!(listed(rig.port), [MODEL, "Qwen 4B", NINE]);
    let body = "{ \"zeta\":1.50,\"model\" : \"qwen 9b É\",\n\"messages\":[ {\"content\":\"f\\u0069ller\"} ] }";
    let mut client = Client::connect(rig.port);
    let others = "Authorization: Bearer filler\r\nAccept: text/event-stream\r\nCookie: a=b\r\n\
                  Origin: http://localhost:3000\r\nMesh-Model: other\r\nUser-Agent: filler\r\n";
    client.send(post_to(&format!("{CHAT}?key=filler"), others, body));

    let mut heard = far.hear();
    assert!(heard.is_from(2));
    assert_eq!(heard.line, format!("POST {CHAT} HTTP/1.1"));
    // The member is asked by its own name in the body too, not by the client's spelling.
    let passed = body.replace("qwen 9b É", NINE);
    assert_eq!(heard.body, passed);
    assert_eq!(heard.named(), NINE);
    let mut headers = heard.headers.clone();
    headers.retain(|(name, _)| name != wire::MODEL_HEADER);
    headers.sort();
    let expected = [
        ("accept", "text/event-stream"),
        ("content-length", &*passed.len().to_string()),
        ("content-type", "application/json"),
    ];
    assert_eq!(headers, expected.map(|(name, value)| (name.to_string(), value.to_string())));
    rig.wait_for_kind(1, queued_for(2, NINE));
    rig.wait_for_kind(1, EventKind::Reached);
    assert_eq!(rig.kinds_of(1).len(), 2, "it has yet to begin its answer");

    let its_head = STREAM_HEAD.replace(
        "Connection: close\r\n",
        "Connection: close\r\nRetry-After: 7\r\nServer: filler\r\nSet-Cookie: a=b\r\nX-Filler: a\r\n\
         Access-Control-Allow-Origin: *\r\nLocation: https://example.com\r\n\
         Retry-After: 8\r\nContent-Type: text/html\r\n",
    );
    heard.answer([its_head.as_bytes(), &chunk(ROLE)].concat());
    let head = client.head().unwrap();
    rig.wait_for_kind(1, EventKind::Started);
    assert_eq!(head.status, 200);
    let mut names: Vec<_> = head.headers.iter().map(|(n, _)| n.to_lowercase()).collect();
    names.sort();
    // The last four are the endpoint's own.
    let from_there = ["content-type", "retry-after"]; // the first of each
    let own = ["access-control-allow-origin", "date", "transfer-encoding", "vary"];
    let mut wanted = [&from_there[..], &own].concat();
    wanted.sort();
    assert_eq!(names, wanted);
    assert_eq!(head.header("content-type"), Some("text/event-stream"));
    assert_eq!(head.header("retry-after"), Some("7"));
    assert_eq!(head.header("access-control-allow-origin"), Some("http://localhost:3000"));
    assert_eq!(client.piece().unwrap().as_deref(), Some(ROLE));
    // Each has been read before the member sends the next.
    for piece in [WORD, LAST, DONE] {
        heard.answer(chunk(piece));
        assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
    }
    // At the member's end that would read as having left.
    let open = runtime().block_on(async {
        let stream = &mut heard.client.0.get_mut().stream;
        timeout(Duration::from_millis(50), stream.read(&mut [0])).await
    });
    assert!(open.is_err(), "the sending half is closed: {open:?}");
    heard.answer("0\r\n\r\n");
    assert_eq!(client.piece().unwrap(), None);
    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);

    // One that is not streamed, on the same connection of the client.
    client.send(post_to("/v1/messages", "", &named("Qwen 4B")));
    let heard = far.hear();
    assert!(heard.is_from(1));
    assert_eq!(heard.line, "POST /v1/messages HTTP/1.1");
    heard.answer_whole();
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
    assert_eq!(answer.header("content-length"), Some(&*WHOLE.len().to_string()));
    let (outcome, figures) = rig.end_of(2);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
}

#[test]
fn other_paths_stay_here() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    for path in [
        "/v1/embeddings",
        "/v1/models",
        "/v1/chat/completions//",
        "/v1/chat%2Fcompletions",
        "/v1/Chat/completions/batch",
    ] {
        let answer = request(rig.port, post_to(path, "", &named(NINE)));
        assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")), "{path}");
        // Nobody would answer with that one there.
        assert_eq!(answer.json()["error"]["available_models"], json!([MODEL]));
    }
    rig.serving.set(vec![]);
    let answer = request(rig.port, post_to("/v1/embeddings", "", &named(NINE)));
    assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
    far.assert_nobody_is_asked();
    rig.stop();
    assert!(engine.got().is_empty());
}

/// Members answer on the one spelling only. An engine here gets what the program wrote.
#[test]
fn a_generation_path_in_another_spelling_goes_to_a_member_in_the_known_one() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let mut far = Far::new(&rig, &[(1, NINE), (2, NINE)]);
    let page = "Origin: http://localhost:3000\r\n";
    let mut first = [0; 2];
    for number in 0..12 {
        let messages = json!([{"role": "user", "content": format!("filler {number}")}]);
        let body = json!({"model": NINE, "messages": messages}).to_string();
        let mut asked = Vec::new();
        for (path, headers) in [
            ("/v1/Chat/Completions/?beta=true", ""),
            ("/v1/chat/completions/", page),
            (CHAT, ""),
        ] {
            let mut client = Client::connect(rig.port);
            client.send(post_to(path, headers, &body));
            let heard = far.hear();
            assert_eq!(heard.line, format!("POST {CHAT} HTTP/1.1"), "for {path}");
            assert_eq!((heard.named(), &heard.body), (NINE, &body));
            asked.push(heard.peer);
            heard.answer_whole();
            assert_eq!(client.answer().unwrap().status, 200);
        }
        // It is one conversation, however the path is written.
        assert!(asked.iter().all(|peer| *peer == asked[0]), "{number}: {asked:?}");
        first[usize::from(asked[0] == member(1))] += 1;
    }
    assert!(first.iter().all(|count| *count > 0), "{first:?}");
    let written = "/v1/Messages/?a=b";
    assert_eq!(request(rig.port, post_to(written, "", &named(MODEL))).status, 200);
    assert_eq!(engine.got()[0].path, written);
    far.assert_nobody_is_asked();
    rig.stop();
}

#[test]
fn who_answers_is_as_the_table_says() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let mut far = Far::new(&rig, &[(1, "Qwen 4B"), (2, NINE), (3, MODEL)]);
    // What is ready here is answered here, spaces around its name or not.
    for body in ["{}".to_string(), named(MODEL), named(&format!(" {} ", MODEL.to_lowercase()))] {
        assert_eq!(rig.ask(&body).status, 200, "{body}");
    }
    assert_eq!(engine.got().len(), 3);
    let answer = rig.ask(&named("gpt-4o"));
    assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")));
    let served = json!([MODEL, "Qwen 4B", NINE]);
    assert_eq!(answer.json()["error"]["available_models"], served);
    rig.wait_for_kind(4, refused(Some("gpt-4o"), 404));

    rig.serving.set(vec![]);
    let answer = rig.ask("{}");
    assert_eq!((answer.status, answer.code()), (400, json!("model_required")));
    assert_eq!(answer.json()["error"]["available_models"], json!(["Qwen 4B", NINE, MODEL]));
    rig.wait_for_kind(5, refused(None, 400));

    // The only one there is needs no name, and is told which it is.
    rig.members.set(vec![direct(2)]);
    let mut client = rig.send(r#"{"model":null}"#);
    let heard = far.hear();
    assert_eq!((heard.named(), heard.body.as_str()), (NINE, r#"{"model":null}"#));
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    rig.members.set(Vec::new());
    for body in ["{}".to_string(), named(NINE)] {
        let answer = rig.ask(&body);
        assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")), "{body}");
    }
    far.assert_nobody_is_asked();
}

#[test]
fn two_requests_in_a_row_go_to_two_idle_members() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE), (2, NINE)]);
    let mut clients = Vec::new();
    let mut ask = |rig: &Rig, far: &mut Far| {
        clients.push(rig.send("{}"));
        far.hear()
    };
    let first = ask(&rig, &mut far);
    let second = ask(&rig, &mut far);
    assert!(first.is_from(1) && second.is_from(2));
    // One that has ended keeps nobody busy.
    second.answer_whole();
    rig.end_of(2);
    let third = ask(&rig, &mut far);
    assert!(third.is_from(2));
    // The status says it all, that request included: it is not counted beside it, and its end
    // takes nothing off.
    far.tell(&rig, 1, has(NINE));
    let fourth = ask(&rig, &mut far);
    assert!(fourth.is_from(1));
    first.answer_whole();
    rig.end_of(1);
    let fifth = ask(&rig, &mut far);
    assert!(fifth.is_from(1), "both have one, and it has the smaller id");
    let sixth = ask(&rig, &mut far);
    assert!(sixth.is_from(2));
    for heard in [third, fourth, fifth, sixth] {
        heard.answer_whole();
    }
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
}

#[test]
fn a_member_that_fails_is_asked_once() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let assert_unreachable = |answer: Answer| {
        assert_eq!((answer.status, answer.code()), (502, json!("peer_unreachable")));
        assert_eq!(answer.json()["error"]["type"], "server_error");
    };
    // It is still the only one that has the model, so the next request goes there again.
    far.gate.unreached.store(2, SeqCst);
    for id in [1, 2] {
        assert_unreachable(rig.ask("{}"));
        assert_eq!(rig.end_of(id), (Outcome::Failed { status: 502 }, None));
        assert!(!rig.kinds_of(id).contains(&EventKind::Started));
        assert_eq!(far.next().0, member(1));
        far.assert_nobody_is_asked();
    }

    // It ends before there is a head, or with one that is none, or says that something else than
    // HTTP is to follow.
    for (id, sent) in [
        (3, ""),
        (4, "HTTP/1.1 20"),
        (5, "filler\r\n\r\n"),
        (6, "HTTP/1.1 101 Switching\r\nConnection: upgrade\r\nUpgrade: filler\r\n\r\n"),
    ] {
        let mut client = rig.send("{}");
        let mut heard = far.hear();
        assert!(heard.is_from(1));
        heard.answer(sent);
        drop(heard);
        assert_unreachable(client.answer().unwrap());
        assert_eq!(rig.end_of(id), (Outcome::Failed { status: 502 }, None), "{sent:?}");
        far.assert_nobody_is_asked();
    }
}

#[test]
fn the_refusal_of_the_only_member_is_passed_on() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let mut client = rig.send("{}");
    let headers = "Retry-After: 5\r\nContent-Type: application/json\r\n";
    // What comes before the answer itself is not for the client.
    let hints = "HTTP/1.1 103 Early Hints\r\nLink: filler\r\n\r\n";
    far.hear().answer(hints.to_string() + &whole(503, headers, ERROR));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (503, ERROR));
    assert_eq!(answer.header("retry-after"), Some("5"));
    assert_eq!(rig.end_of(1), (Outcome::Failed { status: 503 }, None));
    assert!(rig.kinds_of(1).contains(&EventKind::Started));
    far.assert_nobody_is_asked();

    // One that is given at the head of the request, whose body it never reads.
    let mut client = rig.send(&sized("a", 500 * 1024));
    let (_, mut there) = far.next();
    head_of_request(&mut there);
    there.send(whole(503, headers, ERROR));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (503, ERROR));
}

#[test]
fn a_member_s_answer_that_breaks_off_is_cut_off() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let mut client = rig.send("{}");
    let mut heard = far.hear();
    heard.answer(STREAM_HEAD);
    heard.answer(chunk(WORD));
    client.head().unwrap();
    assert_eq!(client.piece().unwrap().as_deref(), Some(WORD));
    drop(heard);
    client.assert_closed();
    assert_eq!(rig.end_of(1).0, Outcome::CutOff);
}

#[test]
fn the_client_leaves() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE), (2, NINE)]);
    // While the stream for its request is still being opened
    far.gate.held.send_replace(true);
    let client = rig.send("{}");
    let (peer, mut there) = far.next();
    assert_eq!(peer, member(1));
    drop(client);
    there.assert_closed();
    assert_eq!(rig.end_of(1).0, Outcome::Cancelled);
    far.gate.held.send_replace(false);
    // Each time the member is busy no longer, so the next one goes there again.
    for (id, has_begun) in [(2, false), (3, true), (4, false)] {
        let mut client = rig.send("{}");
        let mut heard = far.hear();
        assert!(heard.is_from(1), "{id}");
        if has_begun {
            heard.answer(STREAM_HEAD);
            heard.answer(chunk(WORD));
            client.head().unwrap();
        }
        let begun = Instant::now();
        drop(client);
        heard.client.assert_closed();
        assert!(begun.elapsed() < Duration::from_secs(1), "after {:?}", begun.elapsed());
        assert_eq!(rig.end_of(id).0, Outcome::Cancelled);
    }
}

#[test]
fn remote_requests_take_no_turn_here() {
    let engine = StandIn::held();
    let limits = Limits { waiting: 0, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let mut own = rig.send("{}");
    engine.wait_for_requests(1);
    // There is no place left to wait here.
    assert_eq!(rig.ask("{}").status, 429);
    let mut client = rig.send(&named(NINE));
    far.hear().answer_whole();
    assert_eq!(client.answer().unwrap().body, WHOLE);
    assert_eq!(rig.end_of(3).0, Outcome::Done);
    engine.release();
    assert_eq!(own.answer().unwrap().status, 200);
}

/// Each asks for the model of the other, and neither can answer before it is answered.
#[test]
fn two_that_ask_each_other_at_once_are_both_answered() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let mut client = rig.send(&named(NINE));
    let heard = far.hear();
    let model = format!("Mesh-Model: {MODEL}\r\n");
    let mut theirs = far.members.send(1, post_to(CHAT, &model, "{}"));
    engine.wait_for_requests(1);
    engine.release();
    assert_eq!(theirs.answer().unwrap().body, WHOLE);
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().body, WHOLE);
    assert_eq!((rig.end_of(1).0, rig.end_of(2).0), (Outcome::Done, Outcome::Done));
}

#[test]
fn a_member_with_another_model_now() {
    let rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let mut client = rig.send(&named(NINE));
    far.hear().answer(whole(404, "Content-Type: application/json\r\n", ERROR));
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.body.as_str()), (404, ERROR));
    far.tell(&rig, 1, has("Qwen 4B"));
    let answer = rig.ask(&named(NINE));
    assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")));
    assert_eq!(answer.json()["error"]["available_models"], json!(["Qwen 4B"]));
    far.assert_nobody_is_asked();
}

#[test]
fn a_body_over_16_mib_is_not_for_a_member() {
    let limits = Limits { body: Limits::APP.body, ..LIMITS };
    let mut rig = Rig::with(vec![], limits);
    let mut far = Far::new(&rig, &[(1, NINE)]);
    let longest = 16 * 1024 * 1024;
    let answer = rig.ask(&sized("a", longest + 1));
    assert_eq!((answer.status, answer.code()), (413, json!("request_too_large")));
    rig.wait_for_kind(1, refused(Some(NINE), 413));
    far.assert_nobody_is_asked();
    let mut client = rig.send(&sized("a", longest));
    let heard = far.hear();
    assert_eq!(heard.body.len(), longest);
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
}

#[test]
fn a_member_gets_its_own_name_in_the_header_and_body_for_a_wide_name() {
    let rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, "gemma-3-27b-Q4_K_M")]);
    let body = json!({"model": "gemma3:27b", "messages": []}).to_string();
    let mut client = rig.send(&body);
    let heard = far.hear();
    assert_eq!(heard.named(), "gemma-3-27b-Q4_K_M");
    assert_eq!(
        serde_json::from_str::<Value>(&heard.body).unwrap()["model"],
        "gemma-3-27b-Q4_K_M"
    );
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
}

#[test]
fn a_wide_name_loads_nothing_here_while_a_member_has_it_ready() {
    // The member calls it just as the engine here does, and the client in another way.
    const FILE: &str = "gemma-3-27b-Q4_K_M";
    let engine = StandIn::whole();
    let model = Listed {
        id: FILE.into(),
        name: FILE.into(),
        loaded: Loaded::No,
        is_embedding: false,
    };
    let rig = Rig::with(vec![super::engine(1, engine.port, vec![model])], LIMITS);
    let mut far = Far::new(&rig, &[(1, FILE)]);
    let mut client = rig.send(&named("gemma-3-27b"));
    let heard = far.hear();
    assert_eq!(heard.named(), FILE);
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    assert!(engine.bodies().is_empty(), "the engine here is not asked");
}

#[test]
fn a_member_s_model_name_is_cut_in_events_and_sent_whole() {
    let mut rig = Rig::with(vec![], LIMITS);
    let long = "é".repeat(wire::MAX_MODEL_NAME);
    let mut far = Far::new(&rig, &[(1, &long)]);
    let mut client = rig.send("{}");
    let heard = far.hear();
    assert_eq!(heard.named(), long);
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    rig.wait_for_kind(1, queued_for(1, &"é".repeat(80)));
}

/// What a member that left, or a link that is gone, was asked before is still answered.
#[test]
fn a_request_under_way_goes_on_when_its_member_leaves() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, NINE), (2, "Qwen 4B")]);
    let mut clients = [rig.send(&named(NINE)), rig.send(&named("Qwen 4B"))];
    let heard = [far.hear(), far.hear()];
    rig.members.set(vec![direct(2)]);
    far.statuses.get_mut(&member(1)).unwrap().assert_closed();
    let silent = |number| PeerNews::Silent { peer: member(number) };
    assert_eq!(rig.news.recv_timeout(PATIENCE), Ok(silent(1)));
    assert_eq!(listed(rig.port), ["Qwen 4B"]);
    rig.proxy.link(None);
    far.statuses.get_mut(&member(2)).unwrap().assert_closed();
    assert_eq!(rig.news.recv_timeout(PATIENCE), Ok(silent(2)));
    assert!(listed(rig.port).is_empty());
    // As it was before there were members.
    let answer = rig.ask(&named(NINE));
    assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
    heard.into_iter().for_each(Heard::answer_whole);
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
    assert_eq!((rig.end_of(1).0, rig.end_of(2).0), (Outcome::Done, Outcome::Done));
    assert_eq!(rig.news.try_iter().count(), 0);
}

#[test]
fn of_a_new_link_nothing_is_heard_before_the_end_of_the_old_one() {
    let rig = Rig::with(vec![], LIMITS);
    let mut old = Far::new(&rig, &[(1, NINE), (2, NINE)]);
    let mut new = Far::linked(&rig);
    // The first thing that happens on it is that a status is asked for.
    new.begin(1);
    let mut silent = [rig.news.try_recv(), rig.news.try_recv()].map(|news| match news {
        Ok(PeerNews::Silent { peer }) => peer,
        other => panic!("{other:?}"),
    });
    silent.sort();
    assert_eq!(silent, [member(1), member(2)]);
    old.begin(1).assert_closed();
    // What was said on the old one is of no more use.
    assert!(listed(rig.port).is_empty());
    new.begin(1).send(chunk(has("Qwen 4B").to_line()));
    let news = rig.news.recv_timeout(PATIENCE);
    assert!(matches!(&news, Ok(PeerNews::Status { peer, .. }) if *peer == member(1)), "{news:?}");
    assert_eq!(listed(rig.port), ["Qwen 4B"]);
    assert_eq!(rig.news.try_iter().count(), 0);
}

/// Once it is asked something it says the same for ever, and never has to be waited for.
struct Flood {
    says: &'static [u8],
    /// How far it has got with that.
    at: usize,
    is_asked: bool,
}

impl AsyncRead for Flood {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.is_asked {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        while buf.remaining() > 0 {
            let count = buf.remaining().min(self.says.len() - self.at);
            buf.put_slice(&self.says[self.at..self.at + count]);
            self.at = (self.at + count) % self.says.len();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Flood {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.is_asked = true;
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct Floods;

impl Peers for Floods {
    fn open(&self, _: PeerId, _: bool) -> BoxFuture<'static, Result<Box<dyn Io>, NotReached>> {
        let says = b"HTTP/1.1 103 Early Hints\r\nLink: filler\r\n\r\n";
        async { Ok(Box::new(Flood { says, at: 0, is_asked: false }) as Box<dyn Io>) }.boxed()
    }
}

/// Left out of the fast tests, for they take seconds each.
mod slow {
    use super::*;

    /// All of the proxy runs on one thread.
    #[test]
    fn a_member_that_answers_without_end_does_not_keep_the_others_from_their_answers() {
        let rig = Rig::with(ready(), LIMITS);
        let (_members, link) = Members::with(Arc::new(Floods));
        rig.members.set(vec![direct(1)]);
        rig.proxy.link(Some(link));
        for _ in 0..5 {
            assert!(is_served(rig.port));
        }
        rig.proxy.link(None);
        assert!(is_served(rig.port));
    }
}

// On a clock that jumps to the next thing that happens

/// The proxy's work without its thread, and the members' ends.
pub struct Calm {
    pub app: App,
    pub openings: UnboundedReceiver<Opening>,
    pub gate: Gate,
    pub events: Arc<Mutex<Vec<Event>>>,
    news: UnboundedReceiver<PeerNews>,
    begun: Clock,
}

/// `capacity`: of the pipes. At the end every request must have had a sound life, if it has ended.
pub fn on_a_paused_clock<T: Future>(capacity: usize, test: impl FnOnce(Calm) -> T) {
    let runtime =
        runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
    runtime.block_on(async {
        let own = OwnStatus::new(own_status());
        let (sender, news) = unbounded();
        let news_sink: NewsSink = Arc::new(move |news| {
            sender.unbounded_send(news).ok();
        });
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let sink: Sink = Arc::new(move |event| seen.lock().unwrap().push(event));
        let wiring = wiring(ServingCell::default(), own, sink);
        let app = App::new(Wiring { news: news_sink, ..wiring }, LIMITS);
        let (sender, openings) = unbounded();
        let gate = Gate::default();
        let pipes = Pipes { openings: sender, gate: gate.clone(), capacity };
        let link = Arc::new(Link::new(Arc::new(pipes)));
        app.link.set(Some(link.clone()));
        tokio::spawn(keep(link, app.members.clone(), app.news.clone()));
        let seen = events.clone();
        test(Calm { app, openings, gate, events, news, begun: Clock::now() }).await;
        assert_sound_lives(&seen.lock().unwrap(), true);
    });
}

impl Calm {
    /// The next stream that is opened, and the tenths of a second since the start.
    pub async fn next(&mut self) -> (u128, Opening) {
        let opening = timeout(Duration::from_secs(1000), futures::StreamExt::next(&mut self.openings));
        let opening = opening.await.expect("a stream is opened").unwrap();
        (self.tenths(), opening)
    }

    fn tenths(&self) -> u128 {
        (self.begun.elapsed().as_millis() + 50) / 100
    }

    /// Until so many seconds after the start.
    pub async fn at(&self, seconds: f64) {
        sleep_until(self.begun + Duration::from_secs_f64(seconds)).await;
    }

    /// What has been heard since the last time.
    async fn news(&mut self) -> Vec<PeerNews> {
        sleep(Duration::from_millis(1)).await;
        let mut all = Vec::new();
        while let Ok(news) = self.news.try_recv() {
            all.push(news);
        }
        all
    }

    /// How many requests each status said were running; `None` for silence.
    async fn heard(&mut self) -> Vec<Option<u32>> {
        let running = |news| match news {
            PeerNews::Status { status, .. } => Some(status.running),
            PeerNews::Silent { .. } => None,
        };
        self.news().await.into_iter().map(running).collect()
    }

    pub async fn ask(&self, request: Request) -> (u16, Value) {
        let router = TowerToHyperService::new(router(self.app.clone()));
        let answer = router.call(request).await.unwrap();
        let status = answer.status().as_u16();
        let body = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    async fn listed(&self) -> Vec<String> {
        let request = Request::get("/v1/models").header("host", "localhost");
        let (_, list) = self.ask(request.body(Body::empty()).unwrap()).await;
        let models = list["data"].as_array().unwrap().iter();
        models.map(|model| model["id"].as_str().unwrap().to_string()).collect()
    }

    /// Whether the members have the model, for a request as well as for the list.
    async fn is_available(&mut self) -> bool {
        let is_listed = self.listed().await == [NINE];
        let request = Request::post(CHAT).header("host", "localhost");
        let request = request.body(Body::from(named(NINE))).unwrap();
        let asking = self.ask(request);
        let (status, _) = timeout(Duration::from_millis(1), asking).await.unwrap_or_default();
        // One that is asked is still waited for by then.
        assert_eq!(status == 0, is_listed, "{status}");
        if is_listed {
            while !self.openings.try_recv().expect("a stream for the request").direct {}
        }
        is_listed
    }
}

/// What a member sends on a status stream.
pub trait Tells {
    async fn send(&mut self, bytes: impl AsRef<[u8]>);

    async fn begin(&mut self) {
        self.send(STATUS_HEAD).await;
    }

    async fn tell(&mut self, status: PeerStatus) {
        self.send(chunk(status.to_line())).await;
    }
}

impl Tells for Opening {
    async fn send(&mut self, bytes: impl AsRef<[u8]>) {
        self.stream.write_all(bytes.as_ref()).await.unwrap();
    }
}

pub fn running(running: u32) -> PeerStatus {
    busy_with(running, 0)
}

pub const ROOM: usize = 64 * 1024;

#[test]
fn who_is_available() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        assert!(!calm.is_available().await);
        calm.app.members.set(vec![direct(1)]);
        let (at, mut there) = calm.next().await;
        assert_eq!((at, there.peer, there.direct), (0, member(1), false));
        there.begin().await;
        assert!(!calm.is_available().await, "it has said nothing yet");
        there.tell(has(NINE)).await;
        sleep(Duration::from_secs(2)).await;
        assert!(calm.is_available().await);

        // Its connection
        calm.app.members.set(vec![relayed(1)]);
        assert!(!calm.is_available().await);
        calm.app.members.set(vec![direct(1)]);
        assert!(calm.is_available().await);

        // What it says
        for status in [
            PeerStatus { sharing: false, ..has(NINE) },
            PeerStatus { models: vec![], ..has(NINE) },
            has(" "),
            has("Qwen \u{202E}9B"),
            has("Qwen \u{200F}9B"),
            has("Qwen \u{2028}9B"),
            has("Qwen \u{2029}9B"),
        ] {
            there.tell(status.clone()).await;
            sleep(Duration::from_secs(2)).await;
            assert!(calm.listed().await.is_empty(), "{status:?}");
            assert!(!calm.is_available().await);
            there.tell(has(NINE)).await;
            sleep(Duration::from_secs(2)).await;
            assert!(calm.is_available().await);
        }

        // How old that is
        there.tell(has(NINE)).await;
        let told = Clock::now();
        sleep(Duration::from_millis(44_900)).await;
        assert!(calm.is_available().await);
        sleep_until(told + Duration::from_millis(45_100)).await;
        assert!(!calm.is_available().await);
    });
}

#[test]
fn a_member_offers_each_model_with_the_load_of_its_engine() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        let link = calm.app.link.get().unwrap();
        let members = [direct(1)];
        let offers = || {
            let offers = link.offers(&members).into_iter();
            offers.map(|offer| (offer.model, offer.load)).collect::<Vec<_>>()
        };
        let expected = |loads: &[(&str, u32)]| -> Vec<(String, u32)> {
            loads.iter().map(|(model, load)| (model.to_string(), *load)).collect()
        };
        calm.app.members.set(members.to_vec());
        let (_, mut there) = calm.next().await;
        there.begin().await;
        // One engine is busy, the other is free. A name that cannot be asked for costs only itself.
        let busy = PeerModel { running: 1, waiting: 2, ..idle("a") };
        let models = vec![busy, idle("b"), idle("c\u{202E}")];
        there.tell(PeerStatus { models, running: 1, waiting: 2, ..own_status() }).await;
        calm.at(2.0).await;
        assert_eq!(offers(), expected(&[("a", 3), ("b", 0)]));
        // Nobody knows yet which of its engines has what was sent to it.
        let sent = link.clone().send_to(member(1));
        assert_eq!(offers(), expected(&[("a", 4), ("b", 1)]));
        drop(sent);
        assert_eq!(offers(), expected(&[("a", 3), ("b", 0)]));
        assert_eq!(calm.listed().await, ["a", "b"]);
    });
}

#[test]
fn a_status_as_long_as_may_be_arrives() {
    // With less room than a line takes, so that it comes in pieces.
    on_a_paused_clock(4096, |mut calm| async move {
        calm.app.members.set(vec![direct(1)]);
        let (_, mut there) = calm.next().await;
        there.begin().await;
        let long = "🦀".repeat(wire::MAX_MODEL_NAME - 2);
        let models = (10..10 + wire::MOST_MODELS).map(|number| idle(&format!("{long}{number}")));
        let status = PeerStatus { models: models.collect(), ..own_status() };
        there.tell(status.clone()).await;
        let news = calm.news().await;
        let expected = PeerNews::Status { peer: there.peer, status, at: news_at(&news) };
        assert_eq!(news, [expected]);
        assert_eq!(calm.listed().await.len(), wire::MOST_MODELS);
    });
}

#[test]
fn a_member_that_leaves_is_forgotten() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.members.set(vec![direct(1)]);
        let (_, mut there) = calm.next().await;
        there.begin().await;
        there.tell(running(1)).await;
        assert_eq!(calm.heard().await, [Some(1)]);
        assert!(calm.is_available().await);
        calm.app.members.set(Vec::new());
        assert!(!calm.is_available().await);
        assert_eq!(calm.heard().await, [None]);
        there.stream.read_to_end(&mut Vec::new()).await.unwrap(); // its end has come
        // It is back at once, and is asked at once, but what it said is of no more use.
        let gone = calm.tenths();
        calm.app.members.set(vec![direct(1)]);
        let (at, mut there) = calm.next().await;
        assert_eq!(at, gone);
        there.begin().await;
        assert!(!calm.is_available().await);
        there.tell(running(2)).await;
        assert_eq!(calm.heard().await, [Some(2)]);
        assert!(calm.is_available().await);
    });
}

#[test]
fn a_member_that_failed_is_marked_for_30_seconds() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        let link = calm.app.link.get().unwrap();
        let members = [direct(1), direct(2)];
        // Those that could answer: how busy they are, and whether they have failed.
        let offers = || {
            let offers = link.offers(&members).into_iter();
            offers.map(|offer| (offer.peer, offer.load, offer.failed)).collect::<Vec<_>>()
        };
        calm.app.members.set(members.to_vec());
        let (_, mut one) = calm.next().await;
        let (_, mut other) = calm.next().await;
        if one.peer != member(1) {
            std::mem::swap(&mut one, &mut other);
        }
        for there in [&mut one, &mut other] {
            there.begin().await;
            there.tell(running(1)).await;
        }
        calm.at(5.0).await;
        assert_eq!(offers(), [(member(1), 1, false), (member(2), 1, false)]);

        link.mark_failed(member(1));
        assert_eq!(offers(), [(member(1), 1, true), (member(2), 1, false)]);
        calm.at(20.0).await;
        one.tell(running(2)).await;
        other.tell(running(2)).await;
        calm.at(34.0).await;
        assert_eq!(offers(), [(member(1), 2, true), (member(2), 2, false)]);
        calm.at(35.0).await;
        assert_eq!(offers(), [(member(1), 2, false), (member(2), 2, false)]);

        // When it fails again, the time begins anew.
        link.mark_failed(member(1));
        calm.at(55.0).await;
        link.mark_failed(member(1));
        one.tell(running(3)).await;
        other.tell(running(3)).await;
        calm.at(84.0).await;
        assert_eq!(offers(), [(member(1), 3, true), (member(2), 3, false)]);
        calm.at(85.0).await;
        assert_eq!(offers(), [(member(1), 3, false), (member(2), 3, false)]);

        // One that leaves takes nothing with it, nor does it matter how its last request ended.
        for ends_after_it_left in [false, true] {
            if !ends_after_it_left {
                link.mark_failed(member(1));
            }
            calm.app.members.set(vec![direct(2)]);
            calm.news().await;
            if ends_after_it_left {
                link.mark_failed(member(1));
            }
            calm.app.members.set(members.to_vec());
            let (_, mut back) = calm.next().await;
            assert_eq!(back.peer, member(1));
            back.begin().await;
            back.tell(running(4)).await;
            calm.news().await;
            let expected = [(member(1), 4, false), (member(2), 3, false)];
            assert_eq!(offers(), expected, "{ends_after_it_left}");
        }
    });
}

#[test]
fn a_status_stream_that_ends_is_opened_again() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.members.set(vec![relayed(1)]);
        // A line that is no status, an answer that is not 200 whatever it says, an end.
        let status = String::from_utf8(chunk(has(NINE).to_line())).unwrap();
        let refusal = STATUS_HEAD.replace("200 OK", "404 Status") + &status;
        let junk = STATUS_HEAD.to_string() + "7\r\nfiller\n\r\n";
        let ends = [&junk, &refusal, "", &junk, &refusal, &junk, ""];
        let mut opened = Vec::new();
        for end in ends {
            let (at, mut there) = calm.next().await;
            there.send(end).await;
            opened.push(at / 10);
            drop(there);
            assert_eq!(calm.heard().await, [None], "{end:?}");
        }
        assert_eq!(opened, [0, 2, 6, 14, 30, 60, 90]);

        // Once a status has come, the waits begin anew.
        let (at, mut there) = calm.next().await;
        assert_eq!(at / 10, 120);
        there.begin().await;
        there.tell(running(1)).await;
        assert_eq!(calm.heard().await, [Some(1)]);
        calm.at(125.0).await;
        there.send("7\r\nfiller\n\r\n").await;
        for expected in [127, 131] {
            let (at, _) = calm.next().await;
            assert_eq!(at / 10, expected);
        }
        // The line that was none, and the two that this test closed.
        assert_eq!(calm.heard().await, [None, None, None]);
    });
}

#[test]
fn a_new_direct_connection_brings_a_new_status_stream_at_once() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.members.set(vec![relayed(1)]);
        for expected in [0, 20, 60, 140] {
            assert_eq!(calm.next().await.0, expected);
        }
        calm.at(20.0).await;
        // The time it takes to reach the member is not one.
        let rtt = Some(Duration::from_millis(5));
        calm.app.members.set(vec![Member { rtt, ..relayed(1) }]);
        calm.at(21.0).await;
        assert!(calm.openings.try_recv().is_err());
        calm.app.members.set(vec![direct(1)]);
        let (at, mut there) = calm.next().await;
        assert_eq!(at, 210);
        // Nor is the loss of it, and one stream is enough.
        there.begin().await;
        there.tell(running(1)).await;
        calm.app.members.set(vec![relayed(1)]);
        calm.at(25.0).await;
        calm.app.members.set(vec![direct(1)]);
        calm.at(30.0).await;
        assert!(calm.openings.try_recv().is_err());
        // The relayed connection that carried it is closed in favour of the direct one.
        drop(there);
        assert_eq!(calm.next().await.0, 300);
    });
}

#[test]
fn a_member_that_says_nothing_is_asked_again() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.members.set(vec![direct(1)]);
        // Without a head, then without a status, then without another one.
        let (_, silent) = calm.next().await;
        let (at, mut there) = calm.next().await;
        assert_eq!(at, 470);
        drop(silent);
        there.begin().await;
        let (at, mut last) = calm.next().await;
        assert_eq!(at, 470 + 490);
        last.begin().await;
        last.tell(running(1)).await;
        let (at, _next) = calm.next().await;
        assert_eq!(at, 960 + 470);
        assert_eq!(calm.heard().await, [None, None, Some(1), None]);
    });
}

#[test]
fn of_statuses_that_come_too_fast_the_newest_counts() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.members.set(vec![direct(1)]);
        let (_, mut there) = calm.next().await;
        there.begin().await;
        there.tell(running(1)).await;
        assert_eq!(calm.heard().await, [Some(1)]);
        for number in 2..=300 {
            there.tell(running(number)).await;
        }
        calm.at(0.9).await;
        assert_eq!(calm.heard().await, []);
        calm.at(1.1).await;
        assert_eq!(calm.heard().await, [Some(300)]);
        // One that comes later is told at once.
        calm.at(5.0).await;
        there.tell(running(7)).await;
        assert_eq!(calm.heard().await, [Some(7)]);
        // The last one before an end counts, too.
        there.tell(running(8)).await;
        there.send("0\r\n\r\n").await;
        drop(there);
        calm.at(6.5).await;
        assert_eq!(calm.heard().await, [Some(8)]);
        calm.at(7.5).await;
        assert_eq!(calm.heard().await, [None]);
    });
}

#[test]
fn a_member_that_sends_statuses_without_end_costs_one_a_second() {
    on_a_paused_clock(1024, |mut calm| async move {
        calm.app.members.set(vec![direct(1)]);
        let (_, mut there) = calm.next().await;
        there.begin().await;
        let taken = Arc::new(AtomicUsize::new(0));
        let count = taken.clone();
        tokio::spawn(async move {
            for number in 0.. {
                there.tell(running(number)).await;
                count.fetch_add(1, SeqCst);
            }
        });
        calm.at(10.5).await;
        let statuses = calm.heard().await;
        assert_eq!(statuses.len(), 11, "{statuses:?}");
        assert!(statuses.is_sorted() && statuses.iter().all(Option::is_some));
        // The rest waits with the member. This is far below what it could have sent.
        let taken = taken.load(SeqCst);
        assert!(taken < 11 * 2000, "{taken} were read");
    });
}

#[test]
fn each_member_has_a_status_stream_of_its_own() {
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.members.set(vec![direct(1), relayed(2)]);
        let (_, mut first) = calm.next().await;
        let (at, mut second) = calm.next().await;
        assert_eq!(at, 0);
        assert_ne!(first.peer, second.peer);
        for there in [&mut first, &mut second] {
            there.begin().await;
            there.tell(running(1)).await;
        }
        calm.at(3.0).await;
        calm.app.members.set(vec![direct(1), direct(2), direct(3)]);
        let (at, third) = calm.next().await;
        assert_eq!((at, third.peer), (30, member(3)));
        // One that never answers holds up nobody.
        first.tell(running(2)).await;
        let news = calm.news().await;
        let last = PeerNews::Status { peer: first.peer, status: running(2), at: news_at(&news) };
        assert_eq!(news.last(), Some(&last));
        assert_eq!(news.len(), 3);
        assert!(calm.openings.try_recv().is_err());
    });
}

/// When the last of these came.
fn news_at(news: &[PeerNews]) -> Instant {
    match news.last() {
        Some(PeerNews::Status { at, .. }) => *at,
        other => panic!("{other:?}"),
    }
}
