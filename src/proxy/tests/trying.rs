//! A request that goes from one member to the next until one answers, and the conversation that
//! stays with that one. Most of it is on a clock that jumps to the next thing that happens.

use std::io::Cursor;

use hyper::service::Service;
use hyper_util::service::TowerToHyperService;
use mesh_net::{PeerId, wire};
use tokio::sync::watch;
use tokio::time::sleep;

use super::asking::{
    Calm, Far, Heard, NINE, Opening, ROOM, STREAM_HEAD, Tells, busy_with, chunk, direct, has,
    named, on_a_paused_clock, queued_for, running, whole,
};
use super::members::{CHAT, member};
use super::memory::held;
use super::*;
use crate::proxy::queue::{Place, Queue, Queues, Standing};
use crate::proxy::server::{router, serve_connection};
use crate::proxy::socket::Socket;

const JSON: &str = "Content-Type: application/json\r\n";
/// What ends a chunked body.
const CHUNKED_END: &str = "0\r\n\r\n";

/// Members that say how they are for as long as the test runs. This machine has no model.
struct Table {
    calm: Calm,
    says: Vec<watch::Sender<PeerStatus>>,
}

/// A request as a member got it. Dropping it ends the stream.
struct Asked {
    number: u8,
    there: Opening,
    head: String,
    body: String,
}

/// A program that has asked for something. Dropping it is leaving.
struct Caller(DuplexStream);

impl Table {
    /// `models`: what the members 1, 2, … have.
    async fn of(mut calm: Calm, models: &[&str]) -> Self {
        let says: Vec<_> = models.iter().map(|model| watch::Sender::new(has(model))).collect();
        calm.app.members.set((1..).zip(models).map(|(number, _)| direct(number)).collect());
        for _ in models {
            let (_, there) = calm.next().await;
            let said = says[usize::from(number_of(&there)) - 1].subscribe();
            tokio::spawn(say_all(there, said));
        }
        settle().await;
        Self { calm, says }
    }

    /// Has a member say something new, and waits until it has been taken in.
    async fn say(&self, number: u8, status: PeerStatus) {
        self.says[usize::from(number) - 1].send_replace(status);
        sleep(Duration::from_secs(2)).await;
    }

    async fn call(&self, body: &str) -> Caller {
        self.call_and_send(body, "").await
    }

    /// `more` follows the request.
    async fn call_and_send(&self, body: &str, more: &str) -> Caller {
        let mut caller = self.connect();
        let request = post_to(CHAT, "Connection: close\r\n", body) + more;
        caller.0.write_all(request.as_bytes()).await.unwrap();
        caller
    }

    /// A program that has yet to ask.
    fn connect(&self) -> Caller {
        let (here, there) = duplex(ROOM);
        let router = TowerToHyperService::new(router(self.calm.app.clone()));
        let socket = Socket::new(there, LIMITS.write_stall, LIMITS.drain);
        tokio::spawn(serve_connection(socket, LIMITS, move |request| router.call(request), None));
        Caller(here)
    }

    /// The next member that a stream is opened to, and what it is asked.
    async fn asked(&mut self) -> Asked {
        let mut there = self.opened().await;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(there.stream.read_u8().await.expect("a request"));
        }
        let head = String::from_utf8(head).unwrap();
        let length = head.lines().find_map(|line| line.strip_prefix("content-length: "));
        let mut body = vec![0; length.expect("a length").parse().unwrap()];
        there.stream.read_exact(&mut body).await.unwrap();
        Asked { number: number_of(&there), there, head, body: String::from_utf8(body).unwrap() }
    }

    async fn opened(&mut self) -> Opening {
        let (_, there) = self.calm.next().await;
        assert!(there.direct, "a status stream has ended");
        there
    }

    /// Everything that is to happen by itself has happened, and it was not that.
    async fn assert_nobody_is_asked(&mut self) {
        settle().await;
        if let Ok(there) = self.calm.openings.try_recv() {
            panic!("{} is asked", number_of(&there));
        }
    }

    /// Has the first member that is asked answer, and says which one that was.
    async fn turn(&mut self, body: &str) -> u8 {
        let caller = self.call(body).await;
        let asked = self.asked().await;
        let number = asked.number;
        asked.answer(whole(200, JSON, WHOLE)).await;
        let answer = caller.answer().await;
        assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
        number
    }

    /// Has the first member that is asked fail, and the second answer.
    async fn turn_that_fails(&mut self, body: &str, sent: &str) -> (u8, u8) {
        let caller = self.call(body).await;
        let first = self.asked().await.answer(sent).await;
        let second = self.asked().await.answer(whole(200, JSON, WHOLE)).await;
        assert_eq!(caller.answer().await.status, 200);
        (first, second)
    }

    /// What has happened to the newest request, but its figures.
    fn life(&self) -> Vec<EventKind> {
        let events = self.calm.events.lock().unwrap();
        let mut life = kinds_in(&events, events.iter().map(|event| event.id).max().unwrap());
        if let Some(EventKind::Ended { figures, .. }) = life.last_mut() {
            *figures = None;
        }
        life
    }

    /// The members that have failed a request lately.
    fn failed(&self) -> Vec<PeerId> {
        let offers = self.calm.app.link.get().unwrap().offers(&self.calm.app.members.get());
        offers.into_iter().filter(|offer| offer.failed).map(|offer| offer.peer).collect()
    }
}

impl Asked {
    /// Sends this and ends the stream.
    async fn answer(mut self, raw: impl AsRef<[u8]>) -> u8 {
        self.there.send(raw).await;
        self.number
    }
}

impl Caller {
    /// All that comes until the end.
    async fn raw(mut self) -> String {
        let mut raw = String::new();
        let reading = self.0.read_to_string(&mut raw);
        timeout(Duration::from_secs(1000), reading).await.expect("an end").unwrap();
        raw
    }

    /// The only answer there is, which says its length.
    async fn answer(self) -> Answer {
        parsed(self.raw().await)
    }

    async fn assert_has_nothing(&mut self) {
        settle().await;
        let read = timeout(Duration::ZERO, self.0.read_u8()).await;
        assert!(read.is_err(), "{read:?}");
    }
}

/// The only answer in `raw`, which says its length.
fn parsed(raw: String) -> Answer {
    let mut raw = Client(BufReader::new(Cursor::new(raw.into_bytes())));
    let mut answer = raw.head().unwrap();
    raw.0.read_to_string(&mut answer.body).unwrap();
    let length = answer.header("content-length").expect("a length");
    assert_eq!(length.parse(), Ok(answer.body.len()), "{answer:?}");
    answer
}

fn number_of(there: &Opening) -> u8 {
    there.peer.to_bytes()[2]
}

async fn say_all(mut there: Opening, mut said: watch::Receiver<PeerStatus>) {
    there.begin().await;
    loop {
        let status = said.borrow_and_update().clone();
        there.tell(status).await;
        let _ = timeout(wire::STATUS_EVERY, said.changed()).await;
    }
}

/// Until nothing is left to do but to wait.
async fn settle() {
    sleep(Duration::from_millis(1)).await;
}

/// The body of a request of the conversation that begins with `first`, at its `turn`-th turn.
fn turn(first: &str, turn: usize) -> String {
    let says = |role: &str, content: &str| json!({"role": role, "content": content});
    let mut messages = vec![says("user", first)];
    for _ in 1..turn {
        messages.extend([says("assistant", "filler"), says("user", "more")]);
    }
    json!({"model": NINE, "messages": messages}).to_string()
}

fn moved(number: u8) -> EventKind {
    EventKind::Moved { server: Server::Member(member(number)) }
}

fn ended(outcome: Outcome) -> EventKind {
    EventKind::Ended { outcome, figures: None }
}

/// The others of three.
fn others(number: u8) -> [u8; 2] {
    let others: Vec<_> = (1..=3).filter(|other| *other != number).collect();
    others.try_into().unwrap()
}

fn unreachable() -> (u16, Value) {
    (502, json!("peer_unreachable"))
}

// Where a conversation goes

#[test]
fn a_conversation_stays() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 3]).await;
        let its = table.turn(&turn("one", 1)).await;
        // The others are idle and nearer.
        let [other, idle] = others(its);
        let away = |number| Duration::from_millis(if number == its { 500 } else { 1 });
        let at = |number| Member { rtt: Some(away(number)), ..direct(number) };
        table.calm.app.members.set((1..=3).map(at).collect());
        table.say(its, running(1)).await;
        for number in 2..=3 {
            assert_eq!(table.turn(&turn("one", number)).await, its);
        }
        table.say(other, running(5)).await;
        assert_eq!(table.turn(&turn("two", 1)).await, idle);

        // It moves only if that one is much busier than another, and then it stays with the other.
        table.say(its, running(2)).await;
        assert_eq!(table.turn(&turn("one", 4)).await, idle);
        table.say(idle, running(1)).await;
        table.say(its, running(0)).await;
        assert_eq!(table.turn(&turn("one", 5)).await, idle);
    });
}

/// An agent asks several things at once that begin alike.
#[test]
fn a_conversation_does_not_pile_up_on_its_member() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 2]).await;
        let its = table.turn(&turn("one", 1)).await;
        let (mut callers, mut asked) = (Vec::new(), Vec::new());
        for _ in 0..6 {
            callers.push(table.call(&turn("one", 2)).await);
            asked.push(table.asked().await);
        }
        // The other one gets each that would put its member two or more ahead.
        let is_its: Vec<_> = asked.iter().map(|asked| asked.number == its).collect();
        assert_eq!(is_its, [true, true, false, true, false, true]);
    });
}

#[test]
fn a_long_answer_keeps_its_conversation() {
    // It ends, or its client leaves in the middle: the member knows the conversation all the same.
    for is_left in [false, true] {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 3]).await;
            let caller = table.call(&turn("one", 1)).await;
            let mut asked = table.asked().await;
            let its = asked.number;
            asked.there.send(STREAM_HEAD).await;
            for _ in 0..24 {
                asked.there.send(chunk(WORD)).await;
                sleep(Duration::from_secs(30)).await;
            }
            if is_left {
                drop(caller);
                settle().await;
            } else {
                asked.answer(CHUNKED_END).await;
                assert!(caller.raw().await.ends_with(CHUNKED_END));
            }
            // It ended after 12 minutes, 8 minutes ago.
            sleep(Duration::from_secs(8 * 60)).await;
            table.say(its, running(1)).await;
            assert_eq!(table.turn(&turn("one", 2)).await, its, "{is_left}");
            sleep(Duration::from_secs(10 * 60)).await;
            assert_ne!(table.turn(&turn("one", 3)).await, its, "{is_left}");
        });
    }
}

// What fails before it has begun

#[test]
fn another_takes_over() {
    let headers = "Retry-After: 7\r\nContent-Type: text/plain\r\n";
    let refusal = |status| Some(whole(status, headers, ERROR));
    let upgrade = "HTTP/1.1 101 Switching\r\nConnection: upgrade\r\nUpgrade: filler\r\n\r\n";
    let some = |sent: &str| Some(sent.to_string());
    let ways = [
        None, // not opened
        some(""),
        some("HTTP/1.1 20"),
        some("filler\r\n\r\n"),
        some(upgrade),
        some("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n"),
        some("HTTP/1.1 400 Status\r\nContent-Length: 10\r\n\r\n"),
        some(STREAM_HEAD),
        some(&format!("{STREAM_HEAD}a\r\n")),
        refusal(404),
        refusal(429),
        refusal(500),
        refusal(502),
        refusal(503),
    ];
    for sent in ways {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 3]).await;
            table.calm.gate.unreached.store(usize::from(sent.is_none()), SeqCst);
            let body = turn("one", 1);
            let caller = table.call(&body).await;
            let first = if let Some(sent) = &sent {
                let asked = table.asked().await;
                assert_eq!(asked.body, body);
                asked.answer(sent).await
            } else {
                number_of(&table.opened().await)
            };
            let second = table.asked().await;
            let taker = second.number;
            assert_ne!(taker, first, "{sent:?}");
            assert_eq!(second.body, body);
            assert!(second.head.starts_with(&format!("POST {CHAT} HTTP/1.1\r\n")));
            second.answer(whole(200, JSON, WHOLE)).await;
            let answer = caller.answer().await;
            assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE), "{sent:?}");
            assert_eq!(answer.header("content-type"), Some("application/json"));
            assert_eq!(answer.header("retry-after"), None);
            table.assert_nobody_is_asked().await;

            let mut life = vec![queued_for(first, NINE)];
            life.extend(sent.is_some().then_some(EventKind::Reached));
            life.extend([moved(taker), EventKind::Reached, EventKind::Started]);
            life.push(ended(Outcome::Done));
            assert_eq!(table.life(), life, "{sent:?}");
        });
    }
}

/// So does a streamed answer, piece by piece.
#[test]
fn another_takes_over_with_a_stream() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 2]).await;
        let caller = table.call(&turn("one", 1)).await;
        table.asked().await.answer(STREAM_HEAD).await;
        let mut second = table.asked().await;
        second.there.send(STREAM_HEAD).await;
        let pieces = [ROLE, WORD, LAST, DONE].map(chunk).concat();
        second.answer([&pieces, CHUNKED_END.as_bytes()].concat()).await;
        let raw = caller.raw().await;
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        // Piece for piece; only how a length is written is hyper's own.
        let as_hyper = |piece: &str| format!("{:X}\r\n{piece}\r\n", piece.len());
        assert_eq!(body, [ROLE, WORD, LAST, DONE].map(as_hyper).concat() + CHUNKED_END);
    });
}

#[test]
fn a_refusal_of_the_request_itself_is_passed_on() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 3]).await;
        let its = table.turn(&turn("one", 1)).await;
        table.say(its, running(1)).await;
        for status in [400, 413, 422] {
            let caller = table.call(&turn("one", 2)).await;
            // The conversation is still with that member.
            assert_eq!(table.asked().await.answer(whole(status, JSON, ERROR)).await, its);
            let answer = caller.answer().await;
            assert_eq!((answer.status, answer.body.as_str()), (status, ERROR));
            table.assert_nobody_is_asked().await;
            let failed = ended(Outcome::Failed { status });
            let life = [queued_for(its, NINE), EventKind::Reached, EventKind::Started, failed];
            assert_eq!(table.life(), life);
        }
        assert_eq!(table.failed(), []);

        // It writes no entry: the next turn goes to whoever is least busy by then.
        let caller = table.call(&turn("two", 1)).await;
        let refuser = table.asked().await.answer(whole(400, JSON, ERROR)).await;
        assert_eq!(caller.answer().await.status, 400);
        table.say(refuser, running(1)).await;
        assert_ne!(table.turn(&turn("two", 2)).await, refuser);

        // One that breaks off is a failure like any other.
        let caller = table.call(&turn("one", 2)).await;
        let head = "HTTP/1.1 400 Status\r\nContent-Length: 10\r\n\r\nfill";
        assert_eq!(table.asked().await.answer(head).await, its);
        assert!(caller.raw().await.ends_with("\r\n\r\nfill"));
        assert_eq!(table.life().last(), Some(&ended(Outcome::CutOff)));
        assert_eq!(table.failed(), [member(its)]);
        assert_ne!(table.turn(&turn("one", 2)).await, its);
    });
}

#[test]
fn an_empty_success_is_an_answer() {
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    let with_trailers = chunked.replace("0\r\n\r\n", "0\r\nfiller: a\r\n\r\n");
    let ways = [
        ("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", "content-length: 0"),
        (chunked, "transfer-encoding: chunked"),
        (&with_trailers, "transfer-encoding: chunked"),
        ("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n", "transfer-encoding: chunked"),
    ];
    for (sent, says) in ways {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 3]).await;
            let caller = table.call(&turn("one", 1)).await;
            let its = table.asked().await.answer(sent).await;
            let raw = caller.raw().await;
            let (head, body) = raw.split_once("\r\n\r\n").unwrap();
            assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && head.contains(says), "{raw}");
            assert_eq!(body, if says.contains("chunked") { CHUNKED_END } else { "" });
            table.assert_nobody_is_asked().await;
            assert_eq!(table.life().last(), Some(&ended(Outcome::Done)));
            // The member has the conversation.
            table.say(its, running(1)).await;
            assert_eq!(table.turn(&turn("one", 2)).await, its);
        });
    }
}

#[test]
fn after_three_no_fourth() {
    for is_reached in [false, true] {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 4]).await;
            if !is_reached {
                table.calm.gate.unreached.store(4, SeqCst);
            }
            let caller = table.call(&turn("one", 1)).await;
            let mut asked = Vec::new();
            // The same error twice would end it sooner.
            for status in [500, 502, 504] {
                asked.push(if is_reached {
                    let body = format!("filler refusal {status}");
                    table.asked().await.answer(whole(status, "", &body)).await
                } else {
                    number_of(&table.opened().await)
                });
            }
            let answer = caller.answer().await;
            if is_reached {
                assert_eq!((answer.status, answer.body.as_str()), (504, "filler refusal 504"));
            } else {
                assert_eq!((answer.status, answer.code()), unreachable());
                assert_eq!(answer.json()["error"]["type"], "server_error");
                let life = [
                    queued_for(asked[0], NINE),
                    moved(asked[1]),
                    moved(asked[2]),
                    ended(Outcome::Failed { status: 502 }),
                ];
                assert_eq!(table.life(), life);
            }
            table.assert_nobody_is_asked().await;
            asked.sort();
            asked.dedup();
            assert_eq!(asked.len(), 3, "each once");
        });
    }
}

/// The request is the cause then, and a third would say it too.
#[test]
fn the_same_error_twice_is_about_the_request() {
    let broken = "HTTP/1.1 500 Status\r\nContent-Length: 10\r\n\r\nfill";
    // What the second one sends, and which of the two refusals the client gets.
    for (sent, passed_on) in [(whole(500, JSON, "second"), "second"), (broken.into(), "first")] {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 4]).await;
            let caller = table.call(&turn("one", 1)).await;
            let first = table.asked().await.answer(whole(500, JSON, "first")).await;
            let second = table.asked().await.answer(sent).await;
            let answer = caller.answer().await;
            assert_eq!((answer.status, answer.body.as_str()), (500, passed_on));
            assert_eq!(answer.header("content-type"), Some("application/json"));
            table.assert_nobody_is_asked().await;
            assert_eq!(table.failed(), []);
            let mut life = vec![queued_for(first, NINE), EventKind::Reached];
            life.extend([moved(second), EventKind::Reached]);
            life.extend((passed_on == "first").then(|| moved(first)));
            life.extend([EventKind::Started, ended(Outcome::Failed { status: 500 })]);
            assert_eq!(table.life(), life);
        });
    }
}

/// Whether a member has failed that gave an error is known only from what the next one does.
#[test]
fn what_the_next_one_does_shows_who_has_failed() {
    // What each does that is asked, 0 being an end without a head; which of them have failed; and
    // what the client gets.
    let ways: [(&[u16], &[usize], u16); 11] = [
        (&[500, 200], &[0], 200),
        (&[500, 400], &[0], 400),
        (&[500, 429, 200], &[0], 200),
        (&[500, 503, 500], &[0, 2], 500),
        (&[500, 502, 200], &[0, 1], 200),
        (&[500, 0, 200], &[0, 1], 200),
        (&[0, 500, 200], &[0, 1], 200),
        (&[500, 502, 502], &[0], 502),
        (&[429, 500, 500], &[], 500),
        (&[500, 502, 504], &[0, 1, 2], 504),
        (&[500, 0, 500], &[0, 1, 2], 500),
    ];
    for (does, failed, status) in ways {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 4]).await;
            let caller = table.call(&turn("one", 1)).await;
            let mut asked = Vec::new();
            for status in does {
                let one = table.asked().await;
                asked.push(match status {
                    0 => one.answer("").await,
                    200 => one.answer(whole(200, JSON, WHOLE)).await,
                    _ => one.answer(whole(*status, JSON, ERROR)).await,
                });
            }
            assert_eq!(caller.answer().await.status, status, "{does:?}");
            table.assert_nobody_is_asked().await;
            let mut expected: Vec<_> = failed.iter().map(|at| asked[*at]).collect();
            expected.sort();
            let expected: Vec<_> = expected.into_iter().map(member).collect();
            assert_eq!(table.failed(), expected, "{does:?}");
        });
    }
}

#[test]
fn an_error_of_the_only_member_is_its_failure() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE]).await;
        let caller = table.call(&turn("one", 1)).await;
        table.asked().await.answer(whole(500, JSON, ERROR)).await;
        let answer = caller.answer().await;
        assert_eq!((answer.status, answer.body.as_str()), (500, ERROR));
        assert_eq!(table.failed(), [member(1)]);
    });
}

#[test]
fn the_last_refusal_is_passed_on() {
    for version in ["HTTP/1.1", "HTTP/1.0"] {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 2]).await;
            let caller = table.call(&turn("one", 1)).await;
            let asked = table.asked().await;
            table.calm.gate.unreached.store(1, SeqCst);
            let headers = "Retry-After: 7\r\nX-Filler: a\r\nContent-Type: text/plain\r\n";
            let refusal = whole(429, headers, "filler refusal");
            let refusal = refusal.replace("HTTP/1.1 429 Status", &format!("{version} 429 Filler"));
            let first = asked.answer(refusal).await;
            let second = number_of(&table.opened().await);
            let raw = caller.raw().await;
            // Of the head only this is the member's to say.
            assert!(raw.starts_with("HTTP/1.1 429 Too Many Requests\r\n"), "{raw}");
            let answer = parsed(raw);
            assert_eq!((answer.status, answer.body.as_str()), (429, "filler refusal"));
            assert_eq!(answer.header("retry-after"), Some("7"));
            assert_eq!(answer.header("content-type"), Some("text/plain"));
            assert_eq!(answer.header("x-filler"), None);
            // The row names the one that gave it.
            let life = [
                queued_for(first, NINE),
                EventKind::Reached,
                moved(second),
                moved(first),
                EventKind::Started,
                ended(Outcome::Failed { status: 429 }),
            ];
            assert_eq!(table.life(), life);
        });
    }
}

#[test]
fn a_refusal_that_is_too_long_or_does_not_end_counts_as_none() {
    let long = |kib: usize| whole(429, "", &"a".repeat(kib * 1024));
    let endless = "HTTP/1.1 429 Status\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nfill\r\n";
    // What the only member sends, whether it then ends the stream, and what comes of it.
    let ways = [
        (long(64), true, 429, 0),
        (long(65), true, 502, 0),
        ("HTTP/1.1 429 Status\r\nContent-Length: 10\r\n\r\nfill".into(), true, 502, 0),
        (endless.into(), false, 502, 5),
    ];
    for (sent, ends, status, seconds) in ways {
        // One before it, that is whole, is passed on all the same.
        for has_whole in [false, true] {
            let sent = &sent;
            on_a_paused_clock(2 * ROOM, |calm| async move {
                let mut table = Table::of(calm, &[NINE; 2][..1 + usize::from(has_whole)]).await;
                let caller = table.call(&turn("one", 1)).await;
                if has_whole {
                    table.asked().await.answer(whole(503, JSON, ERROR)).await;
                }
                let mut asked = table.asked().await;
                let begun = tokio::time::Instant::now();
                asked.there.send(sent).await;
                let kept = (!ends).then_some(asked);
                let answer = caller.answer().await;
                let expected = if has_whole && status == 502 { 503 } else { status };
                assert_eq!(answer.status, expected, "{} bytes", sent.len());
                assert_eq!(begun.elapsed().as_secs(), seconds);
                // It has a place for nobody, or no model, but it works.
                assert_eq!(table.failed(), []);
                drop(kept);
            });
        }
    }
}

#[test]
fn the_head_waits_for_the_first_bytes() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 3]).await;
        let mut caller = table.call(&turn("one", 1)).await;
        let mut asked = table.asked().await;
        let its = asked.number;
        asked.there.send(STREAM_HEAD).await;
        caller.assert_has_nothing().await;
        assert_eq!(table.life(), [queued_for(its, NINE), EventKind::Reached]);
        // The engine says this while it reads a long prompt.
        sleep(Duration::from_secs(30)).await;
        asked.there.send(chunk(":\n\n")).await;
        settle().await;
        let mut got = vec![0; ROOM];
        let read = caller.0.read(&mut got).await.unwrap();
        let got = String::from_utf8_lossy(&got[..read]).into_owned();
        assert!(got.starts_with("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n"), "{got}");
        assert!(got.ends_with("\r\n\r\n3\r\n:\n\n\r\n"), "{got}");
        assert_eq!(table.life().last(), Some(&EventKind::Started));

        // It breaks off after that: what the client has got cannot be taken back.
        drop(asked);
        assert_eq!(caller.raw().await, "");
        table.assert_nobody_is_asked().await;
        assert_eq!(table.life().last(), Some(&ended(Outcome::CutOff)));
        assert_eq!(table.failed(), [member(its)]);
        assert_ne!(table.turn(&turn("one", 2)).await, its);
    });
}

// What a failure means for later requests

#[test]
fn the_next_turn_goes_elsewhere_after_a_failure() {
    // Whether the member has failed, or only had no place or no model just then
    for (status, is_failure) in
        [(404, false), (429, false), (503, false), (500, true), (502, true), (504, true)]
    {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 3]).await;
            for number in [2, 3] {
                table.say(number, running(1)).await;
            }
            for first in ["one", "two"] {
                assert_eq!(table.turn(&turn(first, 1)).await, 1);
            }
            table.say(1, running(1)).await;
            for number in [2, 3] {
                table.say(number, running(0)).await;
            }
            let refusal = whole(status, JSON, ERROR);
            let (first, second) = table.turn_that_fails(&turn("one", 2), &refusal).await;
            assert_eq!(first, 1);
            assert_eq!(table.failed(), if is_failure { vec![member(1)] } else { vec![] });
            // The other conversation is still known there.
            let its = table.turn(&turn("two", 2)).await;
            assert_eq!(its == 1, !is_failure, "{status}");
            // This one is somebody else's from now on.
            table.say(1, running(0)).await;
            table.say(second, running(1)).await;
            assert_eq!(table.turn(&turn("one", 3)).await, second);
        });
    }
}

/// Whether or not somebody else has answered.
#[test]
fn a_failure_takes_the_conversation_from_its_member() {
    for breaks_off in [false, true] {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 3]).await;
            let its = table.turn(&turn("one", 1)).await;
            let caller = table.call(&turn("one", 2)).await;
            if breaks_off {
                let begun = [STREAM_HEAD.as_bytes(), &chunk(WORD)].concat();
                assert_eq!(table.asked().await.answer(begun).await, its);
                assert!(!caller.raw().await.ends_with(CHUNKED_END));
            } else {
                assert_eq!(table.asked().await.answer(whole(429, JSON, ERROR)).await, its);
                for _ in others(its) {
                    table.asked().await.answer(whole(429, JSON, ERROR)).await;
                }
                assert_eq!(caller.answer().await.status, 429);
            }
            // By then the failure itself counts no longer.
            sleep(Duration::from_secs(31)).await;
            assert_eq!(table.failed(), []);
            table.say(its, running(1)).await;
            assert_ne!(table.turn(&turn("one", 3)).await, its, "{breaks_off}");
        });
    }
}

#[test]
fn a_member_that_fails_at_everything_gets_no_new_conversations_for_30_seconds() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 3]).await;
        for number in [2, 3] {
            table.say(number, running(4)).await;
        }
        let error = whole(500, JSON, ERROR);
        let (first, _) = table.turn_that_fails(&turn("one", 1), &error).await;
        assert_eq!(first, 1);
        // Its status looks idle, and those of the others do not.
        for at in 0..29 {
            assert_ne!(table.turn(&turn(&format!("new {at}"), 1)).await, 1, "after {at} s");
            sleep(Duration::from_secs(1)).await;
        }
        sleep(Duration::from_secs(1)).await;
        let (first, _) = table.turn_that_fails(&turn("later", 1), &error).await;
        assert_eq!(first, 1);
        assert_ne!(table.turn(&turn("last", 1)).await, 1);
    });
}

// The client leaves

#[derive(Clone, Copy, Debug)]
enum Stage {
    Opening,
    NoHead,
    HeadWithoutBytes,
    RefusalWithoutEnd,
}

/// Whether the member fails at that very moment or not, and whether hyper looks for the client's
/// end itself or, for there is something after the request, does not.
#[test]
fn the_client_leaves_while_a_member_is_tried() {
    use Stage::*;
    for stage in [Opening, NoHead, HeadWithoutBytes, RefusalWithoutEnd] {
        for (fails, more) in [(false, ""), (false, "\r\n"), (true, ""), (true, "\r\n")] {
            leaves_while_a_member_is_tried(stage, fails, more);
        }
    }
}

fn leaves_while_a_member_is_tried(stage: Stage, fails: bool, more: &str) {
    let what = format!("{stage:?}, {fails}, {more:?}");
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 3]).await;
        let its = table.turn(&turn("one", 1)).await;
        table.say(its, running(1)).await;

        table.calm.gate.held.send_replace(matches!(stage, Stage::Opening));
        let caller = table.call_and_send(&turn("one", 2), more).await;
        let there = if let Stage::Opening = stage {
            table.opened().await
        } else {
            let mut there = table.asked().await.there;
            match stage {
                Stage::HeadWithoutBytes => there.send(STREAM_HEAD).await,
                Stage::RefusalWithoutEnd => there.send(STREAM_HEAD.replace("200", "429")).await,
                Stage::Opening | Stage::NoHead => {}
            }
            there
        };
        assert_eq!(number_of(&there), its);
        settle().await;
        // All of this happens before the proxy gets to do anything.
        let mut kept = Some(there);
        if fails {
            table.calm.gate.unreached.store(3, SeqCst);
            table.calm.gate.held.send_replace(false);
            kept = None;
        }
        drop(caller);

        table.assert_nobody_is_asked().await;
        assert_eq!(table.life().last(), Some(&ended(Outcome::Cancelled)), "{what}");
        assert_eq!(table.failed(), [], "{what}");
        table.calm.gate.unreached.store(0, SeqCst);
        table.calm.gate.held.send_replace(false);
        assert_eq!(table.turn(&turn("one", 3)).await, its, "{what}");
        drop(kept);
    });
}

/// Nothing has shown by then whether the error of the first one was about the request.
#[test]
fn the_client_leaves_after_an_error() {
    for fails in [false, true] {
        on_a_paused_clock(ROOM, |calm| async move {
            let mut table = Table::of(calm, &[NINE; 3]).await;
            let caller = table.call(&turn("one", 1)).await;
            table.asked().await.answer(whole(500, JSON, ERROR)).await;
            let asked = table.asked().await;
            assert_eq!(table.failed(), []);
            // Both happen before the proxy gets to do anything.
            let kept = (!fails).then_some(asked);
            drop(caller);
            table.assert_nobody_is_asked().await;
            assert_eq!(table.life().last(), Some(&ended(Outcome::Cancelled)));
            assert_eq!(table.failed(), [], "{fails}");
            drop(kept);
        });
    }
}

// Which model, and which machine

#[test]
fn the_model_stays_settled() {
    on_a_paused_clock(ROOM, |calm| async move {
        let mut table = Table::of(calm, &[NINE; 3]).await;
        for number in [2, 3] {
            table.say(number, PeerStatus { models: vec![], ..has(NINE) }).await;
        }
        let caller = table.call(r#"{"messages":[{"role":"user","content":"one"}]}"#).await;
        let asked = table.asked().await;
        for number in [2, 3] {
            table.say(number, has("Qwen 4B")).await;
        }
        table.calm.app.serving.set(ready());
        assert_eq!(asked.answer("").await, 1);
        let answer = caller.answer().await;
        assert_eq!((answer.status, answer.code()), unreachable());
        table.assert_nobody_is_asked().await;
    });
}

#[test]
fn the_model_becomes_ready_here_meanwhile() {
    let engine = StandIn::held();
    let mut rig = Rig::with(vec![], Limits { waiting: 0, ..LIMITS });
    let mut far = Far::new(&rig, &[(1, MODEL), (2, MODEL)]);
    let mut first = rig.send("{}");
    let first_heard = far.hear();
    let mut second = rig.send("{}");
    let second_heard = far.hear();
    rig.serving.set(ready_on(engine.port));
    // The first is with the engine then, and there is no place left to wait here.
    drop(first_heard);
    engine.wait_for_requests(1);
    drop(second_heard);
    let answer = second.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (429, json!("queue_full")));
    assert_eq!(rig.end_of(2), (Outcome::Refused { status: 429 }, None));
    engine.release();
    assert_eq!(first.answer().unwrap().body, WHOLE);
    assert_eq!(rig.end_of(1).0, Outcome::Done);
    far.assert_nobody_is_asked();
    let home = EventKind::Moved { server: HERE };
    let life = rig.kinds_of(1);
    assert_eq!(life[1..4], [EventKind::Reached, home.clone(), EventKind::Started]);
    assert_eq!(rig.kinds_of(2)[1..3], [EventKind::Reached, home]);
}

#[test]
fn the_model_stays_settled_while_it_waits_here() {
    let engine = StandIn::held();
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    let mut client = rig.send("{}");
    let heard = far.hear();
    rig.serving.set(ready_on(engine.port));
    let mut first = rig.send("{}");
    engine.wait_for_requests(1);
    drop(heard);
    rig.wait_for_kind(1, EventKind::Moved { server: HERE });
    // Its turn comes when there is another model, which it would take if it was asked for now.
    rig.serving.set(serving(NINE, engine.port));
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
    assert_eq!(rig.end_of(1), (Outcome::Refused { status: 503 }, None));
    assert_eq!(engine.got().len(), 1);
}

/// Returns when it has gone.
fn take_the_link(rig: &Rig) {
    rig.proxy.link(None);
    // The proxy does as it is told in order, and this stream is the next thing it is told of.
    let mut client = rig.pipe(1024);
    client.send(local("GET /health"));
    assert_eq!(client.answer().unwrap().status, 200);
}

/// Space around a name does not matter among machines, whichever of them has it in its name.
#[test]
fn what_comes_home_finds_its_model_without_a_link_too() {
    let spaced = format!(" {MODEL} ");
    for (here, there) in [(MODEL, spaced.as_str()), (&spaced, MODEL)] {
        let engine = StandIn::whole();
        let mut rig = Rig::with(vec![], LIMITS);
        let mut far = Far::new(&rig, &[(1, there)]);
        let mut client = rig.send("{}");
        let heard = far.hear();
        rig.serving.set(serving(here, engine.port));
        take_the_link(&rig);
        drop(heard);
        let answer = client.answer().unwrap();
        assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE), "{here:?}, {there:?}");
        assert_eq!(rig.end_of(1).0, Outcome::Done);
    }
}

/// A restart of the node brings a new link to the same members.
#[test]
fn a_conversation_outlives_the_link() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut its = None;
    for number in 1..=3 {
        let mut far = Far::new(&rig, &[(1, NINE), (2, NINE), (3, NINE)]);
        if let Some(busy) = (1..=3).find(|number| its == Some(member(*number))) {
            far.tell(&rig, busy, running(1));
        }
        let mut client = rig.send(&turn("one", number));
        let heard = far.hear();
        assert_eq!(heard.peer, *its.get_or_insert(heard.peer));
        heard.answer_whole();
        assert_eq!(client.answer().unwrap().status, 200);
        rig.end_of(number as RequestId);
    }
}

#[test]
fn a_member_s_request_is_tried_nowhere() {
    // The engine here does not answer, or it has another model; the other members would do.
    let mut rig = Rig::with(ready(), LIMITS);
    let mut far = Far::new(&rig, &[(1, MODEL), (2, MODEL), (3, NINE)]);
    for (model, status, code) in
        [(MODEL, 503, "engine_failed"), (NINE, 404, "model_not_found")]
    {
        let asks = post_to(CHAT, &format!("Mesh-Model: {model}\r\n"), &named(model));
        let answer = far.members.send(1, asks).answer().unwrap();
        assert_eq!((answer.status, answer.code()), (status, json!(code)));
    }
    far.assert_nobody_is_asked();
    // Nor is this machine's own, once it is with the engine here.
    let answer = rig.ask(&named(MODEL));
    assert_eq!((answer.status, answer.code()), (502, json!("engine_unreachable")));
    far.assert_nobody_is_asked();
    rig.end_of(3);
}

// When this machine has the model and is busy

/// A machine that is busy: its engine holds a first request, whose client is the last of these. It
/// has `MODEL`, and so have the members with these numbers.
fn busy(may_leave: bool, limits: Limits, members: &[u8]) -> (StandIn, Rig, Far, Client) {
    let engine = StandIn::held();
    let rig = Rig::with(ready_on(engine.port), limits);
    rig.may_leave.set(may_leave);
    let with: Vec<_> = members.iter().map(|number| (*number, MODEL)).collect();
    let far = Far::new(&rig, &with);
    let first = rig.send(&says("first"));
    engine.wait_for_requests(1);
    (engine, rig, far, first)
}

/// The body of a request without a model's name.
fn says(text: &str) -> String {
    json!({"messages": [{"role": "user", "content": text}]}).to_string()
}

/// The same as the engine here gets it.
fn says_here(text: &str) -> String {
    named_in(&says(text))
}

/// Sends a request that no member answers, whatever is set.
fn send_to_stay(rig: &Rig, body: &str) -> Client {
    let mut client = Client::connect(rig.port);
    client.send(post_to("/v1/embeddings", "", body));
    client
}

fn home() -> EventKind {
    EventKind::Moved { server: HERE }
}

/// That of the engine here.
fn queue_of(calm: &Calm) -> Queue {
    calm.app.queues.of(ENGINE, &serving(NINE, 1))
}

impl Table {
    /// The same, and this machine has the model too. It is busy until the place is dropped.
    async fn with_a_busy_machine(calm: Calm, models: &[&str]) -> (Self, Place) {
        let table = Self::of(calm, models).await;
        table.calm.app.serving.set(serving(NINE, 1));
        table.calm.app.may_leave.set(true);
        let queue = queue_of(&table.calm);
        let place = queue.enter(&Asker::You).unwrap();
        (table, place)
    }
}

/// Whatever is asked for, wherever its conversation is known, and however many wait here.
#[test]
fn off_nothing_leaves() {
    let limits = Limits { waiting: 7, ..LIMITS };
    let mut rig = Rig::with(vec![], limits);
    assert!(!rig.may_leave.get(), "it is off until it is said");
    let mut far = Far::new(&rig, &[(1, NINE), (2, NINE), (3, NINE)]);
    let mut client = rig.send(&turn("one", 1));
    far.hear().answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    rig.end_of(1);
    // One that is with a member when this machine gets the model and is busy at once.
    let on_its_way = rig.send(&turn("two", 1));
    let heard = far.hear();

    let engine = StandIn::held();
    rig.serving.set(serving(NINE, engine.port));
    let mut clients = vec![rig.send("{}")];
    engine.wait_for_requests(1);
    drop(heard);
    rig.wait_for_kind(2, home());
    for body in [turn("one", 2), named(NINE), named(&format!(" {} ", NINE.to_lowercase()))] {
        clients.push(rig.send(&body));
    }
    for path in wire::GENERATION_PATHS.iter().filter(|path| **path != CHAT) {
        let mut client = Client::connect(rig.port);
        client.send(post_to(path, "", "{}"));
        clients.push(client);
    }
    for id in 3..=9 {
        rig.wait_for_kind(id, queued(NINE));
    }
    let answer = rig.ask("{}");
    assert_eq!((answer.status, answer.code()), (429, json!("queue_full")));
    far.assert_nobody_is_asked();

    clients.push(on_its_way);
    for _ in &clients {
        engine.release();
    }
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
    assert_eq!(engine.got().len(), 8);
    far.assert_nobody_is_asked();
}

#[test]
fn on_it_goes_to_a_free_member() {
    let (engine, mut rig, mut far, mut first) = busy(true, LIMITS, &[1]);
    let named = named(&format!(" {} ", MODEL.to_uppercase()));
    for (id, body) in (2..).zip([says("a"), "{}".to_string(), named]) {
        let mut client = rig.send(&body);
        let heard = far.hear();
        assert_eq!((heard.peer, heard.body.as_str()), (member(1), body.as_str()));
        heard.answer_whole();
        let answer = client.answer().unwrap();
        assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE));
        assert_eq!(rig.end_of(id).0, Outcome::Done);
        // Nobody is told of its place here.
        let life = rig.kinds_of(id);
        assert_eq!(life[..3], [queued_for(1, MODEL), EventKind::Reached, EventKind::Started]);
        assert_eq!(life.len(), 4);
    }
    engine.release();
    assert_eq!(first.answer().unwrap().body, WHOLE);
    assert_eq!(engine.bodies(), [says_here("first")]);
}

/// Another path is not for members, however busy this machine is.
#[test]
fn on_other_paths_stay() {
    let (engine, mut rig, mut far, _first) = busy(true, LIMITS, &[1]);
    let mut client = send_to_stay(&rig, "{}");
    rig.wait_for_kind(2, queued(MODEL));
    engine.release();
    engine.release();
    assert_eq!(client.answer().unwrap().status, 200);
    far.assert_nobody_is_asked();
}

#[test]
fn on_with_no_free_member_it_waits_here() {
    let waits = busy_with(0, 1);
    for status in [running(1), waits, has("Qwen 4B"), PeerStatus { sharing: false, ..has(NINE) }] {
        on_a_paused_clock(ROOM, |calm| async move {
            let (mut table, _busy) = Table::with_a_busy_machine(calm, &[NINE]).await;
            table.say(1, status.clone()).await;
            let _caller = table.call(&turn("one", 1)).await;
            table.assert_nobody_is_asked().await;
            assert_eq!(table.life(), [queued(NINE)], "{status:?}");
            // Once it waits here it stays.
            table.say(1, has(NINE)).await;
            table.assert_nobody_is_asked().await;
            assert_eq!(table.life(), [queued(NINE)], "{status:?}");
        });
    }
    // One that has failed is not free, though it is the only one, until that is long ago.
    on_a_paused_clock(ROOM, |calm| async move {
        let (mut table, _busy) = Table::with_a_busy_machine(calm, &[NINE]).await;
        table.calm.app.link.get().unwrap().mark_failed(member(1));
        sleep(Duration::from_secs(10)).await;
        let _caller = table.call(&turn("one", 1)).await;
        table.assert_nobody_is_asked().await;
        assert_eq!(table.life(), [queued(NINE)]);
        sleep(Duration::from_secs(21)).await;
        assert_eq!(table.turn(&turn("two", 1)).await, 1);
    });
}

#[test]
fn free_again_the_conversation_comes_home() {
    let engine = StandIn::held();
    let mut rig = Rig::with(serving(NINE, engine.port), LIMITS);
    rig.may_leave.set(true);
    let mut far = Far::new(&rig, &[(1, NINE), (2, NINE)]);
    let mut first = rig.send("{}");
    engine.wait_for_requests(1);
    // It is remembered with the member that would come second.
    let mut client = rig.send(&turn("one", 1));
    let mut heard = far.hear();
    heard.answer(whole(429, JSON, ERROR));
    let heard = far.hear();
    let its = heard.peer;
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    rig.end_of(2);
    let stays_there = |rig: &mut Rig, far: &mut Far, id, body: &str| {
        let mut client = rig.send(body);
        let heard = far.hear();
        assert_eq!(heard.peer, its);
        heard.answer_whole();
        assert_eq!(client.answer().unwrap().status, 200);
        rig.end_of(id);
    };
    stays_there(&mut rig, &mut far, 3, &turn("one", 2));

    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    rig.end_of(1);
    let mut client = rig.send(&turn("one", 3));
    engine.wait_for_requests(2);
    far.assert_nobody_is_asked();
    // That makes this machine busy, and the member still knows the conversation.
    stays_there(&mut rig, &mut far, 5, &turn("one", 4));
    engine.release();
    assert_eq!(client.answer().unwrap().status, 200);
    assert_eq!(rig.kinds_of(4)[0], queued(NINE));
}

/// However they fail, no more than three of them, and whatever else waits here by then.
#[test]
fn if_the_members_fail_it_is_answered_here_before_those_that_came_later() {
    let refusal = |status| Some(whole(status, JSON, ERROR));
    let some = |sent: &str| Some(sent.to_string());
    // The same error twice is about the request, and no third is asked.
    let ways = [
        (None, 3), // not opened
        (some(""), 3),
        (some("HTTP/1.1 20"), 3),
        (some(STREAM_HEAD), 3),
        (refusal(404), 3),
        (refusal(429), 3),
        (refusal(500), 2),
        (refusal(503), 3),
    ];
    for (sent, tries) in ways {
        let (engine, mut rig, mut far, mut first) = busy(true, LIMITS, &[1, 2, 3, 4]);
        far.gate.held.send_replace(true);
        let mut client = rig.send(&says("leaves"));
        let mut opened = Some(far.next());
        // Members' requests come last, whenever they came.
        let model = format!("Mesh-Model: {MODEL}\r\n");
        let mut member_s = far.members.send(4, post_to(CHAT, &model, &says("a member's")));
        rig.wait_until_queued(3);
        let mut later = send_to_stay(&rig, &says("later"));
        rig.wait_until_queued(4);
        far.gate.unreached.store(if sent.is_none() { 3 } else { 0 }, SeqCst);
        far.gate.held.send_replace(false);
        for _ in 0..tries {
            let (peer, there) = opened.take().unwrap_or_else(|| far.next());
            // Its end is a part of each way.
            if let Some(sent) = &sent {
                Heard::of(peer, there).answer(sent);
            }
        }
        rig.wait_for_kind(2, home());
        assert!(!rig.kinds_of(2).contains(&EventKind::Started), "it is not its turn");
        for _ in 0..4 {
            engine.release();
        }
        for client in [&mut first, &mut client, &mut later] {
            let answer = client.answer().unwrap();
            assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE), "{sent:?}");
        }
        assert_eq!(member_s.answer().unwrap().status, 200);
        let own = ["first", "leaves", "later"].map(says_here);
        assert_eq!(engine.bodies()[..3], own, "{sent:?}");
        assert_eq!(engine.bodies()[3..], [says_here("a member's")], "{sent:?}");
        assert_eq!(rig.end_of(2).0, Outcome::Done);
        let life = rig.kinds_of(2);
        let moves = life.iter().filter(|kind| matches!(kind, EventKind::Moved { .. })).count();
        assert_eq!(moves, tries, "{life:?}");
        assert_eq!(life[life.len() - 3..life.len() - 1], [home(), EventKind::Started]);
        far.assert_nobody_is_asked();
    }
}

/// The engine here may well take what a member's does not, one with a smaller context for example.
/// Another member is not asked for that.
#[test]
fn what_a_member_refuses_to_answer_is_answered_here() {
    for status in [302, 400, 413, 422] {
        for is_whole in [true, false] {
            let (engine, mut rig, mut far, mut first) = busy(true, LIMITS, &[1, 2]);
            let mut client = rig.send(&says("leaves"));
            let mut heard = far.hear();
            let mut later = send_to_stay(&rig, &says("later"));
            rig.wait_until_queued(3);
            // The status is enough: what comes after it is not waited for.
            let head = format!("HTTP/1.1 {status} Status\r\nContent-Length: 10\r\n\r\n");
            heard.answer(if is_whole { whole(status, JSON, ERROR) } else { head });
            rig.wait_for_kind(2, home());
            for _ in 0..3 {
                engine.release();
            }
            for client in [&mut first, &mut client, &mut later] {
                let answer = client.answer().unwrap();
                assert_eq!((answer.status, answer.body.as_str()), (200, WHOLE), "{status}");
            }
            assert_eq!(engine.bodies(), ["first", "leaves", "later"].map(says_here), "{status}");
            assert_eq!(rig.end_of(2).0, Outcome::Done);
            let its = if heard.peer == member(1) { 1 } else { 2 };
            let life = rig.kinds_of(2);
            let start = [queued_for(its, MODEL), EventKind::Reached, home(), EventKind::Started];
            assert_eq!(life[..4], start, "{status}");
            assert_eq!(life.len(), 5);
            far.assert_nobody_is_asked();
        }
    }
}

/// Nobody would be told what it says, so the next machine does not have to wait for it.
#[test]
fn a_refusal_is_not_read_if_the_request_has_a_place_here() {
    for (status, tries) in [(404, 3), (429, 3), (500, 2), (503, 3)] {
        on_a_paused_clock(ROOM, |calm| async move {
            let (mut table, _busy) = Table::with_a_busy_machine(calm, &[NINE; 3]).await;
            let _caller = table.call(&turn("one", 1)).await;
            let begun = tokio::time::Instant::now();
            let mut asked = Vec::new();
            for _ in 0..tries {
                let mut one = table.asked().await;
                // The rest of it never comes, and the stream stays open.
                let head = format!("HTTP/1.1 {status} Status\r\nContent-Length: 10\r\n\r\n");
                one.there.send(head).await;
                asked.push(one);
            }
            settle().await;
            assert_eq!(table.life().last(), Some(&home()), "{status}");
            assert!(begun.elapsed() < Duration::from_secs(1), "{status}: {:?}", begun.elapsed());
            for mut one in asked {
                let mut rest = Vec::new();
                let reading = one.there.stream.read_to_end(&mut rest);
                timeout(Duration::from_secs(1), reading).await.expect("its end").unwrap();
            }
        });
    }
}

/// As when it has no place here, but that it comes home where the client would be told.
#[test]
fn who_has_failed_when_the_request_has_a_place_here() {
    // How many members are free, what each does that is asked, and which of them have failed.
    let ways: [(usize, &[u16], &[usize]); 5] = [
        (4, &[500, 500], &[]),
        (1, &[500], &[0]),
        (4, &[500, 400], &[0]),
        (4, &[500, 502, 502], &[0]),
        (4, &[500, 502, 429], &[0, 1]),
    ];
    for (free, does, failed) in ways {
        on_a_paused_clock(ROOM, |calm| async move {
            let (mut table, _busy) = Table::with_a_busy_machine(calm, &[NINE; 4][..free]).await;
            let _caller = table.call(&turn("one", 1)).await;
            let mut asked = Vec::new();
            for status in does {
                asked.push(table.asked().await.answer(whole(*status, JSON, ERROR)).await);
            }
            table.assert_nobody_is_asked().await;
            assert_eq!(table.life().last(), Some(&home()), "{does:?}");
            let mut expected: Vec<_> = failed.iter().map(|at| asked[*at]).collect();
            expected.sort();
            let expected: Vec<_> = expected.into_iter().map(member).collect();
            assert_eq!(table.failed(), expected, "{does:?}");
        });
    }
}

/// It has a place, but the model has gone, so there is nothing to come home to.
#[test]
fn the_same_error_twice_is_passed_on_once_the_model_has_gone() {
    on_a_paused_clock(ROOM, |calm| async move {
        let (mut table, _busy) = Table::with_a_busy_machine(calm, &[NINE; 4]).await;
        let caller = table.call(&turn("one", 1)).await;
        table.asked().await.answer(whole(500, JSON, "first")).await;
        let asked = table.asked().await;
        table.calm.app.serving.set(vec![]);
        asked.answer(whole(500, JSON, "second")).await;
        let answer = caller.answer().await;
        assert_eq!((answer.status, answer.body.as_str()), (500, "second"));
        table.assert_nobody_is_asked().await;
        assert_eq!(table.failed(), []);
    });
}

/// The member works, and has not answered: it is not marked, and the conversation is not with it.
#[test]
fn what_a_member_refuses_to_answer_leaves_no_trace_of_it() {
    on_a_paused_clock(ROOM, |calm| async move {
        let (mut table, busy) = Table::with_a_busy_machine(calm, &[NINE, NINE]).await;
        let queue = queue_of(&table.calm);
        for (text, was_answered) in [("one", true), ("two", false)] {
            for (at, status) in (1..).zip([400, 413, 422]) {
                let body = |nth| turn(&format!("{text} {at}"), nth);
                // The one that it goes to while nobody has it has no place just then.
                let caller = table.call(&body(1)).await;
                let usual = table.asked().await.answer(whole(429, JSON, ERROR)).await;
                let asked = table.asked().await;
                let other = asked.number;
                let caller = if was_answered {
                    assert_eq!(asked.answer(whole(200, JSON, WHOLE)).await, other);
                    assert_eq!(caller.answer().await.status, 200);
                    let caller = table.call(&body(2)).await;
                    let asked = table.asked().await;
                    assert_eq!(asked.answer(whole(status, JSON, ERROR)).await, other);
                    caller
                } else {
                    assert_eq!(asked.answer(whole(status, JSON, ERROR)).await, other);
                    caller
                };
                table.assert_nobody_is_asked().await;
                assert_eq!(table.life().last(), Some(&home()), "{status}");
                assert_eq!(table.failed(), []);
                drop(caller);
                settle().await;
                assert_eq!(table.turn(&body(3)).await, usual, "{status}");
            }
        }
        drop(busy);
        assert_eq!(queue.standing(), Standing::Free);
    });
}

/// There is no other answer than the member's then. One that has gone to a member because the model
/// was not here has no place to come home to either, though the model is here by now.
#[test]
fn what_a_member_refuses_to_answer_is_passed_on_if_it_has_no_place_here() {
    for (was_here, is_here) in [(false, false), (true, false), (false, true)] {
        on_a_paused_clock(ROOM, |calm| async move {
            let (mut table, busy) = Table::with_a_busy_machine(calm, &[NINE, NINE]).await;
            let queue = queue_of(&table.calm);
            let set = |is_ready| match is_ready {
                true => serving(NINE, 1),
                false => vec![],
            };
            for status in [400, 413, 422] {
                table.calm.app.serving.set(set(was_here));
                let caller = table.call(&turn("one", 1)).await;
                let asked = table.asked().await;
                let its = asked.number;
                table.calm.app.serving.set(set(is_here));
                asked.answer(whole(status, JSON, ERROR)).await;
                let answer = caller.answer().await;
                assert_eq!((answer.status, answer.body.as_str()), (status, ERROR));
                table.assert_nobody_is_asked().await;
                let failed = ended(Outcome::Failed { status });
                let life = [queued_for(its, NINE), EventKind::Reached, EventKind::Started, failed];
                assert_eq!(table.life(), life, "{was_here} {is_here}");
                assert_eq!(table.failed(), []);
            }
            drop(busy);
            assert_eq!(queue.standing(), Standing::Free);
        });
    }
}

/// It does not go on to the next member, which is free as well.
#[test]
fn if_this_machine_is_free_by_then_it_is_answered_here_at_once() {
    let (engine, mut rig, mut far, mut first) = busy(true, LIMITS, &[1, 2]);
    let mut client = rig.send(&says("leaves"));
    let heard = far.hear();
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    rig.end_of(1);
    drop(heard);
    engine.wait_for_requests(2);
    engine.release();
    assert_eq!(client.answer().unwrap().body, WHOLE);
    assert_eq!(rig.end_of(2).0, Outcome::Done);
    assert_eq!(rig.kinds_of(2)[1..4], [EventKind::Reached, home(), EventKind::Started]);
    far.assert_nobody_is_asked();
}

/// While it is away the engine is not kept for it.
#[test]
fn others_are_answered_here_while_one_is_away() {
    let (engine, mut rig, mut far, mut first) = busy(true, LIMITS, &[1]);
    let mut client = rig.send(&says("leaves"));
    let heard = far.hear();
    let mut later = send_to_stay(&rig, &says("later"));
    rig.wait_until_queued(3);
    engine.release();
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    assert_eq!(later.answer().unwrap().status, 200);
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    assert_eq!(engine.bodies(), ["first", "later"].map(says_here));
}

#[test]
fn without_the_link_it_comes_home() {
    let (engine, mut rig, mut far, mut first) = busy(true, LIMITS, &[1, 2]);
    let mut client = rig.send(&named(&format!("{MODEL} ")));
    let heard = far.hear();
    take_the_link(&rig);
    drop(heard);
    rig.wait_for_kind(2, home());
    engine.release();
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    assert_eq!(client.answer().unwrap().body, WHOLE);
}

#[test]
fn a_full_queue_refuses_it() {
    let (engine, mut rig, mut far, _first) = busy(true, Limits { waiting: 1, ..LIMITS }, &[1, 2]);
    let mut client = rig.send(&says("leaves"));
    let mut heard = far.hear();
    // Its place here is the only one, though it is with a member and another one is free.
    for id in [3, 4] {
        let answer = if id == 3 {
            rig.ask(&says("too many"))
        } else {
            send_to_stay(&rig, "{}").answer().unwrap()
        };
        assert_eq!((answer.status, answer.code()), (429, json!("queue_full")));
        assert_eq!(answer.header("retry-after"), Some("5"));
        rig.wait_for_kind(id, refused(Some(MODEL), 429));
    }
    far.assert_nobody_is_asked();
    // It is given up once the answer has begun.
    heard.answer(STREAM_HEAD);
    heard.answer(chunk(WORD));
    rig.wait_for_kind(2, EventKind::Started);
    let mut next = rig.send(&says("next"));
    let other = far.hear();
    assert_ne!(other.peer, heard.peer);
    other.answer_whole();
    assert_eq!(next.answer().unwrap().status, 200);
    heard.answer(CHUNKED_END);
    assert_eq!(client.answer().unwrap().body, WORD);
    assert_eq!(engine.got().len(), 1);
}

#[test]
fn a_body_over_16_mib_stays() {
    let limits = Limits { body: Limits::APP.body, ..LIMITS };
    let (engine, mut rig, mut far, _first) = busy(true, limits, &[1]);
    let longest = wire::MAX_BODY;
    let mut client = rig.send(&sized("a", longest + 1));
    rig.wait_for_kind(2, queued(MODEL));
    far.assert_nobody_is_asked();
    let mut other = rig.send(&sized("a", longest));
    let heard = far.hear();
    assert_eq!(heard.body.len(), longest);
    heard.answer_whole();
    assert_eq!(other.answer().unwrap().status, 200);
    engine.release();
    engine.release();
    assert_eq!(client.answer().unwrap().body, WHOLE);
    assert_eq!(engine.bodies()[1], named_in(&sized("a", longest + 1)));
}

#[test]
fn several_at_once_spread() {
    let (engine, mut rig, mut far, _first) = busy(true, LIMITS, &[1, 2]);
    let mut clients: Vec<_> = ["a", "b", "c", "d"].map(|text| rig.send(&says(text))).into();
    let heard = [far.hear(), far.hear()];
    assert_ne!(heard[0].peer, heard[1].peer);
    for id in 2..=5 {
        rig.wait_until_queued(id);
    }
    far.assert_nobody_is_asked();
    let first_of = |id| rig.kinds_of(id).remove(0);
    let here = (2..=5).filter(|id| first_of(*id) == queued(MODEL)).count();
    assert_eq!(here, 2);
    heard.into_iter().for_each(Heard::answer_whole);
    for _ in 0..3 {
        engine.release();
    }
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
    assert_eq!(engine.got().len(), 3);
}

#[test]
fn a_member_s_request_never_leaves() {
    let limits = Limits { one_member_waiting: 1, ..LIMITS };
    let (engine, mut rig, mut far, _first) = busy(true, limits, &[1, 2]);
    let asks = || post_to(CHAT, &format!("Mesh-Model: {MODEL}\r\n"), "{}");
    let mut theirs = far.members.send(1, asks());
    rig.wait_until_queued(2);
    let asker = Asker::Member(member(1));
    let here = EventKind::Queued { model: MODEL.into(), asker, server: HERE };
    assert_eq!(rig.kinds_of(2), [here]);
    // Nor when there is no place for it.
    assert_eq!(far.members.send(1, asks()).answer().unwrap().status, 429);
    far.assert_nobody_is_asked();
    engine.release();
    engine.release();
    assert_eq!(theirs.answer().unwrap().body, WHOLE);
    far.assert_nobody_is_asked();
}

#[test]
fn the_client_leaves_while_its_place_is_aside() {
    for is_opened in [false, true] {
        for fails in [false, true] {
            on_a_paused_clock(ROOM, |mut calm| async move {
                calm.app.queues = Queues::new(1, 0, 0);
                let queue = queue_of(&calm);
                let (mut table, busy) = Table::with_a_busy_machine(calm, &[NINE, NINE]).await;
                table.calm.gate.held.send_replace(!is_opened);
                let caller = table.call(&turn("one", 1)).await;
                let there = if is_opened { table.asked().await.there } else { table.opened().await };
                settle().await;
                assert!(queue.enter(&Asker::You).is_none(), "its place is the only one");
                // Both happen before the proxy gets to do anything.
                let kept = (!fails).then_some(there);
                if fails {
                    table.calm.gate.unreached.store(3, SeqCst);
                    table.calm.gate.held.send_replace(false);
                }
                drop(caller);
                table.assert_nobody_is_asked().await;
                assert_eq!(table.life().last(), Some(&ended(Outcome::Cancelled)));
                assert_eq!(table.failed(), []);
                drop(queue.enter(&Asker::You).expect("its place is free"));
                drop((busy, kept));
                assert_eq!(queue.standing(), Standing::Free);
            });
        }
    }
}

#[test]
fn the_setting_changes_between_two_requests() {
    let (engine, mut rig, mut far, _first) = busy(false, LIMITS, &[1, 2]);
    let mut stays = vec![rig.send(&says("a"))];
    rig.wait_for_kind(2, queued(MODEL));
    rig.may_leave.set(true);
    let mut leaves = rig.send(&says("b"));
    far.hear().answer_whole();
    assert_eq!(leaves.answer().unwrap().status, 200);
    // One that is with a member goes to no other once it is off.
    stays.push(rig.send(&says("c")));
    let heard = far.hear();
    rig.may_leave.set(false);
    drop(heard);
    rig.wait_for_kind(4, home());
    stays.push(rig.send(&says("d")));
    rig.wait_for_kind(5, queued(MODEL));
    far.assert_nobody_is_asked();
    for _ in 0..4 {
        engine.release();
    }
    for client in &mut stays {
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
    assert_eq!(engine.bodies(), ["first", "a", "c", "d"].map(says_here));
    far.assert_nobody_is_asked();
}

/// One that came while it was off, and is with a member because the model was not here.
#[test]
fn a_change_of_the_setting_is_for_the_requests_after_it() {
    let engine = StandIn::held();
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, MODEL), (2, MODEL)]);
    let mut client = rig.send(&says("before"));
    let heard = far.hear();
    rig.may_leave.set(true);
    rig.serving.set(ready_on(engine.port));
    let mut first = rig.send(&says("first"));
    engine.wait_for_requests(1);
    drop(heard);
    rig.wait_for_kind(1, home());
    engine.release();
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    assert_eq!(client.answer().unwrap().status, 200);
    far.assert_nobody_is_asked();
}

/// It has a place here from the moment at which it would else have come home.
#[test]
fn one_that_was_away_before_the_model_was_here_does_not_lose_its_turn() {
    for waiting in [32, 0] {
        let engine = StandIn::held();
        let mut rig = Rig::with(vec![], Limits { waiting, ..LIMITS });
        rig.may_leave.set(true);
        let mut far = Far::new(&rig, &[(1, MODEL), (2, MODEL)]);
        let mut client = rig.send(&says("away"));
        let heard = far.hear();
        rig.serving.set(ready_on(engine.port));
        let mut first = send_to_stay(&rig, &says("first"));
        engine.wait_for_requests(1);
        drop(heard);
        if waiting == 0 {
            // There is none, as there would be none with the setting off.
            let answer = client.answer().unwrap();
            assert_eq!((answer.status, answer.code()), (429, json!("queue_full")));
            far.assert_nobody_is_asked();
            engine.release();
            assert_eq!(first.answer().unwrap().status, 200);
            continue;
        }
        let heard = far.hear();
        let mut later = send_to_stay(&rig, &says("later"));
        rig.wait_until_queued(3);
        drop(heard);
        rig.wait_for_kind(1, home());
        for _ in 0..3 {
            engine.release();
        }
        for client in [&mut first, &mut client, &mut later] {
            assert_eq!(client.answer().unwrap().status, 200);
        }
        assert_eq!(engine.bodies(), ["first", "away", "later"].map(says_here));
    }
}

/// From then on it goes by the rules for a model that is not here.
#[test]
fn the_model_goes_while_a_member_is_tried() {
    on_a_paused_clock(ROOM, |calm| async move {
        let (mut table, busy) = Table::with_a_busy_machine(calm, &[NINE, NINE]).await;
        let queue = queue_of(&table.calm);
        let answer = |status| match status {
            0 => String::new(),
            200 => whole(200, JSON, WHOLE),
            _ => whole(status, JSON, ERROR),
        };
        for (first, second, status) in
            [(429, 200, 200), (429, 503, 503), (429, 0, 429), (0, 0, 502)]
        {
            for number in [1, 2] {
                table.say(number, running(0)).await;
            }
            table.calm.app.serving.set(serving(NINE, 1));
            let caller = table.call(&turn("one", 1)).await;
            let asked = table.asked().await;
            let other = 3 - asked.number;
            table.say(other, running(5)).await;
            table.calm.app.serving.set(vec![]);
            asked.answer(answer(first)).await;
            // It is not free, and is asked all the same.
            let asked = table.asked().await;
            assert_eq!(asked.number, other);
            asked.answer(answer(second)).await;
            assert_eq!(caller.answer().await.status, status);
            table.assert_nobody_is_asked().await;
            // Until those that failed count as free again.
            sleep(Duration::from_secs(31)).await;
        }
        drop(busy);
        assert_eq!(queue.standing(), Standing::Free);
    });
}

/// The request was settled on the first one, whether it named it or not, and only members have that
/// one now.
#[test]
fn another_model_becomes_ready_here_while_a_member_is_tried() {
    let unnamed = r#"{"messages":[{"role":"user","content":"one"}]}"#;
    for body in [&turn("one", 1), unnamed] {
        for (second, status) in [(whole(200, JSON, WHOLE), 200), (String::new(), 502)] {
            on_a_paused_clock(ROOM, |mut calm| async move {
                calm.app.queues = Queues::new(1, 0, 0);
                let queue = queue_of(&calm);
                let (mut table, busy) = Table::with_a_busy_machine(calm, &[NINE, NINE]).await;
                let caller = table.call(body).await;
                let asked = table.asked().await;
                assert!(queue.enter(&Asker::You).is_none(), "its place is the only one");
                table.calm.app.serving.set(serving("Qwen 4B", 1));
                asked.answer("").await;
                let asked = table.asked().await;
                let model = format!("\r\nmesh-model: {NINE}\r\n");
                assert!(asked.head.contains(&model), "{}", asked.head);
                assert_eq!(asked.body, body);
                asked.answer(second).await;
                assert_eq!(caller.answer().await.status, status, "{body}");
                table.assert_nobody_is_asked().await;
                let life = table.life();
                assert!(!life.contains(&home()), "{life:?}");
                drop(queue.enter(&Asker::You).expect("its place is free"));
                drop(busy);
                assert_eq!(queue.standing(), Standing::Free);
            });
        }
    }
}

// Memory

/// On one thread are the proxy, the program and the members. The last two keep nothing.
#[test]
fn a_large_body_is_held_once_however_often_it_is_tried() {
    const LENGTH: usize = wire::MAX_BODY;
    on_a_paused_clock(ROOM, |mut calm| async move {
        calm.app.limits.body = LENGTH;
        let mut table = Table::of(calm, &[NINE; 3]).await;
        let mut caller = table.connect();
        let before = held();
        let sending = tokio::spawn(async move {
            let headers =
                format!("Host: localhost\r\nConnection: close\r\nContent-Length: {LENGTH}\r\n");
            let begin = r#"{"messages":[{"role":"user","content":""#;
            let head = raw(&format!("POST {CHAT}"), &headers) + begin;
            caller.0.write_all(head.as_bytes()).await.unwrap();
            let end = r#""}]}"#;
            let mut left = LENGTH - begin.len() - end.len();
            while left > 0 {
                let count = left.min(ROOM);
                caller.0.write_all(&[b'a'; ROOM][..count]).await.unwrap();
                left -= count;
            }
            caller.0.write_all(end.as_bytes()).await.unwrap();
            caller
        });
        let mut most = 0;
        for _ in 0..3 {
            let mut there = table.opened().await;
            let (mut read, mut piece) = (0, vec![0; ROOM]);
            while read < LENGTH {
                read += there.stream.read(&mut piece).await.unwrap();
                most = most.max(held() - before);
            }
        }
        let answer = sending.await.unwrap().answer().await;
        assert_eq!((answer.status, answer.code()), unreachable());
        table.assert_nobody_is_asked().await;
        let length = LENGTH as isize;
        assert!((length..length + 1024 * 1024).contains(&most), "{most}");
        // Nothing of it stays.
        let left = held() - before;
        assert!(left < 256 * 1024, "{left}");
    });
}
