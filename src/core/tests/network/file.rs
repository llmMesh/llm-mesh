//! The file with the networks, also where another copy of the app has them.

use super::*;

#[test]
fn a_copy_without_the_networks_changes_none() {
    let (a, b) = (network("A"), network("B"));
    let rig = rig_in(&[&a, &b]);
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    let (before, asked) = (rig.view(), rig.node.asked());
    let bytes = std::fs::read(networks_path(&rig.temp)).unwrap();
    let mut last_error = before.join_error.clone();
    for (command, changes_networks) in [
        (create("C"), true),
        (join("C", InviteCode::generate().to_string()), true),
        (join("", b.code.to_string()), true),
        (Command::LeaveNetwork { id: id(&a) }, true),
        (Command::ChooseNetwork { id: id(&b) }, false),
        (Command::SaveSettings(Settings { port_mapping: false, ..settings_in(&rig) }), false),
    ] {
        rig.send(command);
        let view = rig.view();
        assert_eq!(
            crate::core::state::NetworkView { join_error: before.join_error.clone(), ..view.clone() },
            before
        );
        if changes_networks {
            last_error = Some(JoinError::InUse);
        }
        assert_eq!(view.join_error, last_error);
    }
    assert_eq!(rig.node.asked(), asked);
    assert!(std::fs::read(networks_path(&rig.temp)).unwrap() == bytes);

    // The other copy has changed them since.
    let c = network("C");
    write(&networks_path(&rig.temp), &[&b, &c]);
    rig.send(Command::ShowInvitation { id: id(&a) });
    rig.send(Command::RetryNetwork);
    let view = rig.view();
    let ids: Vec<_> = view.networks.iter().map(|one| one.id).collect();
    assert_eq!((ids, view.chosen), (vec![id(&b), id(&c)], Some(id(&b))));
    assert_eq!((view.node, view.invitation), (NodeState::Starting, None));
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&b), id(&c)], false)));
    rig.start();
    rig.send(create("D"));
    assert_eq!(rig.file().networks.len(), 3);
    assert_eq!(rig.notices(), []);
}

#[test]
fn two_copies_never_wipe_each_others_networks() {
    // Both begin without a network. The other one is faster.
    let rig = rig(|_, _| {});
    rig.view();
    let theirs = network("Theirs");
    write(&networks_path(&rig.temp), &[&theirs]);
    rig.send(create("Ours"));
    assert_eq!(rig.notices(), rig.not_saved());
    assert_eq!(rig.view().networks[0].name, "Ours", "it works here all the same");
    assert_eq!(rig.node.asked().len(), 1);
    rig.send(create("Ours too"));
    assert_eq!(rig.notices(), rig.not_saved());
    assert_eq!(listed_in(&rig.file()), [("Theirs", id(&theirs))]);

    // The other one has the node too. A retry takes in its networks and loses none of these.
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    let before = rig.view();
    let [ours, ours_too] = [before.networks[0].id, before.networks[1].id];
    rig.send(Command::RetryNetwork);
    let view = rig.view();
    let ids: Vec<_> = view.networks.iter().map(|one| one.id).collect();
    assert_eq!(ids, [id(&theirs), ours, ours_too]);
    assert_eq!(view.chosen, Some(ours_too), "still the one that is looked at");
    assert!(view.invitation.is_some() && view.invitation == before.invitation);
    assert_eq!(rig.last_asked(), Some(Asked::Run(ids.clone(), true)));
    assert_eq!(rig.notices(), rig.not_saved(), "they are not in the file yet");
    assert_eq!(listed_in(&rig.file()), [("Theirs", id(&theirs))]);

    // It still has the node, joins another network and leaves the first one.
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    let new = network("New");
    write(&networks_path(&rig.temp), &[&new]);
    rig.send(Command::RetryNetwork);
    let ids: Vec<_> = rig.view().networks.iter().map(|one| one.id).collect();
    assert_eq!(ids, [id(&new), ours, ours_too], "what was only in the file goes with it");
    assert_eq!(rig.notices(), rig.not_saved());

    // It has ended. Now this one has the node, and saves what it owes.
    rig.start();
    assert_eq!(rig.notices(), []);
    let file = rig.file();
    assert_eq!(listed_in(&file), [("New", id(&new)), ("Ours", ours), ("Ours too", ours_too)]);
    assert_eq!(file.chosen, Some(ours_too));
    // Saved once, they are known from the file like the others, and go if they are left there.
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    write(&networks_path(&rig.temp), &[&new]);
    rig.send(Command::RetryNetwork);
    let view = rig.view();
    let ids: Vec<_> = view.networks.iter().map(|one| one.id).collect();
    assert_eq!((ids, view.chosen, view.invitation), (vec![id(&new)], Some(id(&new)), None));
    assert_eq!(rig.notices(), []);
}

#[test]
fn a_copy_that_gets_the_node_saves_what_was_refused() {
    // Both begin without a network. The other one makes one and closes.
    let rig = rig(|_, _| {});
    rig.view();
    let theirs = network("Theirs");
    write(&networks_path(&rig.temp), &[&theirs]);
    rig.send(create("Ours"));
    assert_eq!(rig.notices(), rig.not_saved());
    let before = rig.view();
    let ours = before.networks[0].id;
    rig.start();
    let view = rig.view();
    let ids: Vec<_> = view.networks.iter().map(|one| one.id).collect();
    assert_eq!((ids, view.chosen), (vec![id(&theirs), ours], Some(ours)));
    assert!(view.invitation.is_some() && view.invitation == before.invitation);
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&theirs), ours], true)));
    assert_eq!(rig.notices(), []);
    let file = rig.file();
    assert_eq!(listed_in(&file), [("Theirs", id(&theirs)), ("Ours", ours)]);
    assert_eq!(file.chosen, Some(ours));
}

#[test]
fn a_network_that_was_left_does_not_come_back_with_the_node() {
    let (a, b, c) = (network("A"), network("B"), network("C"));
    let rig = rig_in(&[&a, &b]);
    // The other copy has added one, so that nothing is saved here.
    write(&networks_path(&rig.temp), &[&a, &b, &c]);
    rig.send(Command::LeaveNetwork { id: id(&a) });
    assert_eq!(rig.notices(), rig.not_saved());
    rig.start(); // anew, as for another router setting
    let ids: Vec<_> = rig.view().networks.iter().map(|one| one.id).collect();
    assert_eq!(ids, [id(&b), id(&c)]);
    assert_eq!(rig.last_asked(), Some(Asked::Run(ids, true)));
    assert_eq!(rig.notices(), []);
    assert_eq!(listed_in(&rig.file()), [("B", id(&b)), ("C", id(&c))]);

    // Nor does the last one, if the node has just started when it is left.
    write(&networks_path(&rig.temp), &[&b, &c, &a]);
    rig.send(Command::LeaveNetwork { id: id(&b) });
    rig.send(Command::LeaveNetwork { id: id(&c) });
    rig.start();
    assert_eq!(rig.view().networks, []);
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![], true)));
}

#[test]
fn a_network_joined_again_is_kept_by_a_retry() {
    let (a, b, c) = (network("A"), network("B"), network("C"));
    let rig = rig_in(&[&a, &b]);
    rig.send(Command::LeaveNetwork { id: id(&b) });
    assert_eq!(rig.notices(), []);
    write(&networks_path(&rig.temp), &[&a, &c]);
    rig.send(join("B", b.code.to_string()));
    assert_eq!(rig.notices(), rig.not_saved());
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    rig.send(Command::RetryNetwork);
    let ids: Vec<_> = rig.view().networks.iter().map(|one| one.id).collect();
    assert_eq!(ids, [id(&a), id(&c), id(&b)]);
    assert_eq!(rig.notices(), rig.not_saved());
    rig.start();
    assert_eq!(rig.notices(), []);
    assert_eq!(rig.file().networks.len(), 3);
}

/// That the file still had it after it was left says nothing about what is joined later.
#[test]
fn a_network_left_and_joined_again_is_kept_when_the_node_starts() {
    let (a, b, c) = (network("A"), network("B"), network("C"));
    let rig = rig_in(&[&a, &b]);
    write(&networks_path(&rig.temp), &[&a, &b, &c]);
    rig.send(Command::LeaveNetwork { id: id(&b) });
    assert_eq!(rig.notices(), rig.not_saved());
    rig.start(); // reads the file, which has it, and saves
    assert_eq!(rig.notices(), []);
    assert_eq!(rig.file().networks.len(), 2);

    write(&networks_path(&rig.temp), &[&a]);
    rig.send(join("B", b.code.to_string()));
    assert_eq!(rig.notices(), rig.not_saved());
    rig.start();
    let ids: Vec<_> = rig.view().networks.iter().map(|one| one.id).collect();
    assert_eq!(ids, [id(&a), id(&b)]);
    assert_eq!(rig.notices(), []);
    assert_eq!(listed_in(&rig.file()), [("A", id(&a)), ("B", id(&b))]);
}

/// Nor does it matter that the file had it before another copy left it.
#[test]
fn a_network_left_by_another_copy_can_be_joined_here_again() {
    let (a, b, c) = (network("A"), network("B"), network("C"));
    let rig = rig_in(&[&a, &b]);
    let path = networks_path(&rig.temp);
    let retry = || {
        (rig.news)(NodeNews::Failed(NodeProblem::InUse));
        rig.send(Command::RetryNetwork);
        rig.view().networks.iter().map(|one| one.id).collect::<Vec<_>>()
    };
    write(&path, &[&a]);
    assert_eq!(retry(), [id(&a)]);
    write(&path, &[&a, &c]);
    rig.send(join("B", b.code.to_string()));
    assert_eq!(rig.notices(), rig.not_saved());
    assert_eq!(retry(), [id(&a), id(&c), id(&b)]);
}

/// Once the file was without it, a network that was left here is the other copy's to join.
#[test]
fn what_another_copy_joins_later_is_not_taken_out_of_the_file() {
    let (a, b, c) = (network("A"), network("B"), network("C"));
    let rig = rig_in(&[&a, &b]);
    let path = networks_path(&rig.temp);
    let retry = || {
        (rig.news)(NodeNews::Failed(NodeProblem::InUse));
        rig.send(Command::RetryNetwork);
        rig.view().networks.iter().map(|one| one.id).collect::<Vec<_>>()
    };
    write(&path, &[&a, &b, &c]);
    rig.send(Command::LeaveNetwork { id: id(&b) });
    assert_eq!(rig.notices(), rig.not_saved());
    write(&path, &[&a, &c]);
    assert_eq!(retry(), [id(&a), id(&c)]);
    assert_eq!(rig.notices(), []);
    write(&path, &[&a, &c, &b]);
    assert_eq!(retry(), [id(&a), id(&c), id(&b)]);
    rig.start();
    assert_eq!(rig.notices(), []);
    assert_eq!(rig.file().networks.len(), 3);
}

#[test]
fn a_retry_without_a_usable_file_keeps_the_networks() {
    let (a, b) = (network("A"), network("B"));
    for content in [None, Some("{ not json")] {
        let rig = rig_in(&[&a, &b]);
        let path = networks_path(&rig.temp);
        rig.send(Command::ChooseNetwork { id: id(&b) });
        rig.send(Command::ShowInvitation { id: id(&a) });
        (rig.news)(NodeNews::Failed(NodeProblem::InUse));
        let before = rig.view();
        match content {
            None => std::fs::remove_file(&path).unwrap(),
            Some(content) => std::fs::write(&path, content).unwrap(),
        }
        rig.send(Command::RetryNetwork);
        let view = rig.view();
        assert_eq!(view, NetworkView { node: NodeState::Starting, ..before });
        assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&a), id(&b)], true)));
        let set_aside = content.map(|_| {
            Notice::NetworksSetAside { path: rig.temp.path().join("networks.json.bad") }
        });
        let set_aside = Vec::from_iter(set_aside);
        assert_eq!(rig.notices(), [rig.not_saved(), set_aside.clone()].concat());

        // The other copy still has the node, and writes a new file. That these are not in it does
        // not say that they were left.
        (rig.news)(NodeNews::Failed(NodeProblem::InUse));
        let c = network("C");
        write(&path, &[&c]);
        rig.send(Command::RetryNetwork);
        let ids: Vec<_> = rig.view().networks.iter().map(|one| one.id).collect();
        assert_eq!(ids, [id(&c), id(&a), id(&b)]);
        assert_eq!(rig.notices(), [rig.not_saved(), set_aside.clone()].concat());
        rig.start();
        assert_eq!(rig.notices(), set_aside);
        let file = rig.file();
        assert_eq!(listed_in(&file), [("C", id(&c)), ("A", id(&a)), ("B", id(&b))]);
        assert_eq!(file.chosen, Some(id(&b)));
    }
}

#[test]
fn a_file_that_is_gone_is_written_again_with_all_networks() {
    let (a, b) = (network("A"), network("B"));
    let rig = rig_in(&[&a, &b]);
    rig.view();
    std::fs::remove_file(networks_path(&rig.temp)).unwrap();
    rig.send(create("C"));
    assert_eq!(rig.notices(), []);
    let file = rig.file();
    let names: Vec<_> = listed_in(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["A", "B", "C"]);
}

#[test]
fn a_file_that_cannot_be_written_is_noticed_and_the_network_works() {
    let rig = rig(|deps, temp| {
        // A file where the folder should be makes every save fail.
        std::fs::write(temp.join("blocked"), b"").unwrap();
        deps.networks_path = temp.join("blocked/networks.json");
    });
    let blocked = rig.temp.path().join("blocked");
    assert_eq!(rig.notices(), []);
    rig.send(create("A"));
    let path = blocked.join("networks.json");
    assert_eq!(rig.notices(), [Notice::NetworksNotSaved { path: path.clone() }]);
    let view = rig.view();
    assert!(view.invitation.is_some());
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![view.networks[0].id], true)));

    std::fs::remove_file(&blocked).unwrap();
    rig.send(create("B"));
    assert_eq!(rig.notices(), []);
    assert_eq!(saved_networks(&path).networks.len(), 2);
}

#[test]
fn an_unusable_file_is_set_aside_with_a_notice() {
    let rig = rig(|deps, _| std::fs::write(&deps.networks_path, "{ not json").unwrap());
    let path = rig.temp.path().join("networks.json.bad");
    let set_aside = [Notice::NetworksSetAside { path: path.clone() }];
    assert_eq!(rig.h.latest().notices, set_aside);
    rig.send(create("A"));
    assert_eq!(rig.notices(), set_aside);
    assert_eq!(rig.file().networks.len(), 1);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{ not json");
}

#[cfg(windows)]
#[test]
fn an_unusable_file_that_cannot_be_moved_is_never_written_over() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let mut held = None;
    let rig = rig(|deps, _| {
        std::fs::write(&deps.networks_path, "{ not json").unwrap();
        let mut options = std::fs::File::options();
        held = Some(options.read(true).share_mode(FILE_SHARE_READ).open(&deps.networks_path));
    });
    let path = networks_path(&rig.temp);
    let set_aside = Notice::NetworksSetAside { path: path.clone() };
    assert_eq!(rig.notices(), std::slice::from_ref(&set_aside));
    drop(held);
    for name in ["A", "B"] {
        rig.send(create(name));
        assert_eq!(rig.notices(), [rig.not_saved(), vec![set_aside.clone()]].concat());
    }
    assert_eq!(rig.view().networks.len(), 2);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{ not json");
}
