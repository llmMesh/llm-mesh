//! The proxy over real loopback sockets. Requests are written by hand, so that headers and
//! half-sent requests are exactly what the test says.

use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::thread;
use std::time::{Duration, Instant};

use mesh_net::wire::{PeerModel, PeerStatus};
use serde_json::{Value, json};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, duplex,
};
use tokio::runtime::{self, Runtime};
use tokio::time::timeout;

use super::contract::{Event, EventKind, Figures, Outcome, RequestId};
use super::conversation::Fingerprint;
use super::server::Proxy;
use super::*;
use crate::engines::{Address, EngineId, Key, Kind, Listed, Loaded};

mod answers;
mod asking;
mod engines;
mod friends;
mod generate;
mod lan;
mod leaving;
mod limits;
pub(crate) mod loaders;
mod members;
pub mod memory;
mod routes;
mod trying;

/// How long a test waits for something that should happen at once: a hang is a failure.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) const MODEL: &str = "Qwen3.5-2B-Q4_K_M";

/// The engine of this machine in tests that need only one.
const ENGINE: EngineId = EngineId(1);
const HERE: Server = Server::Here(ENGINE);

/// Generous, so that a slow machine meets none by accident. A test of a limit shortens it.
const LIMITS: Limits = Limits {
    body: 1024 * 1024,
    member_body: 1024 * 1024,
    bodies: 64 * 1024 * 1024,
    members_bodies: 32 * 1024 * 1024,
    waiting: 32,
    members_waiting: 16,
    one_member_waiting: 4,
    connections: 64,
    lan_connections: 48,
    members_streams: 64,
    one_member_streams: 8,
    headers: PATIENCE,
    body_silence: PATIENCE,
    member_body_time: PATIENCE,
    write_stall: PATIENCE,
    member_stall: PATIENCE,
    drain: Duration::from_secs(5),
    linger_after_drain: Duration::from_secs(30),
    second_look: PATIENCE,
    error_text: PATIENCE,
    member_answer: 16 * 1024 * 1024,
};

/// A running proxy, the port it serves on, and the events it sends.
fn proxy(serving: Vec<ServedEngine>) -> (Proxy, u16, Receiver<Event>) {
    proxy_with(serving, LIMITS)
}

fn proxy_with(serving: Vec<ServedEngine>, limits: Limits) -> (Proxy, u16, Receiver<Event>) {
    let cell = ServingCell::default();
    cell.set(serving);
    let (sender, events) = mpsc::channel();
    let sink: Sink = Arc::new(move |event| {
        sender.send(event).ok();
    });
    let own = OwnStatus::new(own_status());
    let proxy = start(wiring(cell, own, sink), limits).unwrap();
    let (opened, port) = open_any(&proxy);
    opened();
    (proxy, port, events)
}

/// Without any members, whose news nobody hears.
fn wiring(serving: ServingCell, own: OwnStatus, events: Sink) -> Wiring {
    let (may_leave, members) = (MayLeave::default(), MembersCell::default());
    let gate = Gate::default();
    Wiring {
        serving,
        own,
        may_leave,
        members,
        events,
        news: Arc::new(|_| {}),
        gate,
        lan: LanCell::default(),
    }
}

/// What members are told at first: this machine shares.
fn own_status() -> PeerStatus {
    PeerStatus {
        name: "Anna".into(),
        sharing: true,
        models: vec![idle(MODEL)],
        running: 0,
        waiting: 0,
    }
}

/// A model of a machine whose engine has nothing to do.
fn idle(model: &str) -> PeerModel {
    PeerModel { name: model.into(), running: 0, waiting: 0, tokens_per_sec: None }
}

/// Opens a port that was free a moment ago; another one if somebody was faster.
fn open_any(proxy: &Proxy) -> (Opened, u16) {
    for _ in 0..20 {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        match proxy.open(port) {
            Ok(opened) => return (opened, port),
            Err(PortProblem::InUse) => {}
            Err(problem) => panic!("{problem:?}"),
        }
    }
    panic!("no free port");
}

fn ready() -> Vec<ServedEngine> {
    ready_on(1)
}

fn ready_on(engine_port: u16) -> Vec<ServedEngine> {
    serving(MODEL, engine_port)
}

/// The key of the engine on `port`, so that no two engines have the same.
fn key_of(port: u16) -> Option<Key> {
    Key::new(&format!("key-{port}"))
}

fn serving(model: &str, engine_port: u16) -> Vec<ServedEngine> {
    vec![engine(ENGINE.0, engine_port, vec![loaded(model)])]
}

fn engine(id: u32, port: u16, models: Vec<Listed>) -> ServedEngine {
    let (id, address, key) = (EngineId(id), Address::here(port), key_of(port));
    ServedEngine { id, address, key, kind: Kind::LlamaCpp, models }
}

/// A model that is ready, and that the engine calls by the name that everybody uses.
fn loaded(name: &str) -> Listed {
    Listed { id: name.into(), name: name.into(), loaded: Loaded::Yes, is_embedding: false }
}

/// The body of a request that names no model, as the engine gets it.
fn named_in(body: &str) -> String {
    let rest = body.strip_prefix('{').expect("an object");
    let comma = if rest == "}" { "" } else { "," };
    format!(r#"{{"model":"{MODEL}"{comma}{rest}"#)
}

#[derive(Debug)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: String,
}

impl Answer {
    /// The value of a header that must not be there twice.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} twice: {self:?}");
        value
    }

    pub(crate) fn json(&self) -> Value {
        assert_eq!(self.header("content-type"), Some("application/json"), "{self:?}");
        serde_json::from_str(&self.body).unwrap()
    }

    pub(crate) fn code(&self) -> Value {
        self.json()["error"]["code"].clone()
    }

    fn has_cors_headers(&self) -> bool {
        self.headers.iter().any(|(n, _)| n.to_ascii_lowercase().starts_with("access-control-"))
    }
}

/// Connects to the proxy. While many tests run, the system can have no local port left for a
/// moment, which says nothing about the proxy.
fn connect(port: u16) -> TcpStream {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Err(e) if e.kind() == ErrorKind::AddrInUse && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100));
            }
            stream => return stream.unwrap(),
        }
    }
}

/// One connection to the proxy.
pub(crate) struct Client<S: Read = TcpStream>(pub(crate) BufReader<S>);

impl Client {
    pub(crate) fn connect(port: u16) -> Self {
        let stream = connect(port);
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream.set_write_timeout(Some(PATIENCE)).unwrap();
        Self(BufReader::new(stream))
    }
}

impl<S: Read + Write> Client<S> {
    pub(crate) fn send(&mut self, bytes: impl AsRef<[u8]>) {
        self.0.get_mut().write_all(bytes.as_ref()).unwrap();
    }

    pub(crate) fn answer(&mut self) -> io::Result<Answer> {
        let mut answer = self.head()?;
        if answer.status == 204 {
            return Ok(answer);
        }
        if answer.header("transfer-encoding") == Some("chunked") {
            while let Some(piece) = self.piece()? {
                answer.body.push_str(&piece);
            }
            return Ok(answer);
        }
        let length = answer.header("content-length").expect("a length").parse().unwrap();
        let mut body = vec![0; length];
        self.0.read_exact(&mut body)?;
        answer.body = String::from_utf8(body).unwrap();
        Ok(answer)
    }

    /// The next answer up to its body, which is left to be read.
    pub(crate) fn head(&mut self) -> io::Result<Answer> {
        let status_line = self.line()?;
        let status = status_line.split(' ').nth(1).and_then(|status| status.parse().ok());
        let mut answer = Answer {
            status: status.unwrap_or_else(|| panic!("status line: {status_line:?}")),
            headers: Vec::new(),
            body: String::new(),
        };
        loop {
            let line = self.line()?;
            let Some((name, value)) = line.split_once(':') else { break };
            answer.headers.push((name.into(), value.trim().into()));
        }
        Ok(answer)
    }

    /// The next piece of a chunked body; `None` at its end.
    pub(crate) fn piece(&mut self) -> io::Result<Option<String>> {
        let length = usize::from_str_radix(&self.line()?, 16).expect("the length of a piece");
        let mut piece = vec![0; length + 2];
        self.0.read_exact(&mut piece)?;
        assert_eq!(piece.split_off(length), b"\r\n");
        Ok((length > 0).then(|| String::from_utf8(piece).unwrap()))
    }

    fn line(&mut self) -> io::Result<String> {
        let mut line = String::new();
        match self.0.read_line(&mut line)? {
            0 => Err(ErrorKind::UnexpectedEof.into()),
            _ => Ok(line.trim_end().into()),
        }
    }

    /// Waits for the proxy to close the connection, and fails if anything else comes.
    fn assert_closed(&mut self) {
        match self.0.read(&mut [0; 64]) {
            Ok(0) => {}
            Ok(_) => panic!("an answer instead of the end"),
            Err(e) if is_closed(&e) => {}
            Err(e) => panic!("still open: {e}"),
        }
    }
}

/// A stream of another kind, such as one end of a pipe within the program, used like a socket.
/// Nobody waits on it for longer than on one.
pub(crate) struct Piped<S = DuplexStream> {
    stream: S,
    runtime: Runtime,
}

impl<S> Piped<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self { stream, runtime: runtime() }
    }

    pub(crate) fn into_stream(self) -> S {
        self.stream
    }
}

pub(crate) fn runtime() -> Runtime {
    runtime::Builder::new_current_thread().enable_time().build().unwrap()
}

/// What `work` comes to, or an error if it takes too long.
async fn in_time<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(PATIENCE, work).await?
}

impl<S: AsyncRead + Unpin> Read for Piped<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.runtime.block_on(in_time(self.stream.read(buf)))
    }
}

impl<S: AsyncWrite + Unpin> Write for Piped<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.runtime.block_on(in_time(self.stream.write(bytes)))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.runtime.block_on(in_time(self.stream.flush()))
    }
}

/// A stream that takes one piece at a time, as those between machines do.
struct Plain {
    stream: DuplexStream,
    /// Whether it says, when asked, that what it took is on its way. It wakes nobody for that.
    flushes: Arc<AtomicBool>,
    /// Whether its sending side can be closed.
    closes: bool,
}

impl Plain {
    fn new(stream: DuplexStream) -> Self {
        Self { stream, flushes: Arc::new(true.into()), closes: true }
    }

    fn stuck(stream: DuplexStream) -> Self {
        Self { flushes: Arc::default(), closes: false, ..Self::new(stream) }
    }
}

impl AsyncRead for Plain {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Plain {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.flushes.load(SeqCst) { Poll::Ready(Ok(())) } else { Poll::Pending }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closes { Pin::new(&mut self.stream).poll_shutdown(cx) } else { Poll::Pending }
    }
}

fn is_closed(error: &io::Error) -> bool {
    use ErrorKind::*;
    matches!(error.kind(), ConnectionReset | ConnectionAborted | BrokenPipe)
}

/// Sends one request on a connection of its own.
pub(crate) fn request(port: u16, raw: impl AsRef<[u8]>) -> Answer {
    let mut client = Client::connect(port);
    client.send(raw);
    client.answer().unwrap()
}

/// Whether a new connection gets an answer, and is not closed at once.
fn is_served(port: u16) -> bool {
    let mut client = Client::connect(port);
    client.0.get_mut().write_all(local("GET /health").as_bytes()).is_ok()
        && client.answer().is_ok_and(|answer| answer.status == 200)
}

/// A request without a body. `headers` are whole lines.
fn raw(method_and_path: &str, headers: &str) -> String {
    format!("{method_and_path} HTTP/1.1\r\n{headers}\r\n")
}

pub(crate) fn local(method_and_path: &str) -> String {
    raw(method_and_path, "Host: localhost\r\n")
}

/// A generation request with a JSON body. `headers` are whole lines.
pub(crate) fn post_to(path: &str, headers: &str, body: &str) -> String {
    let length = body.len();
    let headers = format!(
        "Host: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {length}\r\n{headers}"
    );
    raw(&format!("POST {path}"), &headers) + body
}

pub(crate) fn post(body: &str) -> String {
    post_to("/v1/chat/completions", "", body)
}

/// What the conversation is known by that a body sent with [`post`] belongs to.
pub(crate) fn fingerprint(body: &str, model: &str) -> [u8; 32] {
    let known = Fingerprint::of("/v1/chat/completions", body.as_bytes(), model);
    known.expect("a conversation").bytes()
}

/// A request with a body of so many bytes, which name the request.
fn sized(name: &str, bytes: usize) -> String {
    let body = format!(r#"{{"user":"{name}"}}"#);
    body.clone() + &" ".repeat(bytes - body.len())
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Waits, because a test running beside this one may be given the port for a moment.
fn assert_port_is_free(port: u16) {
    wait_until("the port is free", || TcpListener::bind(("127.0.0.1", port)).is_ok());
}

// The stand-in engine. Its answers have the shapes of the real one's.

pub(crate) const WHOLE: &str = r#"{"choices":[{"finish_reason":"stop","index":0,"message":{"role":"assistant","content":"filler words"}}],"created":1,"model":"Qwen3.5-2B-Q4_K_M","system_fingerprint":"b13368","object":"chat.completion","usage":{"completion_tokens":8,"prompt_tokens":11,"total_tokens":19},"id":"chatcmpl-1","timings":{"cache_n":0,"prompt_n":11,"prompt_ms":402.5,"prompt_per_second":27.33,"predicted_n":8,"predicted_ms":1547.0,"predicted_per_second":4.5249}}"#;
pub(crate) const ROLE: &str = "data: {\"choices\":[{\"finish_reason\":null,\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":null}}],\"created\":1,\"id\":\"chatcmpl-1\",\"model\":\"Qwen3.5-2B-Q4_K_M\",\"object\":\"chat.completion.chunk\"}\n\n";
pub(crate) const WORD: &str = "data: {\"choices\":[{\"finish_reason\":null,\"index\":0,\"delta\":{\"content\":\"filler \"}}],\"created\":1,\"id\":\"chatcmpl-1\",\"model\":\"Qwen3.5-2B-Q4_K_M\",\"object\":\"chat.completion.chunk\"}\n\n";
pub(crate) const LAST: &str = "data: {\"choices\":[{\"finish_reason\":\"stop\",\"index\":0,\"delta\":{}}],\"created\":1,\"id\":\"chatcmpl-1\",\"model\":\"Qwen3.5-2B-Q4_K_M\",\"object\":\"chat.completion.chunk\",\"timings\":{\"cache_n\":0,\"prompt_n\":11,\"prompt_ms\":402.5,\"prompt_per_second\":27.33,\"predicted_n\":8,\"predicted_ms\":1547.0,\"predicted_per_second\":4.5249}}\n\n";
pub(crate) const DONE: &str = "data: [DONE]\n\n";
const ERROR: &str =
    r#"{"error":{"code":400,"message":"filler refusal","type":"invalid_request_error"}}"#;

/// A request as the engine got it.
#[derive(Clone, Debug)]
pub(crate) struct Got {
    pub(crate) path: String,
    headers: Vec<(String, String)>,
    pub(crate) body: String,
    /// The proxy closed the connection before the script had finished.
    abandoned: bool,
}

impl Got {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} twice: {self:?}");
        value
    }
}

/// What an engine says to `GET` of a path, with the head of the answer.
type Tells = Box<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Default)]
struct Record {
    got: Mutex<Vec<Got>>,
    at_once: AtomicUsize,
    most_at_once: AtomicUsize,
    /// How many times a held answer may still go on.
    released: AtomicUsize,
    /// What it says to `GET /v1/models`, with the head of the answer. `None`: nothing.
    listing: Mutex<Option<String>>,
    /// How often it was asked for that.
    looks: AtomicUsize,
    /// Answers every question in place of `listing`, if it is there.
    tells: Option<Tells>,
    over: AtomicBool,
}

pub(crate) struct StandIn {
    pub(crate) port: u16,
    record: Arc<Record>,
}

impl StandIn {
    /// Runs `script` for each request, on a thread of its own. The questions for its models are no
    /// such requests: until something else is said it has loaded `MODEL`.
    pub(crate) fn start(script: impl Fn(&mut Call) -> Result<(), Gone> + Send + Sync + 'static) -> Self {
        let engine = Self::start_with(Record::default(), script);
        engine.lists(&[(MODEL, "loaded")]);
        engine
    }

    /// The same, but `tells` answers all the questions.
    pub(crate) fn telling(
        tells: impl Fn(&str) -> String + Send + Sync + 'static,
        script: impl Fn(&mut Call) -> Result<(), Gone> + Send + Sync + 'static,
    ) -> Self {
        Self::start_with(Record { tells: Some(Box::new(tells)), ..Record::default() }, script)
    }

    fn start_with(
        record: Record,
        script: impl Fn(&mut Call) -> Result<(), Gone> + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let record = Arc::new(record);
        let (shared, script) = (record.clone(), Arc::new(script));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if shared.over.load(SeqCst) {
                    break;
                }
                let (stream, shared, script) = (stream.unwrap(), shared.clone(), script.clone());
                thread::spawn(move || {
                    let Some(mut call) = Call::receive(stream, shared) else { return };
                    let gone = script(&mut call).is_err();
                    call.finish();
                    if gone {
                        call.record.got.lock().unwrap()[call.index].abandoned = true;
                    }
                });
            }
        });
        Self { port, record }
    }

    /// Has it say from now on that it has these models, as `llama-server` does: the id of each, and
    /// whether it is `loaded`.
    pub(crate) fn lists(&self, models: &[(&str, &str)]) {
        let entry = |(id, value): &(&str, &str)| json!({"id": id, "status": {"value": value}});
        let models: Vec<_> = models.iter().map(entry).collect();
        let body = json!({ "data": models }).to_string();
        let length = body.len();
        self.says_it_has(Some(format!(
            "HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nContent-Length: {length}\r\n\r\n{body}"
        )));
    }

    /// `None`: nothing, until whoever asks has gone.
    fn says_it_has(&self, listing: Option<String>) {
        *self.record.listing.lock().unwrap() = listing;
    }

    /// How often it was asked for its models.
    fn looks(&self) -> usize {
        self.record.looks.load(SeqCst)
    }

    /// One that gives the same whole answer to everything.
    pub(crate) fn whole() -> Self {
        Self::start(|call| call.json(200, WHOLE))
    }

    /// One that waits to be released before each whole answer.
    pub(crate) fn held() -> Self {
        Self::start(|call| {
            call.hold()?;
            call.json(200, WHOLE)
        })
    }

    /// Ends it as if its process was killed: every answer under way breaks off, and nobody listens
    /// at its port any more.
    pub(crate) fn end(&self) {
        if self.record.over.swap(true, SeqCst) {
            return; // somebody else may listen at that port by now
        }
        TcpStream::connect(("127.0.0.1", self.port)).ok(); // so that it stops accepting
    }

    pub(crate) fn got(&self) -> MutexGuard<'_, Vec<Got>> {
        self.record.got.lock().unwrap()
    }

    /// How many requests it had at the same time, at the most.
    pub(crate) fn most_at_once(&self) -> usize {
        self.record.most_at_once.load(SeqCst)
    }

    pub(crate) fn bodies(&self) -> Vec<String> {
        self.got().iter().map(|got| got.body.clone()).collect()
    }

    /// Lets one held answer go on, now or when it gets there.
    pub(crate) fn release(&self) {
        self.record.released.fetch_add(1, SeqCst);
    }

    pub(crate) fn wait_for_requests(&self, count: usize) {
        wait_until("the engine got the request", || self.got().len() >= count);
    }

    pub(crate) fn wait_until_abandoned(&self, index: usize) {
        wait_until("the engine's connection is closed", || self.got()[index].abandoned);
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.end();
    }
}

/// Answers what the engine is asked just before a member's request, and by whoever follows it.
fn tell(path: &str, mut request: BufReader<TcpStream>, record: &Record) {
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        if request.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
    }
    let is_look = path == "/v1/models";
    let said = match &record.tells {
        Some(tells) => Some(tells(path)),
        None if is_look => record.listing.lock().unwrap().clone(),
        None => return,
    };
    if is_look {
        record.looks.fetch_add(1, SeqCst);
    }
    // The other end may be gone by then, which is its right.
    let _ = match said {
        Some(said) => request.get_mut().write_all(said.as_bytes()),
        None => request.read(&mut [0]).map(|_| ()),
    };
}

/// The proxy closed the connection, or the test is over.
pub(crate) struct Gone;

/// A request to the stand-in, being answered.
pub(crate) struct Call {
    /// 0 for the first request.
    index: usize,
    stream: TcpStream,
    record: Arc<Record>,
    finished: bool,
}

impl Call {
    fn receive(stream: TcpStream, record: Arc<Record>) -> Option<Self> {
        stream.set_nodelay(true).unwrap();
        let mut request = BufReader::new(stream);
        let mut line = String::new();
        request.read_line(&mut line).ok()?;
        let line = line.strip_suffix(" HTTP/1.1\r\n")?;
        if let Some(path) = line.strip_prefix("GET ") {
            tell(path, request, &record);
            return None;
        }
        let path = line.strip_prefix("POST ")?.to_string();
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            request.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(':') else { break };
            headers.push((name.to_string(), value.trim().to_string()));
        }
        let mut got = Got { path, headers, body: String::new(), abandoned: false };
        let length = got.header("content-length").map_or(0, |length| length.parse().unwrap());
        let mut body = vec![0; length];
        request.read_exact(&mut body).ok()?;
        got.body = String::from_utf8(body).unwrap();

        let at_once = record.at_once.fetch_add(1, SeqCst) + 1;
        record.most_at_once.fetch_max(at_once, SeqCst);
        let index = {
            let mut all = record.got.lock().unwrap();
            all.push(got);
            all.len() - 1
        };
        Some(Self { index, stream: request.into_inner(), record, finished: false })
    }

    /// The request itself.
    pub(crate) fn got(&self) -> Got {
        self.record.got.lock().unwrap()[self.index].clone()
    }

    /// Whether a streamed answer is asked for.
    pub(crate) fn is_streamed(&self) -> bool {
        let got = &self.record.got.lock().unwrap()[self.index];
        serde_json::from_str::<Value>(&got.body).is_ok_and(|body| body["stream"] == true)
    }

    /// Called before the last bytes go out: the proxy may send the next request at once.
    fn finish(&mut self) {
        if !self.finished {
            self.finished = true;
            self.record.at_once.fetch_sub(1, SeqCst);
        }
    }

    fn send(&mut self, bytes: impl AsRef<[u8]>) -> Result<(), Gone> {
        self.stream.write_all(bytes.as_ref()).map_err(|_| Gone)
    }

    /// A whole answer.
    pub(crate) fn json(&mut self, status: u16, body: &str) -> Result<(), Gone> {
        self.finish();
        let length = body.len();
        self.send(format!(
            "HTTP/1.1 {status} Status\r\nServer: llama.cpp\r\nAccess-Control-Allow-Origin: \r\n\
             Content-Type: application/json; charset=utf-8\r\nContent-Length: {length}\r\n\r\n{body}"
        ))
    }

    /// The start of a streamed answer.
    pub(crate) fn stream(&mut self) -> Result<(), Gone> {
        self.send(
            "HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nAccess-Control-Allow-Origin: \r\n\
             Content-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        )
    }

    pub(crate) fn piece(&mut self, piece: &str) -> Result<(), Gone> {
        self.send(format!("{:x}\r\n{piece}\r\n", piece.len()))
    }

    pub(crate) fn end(&mut self) -> Result<(), Gone> {
        self.finish();
        self.send("0\r\n\r\n")
    }

    /// Waits until the test releases it.
    pub(crate) fn hold(&mut self) -> Result<(), Gone> {
        loop {
            let released = &self.record.released;
            if released.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok() {
                return Ok(());
            }
            if self.record.over.load(SeqCst) || self.is_closed() {
                return Err(Gone);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn is_closed(&self) -> bool {
        self.stream.set_nonblocking(true).unwrap();
        let peeked = self.stream.peek(&mut [0]);
        self.stream.set_nonblocking(false).unwrap();
        match peeked {
            Ok(read) => read == 0,
            Err(e) => e.kind() != ErrorKind::WouldBlock,
        }
    }
}

// Generation requests

/// A running proxy that is watched: when a test ends, every request it had must have had a
/// sound life, with exactly one end.
struct Rig {
    proxy: Proxy,
    port: u16,
    serving: ServingCell,
    own: OwnStatus,
    may_leave: MayLeave,
    members: MembersCell,
    gate: Gate,
    lan: LanCell,
    news: Receiver<PeerNews>,
    events: Receiver<Event>,
    seen: Vec<Event>,
    /// Makes the function that takes the events panic, after it took one that says `Started`.
    panics: Arc<AtomicBool>,
}

impl Rig {
    fn new(engine: &StandIn) -> Self {
        Self::with(ready_on(engine.port), LIMITS)
    }

    fn with(serving: Vec<ServedEngine>, limits: Limits) -> Self {
        let cell = ServingCell::default();
        cell.set(serving);
        let (sender, events) = mpsc::channel();
        let panics = Arc::new(AtomicBool::new(false));
        let panic_now = panics.clone();
        let sink: Sink = Arc::new(move |event| {
            let started = event.kind == EventKind::Started;
            sender.send(event).ok();
            if started && panic_now.swap(false, SeqCst) {
                // Unwinds without the panic hook, so the test output stays clean.
                std::panic::resume_unwind(Box::new(()));
            }
        });
        let own = OwnStatus::new(own_status());
        let (sender, news) = mpsc::channel();
        let news_sink: NewsSink = Arc::new(move |news| {
            sender.send(news).ok();
        });
        let lan = LanCell::default();
        let wiring =
            Wiring { news: news_sink, lan: lan.clone(), ..wiring(cell.clone(), own.clone(), sink) };
        let (may_leave, members, gate) =
            (wiring.may_leave.clone(), wiring.members.clone(), wiring.gate.clone());
        let proxy = start(wiring, limits).unwrap();
        let (opened, port) = open_any(&proxy);
        opened();
        let (serving, seen) = (cell, Vec::new());
        Self {
            proxy,
            port,
            serving,
            own,
            may_leave,
            members,
            gate,
            lan,
            news,
            events,
            seen,
            panics,
        }
    }

    /// A client that reaches the proxy over a pipe, which holds at most `capacity` bytes.
    fn pipe(&self, capacity: usize) -> Client<Piped> {
        let (here, there) = duplex(capacity);
        self.proxy.talk(there);
        Client(BufReader::new(Piped::new(here)))
    }

    /// Sends a request and leaves its answer to be read.
    fn send(&self, body: &str) -> Client {
        let mut client = Client::connect(self.port);
        client.send(post(body));
        client
    }

    fn ask(&self, body: &str) -> Answer {
        self.send(body).answer().unwrap()
    }

    fn wait_for(&mut self, what: &str, mut happened: impl FnMut(&[Event]) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !happened(&self.seen) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) => self.seen.push(event),
                Err(_) => panic!("never happened: {what}; events: {:?}", self.seen),
            }
        }
    }

    fn wait_for_kind(&mut self, id: RequestId, kind: EventKind) {
        let what = format!("{id}: {kind:?}");
        self.wait_for(&what, |seen| seen.iter().any(|e| e.id == id && e.kind == kind));
    }

    fn wait_until_queued(&mut self, id: RequestId) {
        self.wait_for(&format!("{id} is queued"), |seen| {
            seen.iter().any(|e| e.id == id && matches!(e.kind, EventKind::Queued { .. }))
        });
    }

    fn end_of(&mut self, id: RequestId) -> (Outcome, Option<Figures>) {
        self.wait_for(&format!("{id} ends"), |seen| end_in(seen, id).is_some());
        end_in(&self.seen, id).unwrap()
    }

    /// Everything that happened to one request so far.
    fn kinds_of(&self, id: RequestId) -> Vec<EventKind> {
        kinds_in(&self.seen, id)
    }

    /// Stops the proxy and takes in the events that are left.
    fn stop(&mut self) {
        self.proxy.stop();
        self.seen.extend(self.events.try_iter());
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if !thread::panicking() {
            self.stop();
            assert_sound_lives(&self.seen, false);
        }
    }
}

fn kinds_in(events: &[Event], id: RequestId) -> Vec<EventKind> {
    events.iter().filter(|e| e.id == id).map(|e| e.kind.clone()).collect()
}

/// `may_go_on`: those that have not ended do not count.
fn assert_sound_lives(events: &[Event], may_go_on: bool) {
    let ids: BTreeSet<_> = events.iter().map(|e| e.id).collect();
    for id in ids {
        let life = kinds_in(events, id);
        let goes_on = end_in(events, id).is_none();
        assert!(is_sound(&life) || may_go_on && goes_on, "request {id}: {life:?}");
    }
}

/// Whether a request can have had this life: what `contract.rs` says of each event, and no other
/// order.
fn is_sound(life: &[EventKind]) -> bool {
    let (asker, mut with, rest) = match life {
        [EventKind::Refused { .. }] => return true,
        [EventKind::Queued { asker, server, .. }, rest @ ..] => (*asker, *server, rest),
        _ => return false,
    };
    // The machines that it has been with, and the members that a stream was opened to.
    let (mut been, mut reached) = (vec![with], Vec::new());
    let is_here = |server: &Server| matches!(server, Server::Here(_));
    let is_way = |kind: &&EventKind| matches!(kind, EventKind::Reached | EventKind::Moved { .. });
    let (way, rest) = rest.split_at(rest.iter().take_while(is_way).count());
    for kind in way {
        let is_right = if let EventKind::Moved { server } = kind {
            // It goes back only to a member that can have answered, or to its place here.
            let is_back = reached.contains(server) || is_here(server);
            let is_right = *server != with && (is_back || !been.contains(server));
            with = *server;
            been.push(with);
            is_right
        } else {
            let is_first = !reached.contains(&with);
            reached.push(with);
            is_first && !is_here(&with)
        };
        // What a member asks for stays here.
        if !is_right || asker != Asker::You {
            return false;
        }
    }
    let is_another = |at: &usize| !is_here(&been[*at]) && !been[..*at].contains(&been[*at]);
    if (0..been.len()).filter(is_another).count() > 3 {
        return false;
    }
    match rest {
        [EventKind::Started, middle @ .., EventKind::Ended { .. }] => {
            (is_here(&with) || reached.contains(&with))
                && middle.iter().all(|kind| matches!(kind, EventKind::Progress { .. }))
        }
        [EventKind::Ended { outcome, .. }] => match outcome {
            Outcome::Cancelled => true,
            // This machine stopped sharing while a member's request waited.
            Outcome::Refused { status: 503 } => asker != Asker::You,
            // It came home, where as many as may were waiting, or a page may not say what it says.
            Outcome::Refused { status: 429 | 400 } => with == HERE && been.len() > 1,
            // No member that was to answer it did.
            Outcome::Failed { status: 502 } => with != HERE,
            _ => false,
        },
        _ => false,
    }
}

#[test]
fn a_life_is_sound_only_in_the_order_of_the_contract() {
    use EventKind::{Reached, Started};
    let to = |number| Server::Member(members::member(number));
    let queued_for = |server| EventKind::Queued { model: MODEL.into(), asker: Asker::You, server };
    let moved = |server| EventKind::Moved { server };
    let ended = |outcome| EventKind::Ended { outcome, figures: None };
    let done = || ended(Outcome::Done);
    let not_reached = || ended(Outcome::Failed { status: 502 });
    let (first, here) = (|| queued_for(to(1)), HERE);
    let sound = [
        vec![queued(MODEL), Started, EventKind::Progress { tokens: 1 }, done()],
        vec![first(), ended(Outcome::Cancelled)],
        vec![first(), not_reached()],
        vec![first(), Reached, moved(to(2)), moved(to(3)), Reached, Started, done()],
        vec![first(), Reached, moved(to(2)), Reached, moved(to(1)), Started, done()],
        vec![first(), Reached, moved(here), Started, done()],
        vec![first(), moved(here), ended(Outcome::Refused { status: 429 })],
        // It leaves its place here, and comes back to it.
        vec![queued(MODEL), moved(to(1)), Reached, moved(here), Started, done()],
    ];
    for life in sound {
        assert!(is_sound(&life), "{life:?}");
    }
    let asker = Asker::Member(members::member(1));
    let member_s = EventKind::Queued { model: MODEL.into(), asker, server: here };
    let unsound = [
        vec![],
        vec![first(), Reached],
        vec![first(), Started, done()],
        vec![first(), Reached, Reached, Started, done()],
        vec![first(), Reached, Started, Reached, done()],
        vec![first(), Reached, Started, moved(to(2)), done()],
        vec![first(), Reached, moved(to(1)), Started, done()],
        vec![first(), Reached, moved(to(2)), Started, done()],
        vec![first(), moved(to(2)), moved(to(1)), Reached, Started, done()],
        vec![first(), moved(to(2)), moved(to(3)), moved(to(4)), Reached, Started, done()],
        vec![first(), Reached, Started, done(), done()],
        vec![first(), Reached, done()],
        vec![first(), Reached, moved(here), not_reached()],
        vec![queued(MODEL), Reached, Started, done()],
        vec![queued(MODEL), ended(Outcome::Refused { status: 429 })],
        vec![member_s, moved(to(2)), Reached, Started, done()],
    ];
    for life in unsound {
        assert!(!is_sound(&life), "{life:?}");
    }
}

fn end_in(events: &[Event], id: RequestId) -> Option<(Outcome, Option<Figures>)> {
    events.iter().find_map(|event| match event.kind {
        EventKind::Ended { outcome, figures } if event.id == id => Some((outcome, figures)),
        _ => None,
    })
}

/// What a request of a program on this machine says when it waits for the engine here.
fn queued(model: &str) -> EventKind {
    EventKind::Queued { model: model.into(), asker: Asker::You, server: HERE }
}

fn refused(model: Option<&str>, status: u16) -> EventKind {
    EventKind::Refused { model: model.map(Into::into), status, asker: Asker::You }
}

fn assert_exact(figures: Option<Figures>) {
    let figures = figures.expect("figures");
    assert_eq!((figures.tokens, figures.exact), (8, true));
    assert!((figures.per_sec.unwrap() - 4.52).abs() < 0.01, "{figures:?}");
    assert_eq!(figures.generation, Some(Duration::from_millis(1547)));
}

const CHUNKED: &str = "Host: localhost\r\nTransfer-Encoding: chunked\r\n";
