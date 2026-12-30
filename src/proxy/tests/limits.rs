//! The numbers of the design, and that each limit works, with shorter ones.

use axum::body::Body;
use axum::extract::{Request, State};
use tokio::time::{Instant as Clock, sleep};

use super::*;
use crate::proxy::bodies::Bodies;
use crate::proxy::generate::{ask, generate};
use crate::proxy::server::App;
use crate::proxy::socket::Socket;

/// The numbers of the design. That each limit works is tested with shorter ones.
#[test]
fn the_app_s_limits_are_those_of_the_design() {
    let Limits {
        body,
        member_body,
        bodies,
        members_bodies,
        waiting,
        members_waiting,
        one_member_waiting,
        connections,
        lan_connections,
        members_streams,
        one_member_streams,
        headers,
        body_silence,
        member_body_time,
        write_stall,
        member_stall,
        drain,
        linger_after_drain,
        second_look,
        error_text,
        member_answer,
    } = Limits::APP;
    assert_eq!((body, bodies, connections), (64 * 1024 * 1024, 256 * 1024 * 1024, 64));
    assert_eq!(lan_connections, 48);
    assert_eq!((member_body, members_bodies), (16 * 1024 * 1024, 128 * 1024 * 1024));
    assert_eq!((members_streams, one_member_streams), (64, 8));
    assert_eq!((waiting, members_waiting, one_member_waiting), (32, 16, 4));
    let seconds = Duration::from_secs;
    assert_eq!((headers, body_silence, write_stall), (seconds(10), seconds(30), seconds(30)));
    assert_eq!((member_body_time, member_stall), (seconds(120), seconds(60)));
    assert_eq!(
        (drain, linger_after_drain, second_look, error_text),
        (seconds(1), seconds(30), seconds(5), seconds(3))
    );
    assert_eq!(member_answer, 64 * 1024 * 1024);
}

#[test]
fn a_refused_client_that_never_stops_sending_is_cut_off() {
    let limits = Limits { drain: Duration::from_millis(200), ..LIMITS };
    let (_proxy, port, _events) = proxy_with(ready(), limits);
    let mut client = Client::connect(port);
    let headers = "Host: example.com\r\nContent-Length: 999999999999\r\n";
    client.send(raw("POST /v1/chat/completions", headers));
    wait_until("the connection is closed", || {
        client.0.get_mut().write_all(b"more").is_err_and(|e| is_closed(&e))
    });
}

#[test]
fn one_connection_too_many_is_closed() {
    let (_proxy, port, _events) = proxy_with(ready(), Limits { connections: 2, ..LIMITS });
    let mut clients = [Client::connect(port), Client::connect(port)];
    for client in &mut clients {
        client.send(local("GET /health"));
        assert_eq!(client.answer().unwrap().status, 200);
    }
    Client::connect(port).assert_closed();

    // The others are untouched, and one that leaves makes room.
    let [mut stays, leaves] = clients;
    stays.send(local("GET /health"));
    assert_eq!(stays.answer().unwrap().status, 200);
    drop(leaves);
    wait_until("there is room again", || is_served(port));
}

#[test]
fn a_client_that_stops_reading_loses_its_slot() {
    let limits =
        Limits { connections: 1, write_stall: Duration::from_millis(300), ..LIMITS };
    // Long answers, so that they soon fill the buffers between the two.
    let serving = serving(&"m".repeat(64 * 1024), 1);
    let (_proxy, port, _events) = proxy_with(serving, limits);
    let mut client = Client::connect(port);
    client.send(local("GET /health"));
    assert_eq!(client.answer().unwrap().status, 200);
    assert!(!is_served(port), "the only slot is taken");

    let mut sending = client.0.get_ref().try_clone().unwrap();
    let sender = thread::spawn(move || {
        let requests = local("GET /v1/models").repeat(1000);
        loop {
            if let Err(e) = sending.write_all(requests.as_bytes()) {
                return e;
            }
        }
    });
    wait_until("the slot is free", || is_served(port));
    // It was the proxy that ended it: `client` is still here.
    let end = sender.join().unwrap();
    assert!(is_closed(&end), "{end}");
    drop(client);
}

#[test]
fn headers_that_never_end_are_given_up_on() {
    let limit = Duration::from_millis(200);
    let (_proxy, port, _events) = proxy_with(ready(), Limits { headers: limit, ..LIMITS });
    for start_of_request in ["GET /health HTTP/1.1\r\nHost: local", ""] {
        let begun = Instant::now();
        let mut client = Client::connect(port);
        client.send(start_of_request);
        client.assert_closed();
        assert!(begun.elapsed() >= limit, "closed too early");
    }
}

#[test]
fn a_body_over_the_limit_is_413_and_the_refusal_arrives() {
    const BODY: usize = 2 * 1024 * 1024;
    let engine = StandIn::whole();
    let mut rig = Rig::with(ready_on(engine.port), Limits { body: 1024, ..LIMITS });
    let length = format!("Host: localhost\r\nContent-Length: {BODY}\r\n");
    let one_chunk = format!("{CHUNKED}\r\n{BODY:x}");
    for (id, headers) in [(1, &length), (2, &one_chunk)] {
        let mut client = Client::connect(rig.port);
        client.send(raw("POST /v1/chat/completions", headers));
        let mut sending = client.0.get_ref().try_clone().unwrap();
        let sender = thread::spawn(move || {
            let piece = [b' '; 64 * 1024];
            (0..BODY / piece.len()).try_for_each(|_| sending.write_all(&piece))
        });
        // Read only once all is sent: a reset on the way would have lost the answer by then.
        sender.join().unwrap().expect("the body is taken");
        let answer = client.answer().expect("a whole answer");
        assert_eq!((answer.status, answer.code()), (413, json!("request_too_large")));
        rig.wait_for_kind(id, refused(None, 413));
    }
    assert!(engine.got().is_empty());

    // A body of exactly the limit is taken.
    assert_eq!(rig.ask(&format!("{{{}}}", " ".repeat(1022))).status, 200);
    assert_eq!(rig.ask(&format!("{{{}}}", " ".repeat(1023))).status, 413);
}

#[test]
fn a_body_that_stalls_is_given_up_on() {
    let limits = Limits { body_silence: Duration::from_millis(200), ..LIMITS };
    let mut rig = Rig::with(ready(), limits);
    let mut client = Client::connect(rig.port);
    client.send(raw("POST /v1/completions", "Host: localhost\r\nContent-Length: 100\r\n"));
    client.send("{\"prompt\"");
    let answer = client.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (400, json!("incomplete_body")));
    assert_eq!(answer.header("connection"), Some("close"));
    rig.wait_for_kind(1, refused(None, 400));
}

#[test]
fn bodies_that_add_up_to_too_much_are_503_busy() {
    let engine = StandIn::held();
    let limits = Limits { body: 1000, bodies: 4000, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let mut clients = vec![rig.send("{}")];
    engine.wait_for_requests(1); // which has it all, so that nothing of it is held here
    for id in 2..=5 {
        clients.push(rig.send(&sized(&id.to_string(), 1000)));
        rig.wait_until_queued(id);
    }

    let assert_busy = |answer: Answer| {
        assert_eq!((answer.status, answer.code()), (503, json!("busy")));
        assert_eq!(answer.json()["error"]["type"], "service_unavailable");
        assert_eq!(answer.header("retry-after"), Some("5"));
        assert_eq!(answer.header("connection"), Some("close"));
    };
    assert_busy(rig.ask("{}"));
    rig.wait_for_kind(6, refused(None, 503));
    // One that says how long it is need not be sent for that.
    let headers = "Host: localhost\r\nContent-Length: 1\r\n";
    assert_busy(request(rig.port, raw("POST /v1/completions", headers)));
    // One that does not is refused at its first byte. The rest never comes.
    assert_busy(request(rig.port, raw("POST /v1/completions", CHUNKED) + "1\r\n{\r\n"));
    rig.wait_for_kind(8, refused(None, 503));
    // It is too large, however much is held.
    assert_eq!(rig.ask(&" ".repeat(1001)).status, 413);
    assert_eq!(request(rig.port, local("GET /health")).status, 200);

    // Once one has gone to the engine there is room for as much again.
    engine.release();
    engine.wait_for_requests(2);
    clients.push(rig.send(&sized("10", 1000)));
    rig.wait_until_queued(10);
    assert_busy(rig.ask("{}"));
    // And once one has left.
    drop(clients.remove(2));
    rig.end_of(3);
    clients.push(rig.send(&sized("12", 1000)));
    rig.wait_until_queued(12);
    (0..5).for_each(|_| engine.release());
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
}

#[test]
fn a_body_that_stops_fitting_on_the_way_gives_back_what_it_took() {
    let limits = Limits { body: 1000, bodies: 1000, ..LIMITS };
    let engine = StandIn::whole();
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let mut first = Client::connect(rig.port);
    first.send(raw("POST /v1/completions", CHUNKED) + "258\r\n" + &" ".repeat(600) + "\r\n");
    // Beside the first, once that has been read, all but its last hundred bytes fit.
    let mut second = raw("POST /v1/completions", CHUNKED);
    for _ in 0..5 {
        second += &("64\r\n".to_string() + &" ".repeat(100) + "\r\n");
    }
    wait_until("both do not fit", || {
        let mut client = Client::connect(rig.port);
        client.send(&second);
        client.0.get_ref().set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        client.answer().is_ok_and(|answer| answer.status == 503)
    });
    drop(first);
    wait_until("there is room again", || rig.ask(&sized("a", 1000)).status == 200);
    rig.stop();
}

/// Though it is another one by then, with the engine's own name for the model in it. The engine is
/// being connected to: once it is, Windows may take a body of any length off the proxy's hands at
/// once, whether the engine reads it or not.
#[test]
fn a_body_that_the_engine_is_to_get_still_counts() {
    const LENGTH: usize = 100_000;
    let engine = TcpListener::bind("127.0.0.1:0").unwrap(); // never accepts
    let serving = ServingCell::default();
    serving.set(ready_on(engine.local_addr().unwrap().port()));
    let (sender, events) = mpsc::channel();
    let sink: Sink = Arc::new(move |event| {
        sender.send(event).ok();
    });
    let wiring = wiring(serving, OwnStatus::new(own_status()), sink);
    let app = App::new(wiring, Limits { bodies: LENGTH + 1000, ..LIMITS });
    let bodies = app.bodies.clone();
    let taken = sized("a", LENGTH);
    let longer = named_in(&taken).len() - LENGTH;
    let request = Request::post("/v1/completions").body(Body::from(taken)).unwrap();
    runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let mut asking = Box::pin(generate(State(app), request));
        assert!(futures::poll!(&mut asking).is_pending());
        assert!(events.try_iter().any(|event| event.kind == EventKind::Started));
        let left = (1000 - longer) as u64;
        assert!(bodies.have_room_for(left) && !bodies.have_room_for(left + 1));
        drop(asking); // as when the client leaves
        assert!(bodies.have_room_for(LENGTH as u64 + 1000));
    });
}

/// Hyper would else copy the whole of it, and that copy would not be counted.
#[test]
fn a_body_counts_until_it_has_been_sent() {
    const LENGTH: usize = 200_000;
    let bodies = Bodies::new(LENGTH);
    let mut body = bodies.start();
    body.push(&[b' '; LENGTH]).unwrap();
    let request = Request::post("/v1/completions").body(Body::from(body.finish())).unwrap();
    let (stream, mut there) = duplex(64);
    let asking = ask(Plain::new(stream), request);
    let engine = async {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(there.read_u8().await.unwrap());
        }
        let mut half = vec![0; LENGTH / 2];
        there.read_exact(&mut half).await.unwrap();
        assert!(!bodies.have_room_for(1));
        there.read_exact(&mut half).await.unwrap();
        assert!(bodies.have_room_for(LENGTH as u64), "it need not wait for the answer");
    };
    runtime().block_on(in_time(async {
        tokio::select! {
            _ = asking => panic!("there is no answer"),
            () = engine => Ok(()),
        }
    }))
    .unwrap();
}

/// Such a stream has taken it all, and the client still has nothing.
#[test]
fn a_client_that_nothing_reaches_is_given_up_on() {
    let limit = Duration::from_millis(50);
    let (stream, _there) = duplex(64);
    let mut socket = Socket::new(Plain::stuck(stream), limit, limit);
    let begun = Instant::now();
    let sent = runtime().block_on(in_time(async {
        socket.write_all(b"filler").await?;
        socket.flush().await
    }));
    assert_eq!(sent.unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(begun.elapsed() < PATIENCE, "it was the test that gave up");
    assert_eq!(socket.written().count(), 0);
}

/// Such a stream never gets as far as being closed, so there is nothing yet to discard.
#[test]
fn a_stream_that_cannot_be_closed_is_given_up_on() {
    let limit = Duration::from_millis(50);
    let (stream, _there) = duplex(64);
    let mut socket = Socket::new(Plain::stuck(stream), PATIENCE, limit);
    let begun = Instant::now();
    let closed = runtime().block_on(in_time(async { socket.shutdown().await }));
    assert_eq!(closed.unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(begun.elapsed() < PATIENCE, "it was the test that gave up");
}

/// Writes to a client that takes a byte every ten seconds for as long as that goes, with a long
/// pause after the third. Returns the time and the bytes.
fn written_to_slowly(socket: impl Fn(DuplexStream) -> Socket<DuplexStream>) -> (Duration, u32) {
    let (stream, mut there) = duplex(1);
    let mut socket = socket(stream);
    let runtime =
        runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
    runtime.block_on(async {
        tokio::spawn(async move {
            loop {
                sleep(Duration::from_secs(10)).await;
                there.read_u8().await.unwrap();
            }
        });
        let begun = Clock::now();
        let mut written = 0;
        // Not for ever: a limit that is not there is not waited for.
        while written < 100 && socket.write_all(b"x").await.is_ok() {
            written += 1;
            if written == 3 {
                sleep(Duration::from_secs(1000)).await; // nothing to write
            }
        }
        (begun.elapsed(), written)
    })
}

#[test]
fn what_a_member_stalls_is_added_up_over_its_answer() {
    let second = Duration::from_secs(1);
    let socket = |stream| Socket::new(stream, 30 * second, second);
    let (time, bytes) = written_to_slowly(|stream| socket(stream).for_one_request(25 * second));
    // Two waits of ten seconds, a thousand with nothing to write, two bytes for which there was
    // room by then, and the five seconds that were left.
    assert_eq!((time.as_secs(), bytes), (1025, 5));
    // A program on this machine may go on like that.
    assert_eq!(written_to_slowly(socket).1, 100);
}

#[test]
fn a_connection_is_closed_after_a_413() {
    let rig = Rig::with(ready(), Limits { body: 1024, ..LIMITS });
    let mut client = Client::connect(rig.port);
    client.send(post(&" ".repeat(1025)));
    let answer = client.answer().unwrap();
    assert_eq!(answer.status, 413);
    assert_eq!(answer.header("connection"), Some("close"));
    client.assert_closed();
}

#[test]
fn the_queue_is_bounded() {
    let engine = StandIn::held();
    let mut rig = Rig::with(ready_on(engine.port), Limits { waiting: 1, ..LIMITS });
    let mut first = rig.send("{}");
    rig.wait_for_kind(1, EventKind::Started);
    let mut second = rig.send("{}");
    rig.wait_until_queued(2);

    // It passed the model rule, so it too is recorded as served.
    let third = rig.ask(&json!({"model": MODEL.to_lowercase()}).to_string());
    assert_eq!((third.status, third.code()), (429, json!("queue_full")));
    assert_eq!(third.header("retry-after"), Some("5"));
    rig.wait_for_kind(3, refused(Some(MODEL), 429));

    // One that leaves makes room for another.
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    rig.wait_for_kind(2, EventKind::Started);
    let mut fourth = rig.send("{}");
    rig.wait_until_queued(4);
    engine.release();
    engine.release();
    assert_eq!(second.answer().unwrap().status, 200);
    assert_eq!(fourth.answer().unwrap().status, 200);
}

#[test]
fn a_client_that_stops_reading_is_cancelled() {
    let engine = StandIn::start(|call| {
        if call.index > 0 {
            return call.json(200, WHOLE);
        }
        call.stream()?;
        let piece = format!(": {}\n\n", "x".repeat(64 * 1024));
        loop {
            call.piece(&piece)?;
        }
    });
    let limits = Limits { write_stall: Duration::from_millis(300), ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let mut stalled = rig.send("{}");
    assert_eq!(stalled.head().unwrap().status, 200);
    let mut next = rig.send("{}");
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
    assert_eq!(next.answer().unwrap().body, WHOLE);
    drop(stalled); // it was there all the time
}

#[test]
fn a_whole_answer_over_8_mib_passes_without_figures() {
    let long = format!("{}{}", " ".repeat(8 * 1024 * 1024), WHOLE);
    let sent = long.clone();
    let engine = StandIn::start(move |call| call.json(200, &sent));
    let mut rig = Rig::new(&engine);
    assert!(rig.ask("{}").body == long, "the answer was changed");
    assert_eq!(rig.end_of(1), (Outcome::Done, None));
}
