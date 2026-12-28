//! What the endpoint answers itself, who may call it, and its connections, listeners and end.

use super::*;

// What it answers itself

#[test]
fn health_answers_whatever_is_served() {
    for serving in [vec![], ready()] {
        let (_proxy, port, _events) = proxy(serving);
        let answer = request(port, local("GET /health"));
        assert_eq!(answer.status, 200);
        assert_eq!(answer.json(), json!({"status": "ok"}));
    }
}

#[test]
fn models_lists_the_model_that_is_ready() {
    let (_proxy, port, _events) = proxy(ready());
    let answer = request(port, local("GET /v1/models"));
    assert_eq!(answer.status, 200);
    let created = answer.json()["data"][0]["created"].clone();
    assert!(created.as_u64().is_some_and(|seconds| seconds > 0), "{created}");
    let model = json!({
        "id": "Qwen3.5-2B-Q4_K_M",
        "object": "model",
        "created": created,
        "owned_by": "llm-mesh",
    });
    assert_eq!(answer.json(), json!({"object": "list", "data": [model]}));
}

#[test]
fn models_is_empty_with_nothing() {
    for serving in [vec![], vec![engine(1, 1, vec![])]] {
        let (_proxy, port, _events) = proxy(serving);
        let answer = request(port, local("GET /v1/models"));
        assert_eq!(answer.status, 200);
        assert_eq!(answer.json(), json!({"object": "list", "data": []}));
    }
}

#[test]
fn any_post_under_v1_is_a_generation_request() {
    let (_proxy, port, _events) = proxy(vec![]);
    for path in ["/v1/chat/completions", "/v1/completions", "/v1/models"] {
        let answer = request(port, post_to(path, "", "{}"));
        assert_eq!(answer.status, 503, "{path}");
        assert_eq!(answer.json()["error"]["message"], "No model is loaded");
        assert_eq!(answer.code(), "no_model_loaded");
    }
}

#[test]
fn an_unknown_path_is_404_in_the_error_shape() {
    let (_proxy, port, _events) = proxy(ready());
    for what in ["GET /", "GET /props", "POST /completion", "GET /v1/", "OPTIONS /slots"] {
        let answer = request(port, local(what));
        assert_eq!(answer.status, 404, "{what}");
        let error = &answer.json()["error"];
        assert_eq!(error["type"], "invalid_request_error");
        assert_eq!(error["code"], "not_found");
        assert!(error["message"].as_str().is_some_and(|message| !message.is_empty()));
    }
}

#[test]
fn get_on_a_post_route_is_404() {
    let (_proxy, port, _events) = proxy(ready());
    for what in ["GET /v1/chat/completions", "DELETE /v1/models", "POST /health"] {
        let answer = request(port, local(what));
        assert_eq!(answer.status, 404, "{what}");
        assert_eq!(answer.code(), "not_found");
    }
}

// Who may call

#[test]
fn a_foreign_host_is_refused_on_every_route() {
    let (_proxy, port, _events) = proxy(ready());
    for what in [
        "GET /health",
        "GET /v1/models",
        "POST /v1/chat/completions",
        "OPTIONS /v1/models",
        "GET /nowhere",
        "DELETE /health",
    ] {
        for host in ["Host: example.com\r\n", ""] {
            let answer = request(port, raw(what, host));
            assert_eq!(answer.status, 403, "{what} {host}");
            assert_eq!(answer.json()["error"]["type"], "invalid_request_error");
            assert_eq!(answer.code(), "forbidden_host");
            assert!(!answer.has_cors_headers());
        }
    }
}

#[test]
fn a_host_sent_twice_is_refused() {
    let (_proxy, port, _events) = proxy(ready());
    for second in ["localhost", "example.com"] {
        let hosts = format!("Host: localhost\r\nHost: {second}\r\n");
        let answer = request(port, raw("GET /health", &hosts));
        assert_eq!((answer.status, answer.code()), (403, json!("forbidden_host")), "{second}");
    }
}

#[test]
fn a_host_that_is_not_utf8_is_refused() {
    let (_proxy, port, _events) = proxy(ready());
    let answer = request(port, b"GET /health HTTP/1.1\r\nHost: localhost\xff\r\n\r\n");
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_host")));
}

#[test]
fn a_foreign_origin_is_refused() {
    let (_proxy, port, _events) = proxy(ready());
    for origin in ["https://example.com", "null"] {
        for what in ["GET /health", "GET /v1/models", "POST /v1/completions", "GET /nowhere"] {
            let headers = format!("Host: localhost\r\nOrigin: {origin}\r\n");
            let answer = request(port, raw(what, &headers));
            assert_eq!(answer.status, 403, "{what} {origin}");
            assert_eq!(answer.json()["error"]["type"], "invalid_request_error");
            assert_eq!(answer.code(), "forbidden_origin");
            assert!(!answer.has_cors_headers());
        }
    }
}

#[test]
fn an_origin_that_is_not_utf8_is_refused() {
    let (_proxy, port, _events) = proxy(ready());
    let request_bytes = b"GET /health HTTP/1.1\r\nHost: localhost\r\nOrigin: http://\xff\r\n\r\n";
    let answer = request(port, request_bytes);
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_origin")));
    assert!(!answer.has_cors_headers());
}

#[test]
fn an_origin_sent_twice_is_refused() {
    let (_proxy, port, _events) = proxy(ready());
    let origins = "Origin: http://localhost\r\nOrigin: http://localhost\r\n";
    let answer = request(port, raw("GET /health", &format!("Host: localhost\r\n{origins}")));
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_origin")));
    assert!(!answer.has_cors_headers());
}

#[test]
fn a_local_origin_is_allowed_and_echoed() {
    let (_proxy, port, _events) = proxy(vec![]);
    let origin = "http://localhost:3000";
    for (what, status) in [
        ("GET /health", 200),
        ("GET /v1/models", 200),
        ("POST /v1/chat/completions", 400),
        ("GET /nowhere", 404),
        ("DELETE /health", 404),
    ] {
        let headers = format!("Host: 127.0.0.1:{port}\r\nOrigin: {origin}\r\n");
        let answer = request(port, raw(what, &headers));
        assert_eq!(answer.status, status, "{what}");
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin), "{what}");
        assert_eq!(answer.header("vary"), Some("Origin"), "{what}");
    }
}

#[test]
fn a_program_without_origin_gets_no_cors_headers() {
    let (_proxy, port, _events) = proxy(ready());
    for (what, status) in [("GET /v1/models", 200), ("OPTIONS /v1/models", 204)] {
        let answer = request(port, local(what));
        assert_eq!(answer.status, status);
        assert!(!answer.has_cors_headers(), "{answer:?}");
        assert_eq!(answer.header("vary"), None);
    }
}

#[test]
fn a_preflight_from_a_local_page_is_answered() {
    let (_proxy, port, _events) = proxy(ready());
    let origin = "http://127.0.0.1:8080";
    for path in ["/health", "/v1/models", "/v1/chat/completions"] {
        let headers = format!(
            "Host: localhost:{port}\r\nOrigin: {origin}\r\n\
             Access-Control-Request-Method: POST\r\n\
             Access-Control-Request-Headers: authorization,content-type\r\n"
        );
        let answer = request(port, raw(&format!("OPTIONS {path}"), &headers));
        assert_eq!(answer.status, 204, "{path}");
        let header = |name| answer.header(name).unwrap_or_else(|| panic!("no {name}"));
        assert_eq!(header("access-control-allow-origin"), origin);
        assert_eq!(header("access-control-allow-methods"), "GET, POST, OPTIONS");
        assert_eq!(header("access-control-allow-headers"), "authorization,content-type");
        assert_eq!(header("access-control-max-age"), "600");
        assert_eq!(header("vary"), "Origin");
    }
}

#[test]
fn a_preflight_from_elsewhere_is_refused() {
    let (_proxy, port, _events) = proxy(ready());
    let headers = "Host: localhost\r\nOrigin: https://example.com\r\n\
                   Access-Control-Request-Method: POST\r\n";
    let answer = request(port, raw("OPTIONS /v1/chat/completions", headers));
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_origin")));
    assert!(!answer.has_cors_headers());
}

#[test]
fn a_refusal_arrives_although_the_body_was_not_read() {
    const BODY: usize = 2 * 1024 * 1024;
    let (_proxy, port, _events) = proxy(ready());
    let mut client = Client::connect(port);
    let headers = format!("Host: example.com\r\nContent-Length: {BODY}\r\n");
    client.send(raw("POST /v1/chat/completions", &headers));

    let mut sending = client.0.get_ref().try_clone().unwrap();
    let sender = thread::spawn(move || {
        let piece = [b' '; 64 * 1024];
        (0..BODY / piece.len()).try_for_each(|_| sending.write_all(&piece))
    });
    // Read only once all is sent: a reset on the way would have lost the answer by then.
    sender.join().unwrap().expect("the body is taken");
    let answer = client.answer().expect("a whole answer");
    assert_eq!((answer.status, answer.code()), (403, json!("forbidden_host")));
    assert_eq!(answer.header("connection"), Some("close"));
    client.assert_closed();
}

// Connections

#[test]
fn two_requests_on_one_connection() {
    let (_proxy, port, _events) = proxy(ready());
    let mut client = Client::connect(port);
    for _ in 0..2 {
        client.send(local("GET /health"));
        assert_eq!(client.answer().unwrap().status, 200);
    }
}

// The listener

/// Nobody but this machine can connect, whatever the rules about `Host` and `Origin` say.
#[test]
fn every_listener_is_on_loopback_only() {
    let (proxy, first, _events) = proxy(ready());
    let (opened, second) = open_any(&proxy);
    opened();
    assert_eq!(request(second, local("GET /health")).status, 200);
    let addresses = proxy.opened();
    assert_eq!(addresses.iter().map(|a| a.port()).collect::<Vec<_>>(), [first, second]);
    assert!(addresses.iter().all(|a| a.ip().is_loopback()), "{addresses:?}");
}

#[test]
fn a_new_listener_replaces_the_old_one() {
    let (proxy, first, _events) = proxy(ready());
    assert_eq!(request(first, local("GET /health")).status, 200);

    let (opened, second) = open_any(&proxy);
    assert_eq!(request(first, local("GET /health")).status, 200, "not called yet");
    opened();
    assert_eq!(request(second, local("GET /health")).status, 200);
    wait_until("the old port refuses", || {
        TcpStream::connect(("127.0.0.1", first))
            .is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
    });
}

#[test]
fn a_request_under_way_survives_the_change() {
    let (proxy, first, _events) = proxy(ready());
    let mut client = Client::connect(first);
    client.send("GET /health HTTP/1.1\r\nHo");
    // Connections are accepted in order: once this one is answered, the other is accepted.
    assert_eq!(request(first, local("GET /health")).status, 200);

    let (opened, second) = open_any(&proxy);
    opened();
    assert_eq!(request(second, local("GET /health")).status, 200);
    client.send("st: localhost\r\n\r\n");
    assert_eq!(client.answer().unwrap().status, 200);
}

#[test]
fn an_unused_listener_is_closed_when_dropped() {
    let (proxy, first, _events) = proxy(ready());
    let (opened, second) = open_any(&proxy);
    drop(opened);
    assert_port_is_free(second);
    assert_eq!(request(first, local("GET /health")).status, 200);
}

#[test]
fn a_taken_port_is_in_use() {
    let (proxy, port, _events) = proxy(ready());
    let holder = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = holder.local_addr().unwrap().port();
    assert_eq!(proxy.open(taken).err(), Some(PortProblem::InUse));
    assert_eq!(request(port, local("GET /health")).status, 200);
}

// The end

#[test]
fn stop_ends_the_thread_and_frees_the_port() {
    let (proxy, port, events) = proxy(ready());
    let mut idle = Client::connect(port);
    idle.send(local("GET /health"));
    assert_eq!(idle.answer().unwrap().status, 200);
    let mut half_sent = Client::connect(port);
    half_sent.send("GET /health HTTP/1.1\r\n");
    let (late, late_port) = open_any(&proxy);

    let (sender, stopped) = mpsc::channel();
    let stopping = proxy.clone();
    thread::spawn(move || {
        stopping.stop();
        // The thread held the only sender of events.
        sender.send(events.try_recv()).ok();
        stopping.stop();
        sender.send(events.try_recv()).ok();
    });
    for _ in 0..2 {
        let events = stopped.recv_timeout(Duration::from_secs(2)).expect("stop returns");
        assert_eq!(events, Err(mpsc::TryRecvError::Disconnected));
    }
    idle.assert_closed();
    half_sent.assert_closed();
    assert_port_is_free(port);

    late();
    assert_port_is_free(late_port);
}

#[test]
fn dropping_the_last_handle_stops_it() {
    let (proxy, port, events) = proxy(ready());
    let other = proxy.clone();
    drop(proxy);
    assert_eq!(request(port, local("GET /health")).status, 200);

    thread::spawn(move || drop(other));
    assert_eq!(events.recv_timeout(PATIENCE), Err(RecvTimeoutError::Disconnected));
    assert_port_is_free(port);
}
