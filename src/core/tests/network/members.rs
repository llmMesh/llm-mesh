//! What members are told of this machine, and the requests between them and it.

use super::*;
use crate::config::SavedEngine;
use crate::engines::News;

#[test]
fn members_are_told_how_this_machine_is_doing() {
    let secret_name = "Conspiracy";
    let a = network(secret_name);
    let rig = rig(|deps, _| {
        write(&deps.networks_path, &[&a]);
        deps.config.as_mut().unwrap().engines =
            vec![SavedEngine { address: "1".into(), name: "Ollama".into() }];
    });
    rig.start();
    let told = |rig: &Rig| {
        rig.view();
        rig.own.watch().borrow().clone()
    };
    let nothing = PeerStatus {
        name: "Tester".into(),
        sharing: true,
        models: Vec::new(),
        running: 0,
        waiting: 0,
    };
    assert_eq!(told(&rig), nothing);

    // The one engine is behind the model, so the figures of both are the same.
    let with_a = |running, waiting, tokens_per_sec| {
        let models = vec![PeerModel { name: "a".into(), running, waiting, tokens_per_sec }];
        PeerStatus { models, running, waiting, ..nothing.clone() }
    };
    let has_a = |loaded| {
        let a = Listed { id: "id of a".into(), name: "a".into(), loaded, is_embedding: false };
        (rig.engines)(News::Heard { id: EngineId(1), result: Ok((Kind::Ollama, vec![a])) });
    };
    has_a(ModelLoaded::No);
    assert_eq!(told(&rig), nothing, "it is not loaded");
    has_a(ModelLoaded::Yes);
    assert_eq!(told(&rig), with_a(0, 0, None));

    for id in [1, 2] {
        tell(&rig.requests, id, queued());
    }
    tell(&rig.requests, 1, EventKind::Started);
    let elsewhere = Server::Member(peer(1));
    let sent = EventKind::Queued { model: "nine".into(), asker: Asker::You, server: elsewhere };
    tell(&rig.requests, 3, sent);
    assert_eq!(told(&rig), with_a(1, 1, None));
    let figures = proxy::Figures {
        tokens: 20,
        exact: true,
        per_sec: Some(10.0),
        generation: Some(Duration::from_secs(2)),
    };
    let done = EventKind::Ended { outcome: Outcome::Done, figures: Some(figures) };
    tell(&rig.requests, 1, done);
    let ready = with_a(0, 1, Some(10.0));
    assert_eq!(told(&rig), ready);

    rig.send(Command::SetSharing(false));
    assert_eq!(told(&rig), PeerStatus { sharing: false, models: Vec::new(), ..ready.clone() });
    rig.send(Command::SetSharing(true));
    rig.send(Command::SaveSettings(Settings { display_name: "Bea".into(), ..settings_in(&rig) }));
    let told = told(&rig);
    assert_eq!(told, PeerStatus { name: "Bea".into(), ..ready });
    assert!(!format!("{told:?}").contains(secret_name));
}

#[test]
fn members_are_told_of_a_model_at_several_engines_once() {
    let cell = ServingCell::default();
    let rig = rig(|deps, _| deps.serving = cell.clone());
    let listed = |name: &str, loaded| {
        let (id, name) = (format!("id of {name}"), name.into());
        Listed { id, name, loaded, is_embedding: false }
    };
    let engine = |id, models| {
        let (id, address) = (EngineId(id), Address::here(1));
        ServedEngine { id, address, key: None, kind: Kind::Other, models }
    };
    let (yes, no) = (ModelLoaded::Yes, ModelLoaded::No);
    let search = Listed { is_embedding: true, ..listed("search", yes) };
    cell.set(vec![
        engine(1, vec![listed("a", yes), listed("b", yes), listed("cold", no), search]),
        engine(2, vec![listed("A", yes)]),
    ]);
    let told = || {
        rig.view();
        rig.own.watch().borrow().clone()
    };
    let at = |id, model: &str| EventKind::Queued {
        model: model.into(),
        asker: Asker::You,
        server: Server::Here(EngineId(id)),
    };
    let model = |name: &str, running, waiting, tokens_per_sec| PeerModel {
        name: name.into(),
        running,
        waiting,
        tokens_per_sec,
    };
    let figures = proxy::Figures {
        tokens: 20,
        exact: true,
        per_sec: Some(10.0),
        generation: Some(Duration::from_secs(2)),
    };
    let done = EventKind::Ended { outcome: Outcome::Done, figures: Some(figures) };

    // The first one is at work, so the second would answer. The speed is that of the model.
    tell(&rig.requests, 1, at(2, "A"));
    tell(&rig.requests, 1, EventKind::Started);
    tell(&rig.requests, 1, done);
    tell(&rig.requests, 2, at(1, "b"));
    tell(&rig.requests, 2, EventKind::Started);
    let now = told();
    assert_eq!(now.models, [model("A", 0, 0, Some(10.0)), model("b", 1, 0, None)]);
    assert_eq!((now.running, now.waiting), (1, 0));
    // With both at work it is the first one again, and the machine has the sums.
    tell(&rig.requests, 3, at(2, "A"));
    tell(&rig.requests, 4, at(1, "a"));
    let now = told();
    assert_eq!(now.models, [model("a", 1, 1, Some(10.0)), model("b", 1, 1, None)]);
    assert_eq!((now.running, now.waiting), (1, 2));
}

#[test]
fn the_sharing_switch_survives_a_restart() {
    let before = rig(|_, _| {});
    assert!(before.view().sharing);
    before.send(Command::SetSharing(false));
    assert!(!before.view().sharing);
    let saved = saved_config(&before.temp);
    assert!(!saved.sharing);
    let after = rig(|deps, _| deps.config = Some(saved));
    assert!(!after.view().sharing);
    assert!(!after.own.is_sharing());
    // A save of the settings leaves it alone.
    after.send(Command::SaveSettings(Settings { port: 5000, ..settings_in(&after) }));
    after.view();
    assert!(!saved_config(&after.temp).sharing);
}

// Requests.

#[test]
fn a_row_keeps_the_name_that_a_machine_had() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1), verified(2)])]);
    rig.hear(1, says("Anna"));
    let sent = |number| EventKind::Queued {
        model: "nine".into(),
        asker: Asker::You,
        server: Server::Member(peer(number)),
    };
    let asked = |number| EventKind::Queued {
        model: "a".into(),
        asker: Asker::Member(peer(number)),
        server: Server::Here(EngineId(1)),
    };
    tell(&rig.requests, 1, sent(1));
    tell(&rig.requests, 2, sent(2));
    tell(&rig.requests, 3, asked(1));
    tell(&rig.requests, 4, asked(9)); // nobody that is known
    // They get other names, and leave.
    rig.hear(1, says("Zoé"));
    rig.hear(2, says("Bob"));
    rig.list(vec![listing(&a, &[])]);
    assert_eq!(rig.shown(), []);
    tell(&rig.requests, 1, EventKind::Started);
    tell(&rig.requests, 1, EventKind::Ended { outcome: Outcome::Done, figures: None });
    rig.view();
    let recent = rig.h.latest().activity.recent.clone();
    let rows: Vec<_> =
        recent.iter().rev().map(|row| (row.asked_by.clone(), row.served_by.clone())).collect();
    let unnamed = |number| MachineName {
        name: format!("Unnamed{}", mark(number)),
        mark: Some(mark(number)),
    };
    let expected = [
        (AskedBy::You, Some(ServedBy::Machine("Anna".into()))),
        (AskedBy::You, Some(ServedBy::Machine(unnamed(2)))),
        (AskedBy::Machine("Anna".into()), Some(ServedBy::ThisMachine)),
        (AskedBy::Machine(unnamed(9)), Some(ServedBy::ThisMachine)),
    ];
    assert_eq!(rows, expected);
    assert_eq!(recent.last().unwrap().state, RequestState::Done);
}
