//! What keeps a friend's request harmless: it is answered only by a model that is loaded at that
//! moment, it says nothing that is not known, and the friend hears nothing about this computer. A
//! web page on this machine is as limited in what it says, and has two paths more.

use mesh_net::wire;

use super::asking::{Far, named, whole};
use super::members::{CHAT, NAMED, queued_by, refused_to};
use super::*;

/// What an engine calls the model, as JSON has it, and what else must not be told.
const ITS_ID: &str = r"C:\\Users\\anna\\models\\Qwen3.5-2B-Q4_K_M.gguf";
const LOG: &str = r"llama_decode failed: C:\\Users\\anna\\x.gguf at 192.168.1.7:8080, /home/anna";
/// Parts of those.
const SECRETS: [&str; 6] = ["anna", "C:", "192.168", "gguf", "/home", "llama"];
const EVENTS: &str = "Content-Type: text/event-stream\r\n";
const JSON: &str = "Content-Type: application/json\r\n";

fn chat(body: &str) -> String {
    post_to(CHAT, NAMED, body)
}

fn from_page(path: &str, body: &str) -> String {
    post_to(path, "Origin: http://localhost:3000\r\n", body)
}

fn message(answer: &Answer) -> String {
    answer.json()["error"]["message"].as_str().unwrap().to_string()
}

fn assert_no_secret(answer: &Answer) {
    let all = format!("{answer:?}");
    for secret in SECRETS {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
}

/// One that sends these bytes as its whole answer.
fn says(answer: String) -> StandIn {
    StandIn::start(move |call| {
        call.finish();
        call.send(&answer)
    })
}

// What a member can ask for

#[test]
fn a_member_can_ask_only_for_what_is_offered() {
    let engine = StandIn::whole();
    let mut models = ["not loaded", "for lists", MODEL].map(loaded);
    models[0].loaded = Loaded::No;
    models[1].is_embedding = true;
    let mut rig = Rig::with(vec![super::engine(1, engine.port, models.to_vec())], LIMITS);
    let members = rig.members();
    let ask = |model: &str| {
        let asks = post_to(CHAT, &format!("Mesh-Model: {model}\r\n"), &named(model));
        members.send(1, asks).answer().unwrap()
    };
    let mut told = Vec::new();
    for model in ["none", "not loaded", "for lists"] {
        let answer = ask(model);
        assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")), "{model}");
        assert_eq!(answer.json()["error"]["available_models"], json!([MODEL]));
        told.push(answer.body.replace(model, "…"));
    }
    assert!(told.iter().all(|other| *other == told[0]), "{told:?}");
    assert_eq!((engine.got().len(), engine.looks()), (0, 0));
    assert_eq!(ask(MODEL).status, 200);
    rig.wait_for_kind(4, queued_by(1));
}

#[test]
fn the_list_is_read_again_just_before_a_member_s_request() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut own = rig.send("{}");
    engine.wait_for_requests(1);
    let mut first = members.send(1, chat("{}"));
    rig.wait_until_queued(2);
    let mut second = members.send(1, chat("{}"));
    rig.wait_until_queued(3);
    assert_eq!(engine.looks(), 0, "not for the user's own, nor while others wait");
    engine.release();
    assert_eq!(own.answer().unwrap().status, 200);
    engine.wait_for_requests(2);
    assert_eq!(engine.looks(), 1);
    engine.release();
    assert_eq!(first.answer().unwrap().status, 200);
    engine.wait_for_requests(3);
    assert_eq!(engine.looks(), 2);
    engine.release();
    assert_eq!(second.answer().unwrap().status, 200);
}

/// A member's request waits while the engine comes to have `models`. It is refused at its turn.
fn waits_while_the_engine_changes(models: &[(&str, &str)], still_there: Value) {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut own = rig.send("{}");
    engine.wait_for_requests(1);
    let mut waits = members.send(1, chat("{}"));
    rig.wait_until_queued(2);
    // The table of this machine says nothing of it yet.
    engine.lists(models);
    engine.release();
    assert_eq!(own.answer().unwrap().status, 200);
    let answer = waits.answer().unwrap();
    assert_eq!((answer.status, answer.code()), (404, json!("model_not_found")), "{models:?}");
    assert_eq!(answer.json()["error"]["available_models"], still_there);
    assert!(!message(&answer).contains(&format!("Served: {MODEL}")), "{answer:?}");
    assert_eq!(rig.end_of(2), (Outcome::Refused { status: 404 }, None));
    assert_eq!((engine.got().len(), engine.looks()), (1, 1), "it was sent");
    // The user's own may still have it loaded.
    engine.release();
    assert_eq!(rig.ask("{}").status, 200);
}

#[test]
fn a_model_unloaded_while_the_request_waited_is_refused_and_never_sent() {
    waits_while_the_engine_changes(&[(MODEL, "unloaded")], json!([]));
    waits_while_the_engine_changes(&[(MODEL, "loading"), ("other", "loaded")], json!(["other"]));
    waits_while_the_engine_changes(&[], json!([]));
}

#[test]
fn another_model_loaded_meanwhile_is_refused_too() {
    waits_while_the_engine_changes(&[("other", "loaded")], json!(["other"]));
    // One of the same name, too: it is another file. No list says then that the name is served.
    let other = format!("/models/{MODEL}.gguf");
    waits_while_the_engine_changes(&[(&other, "loaded")], Value::Null);
}

#[test]
fn an_engine_silent_at_the_second_look_gives_503() {
    let engine = StandIn::whole();
    let limits = Limits { second_look: Duration::from_millis(300), ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let refused = |answer: Answer| {
        assert_eq!((answer.status, answer.code()), (503, json!("engine_failed")));
        assert_eq!(message(&answer), "The engine could not answer");
    };
    let list = json!({"data": [{"id": MODEL}]}).to_string();
    for (id, listing) in (1..).zip([
        None,
        Some(whole(500, "Server: llama.cpp\r\n", "")),
        Some(whole(401, "Server: llama.cpp\r\n", "")),
        Some(whole(200, "Server: llama.cpp\r\n", "[]")),
        // It is of another kind by now, so what it says of loading may mean something else.
        Some(whole(200, "", &list)),
    ]) {
        engine.says_it_has(listing);
        refused(members.send(1, chat("{}")).answer().unwrap());
        assert_eq!(rig.end_of(id), (Outcome::Refused { status: 503 }, None));
    }
    assert_eq!((engine.got().len(), engine.looks()), (0, 5));
    // The user's own does not depend on that.
    assert_eq!(rig.ask("{}").status, 200);
    // Nobody is there at all.
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    rig.serving.set(ready_on(nobody));
    refused(members.send(1, chat("{}")).answer().unwrap());
}

/// Longer than whoever follows the engines gives them: here a friend waits for the answer.
#[test]
fn a_slow_engine_has_the_whole_time_for_the_second_look() {
    let engine = StandIn::whole();
    let limits = Limits { second_look: Duration::from_millis(2500), ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    engine.says_it_has(None);
    let began = Instant::now();
    assert_eq!(rig.members().send(1, chat("{}")).answer().unwrap().status, 503);
    assert!(began.elapsed() >= limits.second_look, "{:?}", began.elapsed());
    rig.end_of(1);
}

#[test]
fn a_member_that_leaves_or_is_no_longer_shared_with_during_the_second_look_frees_the_engine() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    engine.says_it_has(None);
    let leaves = members.send(1, chat("{}"));
    wait_until("the engine is asked", || engine.looks() == 1);
    drop(leaves);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
    let mut stays = members.send(1, chat("{}"));
    wait_until("the engine is asked", || engine.looks() == 2);
    rig.own.set(PeerStatus { sharing: false, ..own_status() });
    assert_eq!(stays.answer().unwrap().code(), "not_sharing");
    assert_eq!(engine.got().len(), 0);
    assert_eq!(rig.ask("{}").status, 200);
}

// What a request says

/// A body with an option that is not known, and with a tool that the engine would run.
const ODD: &str = r#"{"model":"Qwen3.5-2B-Q4_K_M","strata_mcp":{"a":1},"user":"filler","messages":[{"role":"user","content":"filler","cache":1}],"tools":[{"type":"web_search"}],"max_tokens":8}"#;
/// What is left of it.
const PLAIN: &str = r#"{"model":"Qwen3.5-2B-Q4_K_M","messages":[{"role":"user","content":"filler"}],"max_tokens":8}"#;
const BY_PATH: &str = r#"{"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"/home/anna/a.png"}}]}]}"#;

#[test]
fn a_member_s_body_is_remade_and_a_page_s_too() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    assert_eq!(members.send(1, chat(ODD)).answer().unwrap().status, 200);
    assert_eq!(request(rig.port, from_page(CHAT, ODD)).status, 200);
    assert_eq!(rig.ask(ODD).status, 200);
    assert_eq!(engine.bodies(), [PLAIN, PLAIN, ODD], "the user's own programs say what they like");

    let refused = members.send(1, chat(BY_PATH)).answer().unwrap();
    assert_eq!((refused.status, refused.code()), (400, json!("field_not_allowed")));
    assert_eq!(message(&refused), "'url' can't be used from another machine");
    assert_eq!(refused.json()["error"]["type"], "invalid_request_error");
    rig.wait_for_kind(4, refused_to(1, Some(MODEL), 400));
    let refused = request(rig.port, from_page(CHAT, BY_PATH));
    assert_eq!((refused.status, refused.code()), (400, json!("field_not_allowed")));
    assert_eq!(message(&refused), "'url' can't be used from a web page");
    rig.wait_for_kind(5, super::refused(Some(MODEL), 400));
    let twice = r#"{"messages":[],"messages":[]}"#;
    assert_eq!(members.send(1, chat(twice)).answer().unwrap().status, 400);
    assert_eq!(engine.got().len(), 3);
    assert_eq!(rig.ask(BY_PATH).status, 200);
}

/// All that is said beside the body, as the engine at this port gets it from whoever asked it so.
fn headers_with(content_type: Option<&str>, port: u16, length: usize) -> Vec<(String, String)> {
    let mut all = vec![
        ("authorization", format!("Bearer key-{port}")),
        ("content-length", length.to_string()),
        ("host", format!("127.0.0.1:{port}")),
        ("mesh-net-asked", "1".into()),
    ];
    all.extend(content_type.map(|kind| ("content-type", kind.into())));
    all.sort();
    all.into_iter().map(|(name, value)| (name.to_string(), value)).collect()
}

fn sorted_headers(got: &Got) -> Vec<(String, String)> {
    let lower = |(name, value): &(String, String)| (name.to_ascii_lowercase(), value.clone());
    let mut all: Vec<_> = got.headers.iter().map(lower).collect();
    all.sort();
    all
}

/// A request with just these headers beside the ones that it needs.
fn post_with(path: &str, headers: &str, body: &str) -> String {
    let length = format!("Host: localhost\r\nContent-Length: {}\r\n", body.len());
    raw(&format!("POST {path}"), &(length + headers)) + body
}

/// What the body is said to be. An engine that believed it could read another body than the one
/// that was made anew.
const KINDS: [&str; 5] = [
    "Content-Type: application/json; charset=utf-7\r\n",
    "Content-Type: application/x-www-form-urlencoded\r\n",
    "Content-Type: application/json\r\nContent-Type: text/plain\r\n",
    "Content-Type: application/json\r\n",
    "",
];
const MORE: &str = "Accept: text/plain\r\nX-Http-Method-Override: DELETE\r\nCookie: a=b\r\n\
                    Content-Encoding: gzip\r\nContent-Language: a\r\nExpect: filler\r\n\
                    Authorization: Bearer filler\r\n";
const PAGE: &str = "Origin: http://localhost:3000\r\n";

#[test]
fn an_engine_hears_nothing_of_a_member_s_or_a_page_s_but_the_body_made_anew() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let members = rig.members();
    let path = format!("{CHAT}?model=other");
    for kind in KINDS {
        let from_member = post_with(&path, &format!("{NAMED}{kind}{MORE}"), ODD);
        assert_eq!(members.send(1, from_member).answer().unwrap().status, 200, "{kind}");
        let from_page = post_with(&path, &format!("{PAGE}{kind}{MORE}"), ODD);
        assert_eq!(request(rig.port, from_page).status, 200, "{kind}");
    }
    // In pieces, whose sizes are no matter of the engine's.
    let chunked = format!("Host: localhost\r\nTransfer-Encoding: chunked\r\n{NAMED}");
    let chunked = raw(&format!("POST {CHAT}"), &chunked);
    let chunked = format!("{chunked}{:x}\r\n{ODD}\r\n0\r\n\r\n", ODD.len());
    assert_eq!(members.send(1, chunked).answer().unwrap().status, 200);
    assert_eq!(engine.got().len(), 2 * KINDS.len() + 1);
    let expected = headers_with(Some("application/json"), engine.port, PLAIN.len());
    for got in engine.got().iter() {
        assert_eq!((got.path.as_str(), got.body.as_str()), (CHAT, PLAIN));
        assert_eq!(sorted_headers(got), expected);
    }
}

/// The request would else wait for nothing.
#[test]
fn a_body_that_is_not_allowed_is_told_before_its_turn() {
    let engine = StandIn::held();
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let mut runs = rig.send("{}");
    engine.wait_for_requests(1);
    assert_eq!(members.send(1, chat(BY_PATH)).answer().unwrap().status, 400);
    assert_eq!(request(rig.port, from_page(CHAT, BY_PATH)).status, 400);
    engine.release();
    assert_eq!(runs.answer().unwrap().status, 200);
    rig.end_of(1);
}

/// Such a body is made anew beside the thread that passes on every answer.
#[test]
fn a_long_body_is_remade_too_and_counts_as_what_it_is_then() {
    let engine = StandIn::held();
    let limits = Limits { bodies: 1_100_000, members_bodies: 1_100_000, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let long = "x".repeat(400_000);
    let odd = json!({"stop": long, "zeta": long, "model": MODEL}).to_string();
    let plain = json!({"model": MODEL, "stop": long}).to_string();
    let mut clients = vec![members.send(1, chat("{}"))];
    engine.wait_for_requests(1);
    // What is left of the first fits beside the second, but not what came.
    for (id, body) in [(2, &odd), (3, &plain)] {
        clients.push(members.send(id, chat(body)));
        rig.wait_until_queued(id.into());
    }
    (0..3).for_each(|_| engine.release());
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
    for body in &engine.bodies()[1..] {
        let same = |body: &str| serde_json::from_str::<Value>(body).unwrap();
        assert!(same(body) == same(&plain), "{} bytes", body.len());
    }
}

// Pages

#[test]
fn a_page_still_reaches_all_models_and_sees_the_engine_s_own_errors() {
    const ITS_ERROR: &str = r#"{"error":{"message":"no such file: /home/anna/x.gguf"}}"#;
    let engine = StandIn::start(|call| match call.index {
        3.. => call.json(500, ITS_ERROR),
        _ => call.json(200, WHOLE),
    });
    let mut models = ["not loaded", "for lists", MODEL].map(loaded);
    models[0].loaded = Loaded::No;
    models[1].is_embedding = true;
    let rig = Rig::with(vec![super::engine(1, engine.port, models.to_vec())], LIMITS);
    for model in ["not loaded", "for lists", MODEL] {
        assert_eq!(request(rig.port, from_page(CHAT, &named(model))).body, WHOLE, "{model}");
    }
    let answer = request(rig.port, from_page(CHAT, &named(MODEL)));
    assert_eq!((answer.status, answer.body.as_str()), (500, ITS_ERROR));
    assert_eq!(engine.looks(), 0);
}

/// Else a page could have an engine fetch an address or read a file by these, as a friend cannot.
#[test]
fn a_page_s_other_bodies_are_remade_too() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let (count, embed) = ("/v1/messages/count_tokens", "/v1/embeddings");
    let to_embed = |input: Value| json!({"model": MODEL, "input": input}).to_string();
    // vLLM takes messages with pictures here too.
    let odd = r#"{"model":"Qwen3.5-2B-Q4_K_M","input":["a",[1,2]],"encoding_format":"float","dimensions":64,"user":"filler","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"http://192.168.1.1/a"}}]}],"mm_processor_kwargs":{"a":1}}"#;
    let plain = r#"{"model":"Qwen3.5-2B-Q4_K_M","input":["a",[1,2]],"encoding_format":"float","dimensions":64}"#;
    for (path, body, expected) in [(count, ODD, PLAIN), (embed, odd, plain)] {
        // Whatever it is said to be: the engine hears that it is JSON.
        for kind in KINDS {
            let from_page = post_with(path, &format!("{PAGE}{kind}{MORE}"), body);
            assert_eq!(request(rig.port, from_page).status, 200, "{path} {kind}");
            let got = engine.got().last().cloned().unwrap();
            assert_eq!((got.path.as_str(), got.body.as_str()), (path, expected));
            let expected = headers_with(Some("application/json"), engine.port, expected.len());
            assert_eq!(sorted_headers(&got), expected);
        }
        // The user's own programs say what they like, and how.
        assert_eq!(request(rig.port, post_with(path, KINDS[0], body)).status, 200);
        let got = engine.got().last().cloned().unwrap();
        assert_eq!(got.body, body);
        let kind = Some("application/json; charset=utf-7");
        assert_eq!(sorted_headers(&got), headers_with(kind, engine.port, body.len()));
    }
    let came = engine.got().len();
    let picture = json!([{"type": "image_url", "image_url": {"url": "http://192.168.1.1/a"}}]);
    for (path, body, name) in [
        (count, BY_PATH.to_string(), "url"),
        (embed, to_embed(picture), "input"),
        (embed, to_embed(json!({"image": "/home/anna/a.png"})), "input"),
    ] {
        let refused = request(rig.port, from_page(path, &body));
        assert_eq!((refused.status, refused.code()), (400, json!("field_not_allowed")));
        assert_eq!(message(&refused), format!("'{name}' can't be used from a web page"));
        assert!(refused.has_cors_headers(), "the page can read why");
    }
    // What is no JSON is read as nothing else, whatever it is said to be.
    for kind in KINDS {
        for body in ["model=a&input=b", "--a\r\n\r\nb\r\n--a--", "+AHs-+AH0-", "[]", ""] {
            let refused = request(rig.port, post_with(embed, &format!("{PAGE}{kind}"), body));
            assert_eq!((refused.status, refused.code()), (400, json!("invalid_json")), "{body}");
        }
    }
    assert_eq!(engine.got().len(), came);
    rig.wait_for_kind(came as u64 + 4, super::refused(None, 400));
}

/// Engines have more paths that generate text or change what is loaded, and each undoes and joins
/// the parts of a path in its own way.
#[test]
fn a_page_s_path_is_a_known_one_or_refused() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let theirs = [
        // vLLM's
        "/v1/chat/completions/batch",
        "/v1/load_lora_adapter",
        "/v1/unload_lora_adapter",
        // llama-server's
        "/v1/chat/completions/control",
        "/v1/models",
        "/v1/any/thing",
        // Some take the address of a document or of a recording here.
        "/v1/rerank",
        "/v1/audio/speech",
    ];
    for path in theirs.into_iter().chain([
        // llama-server takes these two for the chat path.
        "/v1/chat%u002Fcompletions",
        "/v1/%u0063hat/completions",
        "/v1/chat%2Fcompletions",
        "/v1/%63hat/completions",
        "/v1/%zz%4",
        "/v1/chat%252Fcompletions",
        "/v1/%252e%252e/api/pull",
        r"/v1/chat\completions",
        r"/v1/..\api\pull",
        "/v1/chat/completions;a=b",
        "/v1/chat/completions:a",
        "/v1/chat/completions+",
        "/v1//chat/completions",
        "/v1/chat//completions",
        "/v1/chat/completions//",
        "/v1/./chat/completions",
        "/v1/chat/completions/.",
        "/v1/a/../chat/completions",
        "/v1/../v1/chat/completions",
        "/v1/../api/pull",
        "/v1/..",
        "/v1/%2e%2E/api/pull",
        "/v1/%2e%2e%2Fapi/pull",
        "/v1/a%2Fb/../../api/pull",
        "/../v1/chat/completions",
        "//v1/chat/completions",
        "/v1/embeddings/a",
        "/v1/embeddings//",
        "/v1/messages/count%5Ftokens",
    ]) {
        // Before its body is there.
        let head = format!("Host: localhost\r\n{PAGE}{JSON}Content-Length: 9\r\n");
        let answer = request(rig.port, raw(&format!("POST {path}"), &head));
        assert_eq!((answer.status, answer.code()), (404, json!("not_found")), "{path}");
    }
    assert_eq!(engine.got().len(), 0);
    // The user's own programs may write it as they like.
    for path in theirs.into_iter().chain(["/v1/a%2Fb/../c;d?e=f", "/v1/Embeddings/?a=b"]) {
        assert_eq!(request(rig.port, post_to(path, "", "{}")).status, 200);
        assert_eq!(engine.got().last().unwrap().path, path);
    }
    rig.wait_for_kind(1, super::queued(MODEL));
}

/// Capitals and a slash at the end do not matter, and an engine gets neither of them, nor a query.
#[test]
fn a_page_s_six_paths_reach_the_engine_in_one_spelling() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let others = ["/v1/messages/count_tokens", "/v1/embeddings"];
    for path in wire::GENERATION_PATHS.into_iter().chain(others) {
        let capitals = path.to_uppercase().replace("/V1/", "/v1/");
        for written in [path, &format!("{path}/"), &format!("{capitals}/?beta=true&a=%2e%2e/b")] {
            let body = named(MODEL).replacen('{', r#"{"strata_mcp":1,"#, 1);
            assert_eq!(request(rig.port, from_page(written, &body)).status, 200, "{written}");
            let got = engine.got().last().cloned().unwrap();
            assert_eq!(got.path, path, "{written}");
            assert!(!got.body.contains("strata_mcp"), "{written}: {}", got.body);
        }
    }
}

/// That machine makes it anew itself.
#[test]
fn a_page_s_body_goes_to_a_member_as_it_came() {
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    let mut client = Client::connect(rig.port);
    client.send(from_page(CHAT, ODD));
    let heard = far.hear();
    assert_eq!(heard.body, ODD);
    heard.answer_whole();
    assert_eq!(client.answer().unwrap().status, 200);
    rig.end_of(1);
}

/// It has been at a member, and comes to an engine here after all.
#[test]
fn a_page_s_body_that_comes_home_is_remade() {
    let engine = StandIn::whole();
    let mut rig = Rig::with(vec![], LIMITS);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    for (id, body, status) in [(1, ODD, 200), (2, BY_PATH, 400)] {
        rig.serving.set(vec![]);
        let mut client = Client::connect(rig.port);
        client.send(from_page(CHAT, body));
        let mut heard = far.hear();
        rig.serving.set(ready_on(engine.port));
        heard.answer(whole(503, JSON, "{}"));
        assert_eq!(client.answer().unwrap().status, status);
        rig.end_of(id);
    }
    assert_eq!(engine.bodies(), [PLAIN]);
}

// What a member is told

/// What a member gets of this answer of the engine, and how the request ended.
fn told_of(answer: String) -> (Answer, Outcome) {
    let engine = says(answer);
    let model = Listed { id: ITS_ID.replace(r"\\", r"\"), ..loaded(MODEL) };
    engine.lists(&[(&model.id, "loaded")]);
    let mut rig = Rig::with(vec![super::engine(1, engine.port, vec![model])], LIMITS);
    let answer = rig.members().send(1, chat("{}")).answer().unwrap();
    assert_eq!(engine.bodies(), [format!(r#"{{"model":"{ITS_ID}"}}"#)]);
    let (outcome, _) = rig.end_of(1);
    assert_eq!(rig.kinds_of(1)[0], queued_by(1), "Activity has the shared name");
    assert_no_secret(&answer);
    (answer, outcome)
}

/// The headers of all answers to members, which are this proxy's own but for the first.
const HEADERS: [&str; 4] = ["content-type", "connection", "content-length", "date"];

#[test]
fn a_member_never_sees_a_path() {
    let of_the_engine = "Server: llama.cpp\r\nX-Model: anna.gguf\r\nRetry-After: 7\r\n\
                         Set-Cookie: anna=1\r\nLocation: /home/anna\r\n";
    let head = |kind: &str| format!("{of_the_engine}{kind}");
    let its = |text: &str| text.replace(MODEL, ITS_ID);

    let (answer, outcome) = told_of(whole(200, &head(JSON), &its(WHOLE)));
    assert_eq!((answer.status, answer.body.as_str(), outcome), (200, WHOLE, Outcome::Done));
    assert_eq!(answer.header("content-type"), Some("application/json"));
    let mut names: Vec<_> = answer.headers.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_by_key(|name| HEADERS.iter().position(|known| known == name));
    assert_eq!(names, HEADERS);

    let error = format!(r#"{{"error":{{"message":"{LOG}","type":"a_b","code":7}}}}"#);
    let streamed = |events: &[&str]| {
        let events = events.concat();
        whole(200, &head("Content-Type: text/event-stream; charset=utf-8\r\n"), &its(&events))
    };
    let (answer, outcome) = told_of(streamed(&[ROLE, WORD, LAST, DONE]));
    assert_eq!((answer.status, outcome), (200, Outcome::Done));
    assert_eq!(answer.body, [ROLE, WORD, LAST, DONE].concat());
    assert_eq!(answer.header("content-type"), Some("text/event-stream"));
    // The engine said how long its own words are.
    assert_eq!(answer.header("transfer-encoding"), Some("chunked"));

    let (answer, _) = told_of(streamed(&[WORD, &format!("data: {error}\n\n")]));
    let told = r#"{"error":{"type":"a_b","code":7,"message":"The engine could not answer"}}"#;
    assert_eq!(answer.body, format!("{WORD}data: {told}\n\n"));

    let too_long = r#"{"error":{"message":"the prompt is too long: /home/anna"}}"#;
    for (raw, status, code, text) in [
        (whole(400, &head(JSON), &error), 400, "engine_refused", "The engine refused the request"),
        (whole(403, &head(JSON), &error), 403, "engine_refused", "The engine refused the request"),
        (whole(500, &head(JSON), &error), 500, "engine_failed", "The engine could not answer"),
        (whole(503, "", LOG), 503, "engine_failed", "The engine could not answer"),
        (whole(500, &head(EVENTS), &error), 500, "engine_failed", "The engine could not answer"),
        // An error in a 200, and what is no answer at all.
        (whole(200, &head(JSON), &error), 502, "engine_failed", "The engine could not answer"),
        (whole(200, "Content-Type: text/html\r\n", LOG), 502, "engine_failed",
            "The engine could not answer"),
        (whole(302, &head(JSON), WHOLE), 502, "engine_failed", "The engine could not answer"),
        (whole(400, &head(JSON), too_long), 400, "context_length_exceeded",
            "The conversation is too long for this model"),
        // The kind that nobody has asked for.
        (whole(200, &head("Content-Encoding: gzip\r\n"), WHOLE), 502, "engine_failed",
            "The engine could not answer"),
        (whole(200, &head(&format!("Content-Encoding: gzip\r\n{EVENTS}")), WORD), 502,
            "engine_failed", "The engine could not answer"),
        // One that breaks off.
        (whole(200, &head(JSON), WHOLE).replace("Length: ", "Length: 9"), 502, "engine_failed",
            "The engine could not answer"),
    ] {
        let (answer, outcome) = told_of(raw.clone());
        assert_eq!((answer.status, answer.code()), (status, json!(code)), "{raw}");
        assert_eq!(message(&answer), text);
        assert_eq!(outcome, Outcome::Failed { status });
        assert_eq!(answer.header("retry-after"), None);
    }
}

/// What came of the text counts.
#[test]
fn an_engine_that_stalls_in_the_text_of_an_error_is_not_waited_for() {
    let too_long = "{\"error\":\"the prompt is too long: 9";
    let texts = [("500 a", "{\"err"), ("400 a", too_long), ("500 a", "")];
    let engine = StandIn::start(move |call| {
        let Some((status, text)) = texts.get(call.index) else { return call.json(200, WHOLE) };
        call.send(format!("HTTP/1.1 {status}\r\n{JSON}Content-Length: 99\r\n\r\n{text}"))?;
        call.hold()
    });
    let limits = Limits { error_text: Duration::from_millis(300), ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let expected = [
        (500, "engine_failed"),
        (400, "context_length_exceeded"),
        (500, "engine_failed"),
    ];
    for (index, (status, code)) in expected.into_iter().enumerate() {
        let answer = members.send(1, chat("{}")).answer().unwrap();
        assert_eq!((answer.status, answer.code()), (status, json!(code)));
        assert_eq!(rig.end_of(index as u64 + 1), (Outcome::Failed { status }, None));
        engine.wait_until_abandoned(index);
    }
    assert_eq!(rig.ask("{}").status, 200, "the turn is free");
}

#[test]
fn an_answer_that_is_too_long_is_none() {
    let long = |length: usize| format!(r#"{{"a":"{}"}}"#, "x".repeat(length - 8));
    let engine = StandIn::start(move |call| match call.index {
        0 => call.json(200, &long(1000)),
        1 => call.json(200, &long(1001)),
        // Of an error only the start is read.
        _ => call.json(400, &format!("{{\"error\":\"{} prompt is too long\"}}", "x".repeat(65536))),
    });
    let limits = Limits { member_answer: 1000, ..LIMITS };
    let mut rig = Rig::with(ready_on(engine.port), limits);
    let members = rig.members();
    let ask = || members.send(1, chat("{}")).answer().unwrap();
    assert_eq!(ask().body.len(), 1000);
    let answer = ask();
    assert_eq!((answer.status, message(&answer).as_str()), (502, "The engine could not answer"));
    assert_eq!(rig.end_of(2).0, Outcome::Failed { status: 502 });
    let answer = ask();
    assert_eq!((answer.status, answer.code()), (400, json!("engine_refused")));
}

/// The figures are those of the engine's own words.
#[test]
fn a_member_gets_whole_events_and_never_an_empty_piece() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        for piece in ["data: {\"a\":", "1}\n", "\n", ": reads the prompt\n", "\n"] {
            call.piece(piece)?;
        }
        call.hold()?;
        // The second piece ends one event and begins another.
        let (first, rest) = LAST.split_at(20);
        call.piece(first)?;
        let (done, end) = DONE.split_at(8);
        call.piece(&(rest.to_string() + done))?;
        call.piece(end)?;
        call.hold()
    });
    let mut rig = Rig::new(&engine);
    let mut client = rig.members().send(1, chat("{}"));
    client.head().unwrap();
    assert_eq!(client.piece().unwrap().as_deref(), Some("data: {\"a\":1}\n\n"));
    assert_eq!(client.piece().unwrap().as_deref(), Some(":\n\n"));
    engine.release();
    assert_eq!(client.piece().unwrap().as_deref(), Some(LAST));
    assert_eq!(client.piece().unwrap().as_deref(), Some(DONE));
    // It has all that it waited for, though the engine has yet to end its message.
    drop(client);
    let (outcome, figures) = rig.end_of(1);
    assert_eq!(outcome, Outcome::Done);
    assert_exact(figures);
    engine.wait_until_abandoned(0);
}

#[test]
fn an_event_that_is_too_long_ends_the_answer_after_those_before_it() {
    let engine = StandIn::start(|call| {
        call.stream()?;
        let more = "x".repeat(1024 * 1024);
        call.piece(&format!("{WORD}data: {{\"a\":\""))?;
        loop {
            call.piece(&more)?;
        }
    });
    let mut rig = Rig::new(&engine);
    let mut client = rig.members().send(1, chat("{}"));
    client.head().unwrap();
    assert_eq!(client.piece().unwrap().as_deref(), Some(WORD));
    client.assert_closed();
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1).0, Outcome::CutOff);
}

#[test]
fn a_member_that_leaves_still_frees_the_engine() {
    let half = "data: {\"choices\":[";
    for begins in ["", half, "data: {}\n\ndata: [DONE]\n"] {
        let engine = StandIn::start(move |call| {
            if call.index == 0 {
                call.stream()?;
                if !begins.is_empty() {
                    call.piece(begins)?;
                }
                call.hold()?;
            }
            call.json(200, WHOLE)
        });
        let mut rig = Rig::new(&engine);
        let members = rig.members();
        let mut leaves = members.send(1, chat("{}"));
        assert_eq!(leaves.head().unwrap().status, 200);
        let mut next = members.send(2, chat("{}"));
        rig.wait_until_queued(2);
        drop(leaves);
        engine.wait_until_abandoned(0);
        assert_eq!(rig.end_of(1), (Outcome::Cancelled, None), "{begins:?}");
        assert_eq!(next.answer().unwrap().body, WHOLE);
    }
}

/// One that is read whole before anything of it goes on.
#[test]
fn a_member_that_leaves_in_the_middle_of_a_whole_answer_frees_the_engine() {
    let engine = StandIn::start(|call| {
        if call.index == 0 {
            call.send(&format!("HTTP/1.1 200 OK\r\n{JSON}Content-Length: 99\r\n\r\n{{"))?;
            call.hold()?;
        }
        call.json(200, WHOLE)
    });
    let mut rig = Rig::new(&engine);
    let members = rig.members();
    let leaves = members.send(1, chat("{}"));
    engine.wait_for_requests(1);
    let mut next = members.send(2, chat("{}"));
    rig.wait_until_queued(2);
    drop(leaves);
    engine.wait_until_abandoned(0);
    assert_eq!(rig.end_of(1), (Outcome::Cancelled, None));
    assert_eq!(next.answer().unwrap().body, WHOLE);
}

#[test]
fn an_engine_is_not_asked_for_an_encoding() {
    let engine = StandIn::whole();
    let rig = Rig::new(&engine);
    let headers = "Accept-Encoding: gzip, br\r\nTE: trailers\r\n";
    rig.members().send(1, post_to(CHAT, &format!("{NAMED}{headers}"), "{}")).answer().unwrap();
    request(rig.port, post_to(CHAT, headers, "{}"));
    for got in engine.got().iter() {
        assert_eq!((got.header("accept-encoding"), got.header("te")), (None, None));
    }
    assert_eq!(engine.got().len(), 2);
}
