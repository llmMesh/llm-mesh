//! The core and the LAN: the key, the switch, the port and finishing up.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, HeaderValue};

use super::*;
use crate::core::state::{JoinError, LanProblem, LanView};
use crate::network::invitation::Hidden;
use crate::proxy::{LanCell, LanKey};

struct Rig {
    h: CoreHandle,
    endpoint: Arc<FakeEndpoint>,
    cell: LanCell,
    own: OwnStatus,
    gate: Gate,
    temp: tempfile::TempDir,
}

fn rig_with(
    endpoint: Arc<FakeEndpoint>,
    temp: tempfile::TempDir,
    setup: impl FnOnce(&mut CoreDeps, &Path),
) -> Rig {
    let mut captured = None;
    let (h, temp, _updates) = harness_in_at(temp, inbox(), |deps, path| {
        deps.endpoint = endpoint.clone();
        captured = Some((deps.lan.clone(), deps.own.clone(), deps.gate.clone()));
        setup(deps, path);
    });
    let (cell, own, gate) = captured.unwrap();
    Rig { h, endpoint, cell, own, gate, temp }
}

fn rig(setup: impl FnOnce(&mut CoreDeps, &Path)) -> Rig {
    rig_with(Arc::new(FakeEndpoint::default()), tempfile::tempdir().unwrap(), setup)
}

fn headers(key: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", HeaderValue::from_str(key).unwrap());
    headers
}

fn lets_in(cell: &LanCell, key: &str) -> bool {
    cell.lets_in(&headers(key))
}

fn key_of(snapshot: &Snapshot) -> String {
    snapshot.lan.key.as_ref().expect("a key").reveal().to_owned()
}

fn key_file(rig: &Rig) -> std::path::PathBuf {
    rig.temp.path().join("lan-key.json")
}

fn saved_key(path: &Path) -> String {
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    value["key"].as_str().unwrap().to_owned()
}

fn lan_off() -> LanView {
    LanView { wanted: false, on: false, key: None, problem: None }
}

#[test]
fn turning_the_lan_on_saves_the_key_opens_it_and_records_it() {
    let rig = rig(|_, _| {});
    assert_eq!(rig.h.latest().lan, lan_off());
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(snapshot.lan.on);
    assert!(snapshot.lan.wanted);
    assert_eq!(snapshot.lan.problem, None);
    let key = key_of(&snapshot);
    assert!(LanKey::parse(&key).is_some());
    assert_eq!(saved_key(&key_file(&rig)), key);
    assert!(lets_in(&rig.cell, &key));
    assert!(saved_config(&rig.temp).lan);
    let did = rig.endpoint.did();
    assert_eq!(did, [Did::Open(4010), Did::Serve(4010), Did::OpenLan(4010)]);
}

#[test]
fn the_key_is_saved_then_the_cell_then_the_port_then_the_config() {
    let endpoint = Arc::new(FakeEndpoint::default());
    let temp = tempfile::tempdir().unwrap();
    let saw = Arc::new(Mutex::new(None));
    let (h, temp, _updates) = harness_in_at(temp, inbox(), {
        let endpoint = endpoint.clone();
        let saw = saw.clone();
        move |deps, _| {
            deps.endpoint = endpoint.clone();
            let cell = deps.lan.clone();
            let key_path = deps.lan_key_path.clone();
            let config_path = deps.config_path.clone();
            let saw = saw.clone();
            endpoint.when_opening_lan(move || {
                let key = std::fs::read(&key_path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|value| value["key"].as_str().map(str::to_owned));
                let saved = key.is_some();
                let in_cell = key.is_some_and(|key| cell.lets_in(&headers(&key)));
                let config_on = std::fs::read(&config_path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|value| value["lan"].as_bool())
                    .unwrap_or(false);
                *saw.lock().unwrap() = Some((saved, in_cell, config_on));
            });
        }
    });
    let snapshot = h.ask(Command::SetLan(true));
    assert!(snapshot.lan.on);
    assert_eq!(*saw.lock().unwrap(), Some((true, true, false)));
    assert!(saved_config(&temp).lan);
}

#[test]
fn a_key_that_cannot_be_saved_keeps_the_lan_closed() {
    let rig = rig(|deps, path| {
        std::fs::write(path.join("blocked"), b"").unwrap();
        deps.lan_key_path = path.join("blocked/lan-key.json");
    });
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(!snapshot.lan.on);
    assert!(!snapshot.lan.wanted);
    assert_eq!(snapshot.lan.key, None);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::KeyNotSaved));
    assert!(!lets_in(&rig.cell, "sk-0000"));
    assert_eq!(rig.endpoint.did(), [Did::Open(4010), Did::Serve(4010)]);
    assert!(!config_path(&rig.temp).exists(), "the switch was written");
}

#[test]
fn a_port_that_cannot_be_opened_leaves_the_key_saved_and_the_cell_empty() {
    let endpoint = Arc::new(FakeEndpoint::default());
    endpoint.block_lan(4010, PortProblem::InUse);
    let rig = rig_with(endpoint, tempfile::tempdir().unwrap(), |_, _| {});
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(!snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::Port(PortProblem::InUse)));
    let key = key_of(&snapshot);
    assert_eq!(saved_key(&key_file(&rig)), key);
    assert!(!lets_in(&rig.cell, &key));
    assert!(!config_path(&rig.temp).exists(), "the switch was written");
    assert_eq!(rig.endpoint.did(), [Did::Open(4010), Did::Serve(4010), Did::OpenLan(4010)]);

    rig.endpoint.free_lan(4010);
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, None);
    assert_eq!(key_of(&snapshot), key);
    assert!(lets_in(&rig.cell, &key));
    assert!(saved_config(&rig.temp).lan);
}

#[test]
fn at_the_start_with_the_lan_on_it_makes_the_key_and_opens_it() {
    let endpoint = Arc::new(FakeEndpoint::default());
    let rig = rig_with(endpoint, tempfile::tempdir().unwrap(), |deps, _| {
        let config = deps.config.as_mut().unwrap();
        config.lan = true;
        config.save_to(&deps.config_path).unwrap();
    });
    let snapshot = rig.h.latest();
    assert!(snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, None);
    let key = key_of(&snapshot);
    assert_eq!(saved_key(&key_file(&rig)), key);
    assert!(lets_in(&rig.cell, &key));
    assert!(saved_config(&rig.temp).lan);
    assert_eq!(rig.endpoint.did(), [Did::Open(4010), Did::Serve(4010), Did::OpenLan(4010)]);
}

#[test]
fn at_the_start_a_key_that_cannot_be_saved_leaves_loopback_and_the_switch() {
    let rig = rig(|deps, path| {
        let config = deps.config.as_mut().unwrap();
        config.lan = true;
        config.save_to(&deps.config_path).unwrap();
        std::fs::write(path.join("blocked"), b"").unwrap();
        deps.lan_key_path = path.join("blocked/lan-key.json");
    });
    let snapshot = rig.h.latest();
    assert_eq!(snapshot.endpoint, listening(4010));
    assert!(!snapshot.lan.on);
    assert!(snapshot.lan.wanted);
    assert_eq!(snapshot.lan.key, None);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::KeyNotSaved));
    assert!(saved_config(&rig.temp).lan);
    assert_eq!(rig.endpoint.did(), [Did::Open(4010), Did::Serve(4010)]);
}

#[test]
fn at_the_start_a_port_that_cannot_open_leaves_loopback_and_the_switch() {
    let endpoint = Arc::new(FakeEndpoint::default());
    endpoint.block_lan(4010, PortProblem::NotAllowed);
    let rig = rig_with(endpoint, tempfile::tempdir().unwrap(), |deps, _| {
        let config = deps.config.as_mut().unwrap();
        config.lan = true;
        config.save_to(&deps.config_path).unwrap();
    });
    let snapshot = rig.h.latest();
    assert_eq!(snapshot.endpoint, listening(4010));
    assert!(!snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::Port(PortProblem::NotAllowed)));
    let key = key_of(&snapshot);
    assert_eq!(saved_key(&key_file(&rig)), key);
    assert!(!lets_in(&rig.cell, &key));
    assert!(saved_config(&rig.temp).lan);
    assert_eq!(rig.endpoint.did(), [Did::Open(4010), Did::Serve(4010), Did::OpenLan(4010)]);
}

#[test]
fn at_the_start_a_closed_lan_opens_when_tried_again() {
    let endpoint = Arc::new(FakeEndpoint::default());
    endpoint.block_lan(4010, PortProblem::InUse);
    let rig = rig_with(endpoint, tempfile::tempdir().unwrap(), |deps, _| {
        let config = deps.config.as_mut().unwrap();
        config.lan = true;
        config.save_to(&deps.config_path).unwrap();
    });
    let snapshot = rig.h.latest();
    assert!(!snapshot.lan.on);
    assert!(snapshot.lan.wanted);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::Port(PortProblem::InUse)));

    rig.endpoint.free_lan(4010);
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(snapshot.lan.on);
    assert!(snapshot.lan.wanted);
    assert_eq!(snapshot.lan.problem, None);
}

#[test]
fn turning_the_lan_off_keeps_the_key_and_closes_it() {
    let rig = rig(|_, _| {});
    let first = rig.h.ask(Command::SetLan(true));
    let key = key_of(&first);
    let snapshot = rig.h.ask(Command::SetLan(false));
    assert!(!snapshot.lan.on);
    assert!(!snapshot.lan.wanted);
    assert_eq!(key_of(&snapshot), key);
    assert_eq!(saved_key(&key_file(&rig)), key);
    assert!(!lets_in(&rig.cell, &key));
    assert!(!saved_config(&rig.temp).lan);
    assert!(rig.endpoint.did().contains(&Did::CloseLan));
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(snapshot.lan.on);
    assert_eq!(key_of(&snapshot), key);
    assert!(lets_in(&rig.cell, &key));
}

#[test]
fn the_key_stays_the_same_after_a_new_start() {
    let rig = rig(|_, _| {});
    let key = key_of(&rig.h.ask(Command::SetLan(true)));
    let config = saved_config(&rig.temp);
    let temp = rig.temp;
    drop(rig.h);
    let rig = rig_with(Arc::new(FakeEndpoint::default()), temp, |deps, _| {
        deps.config = Some(config);
    });
    let snapshot = rig.h.latest();
    assert!(snapshot.lan.on);
    assert_eq!(key_of(&snapshot), key);
    assert_eq!(saved_key(&key_file(&rig)), key);
    assert!(lets_in(&rig.cell, &key));
}

#[test]
fn a_new_key_replaces_it_and_the_file() {
    let rig = rig(|_, _| {});
    let first = rig.h.ask(Command::SetLan(true));
    let old = key_of(&first);
    let snapshot = rig.h.ask(Command::NewLanKey);
    let new = key_of(&snapshot);
    assert_ne!(new, old);
    assert!(LanKey::parse(&new).is_some());
    assert!(snapshot.lan.on);
    assert_eq!(saved_key(&key_file(&rig)), new);
    assert!(!lets_in(&rig.cell, &old));
    assert!(lets_in(&rig.cell, &new));

    let snapshot = rig.h.ask(Command::SetLan(false));
    assert!(!snapshot.lan.on);
    let snapshot = rig.h.ask(Command::NewLanKey);
    let newest = key_of(&snapshot);
    assert_ne!(newest, new);
    assert!(!snapshot.lan.on);
    assert_eq!(saved_key(&key_file(&rig)), newest);
    assert!(!lets_in(&rig.cell, &newest));
}

#[test]
fn a_port_change_with_the_lan_on_opens_it_at_the_new_one() {
    let rig = rig(|_, _| {});
    let first = rig.h.ask(Command::SetLan(true));
    let key = key_of(&first);
    let settings = Settings { port: 5000, ..first.settings.clone() };
    let snapshot = rig.h.ask(Command::SaveSettings(settings));
    assert_eq!(snapshot.endpoint, listening(5000));
    assert!(snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, None);
    assert_eq!(key_of(&snapshot), key);
    assert!(lets_in(&rig.cell, &key));
    assert_eq!(saved_config(&rig.temp).port, 5000);
    let did = rig.endpoint.did();
    assert_eq!(
        did,
        [
            Did::Open(4010),
            Did::Serve(4010),
            Did::OpenLan(4010),
            Did::Open(5000),
            Did::Serve(5000),
            Did::OpenLan(5000),
        ]
    );
}

#[test]
fn a_port_change_whose_lan_cannot_open_still_serves_loopback_and_says_why() {
    let rig = rig(|_, _| {});
    let first = rig.h.ask(Command::SetLan(true));
    let key = key_of(&first);
    rig.endpoint.block_lan(5000, PortProblem::InUse);
    let settings = Settings { port: 5000, ..first.settings.clone() };
    let snapshot = rig.h.ask(Command::SaveSettings(settings));
    assert_eq!(snapshot.endpoint, listening(5000));
    assert!(!snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::Port(PortProblem::InUse)));
    assert_eq!(snapshot.settings.port, 5000);
    assert!(!lets_in(&rig.cell, &key));
    assert!(saved_config(&rig.temp).lan);
}

#[test]
fn nothing_happens_during_first_run() {
    let rig = rig(|deps, _| {
        deps.config = None;
        deps.defaults.lan = true;
    });
    assert!(rig.h.latest().first_run);
    assert_eq!(rig.h.latest().lan, lan_off());
    assert!(!key_file(&rig).exists());
    for command in [Command::SetLan(true), Command::SetLan(false), Command::NewLanKey] {
        let snapshot = rig.h.ask(command);
        assert_eq!(snapshot.lan, lan_off());
    }
    assert!(!key_file(&rig).exists());
    assert!(!config_path(&rig.temp).exists());
    assert_eq!(rig.endpoint.did(), [Did::Open(4010), Did::Serve(4010)]);
}

#[test]
fn ask_returns_the_snapshot_once_the_command_is_dealt_with() {
    let rig = rig(|_, _| {});
    let snapshot = rig.h.ask(Command::JoinNetwork {
        name: Hidden::new(""),
        text: Hidden::new("not a code"),
    });
    assert!(matches!(snapshot.network.join_error, Some(JoinError::Code(_))));

    let last = rig.h.latest();
    rig.h.send(Command::Shutdown);
    let after = rig.h.ask(Command::SetSharing(false));
    assert_eq!(*after, *last);
}

#[test]
fn the_key_is_in_no_debug_of_a_snapshot_or_a_command() {
    let rig = rig(|_, _| {});
    let snapshot = rig.h.ask(Command::SetLan(true));
    let key = key_of(&snapshot);
    assert!(!format!("{snapshot:?}").contains(&key));
    let commands = [
        Command::AddEngine { address: Hidden::new("nas:80"), key: Hidden::new(key.as_str()) },
        Command::SetEngineKey { id: EngineId(1), key: Hidden::new(key.as_str()) },
        Command::JoinNetwork {
            name: Hidden::new(key.as_str()),
            text: Hidden::new(key.as_str()),
        },
        Command::CreateNetwork { name: Hidden::new(key.as_str()) },
        Command::SetLan(true),
        Command::NewLanKey,
        Command::FinishUp,
    ];
    for command in commands {
        let printed = format!("{command:?}");
        assert!(!printed.contains(&key), "{printed}");
    }
}

#[test]
fn a_failed_restore_of_the_narrow_listener_is_reported_and_tried_again() {
    let rig = rig(|_, _| {});
    let first = rig.h.ask(Command::SetLan(true));
    assert!(first.lan.on);
    rig.endpoint.block_loopback(PortProblem::InUse);
    let snapshot = rig.h.ask(Command::SetLan(false));
    assert!(!snapshot.lan.on);
    assert_eq!(
        snapshot.endpoint,
        EndpointState::Unavailable { port: 4010, reason: PortProblem::InUse }
    );
    assert!(rig.endpoint.did().contains(&Did::CloseLan));
    rig.endpoint.free_loopback();
    let snapshot = rig.h.ask(Command::SaveSettings(snapshot.settings.clone()));
    assert_eq!(snapshot.endpoint, listening(4010));
    assert_eq!(rig.endpoint.did().last(), Some(&Did::Serve(4010)));
}

#[test]
fn a_failed_open_lan_that_loses_loopback_is_unavailable_on_that_port() {
    let rig = rig(|_, _| {});
    rig.endpoint.block_lan(4010, PortProblem::InUse);
    rig.endpoint.block_loopback(PortProblem::NotAllowed);
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(!snapshot.lan.on);
    assert_eq!(snapshot.lan.problem, Some(LanProblem::Port(PortProblem::InUse)));
    assert_eq!(
        snapshot.endpoint,
        EndpointState::Unavailable { port: 4010, reason: PortProblem::NotAllowed }
    );
    rig.endpoint.free_loopback();
    rig.endpoint.free_lan(4010);
    let snapshot = rig.h.ask(Command::SaveSettings(snapshot.settings.clone()));
    assert_eq!(snapshot.endpoint, listening(4010));
}

#[test]
fn lan_on_closes_again_when_the_config_cannot_be_saved() {
    let rig = rig(|_, _| {});
    std::fs::create_dir(config_path(&rig.temp)).unwrap();
    let snapshot = rig.h.ask(Command::SetLan(true));
    assert!(!snapshot.lan.on);
    assert!(!snapshot.lan.wanted);
    assert!(
        snapshot
            .notices
            .iter()
            .any(|notice| matches!(notice, crate::core::state::Notice::SettingsNotSaved { .. })),
        "{:?}",
        snapshot.notices
    );
    assert!(rig.endpoint.did().contains(&Did::CloseLan), "{:?}", rig.endpoint.did());
}

#[test]
fn lan_off_closes_even_when_the_config_cannot_be_saved() {
    let rig = rig(|deps, _| {
        let config = deps.config.as_mut().unwrap();
        config.lan = true;
        config.save_to(&deps.config_path).unwrap();
    });
    assert!(rig.h.latest().lan.on);
    let path = config_path(&rig.temp);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let snapshot = rig.h.ask(Command::SetLan(false));
    assert!(!snapshot.lan.on);
    assert!(!snapshot.lan.wanted);
    assert!(rig.endpoint.did().contains(&Did::CloseLan), "{:?}", rig.endpoint.did());
}

#[test]
fn finishing_up_sets_leaving_and_closes_the_gate() {
    let rig = rig(|_, _| {});
    let pass = rig.gate.enter().expect("the gate is open");
    assert_eq!(rig.gate.in_progress(), 1);
    rig.h.ask(Command::FinishUp);
    assert!(rig.own.is_leaving());
    assert!(rig.gate.enter().is_none());
    assert_eq!(rig.gate.in_progress(), 1);
    drop(pass);
    assert_eq!(rig.gate.in_progress(), 0);
    assert!(rig.gate.enter().is_none());
}
