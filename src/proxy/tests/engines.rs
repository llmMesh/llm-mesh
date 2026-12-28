//! Several engines on this machine.

use super::asking::{Far, listed, named};
use super::members::CHAT;
use super::*;

const TWO: &str = "two";
const FIRST: EngineId = EngineId(1);
const SECOND: EngineId = EngineId(2);

/// The first of these has `MODEL`, the second one has `TWO`.
fn one_each(first: &StandIn, second: &StandIn) -> Vec<ServedEngine> {
    vec![
        engine(FIRST.0, first.port, vec![loaded(MODEL)]),
        engine(SECOND.0, second.port, vec![loaded(TWO)]),
    ]
}

/// Both of them have `MODEL`.
fn both(first: &StandIn, second: &StandIn) -> Vec<ServedEngine> {
    let with = |id: EngineId, port| engine(id.0, port, vec![loaded(MODEL)]);
    vec![with(FIRST, first.port), with(SECOND, second.port)]
}

fn queued_at(engine: EngineId, model: &str) -> EventKind {
    let server = Server::Here(engine);
    EventKind::Queued { model: model.into(), asker: Asker::You, server }
}

#[test]
fn two_engines_work_at_the_same_time_and_each_one_request_at_a_time() {
    let engines = [StandIn::held(), StandIn::held()];
    let mut rig = Rig::with(one_each(&engines[0], &engines[1]), LIMITS);
    let mut clients = Vec::new();
    for (id, (engine, model)) in
        (1..).zip([(FIRST, MODEL), (SECOND, TWO), (FIRST, MODEL), (SECOND, TWO)])
    {
        clients.push(rig.send(&named(model)));
        rig.wait_for_kind(id, queued_at(engine, model));
    }
    // Neither has been let go when both are at work.
    for engine in &engines {
        engine.wait_for_requests(1);
    }
    for engine in &engines {
        engine.release();
        engine.release();
    }
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().body, WHOLE);
    }
    for (engine, model) in engines.iter().zip([MODEL, TWO]) {
        assert_eq!(engine.bodies(), [named(model), named(model)]);
        assert_eq!(engine.most_at_once(), 1);
    }
}

#[test]
fn a_model_at_two_engines_is_answered_by_the_one_that_is_free() {
    let engines = [StandIn::held(), StandIn::held()];
    let mut rig = Rig::with(both(&engines[0], &engines[1]), LIMITS);
    let mut clients = Vec::new();
    for (id, engine) in (1..).zip([FIRST, SECOND, FIRST]) {
        clients.push(rig.send("{}"));
        rig.wait_for_kind(id, queued_at(engine, MODEL));
    }
    engines[1].release();
    assert_eq!(clients[1].answer().unwrap().status, 200);
    rig.end_of(2);
    // The first one is at work still.
    clients.push(rig.send("{}"));
    rig.wait_for_kind(4, queued_at(SECOND, MODEL));
    engines[1].release();
    engines[0].release();
    engines[0].release();
    for client in [0, 2, 3] {
        assert_eq!(clients[client].answer().unwrap().status, 200);
    }
}

#[test]
fn the_engine_is_asked_by_its_own_id() {
    let engine = StandIn::whole();
    let path = r"C:\models\qwen\Qwen3.5-2B-Q4_K_M.gguf";
    let model = Listed { id: path.into(), ..loaded(MODEL) };
    let serving = vec![super::engine(FIRST.0, engine.port, vec![model])];
    let mut rig = Rig::with(serving, LIMITS);
    assert_eq!(listed(rig.port), [MODEL], "nobody else hears of the path");

    let body = r#"{"model":"qwen3.5-2b-q4_k_m","MODEL":"qwen3.5-2b-q4_k_m","top_k":1.50}"#;
    let its = r#""C:\\models\\qwen\\Qwen3.5-2B-Q4_K_M.gguf""#;
    // The last is a path that the app knows nothing of.
    for path in [CHAT, "/v1/embeddings", "/v1/rerank"] {
        assert_eq!(request(rig.port, post_to(path, "", body)).status, 200);
    }
    rig.end_of(3);
    // Once, and the rest as it was written.
    let expected = format!(r#"{{"model":{its},"top_k":1.50}}"#);
    assert_eq!(engine.bodies(), [&*expected; 3]);
    rig.wait_for_kind(1, queued_at(FIRST, MODEL));
    // One that names none gets it too.
    assert_eq!(rig.ask("{}").status, 200);
    assert_eq!(engine.bodies()[3], format!(r#"{{"model":{its}}}"#));
}

#[test]
fn embeddings_go_to_the_engine_that_has_the_model() {
    let engines = [StandIn::whole(), StandIn::whole()];
    let mut serving = one_each(&engines[0], &engines[1]);
    serving[1].models[0].is_embedding = true;
    serving[1].models[0].loaded = Loaded::No;
    let rig = Rig::with(serving, LIMITS);
    let answer = request(rig.port, post_to("/v1/embeddings", "", &named(TWO)));
    assert_eq!(answer.status, 200);
    assert_eq!((engines[0].got().len(), engines[1].got().len()), (0, 1));
    assert_eq!(engines[1].got()[0].path, "/v1/embeddings");
}

#[test]
fn every_model_is_listed_once() {
    let models = |names: &[&str]| names.iter().map(|name| loaded(name)).collect();
    let mut serving = vec![engine(1, 1, models(&["b", "a"])), engine(2, 1, models(&["A ", "c"]))];
    serving[0].models[0].loaded = Loaded::No;
    let mut rig = Rig::with(serving, LIMITS);
    assert_eq!(listed(rig.port), ["b", "a", "c"]);
    // Which of them is meant has to be said.
    let answer = rig.ask("{}");
    assert_eq!(answer.status, 400);
    rig.wait_for_kind(1, refused(None, 400));
}

#[test]
fn a_request_that_comes_back_marked_gets_508() {
    let engine = StandIn::whole();
    let mut rig = Rig::new(&engine);
    let marked = "Mesh-Net-Asked: 1\r\n";
    let answer = request(rig.port, post_to(CHAT, marked, "{}"));
    assert_eq!((answer.status, answer.code()), (508, json!("came_back")));
    assert_eq!(answer.header("connection"), Some("close"));
    rig.wait_for_kind(1, refused(None, 508));
    // Before anything else is looked at: this host would be refused, too.
    let headers = format!("Host: example.com\r\n{marked}");
    for asked in ["GET /v1/models", "GET /health", "GET /none"] {
        assert_eq!(request(rig.port, raw(asked, &headers)).status, 508, "{asked}");
    }
    assert_eq!(engine.got().len(), 0);

    // An engine that is this app itself: the request ends after one round.
    let here = rig.port;
    rig.serving.set(ready_on(here));
    let answer = rig.ask("{}");
    assert_eq!((answer.status, answer.code()), (508, json!("came_back")));
    // The questions for a list and for its health are not among the events.
    rig.wait_for_kind(2, queued(MODEL));
    rig.wait_for_kind(3, refused(None, 508));
    rig.end_of(2);
}

#[test]
fn neither_authorization_nor_origin_nor_cookies_reach_an_engine() {
    let engines = [StandIn::whole(), StandIn::whole()];
    let mut serving = one_each(&engines[0], &engines[1]);
    serving[1].key = None;
    let rig = Rig::with(serving, LIMITS);
    let headers = "Authorization: Bearer filler\r\nOrigin: http://localhost:3000\r\n\
                   Cookie: a=b\r\nX-Api-Key: filler\r\nAccept: */*\r\n";
    for model in [MODEL, TWO] {
        assert_eq!(request(rig.port, post_to(CHAT, headers, &named(model))).status, 200);
    }
    let names = |engine: &StandIn| {
        let got = engine.got()[0].clone();
        let mut names: Vec<_> = got.headers.iter().map(|(n, _)| n.to_ascii_lowercase()).collect();
        names.sort();
        names
    };
    let others = ["content-length", "content-type", "host", "mesh-net-asked"];
    // The one with a key gets its own, and the other one none, that of the first least of all.
    assert_eq!(names(&engines[1]), others);
    let mut with_key = [&["authorization"], &others[..]].concat();
    with_key.sort();
    assert_eq!(names(&engines[0]), with_key);
    let its = format!("Bearer key-{}", engines[0].port);
    assert_eq!(engines[0].got()[0].header("authorization"), Some(&*its));
}

#[test]
fn an_engine_that_was_removed_finishes_its_answer_and_refuses_those_that_wait() {
    let engines = [StandIn::held(), StandIn::whole()];
    let serving = one_each(&engines[0], &engines[1]);
    let mut rig = Rig::with(serving.clone(), LIMITS);
    let mut answered = rig.send(&named(MODEL));
    engines[0].wait_for_requests(1);
    let mut waits = rig.send(&named(MODEL));
    rig.wait_until_queued(2);

    rig.serving.set(serving[1..].to_vec());
    assert_eq!(listed(rig.port), [TWO]);
    // The other one is not in its way.
    assert_eq!(rig.ask(&named(TWO)).body, WHOLE);
    assert_eq!(rig.ask(&named(MODEL)).status, 404);
    engines[0].release();
    assert_eq!(answered.answer().unwrap().body, WHOLE);
    let refused = waits.answer().unwrap();
    assert_eq!((refused.status, refused.code()), (503, json!("no_model_loaded")));
    assert_eq!(rig.end_of(2), (Outcome::Refused { status: 503 }, None));
    assert_eq!(engines[0].got().len(), 1);
}

#[test]
fn an_engine_whose_models_changed_keeps_its_queue() {
    let engine = StandIn::held();
    let with = |models: &[&str]| {
        let models = models.iter().map(|name| loaded(name)).collect();
        vec![super::engine(FIRST.0, engine.port, models)]
    };
    let mut rig = Rig::with(with(&[MODEL, TWO]), LIMITS);
    let mut clients = Vec::new();
    for (id, model) in (1..).zip([MODEL, MODEL, TWO]) {
        clients.push(rig.send(&named(model)));
        rig.wait_until_queued(id);
    }
    engine.wait_for_requests(1);
    rig.serving.set(with(&[TWO, "three"]));
    clients.push(rig.send(&named("three")));
    rig.wait_until_queued(4);
    assert_eq!(engine.got().len(), 1, "it waits for the one before");
    (0..3).for_each(|_| engine.release());
    let statuses = clients.iter_mut().map(|client| client.answer().unwrap().status);
    assert_eq!(statuses.collect::<Vec<_>>(), [200, 503, 200, 200]);
    assert_eq!(engine.bodies(), [MODEL, TWO, "three"].map(named));
}

// With members

/// It leaves only if both of them are busy, and comes back to the one that is free by then.
#[test]
fn a_request_leaves_when_every_engine_is_busy_and_comes_home_to_the_free_one() {
    let engines = [StandIn::held(), StandIn::held()];
    let mut rig = Rig::with(both(&engines[0], &engines[1]), LIMITS);
    rig.may_leave.set(true);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    let mut clients = vec![rig.send("{}")];
    rig.wait_for_kind(1, queued_at(FIRST, MODEL));
    clients.push(rig.send("{}"));
    rig.wait_for_kind(2, queued_at(SECOND, MODEL));
    far.assert_nobody_is_asked();

    clients.push(rig.send("{}"));
    let heard = far.hear();
    engines[1].release();
    assert_eq!(clients[1].answer().unwrap().status, 200);
    rig.end_of(2);
    drop(heard);
    rig.wait_for_kind(3, EventKind::Moved { server: Server::Here(SECOND) });
    engines[1].release();
    assert_eq!(clients[2].answer().unwrap().status, 200);
    // The place that it had at the first one is nobody's.
    engines[0].release();
    assert_eq!(clients[0].answer().unwrap().status, 200);
    rig.end_of(1);
    engines[0].release();
    assert_eq!(rig.ask("{}").status, 200);
    assert_eq!((engines[0].got().len(), engines[1].got().len()), (2, 2));
}

/// Both of them are busy still. By now the other one would be chosen, but there it would be last.
#[test]
fn a_request_comes_home_to_the_place_that_it_kept_though_the_table_changed() {
    let engines = [StandIn::held(), StandIn::held()];
    let serving = both(&engines[0], &engines[1]);
    let mut rig = Rig::with(serving.clone(), LIMITS);
    rig.may_leave.set(true);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    let mut clients = Vec::new();
    for (id, engine) in (1..).zip([FIRST, SECOND]) {
        clients.push(rig.send("{}"));
        rig.wait_for_kind(id, queued_at(engine, MODEL));
    }
    clients.push(rig.send(r#"{"user":"away"}"#));
    let heard = far.hear();
    // Another one comes after it, at the engine where it has its place.
    let later = post_to("/v1/embeddings", "", r#"{"user":"later"}"#);
    let mut client = Client::connect(rig.port);
    client.send(later);
    clients.push(client);
    rig.wait_for_kind(4, queued_at(FIRST, MODEL));

    let mut turned = serving;
    turned.reverse();
    turned[1].models.insert(0, loaded(TWO));
    rig.serving.set(turned);
    drop(heard);
    rig.wait_for_kind(3, EventKind::Moved { server: Server::Here(FIRST) });
    engines[1].release();
    (0..3).for_each(|_| engines[0].release());
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
    let its = [r#"{"user":"away"}"#, r#"{"user":"later"}"#].map(named_in);
    assert_eq!(engines[0].bodies()[1..], its);
    assert_eq!(engines[1].got().len(), 1);
}

/// Its place is worth nothing if that engine has the model no longer.
#[test]
fn a_request_comes_home_to_another_engine_if_its_own_lost_the_model() {
    let engines = [StandIn::held(), StandIn::held()];
    let mut serving = both(&engines[0], &engines[1]);
    let mut rig = Rig::with(serving.clone(), LIMITS);
    rig.may_leave.set(true);
    let mut far = Far::new(&rig, &[(1, MODEL)]);
    let mut clients = vec![rig.send("{}"), rig.send("{}")];
    rig.wait_until_queued(2);
    clients.push(rig.send(r#"{"user":"away"}"#));
    let heard = far.hear();
    serving[0].models = vec![loaded(TWO)];
    rig.serving.set(serving);
    drop(heard);
    rig.wait_for_kind(3, EventKind::Moved { server: Server::Here(SECOND) });
    engines[0].release();
    (0..2).for_each(|_| engines[1].release());
    for client in &mut clients {
        assert_eq!(client.answer().unwrap().status, 200);
    }
    assert_eq!(engines[1].bodies()[1], named_in(r#"{"user":"away"}"#));
}
