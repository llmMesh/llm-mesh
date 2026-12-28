//! Where the inviter is: in the invitation of the one, and from there to the node of the other.

use mesh_net::Way;

use super::*;
use crate::network::invitation::tests::WAY;

/// `assert_eq!` would print it.
fn way() -> Way {
    WAY.parse().unwrap()
}

fn other_way() -> Way {
    OTHER.parse().unwrap()
}

/// To the same machine through its relay alone.
const OTHER: &str = "040G2081040G2081040G2081040G2081040G2081040G2081040G208BSC0721RFM41G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G60R30C1G68H9475G";

impl Rig {
    fn is_at(&self, way: Option<Way>) {
        (self.news)(NodeNews::Way(way));
    }

    /// The text of the open invitation, and what of it is shown for the way.
    fn invitation(&self) -> (String, Option<String>) {
        let invitation = self.view().invitation.expect("it is open");
        let way = invitation.way.map(|way| way.reveal().to_string());
        (invitation.text.reveal().into(), way)
    }

    fn inviters(&self) -> Vec<Option<Way>> {
        round_trip(&self.h);
        self.node.inviters.lock().unwrap().clone()
    }
}

#[test]
fn an_open_invitation_says_where_this_machine_is_as_soon_as_that_is_known() {
    let a = network("A");
    let mut rig = rig_in(&[&a]);
    let plain = format!("A: {}", a.code);
    rig.send(Command::ShowInvitation { id: id(&a) });
    assert!(rig.invitation() == (plain.clone(), None));
    for (way, text) in [(way(), WAY), (other_way(), OTHER)] {
        rig.is_at(Some(way));
        assert!(rig.invitation() == (format!("{plain} +{text}"), Some(format!("+{text}"))));
    }
    // It has moved away from there.
    rig.is_at(None);
    assert!(rig.invitation() == (plain, None));
    rig.is_at(Some(way()));
    rig.send(Command::CloseInvitation);
    assert_eq!(rig.view().invitation, None);
    // It is known when the next one is opened.
    rig.send(Command::ShowInvitation { id: id(&a) });
    assert!(rig.invitation().1.is_some());

    let mut seen = 0;
    while let Ok(snapshot) = rig.updates.try_recv() {
        let printed = format!("{snapshot:?} {snapshot:#?}");
        assert!(!printed.contains(&WAY[..20]), "a way is printed");
        seen += 1;
    }
    assert!(seen > 4, "{seen}");
    assert_eq!(format!("{:?}", NodeNews::Way(Some(way()))), "Way(Some(…))");
}

#[test]
fn an_offline_inviter_gives_an_invitation_without_a_way() {
    let a = network("A");
    let plain = format!("A: {}", a.code);
    for end in [NodeNews::Way(None), NodeNews::Stopped, NodeNews::Failed(NodeProblem::Ended)] {
        let rig = rig_in(&[&a]);
        rig.send(Command::ShowInvitation { id: id(&a) });
        rig.is_at(Some(way()));
        assert!(rig.invitation().1.is_some());
        (rig.news)(end);
        assert!(rig.invitation() == (plain.clone(), None));
        // Nor has the next node what the last one said.
        (rig.news)(NodeNews::Started { peer: me() });
        assert!(rig.invitation() == (plain.clone(), None));
    }
    // A node that is gone says nothing any more.
    let rig = rig(|deps, _| write(&deps.networks_path, &[&a]));
    rig.is_at(Some(way()));
    rig.send(Command::ShowInvitation { id: id(&a) });
    assert!(rig.invitation() == (plain, None));
}

#[test]
fn the_node_is_told_who_has_invited_this_machine() {
    let [a, b, c] = ["A", "B", "C"].map(network);
    let rig = rig(|_, _| {});
    rig.send(join("", format!("A: {}", a.code)));
    rig.send(join("", format!("“B: {} +{WAY}”\n", b.code)));
    rig.send(join("", format!("C: {} +{}", c.code, &WAY[..50])));
    assert!(rig.inviters() == [None, Some(way()), None]);
    let names: Vec<_> = rig.view().networks.into_iter().map(|one| one.name).collect();
    assert_eq!(names, ["A", "B", "C"]);
    // Also by an order that comes before the node has followed that one. An invitation to a network
    // that this machine is in says nothing new.
    rig.send(join("", format!("A: {} +{WAY}", a.code)));
    rig.send(Command::LeaveNetwork { id: id(&c) });
    assert!(rig.inviters() == [None, Some(way())]);
    // Joined again without, there is none.
    rig.send(Command::LeaveNetwork { id: id(&b) });
    rig.send(join("B", b.code.to_string()));
    assert!(rig.inviters() == [None, None]);
}

/// The one that `WAY` leads to.
fn inviter(state: MemberState) -> MemberStatus {
    MemberStatus { peer_id: way().peer_id(), ..member(1, state, Link::None) }
}

/// The node remembers whom it has met by itself, and forgets whoever is no member.
#[test]
fn the_next_node_is_told_of_the_inviter_only_while_the_two_have_not_met() {
    let b = network("B");
    let [connecting, unreachable] =
        [MemberState::Connecting, MemberState::Unreachable].map(|state| vec![inviter(state)]);
    let met = vec![inviter(MemberState::Verified)];
    let [no_member, wrong] = [Rejection::NotMember, Rejection::WrongProof]
        .map(|why| vec![lost(2), inviter(MemberState::Rejected(why))]);
    let gone = vec![verified(1)];
    let is_told = |statuses: &[&Vec<MemberStatus>], restart: fn(&Rig)| {
        let rig = rig(|_, _| {});
        rig.send(join("", format!("B: {} +{WAY}", b.code)));
        rig.start();
        // The node is not in the network yet.
        rig.list(Vec::new());
        for members in statuses {
            rig.list(vec![listing(&b, members)]);
        }
        restart(&rig);
        let inviters = rig.inviters();
        assert_eq!(inviters.len(), 1);
        inviters[0] == Some(way())
    };
    let restarts: [fn(&Rig); 2] = [
        |rig| {
            let settings = settings_in(rig);
            let port_mapping = !settings.port_mapping;
            rig.send(Command::SaveSettings(Settings { port_mapping, ..settings }));
        },
        |rig| {
            (rig.news)(NodeNews::Failed(NodeProblem::Ended));
            rig.send(Command::RetryNetwork);
        },
    ];
    for restart in restarts {
        for kept in [&[][..], &[&connecting], &[&unreachable], &[&connecting, &unreachable]] {
            assert!(is_told(kept, restart), "{kept:?}");
        }
        for last in [&met, &no_member, &wrong, &gone] {
            assert!(!is_told(&[&connecting, last], restart), "{last:?}");
            assert!(!is_told(&[&connecting, last, &unreachable], restart), "{last:?}");
        }
        // It has left before any lookup has found anybody.
        assert!(!is_told(&[&unreachable, &Vec::new()], restart));
    }
}

/// A node says at first that it is in no network, and what it says of one is no word of another.
#[test]
fn what_says_nothing_of_the_inviter_s_network_does_not_make_the_two_have_met() {
    let [a, b] = ["A", "B"].map(network);
    let rig = rig_in(&[&a]);
    rig.send(join("", format!("B: {} +{WAY}", b.code)));
    rig.start();
    let unreachable = [inviter(MemberState::Unreachable)];
    rig.list(vec![listing(&a, &[]), listing(&b, &unreachable)]);
    let restart = |failed: NodeProblem| {
        (rig.news)(NodeNews::Failed(failed));
        rig.send(Command::RetryNetwork);
        rig.start();
    };
    restart(NodeProblem::Ended);
    rig.list(Vec::new());
    restart(NodeProblem::Ended);
    assert!(rig.inviters() == [None, Some(way())]);
    // The same machine is met in the other network only.
    let met = [inviter(MemberState::Verified)];
    rig.list(vec![listing(&a, &met)]);
    rig.list(vec![listing(&a, &met), listing(&b, &unreachable)]);
    restart(NodeProblem::Ended);
    assert!(rig.inviters() == [None, Some(way())]);
}

#[test]
fn who_has_invited_this_machine_is_in_no_file() {
    let b = network("B");
    let rig = rig(|_, _| {});
    rig.send(join("", format!("B: {} +{WAY}", b.code)));
    assert_eq!(listed_in(&rig.file()), [("B", id(&b))]);
    let file = std::fs::read_to_string(networks_path(&rig.temp)).unwrap();
    assert!(!file.contains(&WAY[..20]), "a way is in the file");
}

#[test]
fn what_is_wrong_with_a_code_is_told_beside_a_way_too() {
    let code = InviteCode::generate().to_string();
    let rig = rig(|_, _| {});
    for (start, words) in [
        (code[..34].to_string(), "The code is not complete: 28 of 32 characters"),
        ("é: 0400_0".to_string(), "Character 8 of the text is _, which no code contains"),
        ("Friends:".to_string(), "There is no code"),
    ] {
        // The same characters may be in the text more than once.
        rig.send(join("Friends", format!("{start} +{WAY} 0400_0")));
        let view = rig.view();
        assert_eq!(view.join_error, Some(JoinError::Code(words.into())));
        assert!(!format!("{view:?}").contains(&WAY[..20]), "a way is printed");
    }
}
