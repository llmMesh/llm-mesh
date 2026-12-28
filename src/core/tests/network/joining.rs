//! Creating, joining, choosing and leaving networks.

use super::*;

#[test]
fn a_created_network_is_run_saved_chosen_and_its_invitation_open() {
    let old = network("Old");
    let mut rig = rig_in(&[&old]);
    rig.send(create("  Friends "));
    let view = rig.view();
    let new = view.networks[1].clone();
    assert_eq!((view.networks.len(), new.name.as_str()), (2, "Friends"));
    assert_eq!((view.chosen, view.join_error), (Some(new.id), None));
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&old), new.id], true)));
    let file = rig.file();
    assert_eq!(listed_in(&file), [("Old", id(&old)), ("Friends", new.id)]);
    assert_eq!(file.chosen, Some(new.id));

    let invitation = view.invitation.expect("it is open");
    let code = file.networks[1].code.to_string();
    assert_eq!((invitation.id, invitation.name.as_str()), (new.id, "Friends"));
    assert!(invitation.code.reveal() == code);
    assert!(invitation.text.reveal() == format!("Friends: {code}"));

    rig.send(Command::CloseInvitation);
    assert_eq!(rig.view().invitation, None);
    rig.send(Command::ShowInvitation { id: id(&old) });
    let invitation = rig.view().invitation.expect("it is open");
    assert!(invitation.code.reveal() == old.code.to_string());
    rig.send(Command::CloseInvitation);
    rig.view();

    // Of all that was said, only what is to be shown holds a code.
    let mut seen = 0;
    while let Ok(snapshot) = rig.updates.try_recv() {
        let printed = format!("{snapshot:?} {snapshot:#?}");
        for network in [&old, &file.networks[1]] {
            assert_no_code(&printed, &network.code.to_string());
        }
        seen += 1;
    }
    assert!(seen > 4, "{seen}");
}

#[test]
fn commands_and_errors_print_no_code() {
    let code = InviteCode::generate().to_string();
    let rig = rig(|_, _| {});
    for command in [
        create(&code),
        join(&code, "Friends"),
        join("", format!("Friends: {code}!")),
        join("", format!("{code}{code}")),
        join(&code, format!("Friends: {code}")),
    ] {
        assert_no_code(&format!("{command:?} {command:#?}"), &code);
        rig.send(command);
        let view = rig.view();
        assert!(view.join_error.is_some() && view.networks.is_empty());
        assert_no_code(&format!("{view:?}"), &code);
    }
}

#[test]
fn a_name_that_will_not_do_creates_nothing() {
    let rig = rig(|_, _| {});
    rig.send(create(" "));
    let view = rig.view();
    assert_eq!(view.join_error, Some(JoinError::Name("There is no name")));
    assert_eq!((view.networks.len(), view.node), (0, NodeState::Off));
    assert_eq!(rig.node.asked(), []);
    assert!(!networks_path(&rig.temp).exists());
    rig.send(Command::ClearJoinError);
    assert_eq!(rig.view().join_error, None);
    // The next try forgets the error too.
    rig.send(create(""));
    rig.send(create("Friends"));
    assert_eq!(rig.view().join_error, None);
}

#[test]
fn a_network_is_joined_by_its_invitation_or_its_bare_code() {
    let [a, b, c] = ["A", "B", "C"].map(network);
    let rig = rig(|_, _| {});
    rig.send(join("", format!("\"{}: {}\"\n", a.name, a.code)));
    rig.send(join(" Mine ", format!("B: {}", b.code)));
    rig.send(join("Third", c.code.to_string().to_lowercase()));
    let view = rig.view();
    let names: Vec<_> = view.networks.iter().map(|one| (one.name.as_str(), one.id)).collect();
    assert_eq!(names, [("A", id(&a)), ("Mine", id(&b)), ("Third", id(&c))]);
    assert_eq!((view.chosen, view.join_error), (Some(id(&c)), None));
    assert_eq!(view.invitation, None, "whoever joins has the code");
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&a), id(&b), id(&c)], true)));
    assert_eq!(listed_in(&rig.file()), names);
    // A bare code has no name to give.
    rig.send(join("", InviteCode::generate().to_string()));
    let view = rig.view();
    assert_eq!(view.join_error, Some(JoinError::Name("There is no name")));
    assert_eq!(view.networks.len(), 3);
}

#[test]
fn a_bad_code_is_told_in_words_and_nothing_is_saved() {
    let code = InviteCode::generate().to_string();
    let rig = rig(|_, _| {});
    for (text, words) in [
        ("Friends:".to_string(), "There is no code"),
        (code[..34].to_string(), "The code is not complete: 28 of 32 characters"),
        // Counted in what was pasted, as whoever looks at it does.
        (" é: 0400_".to_string(), "Character 9 of the text is _, which no code contains"),
        ("0400_".to_string(), "Character 5 of the text is _, which no code contains"),
    ] {
        rig.send(join("Friends", text));
        let view = rig.view();
        assert_eq!(view.join_error, Some(JoinError::Code(words.into())));
        assert!(view.networks.is_empty());
    }
    assert!(!networks_path(&rig.temp).exists());
    assert_eq!(rig.node.asked(), []);
}

#[test]
fn joining_a_network_again_goes_to_it() {
    let (a, b) = (network("A"), network("B"));
    let rig = rig_in(&[&a, &b]);
    let runs = |rig: &Rig| rig.node.asked().len();
    assert_eq!(rig.view().chosen, Some(id(&a)));
    let before = runs(&rig);
    rig.send(join("Other", format!("Another: {}", b.code)));
    let view = rig.view();
    assert_eq!((view.chosen, view.join_error), (Some(id(&b)), None));
    assert_eq!(view.networks[1].name, "B");
    assert_eq!((view.networks.len(), runs(&rig)), (2, before));
    assert_eq!(rig.file().chosen, Some(id(&b)));
}

#[test]
fn the_ninth_network_is_one_too_many() {
    let eight: Vec<_> = (1..=8).map(|n| network(&n.to_string())).collect();
    let rig = rig_in(&eight.iter().collect::<Vec<_>>());
    for command in [create("Ninth"), join("Ninth", InviteCode::generate().to_string())] {
        rig.send(command);
        let view = rig.view();
        assert_eq!((view.join_error, view.networks.len()), (Some(JoinError::TooMany), 8));
        rig.send(Command::ClearJoinError);
    }
    rig.send(join("", eight[7].code.to_string()));
    let view = rig.view();
    assert_eq!((view.join_error, view.chosen), (None, Some(id(&eight[7]))));
}

#[test]
fn a_network_that_is_left_is_gone_from_everywhere() {
    let [a, b, c] = ["A", "B", "C"].map(network);
    let rig = rig_in(&[&a, &b, &c]);
    rig.send(Command::ChooseNetwork { id: id(&b) });
    rig.send(Command::ShowInvitation { id: id(&b) });
    rig.send(Command::LeaveNetwork { id: id(&b) });
    let view = rig.view();
    assert_eq!(view.chosen, Some(id(&c)), "the one after it");
    assert_eq!(view.invitation, None);
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![id(&a), id(&c)], true)));
    assert_eq!(listed_in(&rig.file()), [("A", id(&a)), ("C", id(&c))]);
    // Joined again, its invitation is not open again.
    rig.send(join("B", b.code.to_string()));
    let view = rig.view();
    assert_eq!((view.chosen, view.invitation), (Some(id(&b)), None));
    rig.send(Command::LeaveNetwork { id: id(&b) });
    assert_eq!(rig.view().chosen, Some(id(&c)), "the last one");

    rig.send(Command::ShowInvitation { id: id(&a) });
    rig.send(Command::LeaveNetwork { id: id(&c) });
    let view = rig.view();
    assert_eq!(view.chosen, Some(id(&a)), "there is none after it");
    assert!(view.invitation.is_some(), "it is another one's");

    rig.send(Command::LeaveNetwork { id: id(&a) });
    let view = rig.view();
    assert_eq!((view.chosen, view.networks.len(), view.node), (None, 0, NodeState::Off));
    assert_eq!(view.invitation, None);
    assert_eq!(rig.last_asked(), Some(Asked::Run(vec![], true)));
    let file = rig.file();
    assert_eq!((file.chosen, file.networks.len()), (None, 0));
    // One that this machine is not in is none to choose, leave or invite to.
    let asked = rig.node.asked();
    rig.send(Command::LeaveNetwork { id: id(&a) });
    rig.send(Command::ChooseNetwork { id: id(&a) });
    rig.send(Command::ShowInvitation { id: id(&a) });
    assert_eq!(rig.view(), view);
    assert_eq!(rig.node.asked(), asked);
}

#[test]
fn the_choice_is_remembered() {
    let (a, b) = (network("A"), network("B"));
    let rig = rig_in(&[&a, &b]);
    rig.send(Command::ChooseNetwork { id: id(&b) });
    assert_eq!(rig.view().chosen, Some(id(&b)));
    assert_eq!(rig.file().chosen, Some(id(&b)));
}
