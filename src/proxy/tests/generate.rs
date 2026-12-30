//! What becomes of a generation request before its answer: its body, the model rule, its
//! turn, and a client that goes away.

use super::*;

// The body

#[test]
fn expect_100_continue_is_honoured() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let body = r#"{"messages":[]}"#;
    let request = post_to("/v1/chat/completions", "Expect: 100-continue\r\n", body);
    let (headers, body) = request.split_at(request.len() - body.len());
    let mut client = Client::connect(rig.port);
    client.send(headers);
    // The body is not sent before the go-ahead, however long that takes: no pause to measure.
    assert_eq!(client.line().unwrap(), "HTTP/1.1 100 Continue");
    assert_eq!(client.line().unwrap(), "");
    client.send(body);
    assert_eq!(client.answer().unwrap().body, WHOLE);
    assert_eq!(engine.bodies(), [named_in(body)]);
}

#[test]
fn a_chunked_request_body_reaches_the_engine_with_a_length() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let mut client = Client::connect(rig.port);
    client.send(raw("POST /v1/completions", CHUNKED));
    client.send("9\r\n{\"prompt\"\r\n");
    client.send("a\r\n:\"filler\"}\r\n0\r\n\r\n");
    assert_eq!(client.answer().unwrap().status, 200);
    let got = engine.got()[0].clone();
    assert_eq!(got.body, named_in(r#"{"prompt":"filler"}"#));
    assert_eq!(got.header("content-length"), Some(&*got.body.len().to_string()));
    assert_eq!(got.header("transfer-encoding"), None);
}

#[test]
fn a_body_that_is_not_json_is_400() {
    let mut rig = Rig::with(ready(), LIMITS);
    for (id, body) in (1..).zip(["", "filler", "{", r#"{"a":1} x"#, r#"{"a":}"#]) {
        let answer = rig.ask(body);
        assert_eq!((answer.status, answer.code()), (400, json!("invalid_json")), "{body}");
        assert_eq!(answer.json()["error"]["type"], "invalid_request_error");
        rig.wait_for_kind(id, refused(None, 400));
    }
}

#[test]
fn a_json_list_is_400() {
    let mut rig = Rig::with(ready(), LIMITS);
    for (id, body) in (1..).zip(["[]", r#"["a"]"#, r#"[{"model":"a"}]"#, "7", "null", "\"a\""]) {
        let answer = rig.ask(body);
        assert_eq!((answer.status, answer.code()), (400, json!("invalid_json")), "{body}");
        rig.wait_for_kind(id, refused(None, 400));
    }
}

#[test]
fn a_model_that_is_not_a_string_is_400_invalid_model() {
    let mut rig = Rig::with(ready(), LIMITS);
    let long = format!("[{}0]", "0,".repeat(200_000));
    // Deeper than a value may be that is built: this one is only skipped.
    let deep = "[".repeat(1000) + &"]".repeat(1000);
    let nested = r#"{"a":[1,{"b":2}]}"#;
    let wrong = ["7", "-7", "1.5", "true", "{}", r#"["a"]"#, nested, &long, &deep];
    for (id, model) in (1..).zip(wrong) {
        let start = &model[..model.len().min(20)];
        let answer = rig.ask(&format!(r#"{{"model":{model}}}"#));
        assert_eq!((answer.status, answer.code()), (400, json!("invalid_model")), "{start}");
        assert_eq!(answer.json()["error"]["type"], "invalid_request_error");
        assert_eq!(answer.json()["error"]["message"], "'model' must be a string");
        rig.wait_for_kind(id, refused(None, 400));
    }
}

#[test]
fn a_client_that_leaves_while_sending_its_body_is_recorded() {
    let mut rig = Rig::with(ready(), LIMITS);
    let mut client = Client::connect(rig.port);
    client.send(raw("POST /v1/completions", "Host: localhost\r\nContent-Length: 100\r\n"));
    client.send("{\"prompt\"");
    drop(client);
    rig.wait_for_kind(1, refused(None, 400));
}

// The model rule

#[test]
fn no_model_is_503() {
    let mut rig = Rig::with(vec![], LIMITS);
    let answer = rig.ask(r#"{"model":"filler"}"#);
    assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
    assert_eq!(answer.json()["error"]["message"], "No model is loaded");
    assert_eq!(answer.header("retry-after"), None);
    rig.wait_for_kind(1, refused(Some("filler"), 503));

    assert_eq!(rig.ask("{}").status, 503);
    rig.wait_for_kind(2, refused(None, 503)); // none was named, and none is served
}

#[test]
fn another_name_is_404_with_the_list() {
    let mut rig = Rig::with(ready(), LIMITS);
    let answer = rig.ask(r#"{"model":"gpt-4o"}"#);
    assert_eq!(answer.status, 404);
    assert_eq!(
        answer.json(),
        json!({"error": {
            "message": "The model 'gpt-4o' is not served here. Served: Qwen3.5-2B-Q4_K_M",
            "type": "invalid_request_error",
            "code": "model_not_found",
            "param": "model",
            "available_models": [MODEL],
        }})
    );
    rig.wait_for_kind(1, refused(Some("gpt-4o"), 404));
}

#[test]
fn the_name_is_matched_ignoring_case_and_recorded_as_served() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    assert_eq!(rig.ask(r#"{"model":"qwen3.5-2b-Q4_k_m"}"#).status, 200);
    rig.wait_for_kind(1, queued(MODEL));

    rig.serving.set(serving("MODÈLE-é", engine.port));
    assert_eq!(rig.ask(r#"{"model":"modèle-É"}"#).status, 200);
    rig.wait_for_kind(2, queued("MODÈLE-é"));

    // One that is refused is recorded as asked.
    assert_eq!(rig.ask(r#"{"model":"qwen3.5-2b-Q4_k_m"}"#).status, 404);
    rig.wait_for_kind(3, refused(Some("qwen3.5-2b-Q4_k_m"), 404));
}

#[test]
fn no_name_null_and_empty_mean_the_served_model() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    for (id, body) in (1..).zip(["{}", r#"{"model":null}"#, r#"{"model":""}"#]) {
        assert_eq!(rig.ask(body).status, 200, "{body}");
        rig.wait_for_kind(id, queued(MODEL));
    }
}

#[test]
fn a_name_with_gguf_or_a_path_is_not_forgiven() {
    let rig = Rig::with(ready(), LIMITS);
    for name in [
        "Qwen3.5-2B-Q4_K_M.gguf",
        "models/Qwen3.5-2B-Q4_K_M",
        "C:\\\\models\\\\Qwen3.5-2B-Q4_K_M.gguf",
        "Qwen3.5-2B",
        " Qwen3.5-2B-Q4_K_M",
    ] {
        let answer = rig.ask(&format!(r#"{{"model":"{name}"}}"#));
        assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")), "{name}");
    }
}

#[test]
fn a_huge_model_name_is_shortened_in_the_404() {
    let mut rig = Rig::with(ready(), LIMITS);
    let asked = |name: &str| rig.ask(&format!(r#"{{"model":"{name}"}}"#)).json();
    let message = |name: String| {
        json!(format!("The model '{name}' is not served here. Served: {MODEL}"))
    };
    let cut = "é".repeat(80);
    let huge = asked(&"é".repeat(100_000));
    assert_eq!(huge["error"]["message"], message(format!("{cut}…")));
    assert_eq!(huge["error"]["available_models"], json!([MODEL]));
    assert_eq!(asked(&cut)["error"]["message"], message(cut.clone()));
    rig.wait_for_kind(1, refused(Some(&cut), 404));
}

/// They could make a row, or a line of a terminal, read as something else.
#[test]
fn control_characters_in_a_name_are_replaced() {
    let mut rig = Rig::with(ready(), LIMITS);
    let mut ask = |id, asked: &str, told: &str, cut: &str| {
        let answer = rig.ask(&json!({"model": asked}).to_string());
        let message = format!("The model '{told}{cut}' is not served here. Served: {MODEL}");
        assert_eq!(answer.json()["error"]["message"], json!(message));
        rig.wait_for_kind(id, refused(Some(told), 404));
    };
    ask(1, "a\nb\tc\u{202E}d é", "a\u{FFFD}b\u{FFFD}c\u{FFFD}d é", "");
    let others = "\u{61C}\u{200E}\u{200F}\u{202A}\u{2066}\u{2069}\u{7F}\u{85}\u{2028}\u{2029}";
    ask(2, others, &"\u{FFFD}".repeat(10), "");
    // Neighbours of theirs that are no such thing.
    let neighbours = "\u{200D}\u{2027}\u{202F}\u{2065}\u{206A}";
    ask(3, neighbours, neighbours, "");
    ask(4, &"\n".repeat(81), &"\u{FFFD}".repeat(80), "…");
}

/// As the engine reads it, whatever letters the field is written in.
#[test]
fn of_two_model_fields_the_last_counts() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let ask = |first, last| rig.ask(&format!(r#"{{"model":"{first}","model":"{last}"}}"#)).status;
    assert_eq!(ask("gpt-4o", MODEL), 200);
    assert_eq!(ask(MODEL, "gpt-4o"), 404);
    assert_eq!(rig.ask(&format!(r#"{{"model":[7],"model":"{MODEL}"}}"#)).status, 200);
    assert_eq!(rig.ask(&format!(r#"{{"model":"{MODEL}","MODEL":"gpt-4o"}}"#)).status, 404);
    assert_eq!(rig.ask(r#"{"Model":"gpt-4o"}"#).status, 404);
}

// The connection after a refusal

#[test]
fn a_connection_is_reused_after_a_404() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let mut client = Client::connect(rig.port);
    client.send(post(r#"{"model":"gpt-4o"}"#));
    assert_eq!(client.answer().unwrap().status, 404);
    for _ in 0..2 {
        client.send(post("{}"));
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
}

// The queue

#[test]
fn requests_are_served_one_at_a_time_in_arrival_order() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let bodies = [1, 2, 3].map(|n| format!(r#"{{"user":"{n}"}}"#));
    let mut clients = Vec::new();
    for (id, body) in (1..).zip(&bodies) {
        clients.push(rig.send(body));
        rig.wait_until_queued(id);
    }
    for (served, client) in (1..).zip(&mut clients) {
        engine.wait_for_requests(served);
        let served: Vec<_> = bodies[..served].iter().map(|body| named_in(body)).collect();
        assert_eq!(engine.bodies(), served, "the others still wait");
        engine.release();
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
    rig.end_of(3);
    assert_eq!(engine.most_at_once(), 1);

    let ids = |wanted: fn(&EventKind) -> bool| -> Vec<_> {
        rig.seen.iter().filter(|e| wanted(&e.kind)).map(|e| e.id).collect()
    };
    assert_eq!(ids(|kind| matches!(kind, EventKind::Queued { .. })), [1, 2, 3]);
    let turns: Vec<_> = rig
        .seen
        .iter()
        .filter(|e| !matches!(e.kind, EventKind::Queued { .. }))
        .map(|e| (e.id, e.kind == EventKind::Started))
        .collect();
    assert_eq!(turns, [(1, true), (1, false), (2, true), (2, false), (3, true), (3, false)]);
}

#[test]
fn health_and_models_do_not_wait() {
    let engine = StandIn::held();
    let mut rig = Rig::with(ready_on(engine.port), Limits { waiting: 1, ..LIMITS });
    let _clients = [rig.send("{}"), rig.send("{}")];
    rig.wait_until_queued(2);
    assert_eq!(request(rig.port, local("GET /health")).status, 200);
    assert_eq!(request(rig.port, local("GET /v1/models")).status, 200);
    // Nor does a refusal that has nothing to do with the queue.
    assert_eq!(rig.ask(r#"{"model":"gpt-4o"}"#).status, 404);
}

#[test]
fn a_request_is_checked_again_at_its_turn() {
    // The engine is gone, or another has come in its place, or it has another model.
    let other = vec![engine(2, 1, vec![loaded(MODEL)])];
    for then in [vec![], other, serving("other", 1)] {
        let engine = StandIn::held();
        let mut rig = Rig::new(&engine);
        let mut first = rig.send("{}");
        rig.wait_for_kind(1, EventKind::Started);
        let mut second = rig.send(&format!(r#"{{"model":"{MODEL}"}}"#));
        rig.wait_until_queued(2);

        engine.wait_for_requests(1);
        rig.serving.set(then);
        engine.release();
        assert_eq!(first.answer().unwrap().status, 200);
        let answer = second.answer().unwrap();
        assert_eq!((answer.status, answer.code()), (503, json!("no_model_loaded")));
        assert_eq!(rig.end_of(2), (Outcome::Refused { status: 503 }, None));
        assert!(rig.kinds_of(2).contains(&EventKind::Started));
        assert_eq!(engine.got().len(), 1);
    }
}

#[test]
fn a_request_goes_to_where_the_engine_is_at_its_turn() {
    let (before, after) = (StandIn::held(), StandIn::whole());
    let mut rig = Rig::new(&before);
    let mut first = rig.send("{}");
    before.wait_for_requests(1);
    let mut second = rig.send("{}");
    rig.wait_until_queued(2);
    rig.serving.set(ready_on(after.port));
    before.release();
    assert_eq!(first.answer().unwrap().status, 200);
    assert_eq!(second.answer().unwrap().status, 200);
    assert_eq!((before.got().len(), after.got().len()), (1, 1));
    for engine in [&before, &after] {
        let key = format!("Bearer key-{}", engine.port);
        assert_eq!(engine.got()[0].header("authorization"), Some(&*key));
    }
}

// Clients that go away

#[test]
fn a_client_that_leaves_while_waiting_gives_up_its_place() {
    leaves_while_waiting(|rig| Client::connect(rig.port));
}

#[test]
fn a_client_on_another_stream_that_leaves_while_waiting_gives_up_its_place() {
    leaves_while_waiting(|rig| rig.pipe(64));
}

fn leaves_while_waiting<S: Read + Write>(connect: fn(&Rig) -> Client<S>) {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let bodies = [1, 2, 3].map(|n| format!(r#"{{"user":"{n}"}}"#));
    let mut clients = Vec::new();
    for (id, body) in (1..).zip(&bodies) {
        let mut client = connect(&rig);
        client.send(post(body));
        clients.push(client);
        rig.wait_until_queued(id);
    }
    drop(clients.remove(1));
    assert_eq!(rig.end_of(2), (Outcome::Cancelled, None));

    engine.release();
    engine.release();
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
    assert_eq!(engine.bodies(), [named_in(&bodies[0]), named_in(&bodies[2])]);
    assert!(!rig.kinds_of(2).contains(&EventKind::Started));
}

#[test]
fn a_client_that_leaves_while_generating_frees_the_engine() {
    // Once before the engine has said anything, once in the middle of its answer.
    let engine = StandIn::start(|call| {
        if call.index == 1 {
            call.stream()?;
            call.piece(WORD)?;
        }
        if call.index < 2 {
            call.hold()?;
        }
        call.json(200, WHOLE)
    });
    let mut rig = Rig::new(&engine);

    let silent = rig.send("{}");
    engine.wait_for_requests(1);
    let mut streaming = rig.send("{}");
    rig.wait_until_queued(2);
    drop(silent);
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));

    streaming.head().unwrap();
    assert_eq!(streaming.piece().unwrap().as_deref(), Some(WORD));
    let mut next = rig.send("{}");
    rig.wait_until_queued(3);
    drop(streaming);
    engine.wait_until_abandoned(1);
    assert_eq!(rig.end_of(2), (Outcome::Cancelled, None));
    assert_eq!(next.answer().unwrap().body, WHOLE);
}

#[test]
fn a_client_that_sent_extra_bytes_and_left_while_waiting_is_cancelled() {
    sends_extra_bytes_and_leaves(|rig| Client::connect(rig.port));
    sends_extra_bytes_and_leaves(|rig| rig.pipe(64));
}

fn sends_extra_bytes_and_leaves<S: Read + Write>(connect: fn(&Rig) -> Client<S>) {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let mut first = rig.send(r#"{"user":"1"}"#);
    engine.wait_for_requests(1);
    let mut leaves = connect(&rig);
    leaves.send(post(r#"{"user":"2"}"#) + "\r\n");
    rig.wait_until_queued(2);
    let mut third = rig.send(r#"{"user":"3"}"#);
    rig.wait_until_queued(3);
    drop(leaves);
    assert_eq!(rig.end_of(2), (Outcome::Cancelled, None));

    engine.release();
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    assert_eq!(third.answer().unwrap().status, 200);
    assert_eq!(engine.bodies(), [r#"{"user":"1"}"#, r#"{"user":"3"}"#].map(named_in));
}

#[test]
fn a_client_that_sent_extra_bytes_and_left_while_generating_frees_the_engine() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    // With the request, after it, and a whole further request.
    let extras = [("\r\n", ""), ("", "\r\n"), ("\r\n", "\r\n"), ("", &post("{}"))];
    for (nth, (with, after)) in extras.into_iter().enumerate() {
        let mut leaves = Client::connect(rig.port);
        leaves.send(post("{}") + with);
        engine.wait_for_requests(nth + 1);
        leaves.send(after);
        drop(leaves);
        engine.wait_until_abandoned(nth);
        assert_eq!(rig.end_of(nth as RequestId + 1), (Outcome::Cancelled, None));
    }
    engine.release();
    assert_eq!(rig.ask("{}").body, WHOLE);
}

/// The second is longer than what is read ahead of its turn.
#[test]
fn two_requests_sent_at_once_are_answered_in_order() {
    let engine = StandIn::start(|call| {
        call.hold()?;
        call.json(if call.index == 0 { 200 } else { 500 }, WHOLE)
    });
    let rig = Rig::new(&engine);
    let numbers: Vec<_> = (0..100_000).collect();
    let bodies = [json!({"user": "1"}).to_string(), json!({"user": numbers}).to_string()];
    let mut client = rig.send(&bodies[0]);
    engine.wait_for_requests(1);
    let mut sending = client.0.get_ref().try_clone().unwrap();
    let second = post(&bodies[1]);
    let sender = thread::spawn(move || sending.write_all(second.as_bytes()));
    assert_eq!(request(rig.port, local("GET /health")).status, 200);
    engine.release();
    engine.release();
    assert_eq!(client.answer().unwrap().status, 200);
    assert_eq!(client.answer().unwrap().status, 500);
    sender.join().unwrap().unwrap();
    assert!(engine.bodies() == bodies.map(|body| named_in(&body)), "a body was changed");
}

#[test]
fn a_client_that_leaves_before_the_engine_accepts_is_cancelled() {
    let engine = TcpListener::bind("127.0.0.1:0").unwrap(); // never accepts
    let mut rig = Rig::with(ready_on(engine.local_addr().unwrap().port()), LIMITS);
    let client = rig.send("{}");
    rig.wait_for_kind(1, EventKind::Started);
    drop(client);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
}

/// An answer whose last event is `closing`, after which the engine keeps its connection open.
fn ends_with(closing: &'static str) -> StandIn {
    StandIn::start(move |call| {
        if call.index > 0 {
            return call.json(200, WHOLE);
        }
        call.stream()?;
        for piece in [ROLE, WORD, LAST, closing] {
            call.piece(piece)?;
        }
        call.hold()?;
        call.end()
    })
}

const MESSAGE_STOP: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
const RESPONSE_COMPLETED: &str = "event: response.completed\ndata: \
     {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";

#[test]
fn a_client_that_closes_at_the_last_event_is_done() {
    for closing in [DONE, "data: [DONE]\r\n\r\n", MESSAGE_STOP, RESPONSE_COMPLETED] {
        let engine = ends_with(closing);
        let mut rig = Rig::new(&engine);
        let mut client = rig.send("{}");
        client.head().unwrap();
        for piece in [ROLE, WORD, LAST, closing] {
            assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
        }
        let mut next = rig.send("{}");
        rig.wait_until_queued(2);
        drop(client);
        let (outcome, figures) = rig.end_of(1);
        assert_eq!(outcome, Outcome::Done, "{closing}");
        assert_exact(figures);
        // The engine is let go, although it had not ended its answer.
        engine.wait_until_abandoned(0);
        assert_eq!(next.answer().unwrap().body, WHOLE);
    }
}

#[test]
fn a_client_that_closes_before_the_last_event_is_cancelled() {
    // The last is no closing event, although it has the words in it.
    let word = "data: {\"choices\":[{\"delta\":{\"content\":\"[DONE] message_stop\"}}]}\n\n";
    for last in ["data: {}\n\n", "data: [DONE]\n", word] {
        let engine = ends_with(last);
        let mut rig = Rig::new(&engine);
        let mut client = rig.send("{}");
        client.head().unwrap();
        while client.piece().unwrap().as_deref() != Some(last) {}
        drop(client);
        engine.wait_until_abandoned(0);
        assert_eq!(rig.end_of(1), (Outcome::Cancelled, None), "{last}");
    }
}

#[test]
fn a_client_that_closes_in_the_middle_of_the_last_event_is_cancelled() {
    // Longer than what the pipe holds, so that it cannot all be written.
    let long = "x".repeat(1000);
    let closing = format!("data: {{\"type\":\"response.completed\",\"filler\":\"{long}\"}}\n\n");
    let engine = ends_with(closing.leak());
    let mut rig = Rig::new(&engine);
    let mut client = rig.pipe(64);
    client.send(post("{}"));
    client.head().unwrap();
    while client.piece().unwrap().as_deref() != Some(LAST) {}
    client.0.read_exact(&mut [0; 100]).unwrap();
    drop(client);
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
}

/// Between machines a stream may say late that all is on its way. Then the end of what the client
/// sends can be there first.
#[test]
fn a_client_that_closes_at_the_last_event_is_done_on_a_stream_that_says_so_late() {
    for (says_so, wanted) in [(true, Outcome::Done), (false, Outcome::Cancelled)] {
        let engine = ends_with(DONE);
        let mut rig = Rig::new(&engine);
        let (here, there) = duplex(4096);
        let stream = Plain { flushes: Arc::default(), ..Plain::new(there) };
        let flushes = stream.flushes.clone();
        rig.proxy.talk(stream);
        let mut client = Client(BufReader::new(Piped::new(here)));
        client.send(post("{}"));
        client.head().unwrap();
        for piece in [ROLE, WORD, LAST, DONE] {
            assert_eq!(client.piece().unwrap().as_deref(), Some(piece));
        }
        flushes.store(says_so, SeqCst);
        drop(client);
        engine.wait_until_abandoned(0);
        assert_eq!(rig.end_of(1).0, wanted);
    }
}

// A port change, and the end

#[test]
fn a_generation_under_way_survives_a_port_change() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        call.piece(WORD)?;
        call.hold()?;
        call.piece(LAST)?;
        call.end()
    });
    let mut rig = Rig::new(&engine);
    let mut client = rig.send("{}");
    client.head().unwrap();
    assert_eq!(client.piece().unwrap().as_deref(), Some(WORD));

    let (opened, second) = open_any(&rig.proxy);
    opened();
    assert_eq!(request(second, local("GET /health")).status, 200);
    engine.release();
    assert_eq!(client.piece().unwrap().as_deref(), Some(LAST));
    assert_eq!(client.piece().unwrap(), None);
    assert_eq!(rig.end_of(1).0, Outcome::Done);
}

#[test]
fn stop_with_a_request_in_flight_ends_it() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let mut clients = [rig.send("{}"), rig.send("{}")];
    rig.wait_until_queued(2);
    engine.wait_for_requests(1);

    let (sender, stopped) = mpsc::channel();
    let stopping = rig.proxy.clone();
    thread::spawn(move || {
        stopping.stop();
        sender.send(()).ok();
    });
    stopped.recv_timeout(Duration::from_secs(2)).expect("stop returns");
    engine.wait_until_abandoned(0);
    clients.iter_mut().for_each(Client::assert_closed);
    for id in [1, 2] {
        assert_eq!(rig.end_of(id), (Outcome::Cancelled, None));
    }
}

/// As a name that is being looked up does: tokio cannot break that off.
#[test]
fn stop_does_not_wait_for_what_cannot_be_broken_off() {
    let engine = StandIn::held();
    let cell = ServingCell::default();
    cell.set(ready_on(engine.port));
    let (release, held) = mpsc::channel::<()>();
    let (begun, has_begun) = mpsc::channel();
    let held = Mutex::new(Some(held));
    // It is told of the request on the proxy's own thread.
    let sink: Sink = Arc::new(move |_| {
        let Some(held) = held.lock().unwrap().take() else { return };
        let begun = begun.clone();
        tokio::task::spawn_blocking(move || {
            begun.send(()).ok();
            held.recv().ok();
        });
    });
    let proxy = start(wiring(cell, OwnStatus::new(own_status()), sink), LIMITS).unwrap();
    let (opened, port) = open_any(&proxy);
    opened();
    let mut client = Client::connect(port);
    client.send(post("{}"));
    has_begun.recv_timeout(PATIENCE).expect("the request");

    let (sender, stopped) = mpsc::channel();
    let stopping = proxy.clone();
    thread::spawn(move || {
        stopping.stop();
        sender.send(()).ok();
    });
    let stopped = stopped.recv_timeout(PATIENCE);
    drop(release); // before anything can fail, or the end of the test would wait too
    stopped.expect("stop returns");
    client.assert_closed();
}

#[test]
fn the_engine_gets_its_own_id_when_the_asked_name_is_near_or_wide() {
    let engine = StandIn::whole();
    let its_id = "its/own-id";
    let model = Listed {
        id: its_id.into(),
        name: "gemma-3-27b".into(),
        loaded: Loaded::Yes,
        is_embedding: false,
    };
    let rig = Rig::with(vec![super::engine(1, engine.port, vec![model])], LIMITS);
    // A machine in a network compares names more widely; without a link they stay strict.
    let _members = rig.members();
    let asked = ["gemma3:27b", "google/gemma-3-27b:2", "gemma-3-27b-Q4_K_M"];
    for name in asked {
        assert_eq!(rig.ask(&json!({"model": name}).to_string()).status, 200, "{name}");
    }
    let bodies = engine.bodies();
    assert_eq!(bodies.len(), asked.len());
    for (name, body) in asked.into_iter().zip(bodies) {
        let sent: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent["model"], its_id, "{name}");
    }
}
