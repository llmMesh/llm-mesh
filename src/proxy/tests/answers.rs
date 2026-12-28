//! The engine's answer on its way to the client, and what the events say about it.

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use futures::StreamExt;

use super::*;
use crate::proxy::generate::{ask, pass_on};
use crate::proxy::report::Report;
use crate::proxy::socket::Written;

// Passing through

#[test]
fn a_whole_answer_passes_unchanged() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    // Spacing, order, an escape and a field nobody knows: none of it may be tidied up. The engine
    // is told which of its models is meant, and nothing else.
    let body = "{ \"zeta\":1.50,\"messages\" : [ {\"content\":\"f\\u0069ller é\"} ],\n\"a\":null }";
    let mut client = Client::connect(rig.port);
    let headers = "Authorization: Bearer filler\r\nAccept: application/json\r\nCookie: a=b\r\n";
    client.send(post_to("/v1/chat/completions", headers, body));
    let answer = client.answer().unwrap();
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, WHOLE);
    assert_eq!(answer.header("content-type"), Some("application/json; charset=utf-8"));
    assert_eq!(answer.header("content-length"), Some(&*WHOLE.len().to_string()));

    let got = engine.got()[0].clone();
    assert_eq!(got.path, "/v1/chat/completions");
    assert_eq!(got.body, named_in(body));
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert_eq!(got.header("accept"), Some("application/json"));
    assert_eq!(got.header("content-length"), Some(&*got.body.len().to_string()));
    assert_eq!(got.header("mesh-net-asked"), Some("1"));
    assert_eq!(got.header("host"), Some(&*format!("127.0.0.1:{}", engine.port)));
    // The engine's key, and not what the client sent under that name.
    assert_eq!(got.header("authorization"), Some(&*format!("Bearer key-{}", engine.port)));
    assert_eq!(got.headers.len(), 6, "nothing else is sent on: {got:?}");
    assert_eq!(rig.end_of(1).0, Outcome::Done);
    assert!(!engine.got()[0].abandoned);
}

#[test]
fn a_streamed_answer_arrives_piece_by_piece() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for piece in [ROLE, WORD, LAST, DONE] {
            call.piece(piece)?;
            call.hold()?;
        }
        call.end()
    });
    let mut rig = Rig::new(&engine);
    let mut client = rig.send(r#"{"stream":true}"#);
    let head = client.head().unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-type"), Some("text/event-stream"));
    // Each has been read before the engine may send the next.
    for piece in [ROLE, WORD, LAST, DONE] {
        assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
        engine.release();
    }
    assert_eq!(client.piece().unwrap(), None);
    assert_eq!(rig.end_of(1).0, Outcome::Done);
}

#[test]
fn an_answer_with_trailers_is_whole() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        call.piece(LAST)?;
        call.finish();
        call.send("0\r\nX-Filler: a\r\n\r\n")
    });
    let mut rig = Rig::new(&engine);
    assert_eq!(rig.ask("{}").body, LAST);
    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
}

#[test]
fn the_engine_s_cors_and_server_headers_are_dropped() {
    let engine = StandIn::start(|call| {
        call.finish();
        call.send(
            "HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nKeep-Alive: timeout=5, max=100\r\n\
             Connection: keep-alive\r\nAccess-Control-Allow-Origin: \r\n\
             Access-Control-Allow-Credentials: true\r\nAccess-Control-Expose-Headers: a\r\n\
             Cache-Control: no-cache\r\nContent-Encoding: filler\r\n\
             Content-Type: text/plain\r\nContent-Length: 2\r\n\r\nok",
        )
    });
    let rig = Rig::new(&engine);
    let program = rig.ask("{}");
    assert!(!program.has_cors_headers(), "{program:?}");

    let mut page = Client::connect(rig.port);
    page.send(post_to("/v1/completions", "Origin: http://localhost:3000\r\n", "{}"));
    let page = page.answer().unwrap();
    assert_eq!(page.header("access-control-allow-origin"), Some("http://localhost:3000"));
    assert_eq!(page.header("access-control-allow-credentials"), None);
    assert_eq!(page.header("access-control-expose-headers"), None);

    for answer in [program, page] {
        assert_eq!(answer.body, "ok");
        for dropped in ["server", "keep-alive", "connection", "transfer-encoding"] {
            assert_eq!(answer.header(dropped), None, "{answer:?}");
        }
        assert_eq!(answer.header("cache-control"), Some("no-cache"));
        assert_eq!(answer.header("content-encoding"), Some("filler"));
        assert_eq!(answer.header("content-type"), Some("text/plain"));
    }
}

#[test]
fn the_query_string_is_kept() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    for path in ["/v1/completions?version=1&x=%20y", "/v1/any/thing"] {
        assert_eq!(request(rig.port, post_to(path, "", "{}")).status, 200);
        assert_eq!(engine.got().last().unwrap().path, path);
    }
}

// Over a stream that is not TCP

/// Plays the engine at the other end of a pipe: takes one request and sends `answer`. Returns
/// the request's body once the proxy has closed the pipe.
fn answer_on(pipe: DuplexStream, answer: String) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut proxy = Client(BufReader::new(Piped::new(pipe)));
        let mut length = 0;
        loop {
            let line = proxy.line().unwrap();
            if line.is_empty() {
                break;
            }
            if let Some(value) = line.strip_prefix("content-length: ") {
                length = value.parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        proxy.0.read_exact(&mut body).unwrap();
        proxy.send(answer);
        proxy.assert_closed();
        String::from_utf8(body).unwrap()
    })
}

/// A request that is with whoever answers it, and the events about it.
fn report() -> (Report, Receiver<Event>) {
    let (sender, events) = mpsc::channel();
    let sink: Sink = Arc::new(move |event| sender.send(event).unwrap());
    (Report::queued(1, sink, MODEL.into(), Asker::You, HERE), events)
}

fn filler_request(body: impl Into<Body>) -> Request {
    Request::post("/v1/completions").body(body.into()).unwrap()
}

#[test]
fn a_whole_answer_over_another_stream_passes_unchanged() {
    let (here, there) = duplex(64);
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", WHOLE.len());
    let engine = answer_on(there, head + WHOLE);
    let (report, events) = report();
    let body = "filler ".repeat(100);
    let request = filler_request(body.clone());
    let answer = runtime().block_on(async {
        let answer = pass_on(ask(here, request).await.unwrap(), Written::default(), report, None);
        assert_eq!(answer.status(), 200);
        to_bytes(answer.into_body(), usize::MAX).await.unwrap()
    });
    assert_eq!(answer, WHOLE);
    assert_eq!(engine.join().unwrap(), body);
    let (outcome, figures) = end_in(&events.iter().collect::<Vec<_>>(), 1).unwrap();
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
}

#[test]
fn an_answer_that_is_dropped_closes_another_stream_too() {
    let (here, there) = duplex(64);
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked";
    let engine = answer_on(there, format!("{head}\r\n\r\n{:x}\r\n{WORD}\r\n", WORD.len()));
    let (report, events) = report();
    runtime().block_on(async {
        let answer = ask(here, filler_request("{}")).await.unwrap();
        let answer = pass_on(answer, Written::default(), report, None);
        let mut pieces = answer.into_body().into_data_stream();
        let mut read = Vec::new();
        while read.len() < WORD.len() {
            read.extend(pieces.next().await.unwrap().unwrap());
        }
        assert_eq!(read, WORD.as_bytes());
    });
    engine.join().unwrap();
    assert_eq!(end_in(&events.iter().collect::<Vec<_>>(), 1), Some((Outcome::Cancelled, None)));
}

// Failures

#[test]
fn an_engine_error_to_a_streamed_request_passes_with_its_status() {
    let engine = StandIn::start(|call| call.json(if call.index == 0 { 400 } else { 500 }, ERROR));
    let mut rig = Rig::new(&engine);
    for (id, status) in [(1, 400), (2, 500)] {
        let answer = rig.ask(r#"{"stream":true}"#);
        assert_eq!(answer.status, status);
        assert_eq!(answer.body, ERROR);
        assert_eq!(rig.end_of(id), (Outcome::Failed { status }, None));
    }
}

#[test]
fn an_engine_that_is_not_there_is_502() {
    // The system never gives this port to a test that runs beside this one, as it could one
    // that was free a moment ago.
    let mut rig = Rig::with(ready_on(1), LIMITS);
    let answer = rig.ask("{}");
    assert_eq!((answer.status, answer.code()), (502, json!("engine_unreachable")));
    assert_eq!(rig.end_of(1), (Outcome::Failed { status: 502 }, None));
}

#[test]
fn an_engine_that_closes_before_answering_is_502() {
    let engine = StandIn::start(|call| match call.index {
        0 => Ok(()),
        _ => call.send("HTTP/1.1 20"),
    });
    let mut rig = Rig::new(&engine);
    for id in [1, 2] {
        let answer = rig.ask("{}");
        assert_eq!((answer.status, answer.code()), (502, json!("engine_unreachable")));
        assert_eq!(rig.end_of(id), (Outcome::Failed { status: 502 }, None));
    }
}

/// It should not happen: the core tells the proxy the key of the engine that is running.
#[test]
fn an_engine_that_refuses_the_key_is_502() {
    let engine = StandIn::start(|call| {
        call.json(401, r#"{"error":{"message":"Invalid API Key","code":401}}"#)
    });
    let mut rig = Rig::new(&engine);
    let answer = rig.ask("{}");
    assert_eq!((answer.status, answer.code()), (502, json!("engine_unreachable")));
    assert_eq!(answer.json()["error"]["message"], "The engine did not answer");
    assert_eq!(rig.end_of(1), (Outcome::Failed { status: 502 }, None));
}

#[test]
fn an_answer_that_breaks_off_is_cut_off() {
    let engine = StandIn::start(|call| match call.index {
        0 => {
            call.stream()?;
            call.piece(WORD)
        }
        1 => call.send("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{"),
        _ => call.stream(),
    });
    let mut rig = Rig::new(&engine);

    let mut streamed = rig.send("{}");
    assert_eq!(streamed.head().unwrap().status, 200);
    assert_eq!(streamed.piece().unwrap().as_deref(), Some(WORD), "what came is passed on");
    streamed.assert_closed();
    let counted = Figures { tokens: 1, exact: false, per_sec: None, generation: None };
    assert_eq!(rig.end_of(1), (Outcome::CutOff, Some(counted)));

    let mut whole = rig.send("{}");
    assert_eq!(whole.head().unwrap().header("content-length"), Some("100"));
    let mut rest = Vec::new();
    whole.0.read_to_end(&mut rest).ok();
    assert_eq!(rest, b"{");
    assert_eq!(rig.end_of(2), (Outcome::CutOff, None));

    // The status arrives even when nothing follows it.
    let mut empty = rig.send("{}");
    assert_eq!(empty.head().unwrap().status, 200);
    empty.assert_closed();
    assert_eq!(rig.end_of(3), (Outcome::CutOff, None));
}

// Events and figures

#[test]
fn a_streamed_request_reports_progress_then_exact_figures() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        call.piece(ROLE)?;
        call.piece(WORD)?;
        call.hold()?;
        call.piece(LAST)?;
        call.piece(DONE)?;
        call.end()
    });
    let mut rig = Rig::new(&engine);
    let mut client = rig.send("{}");
    rig.wait_for_kind(1, EventKind::Progress { tokens: 1 });
    engine.release();
    assert_eq!(client.answer().unwrap().body, [ROLE, WORD, LAST, DONE].concat());
    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
    assert_eq!(
        rig.kinds_of(1),
        [
            queued(MODEL),
            EventKind::Started,
            EventKind::Progress { tokens: 1 },
            EventKind::Ended { outcome, figures },
        ]
    );
}

#[test]
fn progress_is_sent_at_most_twice_a_second() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for _ in 0..40 {
            call.piece(WORD)?;
            thread::sleep(Duration::from_millis(30));
        }
        // Pieces without output, for long enough: the count they would report is the same.
        for _ in 0..20 {
            call.piece(": ping\n\n")?;
            thread::sleep(Duration::from_millis(60));
        }
        call.end()
    });
    let mut rig = Rig::new(&engine);
    assert_eq!(rig.ask("{}").status, 200);
    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    let figures = figures.unwrap();
    assert_eq!((figures.tokens, figures.exact), (40, false));

    let progress: Vec<_> = rig
        .seen
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::Progress { tokens } => Some((e.at, tokens)),
            _ => None,
        })
        .collect();
    assert!(progress.len() >= 2, "{progress:?}");
    for pair in progress.windows(2) {
        assert!(pair[1].0 - pair[0].0 >= Duration::from_millis(500), "{progress:?}");
        assert!(pair[1].1 > pair[0].1, "{progress:?}");
    }
}

#[test]
fn a_whole_answer_reports_its_timings() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    rig.ask("{}");
    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
}

/// The answers of `/v1/messages` have no `timings`.
#[test]
fn an_answer_on_v1_messages_reports_its_count() {
    let engine = StandIn::start(|call| {
        if !call.is_streamed() {
            return call.json(200, r#"{"type":"message","usage":{"output_tokens":56}}"#);
        }
        call.stream()?;
        let word = r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"a "}}"#;
        call.piece(&format!("event: content_block_delta\ndata: {word}\n\n"))?;
        call.hold()?;
        call.piece(&format!("event: content_block_delta\ndata: {word}\n\n"))?;
        let usage = r#"{"type":"message_delta","usage":{"output_tokens":56}}"#;
        call.piece(&format!("event: message_delta\ndata: {usage}\n\n"))?;
        call.piece("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n")?;
        call.end()
    });
    let mut rig = Rig::new(&engine);
    let mut client = Client::connect(rig.port);
    client.send(post_to("/v1/messages", "", r#"{"stream":true}"#));
    rig.wait_for_kind(1, EventKind::Progress { tokens: 1 });
    engine.release();
    assert_eq!(client.answer().unwrap().status, 200);
    let (outcome, figures) = rig.end_of(1);
    let figures = figures.unwrap();
    assert_eq!((outcome, figures.tokens, figures.exact), (Outcome::Done, 56, true));
    assert!(figures.per_sec.is_some_and(|speed| speed > 0.0), "{figures:?}");
    assert_eq!(figures.generation, None);

    assert_eq!(request(rig.port, post_to("/v1/messages", "", "{}")).status, 200);
    let count = Figures { tokens: 56, exact: true, per_sec: None, generation: None };
    assert_eq!(rig.end_of(2), (Outcome::Done, Some(count)));
}

#[test]
fn a_refused_request_sends_one_event() {
    let mut rig = Rig::with(ready(), LIMITS);
    rig.ask("filler");
    rig.ask(r#"{"model":"gpt-4o"}"#);
    rig.serving.set(vec![]);
    rig.ask(r#"{"model":"gpt-4o"}"#);
    // Refused before it counts as a request, and so not recorded.
    let foreign = request(rig.port, raw("POST /v1/completions", "Host: example.com\r\n"));
    assert_eq!(foreign.status, 403);
    rig.stop();
    let seen: Vec<_> = rig.seen.iter().map(|e| (e.id, e.kind.clone())).collect();
    let wanted = [
        (1, refused(None, 400)),
        (2, refused(Some("gpt-4o"), 404)),
        (3, refused(Some("gpt-4o"), 503)),
    ];
    assert_eq!(seen, wanted);
}

/// One request of each end, a panic in the handler included. (Every other test checks this
/// for its own requests: see `Rig`.)
#[test]
fn every_queued_request_ends_exactly_once() {
    let engine = StandIn::start(|call| match call.index {
        0 => call.json(200, WHOLE),
        1 => call.json(500, ERROR),
        2 => Ok(()),
        3 => call.stream(),
        4 => call.hold(),
        _ => call.json(204, ""),
    });
    let mut rig = Rig::new(&engine);
    for _ in 0..4 {
        rig.send("{}").answer().ok();
    }
    let leaves = rig.send("{}");
    engine.wait_for_requests(5);
    drop(leaves);
    rig.end_of(5);
    rig.panics.store(true, SeqCst);
    rig.send("{}").assert_closed();
    rig.end_of(6);
    assert_eq!(rig.ask("{}").status, 204, "the queue goes on after a panic");
    rig.stop();
    assert_sound_lives(&rig.seen, false);

    let ends: Vec<_> = (1..=7).map(|id| rig.end_of(id).0).collect();
    use Outcome::*;
    let failed = |status| Failed { status };
    assert_eq!(ends, [Done, failed(500), failed(502), CutOff, Cancelled, Cancelled, Done]);
}

#[test]
fn ids_rise_by_one() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    rig.ask("{}");
    rig.ask("filler");
    request(rig.port, raw("POST /v1/completions", "Host: example.com\r\n"));
    request(rig.port, local("GET /v1/models"));
    rig.ask("{}");
    rig.stop();
    let mut ids: Vec<_> = rig.seen.iter().map(|e| e.id).collect();
    ids.dedup();
    assert_eq!(ids, [1, 2, 3]);
}

#[test]
fn a_long_model_name_is_cut_to_80_characters() {
    let engine = StandIn::whole();
    let long = "é".repeat(100);
    let serving = serving(&long, engine.port);
    let mut rig = Rig::with(serving, LIMITS);
    let queued = queued(&"é".repeat(80));
    assert_eq!(rig.ask(&format!(r#"{{"model":"{long}"}}"#)).status, 200);
    rig.wait_for_kind(1, queued.clone());
    assert_eq!(rig.ask("{}").status, 200);
    rig.wait_for_kind(2, queued);
}
