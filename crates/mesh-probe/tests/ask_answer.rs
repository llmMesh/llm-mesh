//! `ask` and `answer` as functions, on a private network on 127.0.0.1: against each other, and each
//! against another end that the test plays by hand. That one writes HTTP as text, and takes paths,
//! headers and statuses from `wire`, as the app does.

// The program is no library, so its parts are taken in here.
#[path = "../src/answer.rs"]
mod answer;
#[path = "../src/ask.rs"]
mod ask;
#[allow(dead_code)] // only what runs a node uses all of it
#[path = "../src/friends.rs"]
mod friends;
#[allow(dead_code)] // `run` uses more of it
#[path = "../src/report.rs"]
mod report;
#[path = "../src/session.rs"]
mod session;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mesh_net::wire::{self, PeerModel, PeerStatus, StatusLines};
use mesh_net::{
    Handle, Identity, Incoming, InviteCode, Link, MemberState, MemberStream, Need, Options, PeerId,
    TestNet, start,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{sleep, timeout};

use answer::Answer;
use ask::{Ask, Prompt};
use report::{Lines, Report, quoted};
use session::Session;

/// How long two members may take to find each other.
const MEETING: Duration = Duration::from_secs(60);
/// How long a test waits for what should happen at once.
const PATIENCE: Duration = Duration::from_secs(10);
/// Neither occurs anywhere by chance.
const MODEL: &str = "Some Model Zoé";
const PROMPT: &str = "Vq7-prompt-marker";

/// For all tests here. Those of one network do not meet those of another.
static NET: LazyLock<TestNet> = LazyLock::new(|| TestNet::start(3));

/// A folder under `target`, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("ask-answer-{}-{number}", std::process::id());
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn node(code: &InviteCode) -> Handle {
    let folder = Folder::new();
    let (identity, _) = Identity::load_or_create(&folder.0).unwrap();
    let node = start(Options::on_test_net(identity, &NET)).unwrap();
    node.join(code.clone(), Vec::new());
    node
}

fn id_of(node: &Handle) -> PeerId {
    node.status().node.peer_id
}

/// One of the two commands, as it runs on a thread of its own.
struct Tool {
    id: PeerId,
    lines: Arc<Mutex<Vec<(Instant, String)>>>,
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<bool>,
}

impl Tool {
    fn start(
        code: &InviteCode,
        command: impl FnOnce(&Session, &mut Report) -> bool + Send + 'static,
    ) -> Self {
        let (node, code) = (node(code), code.clone());
        let id = id_of(&node);
        let lines = Arc::<Mutex<Vec<_>>>::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (written, stopped) = (lines.clone(), stop.clone());
        let thread = thread::spawn(move || {
            let lines = Lines::new(Instant::now(), move |line| {
                written.lock().unwrap().push((Instant::now(), line.into()));
                true
            });
            let session = Session {
                node: &node,
                network: code.network_id(),
                name: "a tool",
                lines: &lines,
                friends: None,
                stop: &stopped,
                hold: None,
            };
            command(&session, &mut Report::default())
        });
        Self {
            id,
            lines,
            stop,
            thread,
        }
    }

    fn ask(code: &InviteCode, model: &str, wait: Duration) -> Self {
        Self::ask_for(code, model, wait, MEETING)
    }

    fn ask_for(code: &InviteCode, model: &str, wait: Duration, answer: Duration) -> Self {
        let ask = Ask {
            model: model.into(),
            prompt: Prompt(PROMPT.into()),
            wait,
            answer,
            max_tokens: None,
        };
        Self::start(code, move |session, report| ask::run(session, report, &ask))
    }

    fn answer(code: &InviteCode, slow: bool) -> Self {
        let answer = Answer {
            model: MODEL.into(),
            slow,
        };
        Self::start(code, move |session, report| {
            answer::run(session, report, answer)
        })
    }

    /// As Ctrl+C does.
    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Whether it succeeded, and its lines without their times.
    #[track_caller]
    fn end(self) -> (bool, Vec<String>) {
        let deadline = Instant::now() + MEETING;
        while !self.thread.is_finished() {
            assert!(Instant::now() < deadline, "{:#?}", self.lines.lock());
            thread::sleep(Duration::from_millis(5));
        }
        let succeeded = self.thread.join().unwrap();
        let lines = self.lines.lock().unwrap();
        (
            succeeded,
            lines.iter().map(|(_, line)| bare(line)).collect(),
        )
    }

    /// Waits for the `nth` line, from 0, that begins so. Returns it, and when it came.
    #[track_caller]
    fn line(&self, begin: &str, nth: usize, within: Duration) -> (Instant, String) {
        let deadline = Instant::now() + within;
        loop {
            let lines = self.lines.lock().unwrap().clone();
            let mut wanted = lines
                .iter()
                .filter(|(_, line)| bare(line).starts_with(begin));
            if let Some((at, line)) = wanted.nth(nth) {
                return (*at, bare(line));
            }
            assert!(Instant::now() < deadline, "no {begin} {nth}: {lines:#?}");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A line without its time, which it must have.
#[track_caller]
fn bare(line: &str) -> String {
    let (at, what) = line.split_once(' ').unwrap();
    assert!(at.starts_with("T+"), "{line}");
    what.into()
}

/// Those of the lines that `ask` and `answer` have beside those of `run`.
fn own(lines: &[String]) -> Vec<&str> {
    let of_run = [
        "NODE",
        "NETWORK",
        "MEMBER",
        "MEMBER_GONE",
        "TICK",
        "STEP",
        "STOP",
    ];
    let is_own = |line: &&str| !of_run.contains(&line.split(' ').next().unwrap());
    lines.iter().map(String::as_str).filter(is_own).collect()
}

/// `line` up to a field whose value changes, which has to be the last that is compared.
fn before<'a>(line: &'a str, field: &str) -> &'a str {
    line.split_once(field).unwrap_or_else(|| panic!("{line}")).0
}

fn run<T>(within: Duration, what: &str, work: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let done = runtime.block_on(async { timeout(within, work).await });
    done.unwrap_or_else(|_| panic!("not within {within:?}: {what}"))
}

/// A member that the test plays.
struct Member {
    node: Handle,
    incoming: Incoming,
    /// How often it was asked for its status.
    told: u32,
    /// There is a stream, but nothing was asked on it so far.
    awaits_request: bool,
}

impl Member {
    fn new(code: &InviteCode) -> Self {
        let node = node(code);
        let incoming = node.take_incoming().unwrap();
        Self {
            node,
            incoming,
            told: 0,
            awaits_request: false,
        }
    }

    /// Says `status` to whoever asks for it, until there is a request for a model. Returns that one.
    async fn asked(&mut self, status: &PeerStatus) -> (MemberStream, String) {
        loop {
            let mut stream = self.incoming.next().await.unwrap();
            stream.hold();
            self.awaits_request = true;
            let mut request = Vec::new();
            while !is_whole(&request) && stream.read_buf(&mut request).await.is_ok_and(|n| n > 0) {}
            self.awaits_request = false;
            if !is_whole(&request) {
                continue; // Its connection was given up for another: it is sent again.
            }
            let request = String::from_utf8(request).unwrap();
            if !request.starts_with("GET") {
                return (stream, request);
            }
            assert!(request.starts_with(&format!("GET {} HTTP/1.1\r\n", wire::STATUS_PATH)));
            self.told += 1;
            let line = String::from_utf8(status.to_line()).unwrap();
            let answer = HEAD.to_owned() + &chunk(&line);
            // The other end lets it go once it has read this.
            if stream.write_all(answer.as_bytes()).await.is_ok() {
                let _ = stream.read(&mut [0]).await;
            }
        }
    }

    #[track_caller]
    fn meet(&self, peer: PeerId) {
        let deadline = Instant::now() + MEETING;
        while !self.node.status().networks.iter().any(|network| {
            network.members.iter().any(|member| {
                let is_direct = matches!(member.link, Link::Direct { .. });
                member.peer_id == peer && member.state == MemberState::Verified && is_direct
            })
        }) {
            assert!(Instant::now() < deadline, "{:#?}", self.node.status());
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Two that dial each other at once have two connections for a moment, and the one that is closed
    /// takes along each stream that the other end does not hold yet. So what is lost is sent again,
    /// here and below.
    fn open(&self, peer: PeerId, request: &str) -> MemberStream {
        let streams = self.node.streams();
        run(PATIENCE, "a stream", async {
            loop {
                if let Ok(mut stream) = streams.open(peer, Need::Direct).await
                    && stream.write_all(request.as_bytes()).await.is_ok()
                {
                    return stream;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
    }

    /// The whole answer to a request.
    fn ask(&self, peer: PeerId, request: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let mut stream = self.open(peer, request);
            let mut answer = Vec::new();
            let read = run(PATIENCE, "an answer", stream.read_to_end(&mut answer));
            // One that has begun is held.
            if read.is_ok() || !answer.is_empty() {
                read.unwrap();
                return String::from_utf8(answer).unwrap();
            }
            assert!(Instant::now() < deadline, "no answer: {read:?}");
        }
    }
}

/// A status stream as the other end reads it.
struct Statuses<'a> {
    member: &'a Member,
    peer: PeerId,
    stream: MemberStream,
    lines: StatusLines,
    read: String,
}

impl<'a> Statuses<'a> {
    fn open(member: &'a Member, peer: PeerId) -> Self {
        let request = format!("GET {} HTTP/1.1\r\n\r\n", wire::STATUS_PATH);
        Self {
            member,
            peer,
            stream: member.open(peer, &request),
            lines: StatusLines::default(),
            read: String::new(),
        }
    }

    /// The next one, asked for again if the connection was given up for another.
    #[track_caller]
    fn next(&mut self, within: Duration) -> PeerStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.read(within) {
                return status;
            }
            assert!(Instant::now() < deadline, "no status stream lasts");
            *self = Self::open(self.member, self.peer);
        }
    }

    /// Each comes in a chunk of its own. `None` if the connection was lost, or if the stream ended
    /// with nothing read: the other end drops one that is too many.
    #[track_caller]
    fn read(&mut self, within: Duration) -> Option<PeerStatus> {
        run(within, "a status", async {
            loop {
                if let Some(at) = self.read.find("{\"name\"")
                    && let Some(end) = self.read[at..].find('\n')
                {
                    let line = self.read[at..=at + end].to_string();
                    self.read.drain(..=at + end);
                    return Some(self.lines.push(line.as_bytes()).unwrap().remove(0));
                }
                let mut bytes = [0; 4096];
                let count = self.stream.read(&mut bytes).await.ok()?;
                if count == 0 {
                    assert!(self.read.is_empty(), "the end of {:?}", self.read);
                    return None;
                }
                self.read += str::from_utf8(&bytes[..count]).unwrap();
            }
        })
    }

    #[track_caller]
    fn until(&mut self, running: u32, waiting: u32) {
        let mut last = None;
        for _ in 0..5 {
            let status = self.next(PATIENCE);
            if (status.running, status.waiting) == (running, waiting) {
                // A request for the model waits for the same ones.
                let model = &status.models[0];
                assert_eq!((model.running, model.waiting), (running, waiting));
                return;
            }
            last = Some(status);
        }
        panic!("not {running} and {waiting}: {last:?}");
    }
}

/// A request for a chat as the app makes it from one that a program sent.
fn chat(named: Option<&str>, body: &str) -> String {
    post(wire::GENERATION_PATHS[0], named, body)
}

fn post(path: &str, named: Option<&str>, body: &str) -> String {
    let named = named.map(|name| format!("{}: {name}\r\n", wire::MODEL_HEADER));
    format!(
        "POST {path} HTTP/1.1\r\ncontent-type: application/json\r\n{}content-length: {}\r\n\r\n{body}",
        named.unwrap_or_default(),
        body.len()
    )
}

const STREAMED: &str = r#"{"stream":true,"messages":[{"role":"user","content":"hi"}]}"#;

/// Neither a code nor an address, and one line.
#[track_caller]
fn assert_nothing_leaks(code: &InviteCode, lines: &[String]) {
    for line in lines {
        assert!(InviteCode::find_in(line).is_none(), "a line holds the code");
        assert!(!line.contains(&code.to_string()));
        assert!(
            !line.contains("127.0.0.1") && !line.contains("/ip"),
            "{line}"
        );
        assert!(!line.contains(PROMPT), "{line}");
        assert!(!line.contains(['\n', '\r']), "{line:?}");
    }
}

#[test]
fn the_fixed_text_arrives_in_the_pieces_it_was_sent_in() {
    let code = InviteCode::generate();
    let answers = Tool::answer(&code, false);
    // Names are compared as the app does it.
    let asks = Tool::ask(&code, " some MODEL zoé ", MEETING);
    let (asker, answerer) = (asks.id, answers.id);
    let (succeeded, asked) = asks.end();
    assert!(succeeded, "{asked:#?}");
    answers.line("ENDED", 0, PATIENCE);
    answers.stop();
    let (succeeded, answered) = answers.end();
    assert!(succeeded, "{answered:#?}");

    let pieces = answer::pieces(false);
    let text = quoted(&pieces.concat());
    let count = pieces.concat().chars().count();
    let mut own_lines = own(&asked);
    let last = own_lines.pop().unwrap();
    assert_eq!(
        own_lines,
        [
            &format!("ASKED peer={answerer} model=\"{MODEL}\""),
            "FIRST_PIECE",
            &format!("PIECE n={}", pieces.len()),
            &format!("TEXT chars={count} text={text}"),
        ]
    );
    assert_eq!(before(last, " secs="), "ANSWERED status=200");
    assert!(last.ends_with(" outcome=whole"), "{last}");
    assert!(asked.last().unwrap().starts_with("STOP reason=done"));
    assert_eq!(
        own(&answered),
        [
            format!("REQUEST peer={asker}"),
            format!("ENDED outcome=done peer={asker}"),
        ]
    );
    assert!(answered.last().unwrap().starts_with("STOP reason=signal"));
    for lines in [&asked, &answered] {
        // So that whoever checks sees how the two were connected.
        assert!(lines.iter().any(|line| line.contains("state=verified")));
        assert_nothing_leaks(&code, lines);
    }
}

#[test]
fn who_answers_slowly_sees_within_a_second_that_the_asker_has_left() {
    let code = InviteCode::generate();
    let answers = Tool::answer(&code, true);
    let asks = Tool::ask(&code, MODEL, MEETING);
    let (first, _) = asks.line("FIRST_PIECE", 0, MEETING);
    let (request, _) = answers.line("REQUEST", 0, PATIENCE);
    assert!(first - request >= Duration::from_millis(900), "too soon");
    thread::sleep(Duration::from_millis(1500));
    let stopped = Instant::now();
    asks.stop();
    let asker = asks.id;
    let (ended, line) = answers.line("ENDED", 0, PATIENCE);
    assert_eq!(line, format!("ENDED outcome=left peer={asker}"));
    // It looks five times a second whether it is to stop.
    let took = ended.saturating_duration_since(stopped);
    assert!(took < Duration::from_secs(1), "{took:?}");
    let (succeeded, lines) = asks.end();
    assert!(!succeeded, "{lines:#?}");
    assert!(lines.last().unwrap().starts_with("STOP reason=signal"));
    assert_nothing_leaks(&code, &lines);
    // It left the network too, and did not only go away.
    answers.line(&format!("MEMBER_GONE peer={asker}"), 0, PATIENCE);
    answers.stop();
    assert!(answers.end().0);
}

/// What the app's own statuses and requests look like, and what it may get for them.
#[test]
fn it_answers_as_a_machine_that_has_a_model() {
    let code = InviteCode::generate();
    let (answers, member) = (Tool::answer(&code, false), Member::new(&code));
    member.meet(answers.id);
    let mut statuses = Statuses::open(&member, answers.id);
    let idle = PeerStatus {
        name: "a tool".into(),
        sharing: true,
        models: vec![model(MODEL)],
        running: 0,
        waiting: 0,
    };
    assert_eq!(statuses.next(PATIENCE), idle);

    // A program that names no model, one that names it in its own way, and one with an empty name.
    let named = STREAMED.replacen('{', r#"{"model":" SOME model zoÉ","#, 1);
    let open = STREAMED.replacen('{', r#"{"model":"","#, 1);
    let null = STREAMED.replacen('{', r#"{"model":null,"#, 1);
    // The last one counts, as in the app.
    let twice = STREAMED.replacen(
        '{',
        r#"{"model":"another","model":"some model zo\u00e9","#,
        1,
    );
    // It takes neither a stack nor memory for each of them.
    let deep = "[".repeat(1 << 20) + &"]".repeat(1 << 20);
    let deep = STREAMED.replacen('{', &format!(r#"{{"x":{deep},"#), 1);
    for body in [STREAMED, &named, &open, &null, &twice, &deep] {
        let answer = member.ask(answers.id, &chat(Some(MODEL), body));
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
        assert!(
            answer.contains("content-type: text/event-stream\r\n"),
            "{answer}"
        );
        for piece in answer::pieces(false) {
            let delta = format!(r#""delta":{{"content":{}}}"#, quoted(&piece));
            assert!(answer.contains(&delta), "{answer}");
        }
        assert!(answer.contains("data: [DONE]\n\n"), "{answer}");
        assert!(answer.ends_with("\r\n0\r\n\r\n"), "{answer}");
    }
    let whole = STREAMED.replace("true", "false");
    let answer = member.ask(answers.id, &chat(Some(MODEL), &whole));
    assert!(
        answer.contains("content-type: application/json\r\n"),
        "{answer}"
    );
    let text = quoted(&answer::pieces(false).concat());
    assert!(answer.contains(&format!(r#""content":{text}"#)), "{answer}");
    let ended = answers.line("ENDED", 6, PATIENCE).1;
    assert!(ended.starts_with("ENDED outcome=done"), "{ended}");
}

#[test]
fn it_refuses_what_a_machine_with_that_model_refuses() {
    let code = InviteCode::generate();
    let (answers, member) = (Tool::answer(&code, false), Member::new(&code));
    member.meet(answers.id);
    let other = STREAMED.replacen('{', r#"{"model":"another","#, 1);
    let number = STREAMED.replacen('{', r#"{"model":7,"#, 1);
    let get = |path: &str| format!("GET {path} HTTP/1.1\r\n\r\n");
    for (request, status, error) in [
        (get("/v1/models"), 404, "not_found"),
        (get(wire::GENERATION_PATHS[0]), 404, "not_found"),
        (get("/"), 404, "not_found"),
        (
            post("/v1/embeddings", Some(MODEL), STREAMED),
            404,
            "not_found",
        ),
        (post(wire::STATUS_PATH, None, ""), 404, "not_found"),
        (chat(None, STREAMED), 400, "model_required"),
        (chat(Some("another"), STREAMED), 404, "model_not_found"),
        (chat(Some(MODEL), &other), 404, "model_not_found"),
        (chat(Some(MODEL), &number), 400, "invalid_model"),
        (chat(Some(MODEL), "[]"), 400, "invalid_json"),
        (chat(Some(MODEL), r#""text""#), 400, "invalid_json"),
        (chat(Some(MODEL), "{}{}"), 400, "invalid_json"),
        (chat(Some(MODEL), &STREAMED[..20]), 400, "invalid_json"),
        (chat(Some(MODEL), ""), 400, "invalid_json"),
    ] {
        let answer = member.ask(answers.id, &request);
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status} ")),
            "{request}: {answer}"
        );
        let body = answer.split_once("\r\n\r\n").unwrap().1;
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["error"]["code"], error, "{request}");
    }
    // One that says itself that it is too long is not read.
    let long = chat(Some(MODEL), "").replace(
        "content-length: 0",
        &format!("content-length: {}", wire::MAX_BODY + 1),
    );
    let mut stream = member.open(answers.id, &long);
    let mut begin = [0; 12];
    run(PATIENCE, "a refusal", stream.read_exact(&mut begin)).unwrap();
    assert_eq!(&begin, b"HTTP/1.1 413");

    assert_eq!(
        answers.line("REFUSED", 0, PATIENCE).1,
        format!("REFUSED status=404 peer={}", id_of(&member.node))
    );
    answers.line("REFUSED status=413", 0, PATIENCE);
    answers.stop();
    let (_, lines) = answers.end();
    assert!(
        !lines.iter().any(|line| line.starts_with("REQUEST")),
        "{lines:#?}"
    );
}

#[test]
fn one_member_has_eight_streams_at_most() {
    let code = InviteCode::generate();
    let (answers, member) = (Tool::answer(&code, false), Member::new(&code));
    member.meet(answers.id);
    let mut open: Vec<_> = (0..8)
        .map(|_| Statuses::open(&member, answers.id))
        .collect();
    for statuses in &mut open {
        statuses.next(PATIENCE);
    }
    let one_more = || {
        let mut stream = member.open(answers.id, "GET / HTTP/1.1\r\n\r\n");
        let read = run(PATIENCE, "an answer or none", stream.read(&mut [0; 64]));
        read.is_ok_and(|count| count > 0)
    };
    assert!(!one_more(), "it takes a ninth");
    open.pop();
    let deadline = Instant::now() + PATIENCE;
    while !one_more() {
        assert!(Instant::now() < deadline, "there is room again");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Four of the longest may be on their way at once, whether they ever come or not.
#[test]
fn the_requests_on_their_way_have_an_end() {
    let code = InviteCode::generate();
    let (answers, member) = (Tool::answer(&code, false), Member::new(&code));
    member.meet(answers.id);
    let long = chat(Some(MODEL), "").replace(
        "content-length: 0",
        &format!("content-length: {}", wire::MAX_BODY),
    );
    let open: Vec<_> = (0..4).map(|_| member.open(answers.id, &long)).collect();
    thread::sleep(Duration::from_millis(500));
    let request = chat(Some(MODEL), STREAMED);
    let answer = member.ask(answers.id, &request);
    assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
    assert!(answer.contains("retry-after: 5\r\n") && answer.contains(r#""busy""#));
    drop(open);
    let deadline = Instant::now() + PATIENCE;
    while !member
        .ask(answers.id, &request)
        .starts_with("HTTP/1.1 200 ")
    {
        assert!(Instant::now() < deadline, "there is room again");
        thread::sleep(Duration::from_millis(20));
    }
}

/// One at a time, four wait, and the status says so.
#[test]
fn it_says_truly_how_busy_it_is() {
    let code = InviteCode::generate();
    let (answers, member) = (Tool::answer(&code, true), Member::new(&code));
    member.meet(answers.id);
    let mut statuses = Statuses::open(&member, answers.id);
    statuses.until(0, 0);
    let request = chat(Some(MODEL), STREAMED);
    // Nothing is sent to this one for a minute, so no failure to send shows that it has left.
    let whole = chat(Some(MODEL), &STREAMED.replace("true", "false"));
    let first = member.open(answers.id, &whole);
    statuses.until(1, 0);
    let mut waiting: Vec<_> = (0..4).map(|_| member.open(answers.id, &request)).collect();
    statuses.until(1, 4);
    let refused = member.ask(answers.id, &request);
    assert!(refused.starts_with("HTTP/1.1 429 "), "{refused}");
    assert!(refused.contains("retry-after: 5\r\n") && refused.contains(r#""queue_full""#));

    // One that waits goes, and then the one that is answered.
    drop(waiting.pop());
    statuses.until(1, 3);
    let peer = id_of(&member.node);
    assert_eq!(
        answers.line("ENDED", 0, PATIENCE).1,
        format!("ENDED outcome=left peer={peer}")
    );
    drop(first);
    statuses.until(1, 2);
    let mut begin = [0; 12];
    run(
        PATIENCE,
        "the next answer",
        waiting[0].read_exact(&mut begin),
    )
    .unwrap();
    assert_eq!(&begin, b"HTTP/1.1 200");
    drop(waiting);
    statuses.until(0, 0);
    answers.line("ENDED", 4, PATIENCE);
    // The one that is refused was never in the line.
    let mut open = vec![member.open(answers.id, &request)];
    answers.line("REQUEST", 5, PATIENCE);
    answers.stop();
    let (succeeded, lines) = answers.end();
    assert!(succeeded);
    let ended: Vec<_> = lines
        .iter()
        .filter(|line| line.starts_with("ENDED"))
        .collect();
    assert_eq!(ended.len(), 6, "{lines:#?}");
    assert_eq!(*ended[5], format!("ENDED outcome=stopped peer={peer}"));
    let mut rest = Vec::new();
    let read = run(PATIENCE, "the end", open.remove(0).read_to_end(&mut rest));
    assert!(
        read.is_err() || !rest.ends_with(b"0\r\n\r\n"),
        "it looks whole"
    );
}

/// What the played member does with the request for the model.
enum Play {
    /// Writes this, and ends the stream.
    Says(String),
    /// Writes this, and leaves the network once a piece of it has arrived.
    SaysAndLeaves(String),
    /// Writes this, and then nothing more.
    FallsSilent(String),
    /// Drops the stream at once.
    Drops,
}

const HEAD: &str =
    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";

fn chunk(content: &str) -> String {
    format!("{:x}\r\n{content}\r\n", content.len())
}

/// A model of this name, with nothing to do.
fn model(name: &str) -> PeerModel {
    PeerModel {
        name: name.into(),
        running: 0,
        waiting: 0,
        tokens_per_sec: None,
    }
}

/// The status of a member that has a model of this name, and another one.
fn ready(name: &str) -> PeerStatus {
    PeerStatus {
        name: "x".into(),
        sharing: true,
        models: vec![model("a first one"), model(name)],
        running: 0,
        waiting: 0,
    }
}

/// Has `ask` ask a member that has a model of this name. Returns what `ask` says of it, and its
/// request.
fn asked_of(name: &str, play: Play) -> (bool, Vec<String>, String) {
    let code = InviteCode::generate();
    let mut member = Member::new(&code);
    let time = match play {
        Play::FallsSilent(_) => Duration::from_millis(1500),
        _ => PATIENCE,
    };
    let asks = Tool::ask_for(&code, name, MEETING, time);
    let status = ready(name);
    let request = run(MEETING, "a request for the model", async {
        let (mut stream, request) = member.asked(&status).await;
        if let Play::Says(answer) = &play {
            stream.write_all(answer.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        if let Play::SaysAndLeaves(answer) = &play {
            stream.write_all(answer.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            asks.line("FIRST_PIECE", 0, PATIENCE);
            member.node.leave(code.network_id());
        }
        if let Play::FallsSilent(answer) = &play {
            stream.write_all(answer.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            // Until the other end lets it go.
            let _ = stream.read(&mut [0]).await;
        }
        request
    });
    let (succeeded, lines) = asks.end();
    assert_nothing_leaks(&code, &lines);
    (
        succeeded,
        own(&lines).into_iter().map(String::from).collect(),
        request,
    )
}

fn is_whole(request: &[u8]) -> bool {
    let request = str::from_utf8(request).unwrap_or_default();
    let Some((head, body)) = request.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "));
    length.is_none_or(|length| body.len() >= length.parse().unwrap())
}

#[test]
fn what_is_sent_to_a_member_is_what_the_app_sends() {
    let (_, _, request) = asked_of(MODEL, Play::Drops);
    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    let mut lines: Vec<_> = head.lines().collect();
    assert_eq!(lines.remove(0), "POST /v1/chat/completions HTTP/1.1");
    lines.sort();
    let length = format!("content-length: {}", body.len());
    let named = format!("{}: {MODEL}", wire::MODEL_HEADER);
    // Nothing says what program it is.
    let expected = [
        "accept: text/event-stream",
        &length,
        "content-type: application/json",
        &named,
    ];
    assert_eq!(lines, expected);
    assert_eq!(
        body,
        format!(
            r#"{{"model":"{MODEL}","stream":true,"messages":[{{"role":"user","content":"{PROMPT}"}}]}}"#
        )
    );
}

/// Every end but a good one is told apart, and none of them is a success.
#[test]
fn how_a_member_fails_is_said() {
    let refusal = "{\"a\":\"b\nc\u{202e}\"}";
    let refusal = format!(
        "HTTP/1.1 503 Service Unavailable\r\ncontent-length: {}\r\n\r\n{refusal}",
        refusal.len()
    );
    let long = "x".repeat(100_000);
    let long = format!(
        "HTTP/1.1 503 Service Unavailable\r\ncontent-length: {}\r\n\r\n{long}",
        long.len()
    );
    let long_text = format!("TEXT chars=65536 text=\"{}\"", "x".repeat(2000));
    let event = r#"data: {"choices":[{"delta":{"content":"some \"x\""}}]}"#;
    let cut = HEAD.to_owned() + &chunk(&format!("{event}\n\n"));
    let no_end = cut.clone() + "0\r\n\r\n";
    let started = |status: &str, outcome: &str| {
        (
            format!("ANSWERED status={status}"),
            format!(" outcome={outcome}"),
        )
    };
    thread::scope(|scope| {
        for (play, more, (begin, end)) in [
            (Play::Drops, vec![], started("none", "broke_off")),
            (
                Play::Says("nonsense\r\n\r\n".into()),
                vec![],
                started("none", "broke_off"),
            ),
            (
                Play::Says(refusal),
                vec![r#"TEXT chars=12 text="{\"a\":\"b\nc\u202e\"}""#],
                started("503", "refused"),
            ),
            (
                Play::Says(long),
                vec![&long_text],
                started("503", "refused"),
            ),
            (
                Play::SaysAndLeaves(cut.clone()),
                vec![
                    "FIRST_PIECE",
                    "PIECE n=1",
                    r#"TEXT chars=8 text="some \"x\"""#,
                ],
                started("200", "gone"),
            ),
            (
                Play::Says(cut.clone()),
                vec![
                    "FIRST_PIECE",
                    "PIECE n=1",
                    r#"TEXT chars=8 text="some \"x\"""#,
                ],
                started("200", "broke_off"),
            ),
            (
                Play::FallsSilent(String::new()),
                vec![],
                started("none", "too_slow"),
            ),
            (
                Play::FallsSilent(cut),
                vec![
                    "FIRST_PIECE",
                    "PIECE n=1",
                    r#"TEXT chars=8 text="some \"x\"""#,
                ],
                started("200", "too_slow"),
            ),
            // The end of the message, without that of the answer.
            (
                Play::Says(no_end),
                vec![
                    "FIRST_PIECE",
                    "PIECE n=1",
                    r#"TEXT chars=8 text="some \"x\"""#,
                ],
                started("200", "broke_off"),
            ),
            (
                Play::Says(HEAD.into()),
                vec!["PIECE n=0", r#"TEXT chars=0 text="""#],
                started("200", "broke_off"),
            ),
        ] {
            scope.spawn(move || {
                let (succeeded, mut lines, _) = asked_of(MODEL, play);
                assert!(!succeeded, "{lines:#?}");
                let last = lines.pop().unwrap();
                assert_eq!(before(&last, " secs="), begin);
                assert!(last.ends_with(&end), "{last}");
                // Without the second in which it is seen whether the member is gone.
                let secs = last
                    .split(' ')
                    .find_map(|field| field.strip_prefix("secs="));
                let secs: f32 = secs.unwrap().parse().unwrap();
                let is_slow = end.ends_with("too_slow");
                assert!(if is_slow { secs >= 1.5 } else { secs < 1.0 }, "{last}");
                assert!(lines.remove(0).starts_with("ASKED peer="));
                assert_eq!(lines, more, "{end}");
            });
        }
    });
}

/// Whoever is asked knows the code, and could have it end up in an output that others read.
#[test]
fn a_code_in_what_a_member_says_is_not_shown() {
    let name = format!("model {}", InviteCode::generate());
    let (_, lines, _) = asked_of(&name, Play::Drops);
    assert_eq!(
        before(&lines[0], " model=").len(),
        "ASKED peer=".len() + 52,
        "{lines:#?}"
    );
    assert!(lines[0].contains("not shown"), "{lines:#?}");
}

#[test]
fn who_waits_in_vain_says_why() {
    let code = InviteCode::generate();
    let (succeeded, lines) = Tool::ask(&code, MODEL, Duration::from_secs(1)).end();
    assert!(!succeeded);
    assert_eq!(own(&lines), ["NOT_ASKED reason=no_member"]);

    let answers = Tool::answer(&code, false);
    let asks = Tool::ask(&code, "another", Duration::from_secs(20));
    asks.line(
        &format!("MEMBER peer={} state=verified", answers.id),
        0,
        MEETING,
    );
    let (succeeded, lines) = asks.end();
    assert!(!succeeded);
    assert_eq!(own(&lines), ["NOT_ASKED reason=no_model"]);
}

/// The app does not say which model it has while it does not share it.
#[test]
fn a_member_that_does_not_share_is_said_to_be_that() {
    let code = InviteCode::generate();
    let asks = Tool::ask(&code, MODEL, Duration::from_secs(20));
    let mut member = Member::new(&code);
    member.meet(asks.id);
    let status = PeerStatus {
        sharing: false,
        models: vec![],
        ..ready(MODEL)
    };
    // It is never asked for the model, so this ends with the search.
    run(MEETING, "the end of the search", async {
        let ended = async {
            while !asks.thread.is_finished() {
                sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::select! {
            _ = member.asked(&status) => panic!("it is asked although it does not share"),
            () = ended => {}
        }
    });
    assert!(member.told > 0);
    let (succeeded, lines) = asks.end();
    assert!(!succeeded);
    assert_eq!(own(&lines), ["NOT_ASKED reason=not_sharing"]);
}

/// The app has a name for its row then, and does not ask it anything.
#[test]
fn who_asks_says_who_it_is_and_shares_nothing() {
    let code = InviteCode::generate();
    let (asks, mut member) = (Tool::ask(&code, MODEL, MEETING), Member::new(&code));
    member.meet(asks.id);
    // Nobody has asked for its status yet, and until then it opens no stream for its request: the
    // other end would not hold that one.
    run(PATIENCE, "the wait", async {
        let status = ready(MODEL);
        let early = timeout(Duration::from_millis(1500), member.asked(&status));
        assert!(early.await.is_err(), "it does not wait to be known");
    });
    assert!(member.told > 0, "it has asked for no status");
    assert!(!member.awaits_request, "it has a stream that nobody holds");
    let status = Statuses::open(&member, asks.id).next(PATIENCE);
    assert_eq!((status.name.as_str(), status.sharing), ("a tool", false));
    assert_eq!(status.models, []);
    assert_eq!((status.running, status.waiting), (0, 0));
    let refused = member.ask(asks.id, &chat(Some(MODEL), STREAMED));
    assert!(refused.starts_with("HTTP/1.1 503 "), "{refused}");
    assert!(refused.contains(r#""not_sharing""#), "{refused}");
    asks.stop();
    assert!(!asks.end().0);
}
