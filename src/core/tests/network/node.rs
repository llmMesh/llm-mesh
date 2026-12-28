//! The node: at launch, by what it says, and at the end.

use std::sync::mpsc;

use super::*;

#[test]
fn the_networks_of_the_file_are_run_at_launch() {
    let (a, b) = (network("A"), network("B"));
    let mut rig = rig(|deps, _| {
        NetworksFile { chosen: None, networks: vec![a.clone(), b.clone()] }
            .save_to(&deps.networks_path)
            .unwrap();
        deps.config.as_mut().unwrap().port_mapping = false;
    });
    // Already in the first snapshot, so that no page without networks flashes up.
    assert_eq!(rig.h.latest().network.networks.len(), 2);
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&a), id(&b)], false)));
    assert_eq!(rig.node.asked().len(), 1);
    let view = rig.view();
    assert_eq!((view.chosen, view.node), (Some(id(&a)), NodeState::Starting));
    // Never as if there were no node to come, also not in the first snapshot.
    let mut seen = 0;
    while let Ok(snapshot) = rig.updates.try_recv() {
        assert_eq!(snapshot.network.node, NodeState::Starting);
        seen += 1;
    }
    assert!(seen > 0);
}

#[test]
fn without_networks_the_node_is_never_asked_for() {
    let rig = rig(|_, _| {});
    let name = "Bea".to_string();
    let settings = Settings { display_name: name, port_mapping: false, ..settings_in(&rig) };
    rig.send(Command::SaveSettings(settings));
    rig.send(Command::RetryNetwork);
    rig.send(Command::SetSharing(false));
    assert_eq!(rig.view().node, NodeState::Off);
    assert_eq!(rig.node.asked(), []);
    assert!(!networks_path(&rig.temp).exists());
}

/// Something of the last network may still be there. Nobody knows of a network if there is no file, or
/// one that is of no use.
#[test]
fn a_file_without_networks_is_an_order_to_be_in_none() {
    let empty = |deps: &mut CoreDeps| write(&deps.networks_path, &[]);
    let with_empty = rig(|deps, _| empty(deps));
    assert_eq!(with_empty.view().node, NodeState::Off);
    let port_mapping = settings_in(&with_empty).port_mapping;
    assert_eq!(with_empty.node.asked(), [Asked::Run(Vec::new(), port_mapping)]);
    let of_no_use = rig(|deps, _| std::fs::write(&deps.networks_path, "{ not json").unwrap());
    assert_eq!(of_no_use.view().node, NodeState::Off);
    assert_eq!(of_no_use.node.asked(), []);
}

#[test]
fn during_first_run_nothing_runs() {
    let a = network("A");
    let rig = rig(|deps, _| {
        write(&deps.networks_path, &[&a]);
        deps.config = None;
    });
    for command in [
        create("B"),
        join("", network("C").code.to_string()),
        Command::LeaveNetwork { id: id(&a) },
        Command::RetryNetwork,
    ] {
        rig.send(command);
    }
    let settings = Settings { port_mapping: false, ..settings_in(&rig) };
    rig.send(Command::SaveSettings(settings));
    let view = rig.view();
    assert_eq!((view.networks.len(), view.node), (1, NodeState::Off));
    assert_eq!(rig.node.asked(), []);
    rig.send(Command::CompleteFirstRun { display_name: "Ada".into() });
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&a)], false)));
}

// The node.

#[test]
fn the_state_of_the_node_is_what_it_says() {
    let (a, b) = (network("A"), network("B"));
    let rig = rig(|deps, _| write(&deps.networks_path, &[&a, &b]));
    let state = |rig: &Rig| rig.view().node;
    assert_eq!(state(&rig), NodeState::Starting);
    rig.start();
    assert_eq!(state(&rig), NodeState::Looking);
    rig.tell_status(status(Phase::Starting, vec![]));
    assert_eq!(state(&rig), NodeState::Looking);
    let not_yet = |network: &Saved| NetworkStatus { looked_up: None, ..listing(network, &[]) };
    rig.list(vec![not_yet(&a), not_yet(&b)]);
    assert_eq!(state(&rig), NodeState::Looking);
    // It depends on the network that is shown.
    rig.list(vec![not_yet(&a), listing(&b, &[])]);
    assert_eq!(state(&rig), NodeState::Looking);
    rig.send(Command::ChooseNetwork { id: id(&b) });
    assert_eq!(state(&rig), NodeState::Online);
    rig.tell_status(status(Phase::NoConnection, vec![listing(&a, &[]), listing(&b, &[])]));
    assert_eq!(state(&rig), NodeState::NoInternet);
    for problem in
        [NodeProblem::InUse, NodeProblem::Identity, NodeProblem::Start, NodeProblem::Ended]
    {
        rig.start();
        (rig.news)(NodeNews::Failed(problem));
        assert_eq!(state(&rig), NodeState::Failed(problem));
    }
}

#[test]
fn another_router_setting_starts_the_node_anew() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.send(Command::SaveSettings(Settings { port_mapping: false, ..settings_in(&rig) }));
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&a)], false)));
    assert!(!rig.h.latest().settings.port_mapping);
    assert!(!saved_config(&rig.temp).port_mapping);
    (rig.news)(NodeNews::Stopped);
    assert_eq!(rig.view().node, NodeState::Starting);
    rig.start();
    assert_eq!(rig.view().node, NodeState::Looking);
    let asked = rig.node.asked().len();
    rig.send(Command::SaveSettings(Settings { port: 5000, ..settings_in(&rig) }));
    rig.view();
    assert_eq!(rig.node.asked().len(), asked, "nothing about the node has changed");
}

#[test]
fn without_a_network_the_node_is_off_whatever_it_said_last() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.send(Command::LeaveNetwork { id: id(&a) });
    let late = status(Phase::Online, vec![listing(&a, &[verified(1)])]);
    for news in [
        NodeNews::Status(Arc::new(late)),
        NodeNews::Failed(NodeProblem::Ended),
        NodeNews::Stopped,
        NodeNews::Failed(NodeProblem::InUse),
    ] {
        (rig.news)(news);
        let view = rig.view();
        assert_eq!((view.node, view.machines.len()), (NodeState::Off, 0));
        assert_eq!(rig.members.get(), []);
    }
    // And none of it keeps the next network from being made.
    rig.send(create("B"));
    let view = rig.view();
    assert_eq!((view.networks.len(), view.node), (1, NodeState::Starting));
}

#[test]
fn a_retry_runs_a_node_that_has_failed() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.view();
    let asked = rig.node.asked().len();
    rig.send(Command::RetryNetwork);
    rig.view();
    assert_eq!(rig.node.asked().len(), asked, "it runs");
    for problem in [NodeProblem::Ended, NodeProblem::Start, NodeProblem::Identity] {
        (rig.news)(NodeNews::Failed(problem));
        let asked = rig.node.asked().len();
        rig.send(Command::RetryNetwork);
        assert_eq!(rig.view().node, NodeState::Starting);
        assert_eq!(rig.node.asked()[asked..], [Asked::Run(vec![id(&a)], true)]);
    }
}

// The end.

#[test]
fn quitting_does_not_wait_forever_for_the_node() {
    let a = network("A");
    let rig = rig(|deps, _| {
        write(&deps.networks_path, &[&a]);
        deps.shutdown_timeout = Duration::from_millis(50);
    });
    rig.view();
    let node = rig.node.clone();
    let gate = node.stop_gate.lock().unwrap();
    let (done, returned) = mpsc::channel();
    let h = rig.h;
    std::thread::spawn(move || {
        h.shutdown();
        let _ = done.send(());
    });
    returned.recv_timeout(PATIENCE).expect("shutdown returns");
    drop(gate);
}
