//! Asking and following, over real loopback sockets, with stand-ins on ports of their own.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::net::TcpSocket;

use super::ask::{ANSWER_LIMIT, ASKED, list, list_again, why_silent};
use super::follow::{Follower, Pace, or_nowhere, start_at};
use super::*;

/// How long a test waits for something that should happen at once: a hang is a failure.
const PATIENCE: Duration = Duration::from_secs(10);
/// So short that a test sees many rounds.
const QUICK: Pace =
    Pace { follow: Duration::from_millis(20), look: Duration::from_millis(20), kind: HOUR };
/// So long that a test sees only the first one.
const ONCE: Pace = Pace { follow: HOUR, look: HOUR, kind: HOUR };
const HOUR: Duration = Duration::from_secs(3600);

pub const MODELS: &str = "/v1/models";
pub const VERSION: &str = "/api/version";
pub const TAGS: &str = "/api/tags";
pub const RUNNING: &str = "/api/ps";
pub const LM_STUDIO: &str = "/api/v1/models";

/// What LM Studio says to every path that it does not know, with a status of 200.
pub const ERROR: &str = r#"{"error":"Unexpected endpoint or method."}"#;

// The stand-in engine

/// What a stand-in does with a request.
#[derive(Clone)]
enum Reply {
    /// The status, more headers as whole lines, and the body.
    Answer(u16, &'static str, String),
    /// Takes the request and says nothing until the other end is gone.
    Nothing,
    /// Closes the connection in the middle of the answer.
    Half,
}
use Reply::{Answer, Half, Nothing};

fn ok(body: impl Into<String>) -> Reply {
    Answer(200, "", body.into())
}

fn status(status: u16) -> Reply {
    Answer(status, "", r#"{"error":"filler"}"#.into())
}

/// A request as the stand-in got it.
#[derive(Clone, Debug)]
struct Got {
    path: String,
    headers: Vec<(String, String)>,
}

impl Got {
    fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} twice: {self:?}");
        value
    }
}

#[derive(Default)]
struct Record {
    got: Mutex<Vec<Got>>,
    is_over: AtomicBool,
}

struct StandIn {
    port: u16,
    place: SocketAddr,
    record: Arc<Record>,
}

impl StandIn {
    /// `script` gets the path, and how many requests came before.
    fn start(script: impl Fn(&str, usize) -> Reply + Send + Sync + 'static) -> Self {
        Self::start_on(TcpListener::bind("127.0.0.1:0").unwrap(), script)
    }

    fn start_on(
        listener: TcpListener,
        script: impl Fn(&str, usize) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let place = listener.local_addr().unwrap();
        let (record, script) = (Arc::new(Record::default()), Arc::new(script));
        let shared = record.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                if shared.is_over.load(SeqCst) {
                    break;
                }
                let (record, script) = (shared.clone(), script.clone());
                thread::spawn(move || answer(stream.unwrap(), &record, &*script));
            }
        });
        Self { port: place.port(), place, record }
    }

    fn address(&self) -> Address {
        Address::here(self.port)
    }

    fn got(&self) -> Vec<Got> {
        self.record.got.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.record.got.lock().unwrap().len()
    }

    /// The paths that were asked for since the last call.
    fn asked(&self) -> Vec<String> {
        let got = std::mem::take(&mut *self.record.got.lock().unwrap());
        got.into_iter().map(|got| got.path).collect()
    }

    fn wait_for_requests(&self, count: usize) {
        wait_until("the engine is asked", || self.count() >= count);
    }

    fn wait_for_more(&self, count: usize) {
        self.wait_for_requests(self.count() + count);
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.record.is_over.store(true, SeqCst);
        TcpStream::connect(self.place).ok(); // so that it stops listening
    }
}

fn answer(mut stream: TcpStream, record: &Record, script: &dyn Fn(&str, usize) -> Reply) {
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let Some(Ok(line)) = lines.next() else { return };
    let path = line.strip_prefix("GET ").and_then(|line| line.strip_suffix(" HTTP/1.1"));
    let path = path.unwrap_or_else(|| panic!("{line:?}")).to_string();
    let lines = lines.map_while(Result::ok).take_while(|line| !line.is_empty());
    let headers = lines.map(|line| {
        let (name, value) = line.split_once(':').unwrap();
        (name.into(), value.trim().into())
    });
    let headers = headers.collect();
    let before = {
        let mut got = record.got.lock().unwrap();
        got.push(Got { path: path.clone(), headers });
        got.len() - 1
    };
    // The other end may be gone by then, which is its right.
    let _ = match script(&path, before) {
        Answer(status, headers, body) => {
            let length = body.len();
            let head = format!("HTTP/1.1 {status} Status\r\nContent-Length: {length}\r\n");
            stream.write_all((head + headers + "\r\n" + &body).as_bytes())
        }
        Nothing => stream.read(&mut [0]).map(|_| ()),
        Half => stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{\"data\":["),
    };
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// An answer to `/v1/models`.
fn models(ids: &[&str]) -> String {
    let entries: Vec<_> = ids.iter().map(|id| json!({"id": id, "object": "model"})).collect();
    json!({"object": "list", "data": entries}).to_string()
}

fn llama_cpp(ids: &[&str]) -> Reply {
    Answer(200, "Server: llama.cpp\r\n", models(ids))
}

/// Each path of an engine with its answer; every other path gets `other`.
type Answers = Vec<(&'static str, Reply)>;

fn stand_in(answers: Answers, other: Reply) -> StandIn {
    StandIn::start(move |path, _| {
        let known = answers.iter().find(|(known, _)| *known == path);
        known.map_or(other.clone(), |(_, reply)| reply.clone())
    })
}

/// One with `a` loaded and `b` not, and an online one.
fn ollama_answers() -> Answers {
    let tags = r#"{"models":[
        {"name":"a","model":"a"},
        {"name":"b","model":"b"},
        {"name":"c","model":"c","remote_host":"https://ollama.com"}
    ]}"#;
    vec![
        (MODELS, ok(models(&["a", "b", "c"]))),
        (VERSION, ok(r#"{"version":"0.12.6"}"#)),
        (TAGS, ok(tags)),
        (RUNNING, ok(r#"{"models":[{"name":"a","model":"a"}]}"#)),
    ]
}

fn ollama() -> StandIn {
    stand_in(ollama_answers(), status(404))
}

/// One with a single model, which is not loaded.
fn lm_studio_answers() -> Answers {
    let own = r#"{"models":[{"type":"llm","key":"a","loaded_instances":[]}]}"#;
    vec![(MODELS, ok(models(&["a"]))), (LM_STUDIO, ok(own))]
}

fn vllm_answers() -> Answers {
    let models = r#"{"data":[{"id":"a","owned_by":"vllm"},{"id":"b","owned_by":"vllm"}]}"#;
    vec![(MODELS, ok(models))]
}

fn other_answers() -> Answers {
    vec![(MODELS, ok(models(&["a"])))]
}

/// One with a single model, which it does not say it has loaded. It lists all that is installed,
/// online models too, and loads what a request names.
pub const GPT4ALL: &str = r#"{"object":"list","data":[
    {"id":"GPT-4o mini","object":"model","created":0,"owned_by":"humanity","parent":null}
]}"#;

/// One with a model of its own. The other is of a paid service that it passes requests on to.
pub const JAN: &str = r#"{"object":"list","data":[
    {"id":"gemma-4-4b","object":"model","created":1,"owned_by":"user"},
    {"id":"gpt-4o","object":"model","created":1,"owned_by":"remote"}
]}"#;

/// Those of `answers`, but for this one path.
fn with(mut answers: Answers, path: &'static str, reply: Reply) -> Answers {
    answers.retain(|(known, _)| *known != path);
    answers.push((path, reply));
    answers
}

type Listing = Result<(Kind, Vec<Listed>), Silent>;

fn listed(names: &[(&str, Loaded)]) -> Vec<Listed> {
    let one = |&(name, loaded): &(&str, Loaded)| Listed {
        id: name.into(),
        name: name.into(),
        loaded,
        is_embedding: false,
    };
    names.iter().map(one).collect()
}

/// The names of a listing, if there is one.
fn names(listing: Listing) -> Result<Vec<String>, Silent> {
    listing.map(|(_, models)| models.into_iter().map(|model| model.name).collect())
}

// Asking

#[tokio::test]
async fn an_ollama_is_asked_for_its_list_its_tags_and_what_runs() {
    let engine = ollama();
    let expected = listed(&[("a", Loaded::Yes), ("b", Loaded::No)]);
    assert_eq!(list(&engine.address(), None).await, Ok((Kind::Ollama, expected)));
    for got in engine.got() {
        assert_eq!(got.header("host"), Some(&*engine.address().to_string()));
        assert_eq!(got.header(ASKED), Some("1"));
        assert_eq!(got.header("authorization"), None);
    }
    assert_eq!(engine.asked(), [MODELS, VERSION, TAGS, RUNNING]);
}

#[tokio::test]
async fn each_kind_is_asked_only_what_it_takes_to_know_it() {
    let (yes, no, unknown) = (Loaded::Yes, Loaded::No, Loaded::Unknown);
    for (answers, other, kind, expected, first, again) in [
        (
            vec![(MODELS, llama_cpp(&["a"]))],
            status(404),
            Kind::LlamaCpp,
            listed(&[("a", yes)]),
            &[MODELS][..],
            &[MODELS][..],
        ),
        (
            ollama_answers(),
            status(404),
            Kind::Ollama,
            listed(&[("a", yes), ("b", no)]),
            &[MODELS, VERSION, TAGS, RUNNING],
            &[MODELS, TAGS, RUNNING],
        ),
        (
            lm_studio_answers(),
            ok(ERROR),
            Kind::LmStudio,
            listed(&[("a", no)]),
            &[MODELS, VERSION, LM_STUDIO],
            &[MODELS, LM_STUDIO],
        ),
        (
            vllm_answers(),
            status(404),
            Kind::Vllm,
            listed(&[("a", yes), ("b", yes)]),
            &[MODELS, VERSION, LM_STUDIO],
            &[MODELS],
        ),
        (
            other_answers(),
            status(404),
            Kind::Other,
            listed(&[("a", unknown)]),
            &[MODELS, VERSION, LM_STUDIO],
            &[MODELS, VERSION, LM_STUDIO],
        ),
        (
            vec![(MODELS, ok(GPT4ALL))],
            status(404),
            Kind::Other,
            listed(&[("GPT-4o mini", unknown)]),
            &[MODELS, VERSION, LM_STUDIO],
            &[MODELS, VERSION, LM_STUDIO],
        ),
        (
            vec![(MODELS, ok(JAN))],
            status(404),
            Kind::Other,
            listed(&[("gemma-4-4b", unknown)]),
            &[MODELS, VERSION, LM_STUDIO],
            &[MODELS, VERSION, LM_STUDIO],
        ),
    ] {
        let engine = stand_in(answers, other);
        let address = engine.address();
        assert_eq!(list(&address, None).await, Ok((kind, expected.clone())));
        assert_eq!(engine.asked(), first, "{kind:?}");
        assert_eq!(list_again(&address, None, kind).await, Ok(expected), "{kind:?}");
        assert_eq!(engine.asked(), again, "{kind:?} again");
    }
}

/// Else a model that is not loaded could pass for loaded, or an online one for one that is here.
#[tokio::test]
async fn an_engine_of_another_kind_in_its_place_is_none() {
    let single = r#"{"models":[{"name":"a","model":"a","remote_host":"https://ollama.com"}]}"#;
    let single = with(ollama_answers(), TAGS, ok(single));
    let single = with(single, MODELS, ok(models(&["a"])));
    let llama = || vec![(MODELS, llama_cpp(&["a"]))];
    for (now, answers, other) in [
        (Kind::LlamaCpp, llama(), status(404)),
        // It has some of Ollama's paths too.
        (Kind::LlamaCpp, with(llama(), TAGS, ok(r#"{"models":[]}"#)), status(404)),
        (Kind::Ollama, ollama_answers(), status(404)),
        (Kind::Ollama, single, status(404)),
        (Kind::LmStudio, lm_studio_answers(), ok(ERROR)),
        (Kind::Vllm, vllm_answers(), status(404)),
        (Kind::Other, other_answers(), status(404)),
    ] {
        let engine = stand_in(answers, other);
        for kind in [Kind::LlamaCpp, Kind::Ollama, Kind::LmStudio, Kind::Vllm, Kind::Other] {
            let again = list_again(&engine.address(), None, kind).await;
            if kind == now {
                assert!(again.is_ok(), "{kind:?}: {again:?}");
            } else {
                assert_eq!(again, Err(Silent::NoEngine), "{now:?} in place of {kind:?}");
            }
        }
    }
}

#[tokio::test]
async fn an_engine_that_answers_200_to_everything_with_an_error_is_none() {
    let engine = stand_in(vec![], ok(ERROR));
    assert_eq!(list(&engine.address(), None).await, Err(Silent::NoEngine));
    assert_eq!(engine.asked(), [MODELS], "what is no engine is asked nothing more");
    for reply in [status(404), Answer(404, "", models(&["a"])), ok("<html></html>"), ok("")] {
        let engine = stand_in(vec![(MODELS, reply)], ok(ERROR));
        assert_eq!(list(&engine.address(), None).await, Err(Silent::NoEngine));
    }
}

#[tokio::test]
async fn a_question_without_an_answer_is_never_a_no() {
    let too_long = ok(" ".repeat(ANSWER_LIMIT + 1));
    let single = |answers| with(answers, MODELS, ok(models(&["a"])));
    for (answers, path) in [
        (other_answers(), MODELS),
        (other_answers(), VERSION),
        (single(ollama_answers()), VERSION),
        (single(ollama_answers()), TAGS),
        (single(ollama_answers()), RUNNING),
        (lm_studio_answers(), LM_STUDIO),
    ] {
        for (what, reply, silent) in [
            ("500", status(500), Silent::Slow),
            ("503", status(503), Silent::Slow),
            ("408", status(408), Silent::Slow),
            ("429", status(429), Silent::Slow),
            ("half", Half, Silent::Slow),
            ("too long", too_long.clone(), Silent::Slow),
            // Nor does it say what is there.
            ("401", status(401), Silent::NeedsKey),
        ] {
            let engine = stand_in(with(answers.clone(), path, reply), status(404));
            let heard = list(&engine.address(), None).await;
            assert_eq!(heard, Err(silent), "{what} at {path}");
        }
    }
    // Nor when it is asked again.
    for (kind, answers, path) in [
        (Kind::Ollama, ollama_answers(), TAGS),
        (Kind::Ollama, ollama_answers(), RUNNING),
        (Kind::LmStudio, lm_studio_answers(), LM_STUDIO),
        (Kind::Other, other_answers(), VERSION),
        (Kind::Other, other_answers(), LM_STUDIO),
    ] {
        let engine = stand_in(with(answers, path, status(500)), status(404));
        let heard = list_again(&engine.address(), None, kind).await;
        assert_eq!(heard, Err(Silent::Slow), "{path} of {kind:?}");
    }
}

#[tokio::test]
async fn an_ollama_that_does_not_say_what_is_online_is_none() {
    for path in [TAGS, RUNNING] {
        // What stands in an answer that says "not found" is not believed.
        for reply in [status(404), Answer(404, "", r#"{"models":[]}"#.into()), ok(ERROR)] {
            let engine = stand_in(with(ollama_answers(), path, reply), status(404));
            assert_eq!(list(&engine.address(), None).await, Err(Silent::NoEngine), "{path}");
        }
    }
}

#[tokio::test]
async fn only_an_object_with_a_version_is_of_an_ollama() {
    for version in [r#"["0.12.6"]"#, r#"{"version":7}"#, r#"{"version":null}"#, ERROR, "0.12.6"] {
        let engine = stand_in(with(other_answers(), VERSION, ok(version)), status(404));
        let heard = list(&engine.address(), None).await;
        assert_eq!(heard, Ok((Kind::Other, listed(&[("a", Loaded::Unknown)]))), "{version}");
    }
    // More may stand beside it, and space around it.
    let version = " \n{\"commit\":[1],\"version\":\"0.12.6\"}\n";
    let engine = stand_in(with(ollama_answers(), VERSION, ok(version)), status(404));
    assert_eq!(list(&engine.address(), None).await.unwrap().0, Kind::Ollama);
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let engine = StandIn::start(|path, _| match path {
        MODELS => Answer(302, "Location: /elsewhere\r\n", String::new()),
        _ => ok(models(&["a"])),
    });
    assert_eq!(list(&engine.address(), None).await, Err(Silent::NoEngine));
    assert_eq!(engine.asked(), [MODELS]);
}

#[tokio::test]
async fn more_than_1_mib_is_no_answer() {
    let sized = |bytes: usize| {
        let models = models(&["a"]);
        let space = " ".repeat(bytes - models.len());
        Answer(200, "Server: llama.cpp\r\n", models + &space)
    };
    assert_eq!(ANSWER_LIMIT, 1024 * 1024);
    let engine = stand_in(vec![(MODELS, sized(ANSWER_LIMIT))], status(404));
    assert_eq!(names(list(&engine.address(), None).await), Ok(vec!["a".into()]));
    let engine = stand_in(vec![(MODELS, sized(ANSWER_LIMIT + 1))], status(404));
    assert_eq!(list(&engine.address(), None).await, Err(Silent::Slow));
}

#[tokio::test]
async fn one_that_never_answers_is_slow_after_2_s() {
    let engine = stand_in(vec![], Nothing);
    let started = Instant::now();
    assert_eq!(list(&engine.address(), None).await, Err(Silent::Slow));
    assert!(started.elapsed() >= Duration::from_secs(2), "{:?}", started.elapsed());
    assert_eq!(engine.asked(), [MODELS]);
}

#[tokio::test]
async fn the_time_is_for_all_questions_together() {
    let engine = StandIn::start(|path, _| {
        thread::sleep(Duration::from_millis(250));
        if path == MODELS { ok(models(&["a"])) } else { status(404) }
    });
    // Each of the three would do alone.
    let heard = list_within(&engine.address(), None, None, Duration::from_millis(600)).await;
    assert_eq!(heard, Err(Silent::Slow));
}

/// On Windows, `localhost` takes half a second to connect to one that listens only on IPv6.
#[tokio::test]
async fn connecting_takes_nothing_of_the_time() {
    // It takes a moment, for an answer that is there at once counts even with no time left.
    let slowly = |_: &str, _| {
        thread::sleep(Duration::from_millis(100));
        llama_cpp(&["a"])
    };
    let (_socket, engine) = loop {
        let (socket, port) = closed_port();
        if let Ok(listener) = TcpListener::bind(("::1", port)) {
            break (socket, StandIn::start_on(listener, slowly));
        }
    };
    let localhost = Address::read(&format!("localhost:{}", engine.port)).unwrap();
    // The rest is for a busy machine, so one of several times is enough.
    let mut heard = Err(Silent::Slow);
    for _ in 0..5 {
        heard = list_within(&localhost, None, None, Duration::from_millis(400)).await;
        if heard.is_ok() {
            break;
        }
    }
    assert_eq!(names(heard), one("a"));
}

#[tokio::test]
async fn a_401_and_a_403_need_a_key_or_another_one() {
    let key = Key::new("filler-key").unwrap();
    for code in [401, 403] {
        for (key, silent) in [(None, Silent::NeedsKey), (Some(&key), Silent::KeyRefused)] {
            let engine = stand_in(vec![], status(code));
            assert_eq!(list(&engine.address(), key).await, Err(silent));
            let again = list_again(&engine.address(), key, Kind::LlamaCpp).await;
            assert_eq!(again, Err(silent));
        }
    }
}

#[tokio::test]
async fn nobody_there_is_refused() {
    let (_socket, port) = closed_port();
    assert_eq!(list(&Address::here(port), None).await, Err(Silent::Refused));
}

/// So one whose name leads out of the home network by now is gone at once, not after two misses.
#[test]
fn only_what_can_be_otherwise_next_time_is_slow() {
    for (kind, silent) in [
        (io::ErrorKind::ConnectionRefused, Silent::Refused),
        (io::ErrorKind::PermissionDenied, Silent::NoEngine),
        (io::ErrorKind::TimedOut, Silent::Slow),
        (io::ErrorKind::NotFound, Silent::Slow),
        (io::ErrorKind::HostUnreachable, Silent::Slow),
    ] {
        assert_eq!(why_silent(&kind.into()), silent, "{kind:?}");
    }
}

#[tokio::test]
async fn the_key_goes_as_bearer_and_into_no_debug() {
    let engine = ollama();
    let key = Key::new("filler-key").unwrap();
    assert!(list(&engine.address(), Some(&key)).await.is_ok());
    let got = engine.got();
    assert_eq!(got.len(), 4);
    for got in got {
        assert_eq!(got.header("authorization"), Some("Bearer filler-key"), "{}", got.path);
    }
    assert_eq!(format!("{key:?}"), "…");
}

#[test]
fn a_key_is_of_visible_characters() {
    let longest = "k".repeat(512);
    for good in ["k", "sk-lm-Ab1:~!", &longest] {
        assert!(Key::new(good).is_some(), "{good}");
    }
    let too_long = longest.clone() + "k";
    for bad in ["", " ", "a b", " a", "a\n", "a\r\nb: c", "\u{7f}", "clé", &too_long] {
        assert!(Key::new(bad).is_none(), "{bad:?}");
    }
    assert!(Key::new("a") == Key::new("a") && Key::new("a") != Key::new("b"));
}

/// The proxy answers members on tasks that must be able to move between threads.
#[test]
fn asking_can_move_between_threads() {
    fn moves(_: impl Send) {}
    let address = Address::here(1);
    moves(list(&address, None));
    moves(list_again(&address, None, Kind::Other));
}

/// What it has loaded may change while it answers, and what it says of that comes last.
#[tokio::test]
async fn an_ollama_is_asked_what_runs_once_the_rest_is_known() {
    let is_unloaded = AtomicBool::new(false);
    let engine = StandIn::start(move |path, _| {
        let answers = ollama_answers();
        let running = match path {
            TAGS => {
                thread::sleep(Duration::from_millis(100)); // whoever does not wait asks meanwhile
                is_unloaded.store(true, SeqCst);
                None
            }
            RUNNING if is_unloaded.load(SeqCst) => Some(ok(r#"{"models":[]}"#)),
            _ => None,
        };
        let known = answers.iter().find(|(known, _)| *known == path);
        running.or(known.map(|(_, reply)| reply.clone())).unwrap_or(status(404))
    });
    let expected = listed(&[("a", Loaded::No), ("b", Loaded::No)]);
    let heard = list_again(&engine.address(), None, Kind::Ollama).await;
    assert_eq!(heard, Ok(expected));
    assert_eq!(engine.asked(), [MODELS, TAGS, RUNNING]);
}

// Following

/// A port of 127.0.0.1 that nobody listens on, nor can while the socket is there.
fn closed_port() -> (TcpSocket, u16) {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}

/// A follower, what it tells, and whether a request is said to be with every engine.
struct Rig {
    follower: Follower,
    news: Receiver<News>,
    is_busy: Arc<AtomicBool>,
}

impl Rig {
    fn new(pace: Pace, ports: Vec<u16>) -> Self {
        Self::told(pace, ports, |_| {})
    }

    /// `at_news` is called on the follower's thread, before anything else is asked.
    fn told(pace: Pace, ports: Vec<u16>, at_news: impl Fn(&News) + Send + Sync + 'static) -> Self {
        let is_busy = Arc::new(AtomicBool::new(false));
        let busy = is_busy.clone();
        Self { is_busy, ..Self::with(pace, ports, move |_| busy.load(SeqCst), at_news) }
    }

    /// `busy` is called on the follower's thread too. Nothing changes `is_busy` then.
    fn with(
        pace: Pace,
        ports: Vec<u16>,
        busy: impl Fn(EngineId) -> bool + Send + Sync + 'static,
        at_news: impl Fn(&News) + Send + Sync + 'static,
    ) -> Self {
        let (sender, news) = mpsc::channel();
        let sink = move |news| {
            at_news(&news);
            sender.send(news).ok();
        };
        let follower = start_at(pace, ports, Arc::new(busy), Arc::new(sink)).unwrap();
        Self { follower, news, is_busy: Arc::default() }
    }

    fn next(&self) -> News {
        self.news.recv_timeout(PATIENCE).expect("news")
    }

    #[track_caller]
    fn next_of(&self, id: u32) -> Listing {
        match self.next() {
            News::Heard { id: heard, result } if heard == EngineId(id) => result,
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn next_found(&self) -> Vec<(Address, Kind, usize)> {
        match self.next() {
            News::Found(found) => found,
            other => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn assert_no_news(&self) {
        assert_eq!(self.news.try_iter().collect::<Vec<_>>(), []);
    }
}

fn engine(id: u32, engine: &StandIn) -> (EngineId, Address, Option<Key>) {
    (EngineId(id), engine.address(), None)
}

/// One of a single question, which gives these replies one after the other, and then the last.
fn scripted(replies: Vec<Reply>) -> StandIn {
    StandIn::start(move |_, before| replies[before.min(replies.len() - 1)].clone())
}

fn one(name: &str) -> Result<Vec<String>, Silent> {
    Ok(vec![name.into()])
}

#[test]
fn news_comes_only_when_something_changed() {
    let is_other = Arc::new(AtomicBool::new(false));
    let other = is_other.clone();
    let asked = StandIn::start(move |_, _| {
        llama_cpp(if other.load(SeqCst) { &["b"] } else { &["a"] })
    });
    let rig = Rig::new(QUICK, vec![]);
    rig.follower.follow(vec![engine(1, &asked)]);
    assert_eq!(names(rig.next_of(1)), one("a"));
    asked.wait_for_more(5);
    rig.assert_no_news();
    is_other.store(true, SeqCst);
    assert_eq!(names(rig.next_of(1)), one("b"));

    // In the list again, it is the same one; beside it comes another.
    let second = scripted(vec![llama_cpp(&["c"])]);
    rig.follower.follow(vec![engine(2, &second), engine(1, &asked)]);
    assert_eq!(names(rig.next_of(2)), one("c"));
    asked.wait_for_more(5);
    rig.assert_no_news();

    // One that is no longer in it is not asked any more.
    rig.follower.follow(vec![engine(1, &asked)]);
    asked.wait_for_more(5);
    let count = second.count();
    asked.wait_for_more(5);
    assert_eq!(second.count(), count);
    rig.assert_no_news();
}

#[test]
fn an_engine_that_changed_its_kind_is_heard_as_what_it_is_now() {
    let is_ollama = Arc::new(AtomicBool::new(false));
    let now = is_ollama.clone();
    let answers = ollama_answers();
    let asked = StandIn::start(move |path, _| {
        if !now.load(SeqCst) {
            return llama_cpp(&["a"]);
        }
        let known = answers.iter().find(|(known, _)| *known == path);
        known.map_or(status(404), |(_, reply)| reply.clone())
    });
    let rig = Rig::new(QUICK, vec![]);
    rig.follower.follow(vec![engine(1, &asked)]);
    assert_eq!(rig.next_of(1).unwrap().0, Kind::LlamaCpp);
    is_ollama.store(true, SeqCst);
    let expected = listed(&[("a", Loaded::Yes), ("b", Loaded::No)]);
    assert_eq!(rig.next_of(1), Ok((Kind::Ollama, expected)));
}

/// How often the engine was asked something since the last call that others may write into a log as
/// an error.
fn asked_for_kind(engine: &StandIn) -> usize {
    let asked = engine.asked();
    let of = |path| asked.iter().filter(|asked| **asked == path).count();
    assert_eq!(of(VERSION), of(LM_STUDIO), "{asked:?}");
    of(VERSION)
}

#[test]
fn an_unknown_engine_is_asked_for_its_kind_at_first_and_after_a_silence() {
    for reply in [other_answers().remove(0).1, ok(GPT4ALL)] {
        let is_silent = Arc::new(AtomicBool::new(false));
        let silent = is_silent.clone();
        let asked = StandIn::start(move |path, _| match path {
            _ if silent.load(SeqCst) => status(503),
            MODELS => reply.clone(),
            _ => status(404),
        });
        let rig = Rig::new(QUICK, vec![]);
        rig.follower.follow(vec![engine(1, &asked)]);
        assert_eq!(rig.next_of(1).unwrap().0, Kind::Other);
        asked.wait_for_more(10);
        assert_eq!(asked_for_kind(&asked), 1);
        // Another one can be there after that, also if nobody was told of the silence.
        for is_busy in [true, false] {
            rig.is_busy.store(is_busy, SeqCst);
            is_silent.store(true, SeqCst);
            asked.wait_for_more(5);
            is_silent.store(false, SeqCst);
            asked.wait_for_more(10);
            assert_eq!(asked_for_kind(&asked), 1, "{is_busy}");
        }
        assert_eq!(rig.next_of(1), Err(Silent::Slow));
        assert_eq!(rig.next_of(1).unwrap().0, Kind::Other);
        // With another key it is as new.
        rig.follower.follow(vec![(EngineId(1), asked.address(), Key::new("another"))]);
        assert_eq!(rig.next_of(1).unwrap().0, Kind::Other);
        asked.wait_for_more(5);
        assert_eq!(asked_for_kind(&asked), 1);
        rig.assert_no_news();
    }
}

#[test]
fn an_unknown_engine_is_asked_for_its_kind_again_after_a_while() {
    let is_ollama = Arc::new(AtomicBool::new(false));
    let now = is_ollama.clone();
    // The list says nothing of the change.
    let answers = with(ollama_answers(), MODELS, ok(models(&["a"])));
    let asked = StandIn::start(move |path, _| {
        let known = answers.iter().find(|(known, _)| *known == path);
        let known = known.filter(|_| path == MODELS || now.load(SeqCst));
        known.map_or(status(404), |(_, reply)| reply.clone())
    });
    let rig = Rig::new(Pace { kind: Duration::from_millis(500), ..QUICK }, vec![]);
    rig.follower.follow(vec![engine(1, &asked)]);
    assert_eq!(rig.next_of(1), Ok((Kind::Other, listed(&[("a", Loaded::Unknown)]))));
    let times = |path: &str| asked.got().iter().filter(|got| got.path == path).count();
    wait_until("it is asked again", || times(VERSION) >= 3);
    is_ollama.store(true, SeqCst);
    assert_eq!(rig.next_of(1), Ok((Kind::Ollama, listed(&[("a", Loaded::Yes)]))));
}

/// Nobody has to wait for the next time that it is asked for its kind.
#[test]
fn an_unknown_engine_whose_list_changed_is_asked_for_its_kind_at_once() {
    let loaded = r#"{"data":[{"id":"a","status":{"value":"loaded"}}]}"#;
    let ollama = with(ollama_answers(), MODELS, ok(models(&["a"])));
    for (after, kind, loaded_now) in [
        (ollama, Kind::Ollama, Loaded::Yes),
        (vllm_answers(), Kind::Vllm, Loaded::Yes),
        (vec![(MODELS, llama_cpp(&["a"]))], Kind::LlamaCpp, Loaded::Yes),
        (lm_studio_answers(), Kind::LmStudio, Loaded::No),
        // It says no longer that the model is loaded.
        (other_answers(), Kind::Other, Loaded::Unknown),
    ] {
        let has_changed = Arc::new(AtomicBool::new(false));
        let changed = has_changed.clone();
        let asked = StandIn::start(move |path, _| {
            if !changed.load(SeqCst) {
                return if path == MODELS { ok(loaded) } else { status(404) };
            }
            let known = after.iter().find(|(known, _)| *known == path);
            known.map_or(status(404), |(_, reply)| reply.clone())
        });
        let rig = Rig::new(QUICK, vec![]);
        rig.follower.follow(vec![engine(1, &asked)]);
        assert_eq!(rig.next_of(1), Ok((Kind::Other, listed(&[("a", Loaded::Yes)]))));
        has_changed.store(true, SeqCst);
        let (now, models) = rig.next_of(1).unwrap();
        assert_eq!((now, models[0].loaded), (kind, loaded_now));
    }
}

#[test]
fn an_engine_with_another_key_or_address_is_asked_at_once() {
    let asked = StandIn::start(|_, _| llama_cpp(&["a"]));
    let second = StandIn::start(|_, _| llama_cpp(&["a"]));
    let rig = Rig::new(ONCE, vec![]);
    let with = |engine: &StandIn, key| vec![(EngineId(1), engine.address(), Key::new(key))];
    rig.follower.follow(with(&asked, "one"));
    assert_eq!(names(rig.next_of(1)), one("a"));
    rig.follower.follow(with(&asked, "one"));
    rig.follower.follow(with(&asked, "two"));
    assert_eq!(names(rig.next_of(1)), one("a"));
    rig.follower.follow(with(&second, "two"));
    assert_eq!(names(rig.next_of(1)), one("a"));
    let keys = |engine: &StandIn| -> Vec<_> {
        engine.got().iter().map(|got| got.header("authorization").unwrap().to_string()).collect()
    };
    assert_eq!(keys(&asked), ["Bearer one", "Bearer two"]);
    assert_eq!(keys(&second), ["Bearer two"]);
}

/// The first answer after that can be slow for reasons of its own.
#[test]
fn an_engine_with_another_key_is_what_it_was_until_it_says_otherwise() {
    let (a, b, slow) = (llama_cpp(&["a"]), llama_cpp(&["b"]), status(503));
    for (after, expected) in [
        (vec![slow.clone(), b], one("b")),
        // Something is told in any case.
        (vec![slow.clone(), a.clone()], one("a")),
        (vec![slow.clone(), slow], Err(Silent::Slow)),
        (vec![status(401)], Err(Silent::KeyRefused)),
    ] {
        let asked = scripted([vec![a.clone()], after].concat());
        let rig = Rig::new(Pace { follow: Duration::from_millis(200), ..ONCE }, vec![]);
        let with = |key| vec![(EngineId(1), asked.address(), Key::new(key))];
        rig.follower.follow(with("one"));
        assert_eq!(names(rig.next_of(1)), one("a"));
        rig.follower.follow(with("two"));
        assert_eq!(names(rig.next_of(1)), expected);
    }
}

#[test]
fn two_slow_answers_make_it_silent_but_none_while_it_is_busy() {
    let is_slow = Arc::new(AtomicBool::new(false));
    let slow = is_slow.clone();
    let missed = Arc::new(Mutex::new(0));
    let misses = missed.clone();
    let asked = Arc::new(StandIn::start(move |_, _| {
        if !slow.load(SeqCst) {
            return llama_cpp(&["a"]);
        }
        *misses.lock().unwrap() += 1;
        status(503)
    }));
    let (told, misses) = (Arc::new(Mutex::new(0)), missed.clone());
    let at_news = told.clone();
    let rig = Rig::told(QUICK, vec![], move |_| {
        *at_news.lock().unwrap() = *misses.lock().unwrap();
    });
    rig.follower.follow(vec![engine(1, &asked)]);
    assert_eq!(names(rig.next_of(1)), one("a"));

    rig.is_busy.store(true, SeqCst);
    is_slow.store(true, SeqCst);
    asked.wait_for_more(6);
    rig.assert_no_news();
    // It answers again, so that what comes is counted from the start.
    is_slow.store(false, SeqCst);
    asked.wait_for_more(3);
    rig.is_busy.store(false, SeqCst);
    asked.wait_for_more(3);
    rig.assert_no_news();

    *missed.lock().unwrap() = 0;
    is_slow.store(true, SeqCst);
    assert_eq!(rig.next_of(1), Err(Silent::Slow));
    assert_eq!(*told.lock().unwrap(), 2, "slow answers until it was told");
    asked.wait_for_more(3);
    rig.assert_no_news();
    is_slow.store(false, SeqCst);
    assert_eq!(names(rig.next_of(1)), one("a"));
}

#[test]
fn a_good_answer_sets_the_count_of_slow_ones_back() {
    let (good, slow) = (llama_cpp(&["a"]), status(503));
    let replies =
        vec![good.clone(), slow.clone(), good.clone(), slow.clone(), good, slow, llama_cpp(&["b"])];
    let asked = scripted(replies);
    let rig = Rig::new(QUICK, vec![]);
    rig.follower.follow(vec![engine(1, &asked)]);
    assert_eq!(names(rig.next_of(1)), one("a"));
    assert_eq!(names(rig.next_of(1)), one("b"));
}

#[test]
fn the_first_slow_answer_of_a_new_engine_is_told() {
    let asked = scripted(vec![status(503)]);
    let rig = Rig::new(ONCE, vec![]);
    rig.is_busy.store(true, SeqCst);
    rig.follower.follow(vec![engine(1, &asked)]);
    assert_eq!(rig.next_of(1), Err(Silent::Slow));
}

/// The address of an engine that answers once, and by then listens no more.
fn answers_once() -> Address {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = Address::here(listener.local_addr().unwrap().port());
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        drop(listener);
        answer(stream, &Record::default(), &|_, _| llama_cpp(&["a"]));
    });
    address
}

/// Counts how often the follower wants to know whether a request is with an engine: once before
/// each question, and once more after one that failed.
fn counted(is_busy: &Arc<AtomicBool>) -> (Arc<AtomicUsize>, impl Fn(EngineId) -> bool + use<>) {
    let (count, is_busy) = (Arc::new(AtomicUsize::new(0)), is_busy.clone());
    let counts = count.clone();
    (count, move |_| {
        counts.fetch_add(1, SeqCst);
        is_busy.load(SeqCst)
    })
}

#[test]
fn a_refused_connection_is_told_at_once() {
    let (count, busy) = counted(&Arc::default());
    let rig = Rig::with(QUICK, vec![], busy, |_| {});
    rig.follower.follow(vec![(EngineId(1), answers_once(), None)]);
    assert_eq!(names(rig.next_of(1)), one("a"));
    assert_eq!(rig.next_of(1), Err(Silent::Refused));
    let asked = count.load(SeqCst);
    assert!(asked < 5, "it was refused twice: {asked}");
}

/// On Windows one whose queue of connections is full looks like one that is gone.
#[test]
fn a_refused_connection_is_not_told_while_the_engine_works() {
    let is_busy = Arc::new(AtomicBool::new(true));
    let (count, busy) = counted(&is_busy);
    let rig = Rig::with(QUICK, vec![], busy, |_| {});
    rig.follower.follow(vec![(EngineId(1), answers_once(), None)]);
    assert_eq!(names(rig.next_of(1)), one("a"));
    wait_until("it is refused twice", || count.load(SeqCst) >= 4);
    rig.assert_no_news();
    is_busy.store(false, SeqCst);
    assert_eq!(rig.next_of(1), Err(Silent::Refused));
}

#[test]
fn an_engine_that_does_not_answer_holds_up_no_other() {
    let silent = stand_in(vec![], Nothing);
    let asked = scripted(vec![llama_cpp(&["a"])]);
    let rig = Rig::new(QUICK, vec![silent.port]);
    rig.follower.look(false);
    silent.wait_for_requests(1);
    rig.follower.follow(vec![engine(1, &silent), engine(2, &asked)]);
    assert_eq!(names(rig.next_of(2)), one("a"));
}

#[test]
fn look_finds_only_engines_on_the_ports_given() {
    let found = ollama();
    let embedding = r#"{"models":[
        {"type":"llm","key":"a","loaded_instances":[]},
        {"type":"embedding","key":"b","loaded_instances":[]}
    ]}"#;
    let answers = vec![(MODELS, ok(models(&["a", "b"]))), (LM_STUDIO, ok(embedding))];
    let second = stand_in(answers, ok(ERROR));
    let (_socket, closed) = closed_port();
    let (no_engine, locked) = (stand_in(vec![], ok(ERROR)), stand_in(vec![], status(401)));
    let (followed, elsewhere) = (scripted(vec![llama_cpp(&["a"])]), ollama());

    let looked_at =
        [&found, &no_engine, &locked, &followed, &second].map(|engine| engine.port).to_vec();
    let rig = Rig::new(ONCE, [vec![closed], looked_at].concat());
    // The same place by another name.
    let localhost = Address::read(&format!("localhost:{}", followed.port)).unwrap();
    rig.follower.follow(vec![(EngineId(1), localhost, None)]);
    assert_eq!(names(rig.next_of(1)), one("a"));
    assert_eq!(found.count(), 0, "nobody looks before being told to");
    rig.follower.look(false);
    let expected = vec![(found.address(), Kind::Ollama, 2), (second.address(), Kind::LmStudio, 2)];
    assert_eq!(rig.next_found(), expected);
    assert_eq!((followed.count(), elsewhere.count()), (1, 0));

    // One that is followed from now on is no longer among them.
    rig.follower.follow(vec![engine(1, &followed), engine(2, &found)]);
    assert_eq!(rig.next_found(), [(second.address(), Kind::LmStudio, 2)]);
}

/// It can be there before the app, which then has no port, and would be taken for the app itself.
#[test]
fn an_engine_at_the_port_of_the_app_is_not_looked_for() {
    let (own, other) = (scripted(vec![llama_cpp(&["a"])]), scripted(vec![llama_cpp(&["b"])]));
    let rig = Rig::new(ONCE, vec![own.port, other.port]);
    rig.follower.set_own_port(own.port);
    rig.follower.look(false);
    assert_eq!(rig.next_found(), [(other.address(), Kind::LlamaCpp, 1)]);
    assert_eq!(own.count(), 0);
    // The app gets another port. What was found there is not found any more.
    rig.follower.set_own_port(other.port);
    assert_eq!(rig.next_found(), []);
    rig.follower.look(false);
    assert_eq!(rig.next_found(), [(own.address(), Kind::LlamaCpp, 1)]);
    assert_eq!(other.count(), 1);
    // One that is in use is followed wherever it is.
    rig.follower.follow(vec![engine(1, &other)]);
    assert_eq!(names(rig.next_of(1)), one("b"));
}

#[test]
fn what_is_found_is_told_only_when_it_changed() {
    let is_there = Arc::new(AtomicBool::new(false));
    let there = is_there.clone();
    let looked = StandIn::start(move |_, _| {
        if there.load(SeqCst) { llama_cpp(&["a"]) } else { status(404) }
    });
    let rig = Rig::new(QUICK, vec![looked.port]);
    rig.follower.look(true);
    looked.wait_for_more(3);
    rig.assert_no_news();
    is_there.store(true, SeqCst);
    assert_eq!(rig.next_found(), [(looked.address(), Kind::LlamaCpp, 1)]);
    looked.wait_for_more(3);
    rig.assert_no_news();
    is_there.store(false, SeqCst);
    assert_eq!(rig.next_found(), []);
}

/// Else one that is looked at too often would never be found.
#[test]
fn a_look_that_takes_longer_than_its_pace_is_finished() {
    let looked = StandIn::start(|_, _| {
        thread::sleep(Duration::from_millis(200));
        llama_cpp(&["a"])
    });
    let rig = Rig::new(QUICK, vec![looked.port]);
    rig.follower.look(true);
    assert_eq!(rig.next_found(), [(looked.address(), Kind::LlamaCpp, 1)]);
}

#[test]
fn looking_stops_when_it_is_told_to() {
    let looked = scripted(vec![llama_cpp(&["a"])]);
    // Asked at the same pace, it tells the time.
    let clock = scripted(vec![llama_cpp(&["b"])]);
    let rig = Rig::new(QUICK, vec![looked.port]);
    rig.follower.follow(vec![engine(1, &clock)]);
    rig.follower.look(true);
    looked.wait_for_requests(4);
    rig.follower.look(false);
    let before = looked.count();
    clock.wait_for_more(20);
    // One under way, one that had just begun when it was told, and the last one.
    assert!(looked.count() <= before + 3, "{before}, then {}", looked.count());
}

/// Neither waiting for it nor reading from it goes on for ever.
fn next_connection(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let mut stream = None;
    wait_until("somebody connects", || {
        stream = listener.accept().ok();
        stream.is_some()
    });
    let (stream, _) = stream.unwrap();
    stream.set_nonblocking(false).unwrap(); // Windows hands it down from the listener
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream
}

/// Both are ready when the follower's thread gets to look: the end of one look, and the order for
/// another.
#[test]
fn a_look_that_is_ordered_when_another_one_ends_is_not_lost() {
    for _ in 0..20 {
        let looked = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = looked.local_addr().unwrap().port();
        let clock = scripted(vec![llama_cpp(&["a"])]);
        let (gate, is_at_gate) = (Arc::new(Mutex::new(())), Arc::new(AtomicBool::new(false)));
        let (held, waits) = (gate.clone(), is_at_gate.clone());
        // Asked at its own quick pace, the other engine leads the thread to the gate.
        let busy = move |_| {
            waits.store(true, SeqCst);
            drop(held.lock());
            waits.store(false, SeqCst);
            false
        };
        let rig = Rig::with(QUICK, vec![port], busy, |_| {});
        rig.follower.follow(vec![engine(1, &clock)]);
        rig.follower.look(false);
        let stream = next_connection(&looked);
        // The question has to be there: behind the gate the thread would never send it.
        assert_eq!(stream.peek(&mut [0]).unwrap(), 1);
        let closed = gate.lock().unwrap();
        // It may have passed the gate already when this was closed.
        wait_until("the thread is at the gate", || is_at_gate.load(SeqCst));
        answer(stream, &Record::default(), &|_, _| llama_cpp(&["b"]));
        rig.follower.look(false);
        drop(closed);
        next_connection(&looked);
    }
}

#[test]
fn a_panic_at_news_or_at_busy_ends_nothing() {
    let (found, followed) = (ollama(), scripted(vec![llama_cpp(&["a"])]));
    let (panics_at_news, panics_at_busy) = (AtomicUsize::new(2), AtomicUsize::new(1));
    let panic_while = |left: &AtomicUsize| {
        let is_left = left.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok();
        assert!(!is_left, "as the test wants it");
    };
    let busy = move |_| {
        panic_while(&panics_at_busy);
        false
    };
    let rig = Rig::with(QUICK, vec![found.port], busy, move |_| panic_while(&panics_at_news));
    // What was not heard is told again.
    rig.follower.follow(vec![engine(1, &followed)]);
    assert_eq!(names(rig.next_of(1)), one("a"));
    rig.follower.look(true);
    assert_eq!(rig.next_found(), [(found.address(), Kind::Ollama, 2)]);
}

#[test]
fn a_panic_at_what_is_found_ends_nothing() {
    let found = ollama();
    let has_panicked = AtomicBool::new(false);
    let at_news = move |_: &News| assert!(has_panicked.swap(true, SeqCst), "as the test wants it");
    let rig = Rig::told(QUICK, vec![found.port], at_news);
    rig.follower.look(true);
    assert_eq!(rig.next_found(), [(found.address(), Kind::Ollama, 2)]);
}

#[test]
fn looking_can_stop_without_a_last_look() {
    let looked = scripted(vec![llama_cpp(&["a"])]);
    let clock = scripted(vec![llama_cpp(&["b"])]);
    let rig = Rig::new(Pace { look: Duration::from_millis(100), ..QUICK }, vec![looked.port]);
    rig.follower.follow(vec![engine(1, &clock)]);
    rig.follower.look(true);
    looked.wait_for_requests(2);
    rig.follower.stop_looking();
    clock.wait_for_more(2); // so that the order has arrived
    let before = looked.count();
    clock.wait_for_more(20);
    assert_eq!(looked.count(), before);
}

/// Where a name leads is looked at in the tests of [`Address`]: here nothing is looked up.
#[test]
fn an_address_is_followed_to_where_it_leads() {
    let rig = Rig::new(QUICK, vec![]);
    for (lookup, typed, leads) in
        [(1, "127.0.0.1:80", Leads::Here), (2, "192.168.0.2:80", Leads::Home)]
    {
        let lookup = LookupId(lookup);
        rig.follower.trace(lookup, Address::read(typed).unwrap());
        assert_eq!(rig.next(), News::Traced { lookup, leads });
    }
}

#[tokio::test]
async fn a_panic_while_a_name_is_looked_up_says_that_nobody_knows() {
    assert_eq!(or_nowhere(async { Leads::Elsewhere }).await, Leads::Elsewhere);
    assert_eq!(or_nowhere(async { panic!("as the test wants it") }).await, Leads::Nowhere);
}

#[test]
fn dropping_the_follower_ends_its_thread() {
    // Most of a second is for a busy machine, so most of several times are enough.
    let is_quick = |_: &usize| {
        let (followed, looked) = (stand_in(vec![], Nothing), stand_in(vec![], Nothing));
        let rig = Rig::new(QUICK, vec![looked.port]);
        rig.follower.follow(vec![engine(1, &followed)]);
        rig.follower.look(true);
        followed.wait_for_requests(1);
        looked.wait_for_requests(1);
        let started = Instant::now();
        drop(rig.follower);
        let took = started.elapsed();
        // The thread had the only other one, and is gone.
        assert_eq!(rig.news.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        took < Duration::from_secs(1)
    };
    let quick = (0..5).filter(is_quick).count();
    assert!(quick >= 3, "{quick} of 5");
}
