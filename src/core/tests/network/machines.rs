//! The machines in the networks, and what is shown of them.

use std::collections::HashSet;

use mesh_net::OtherVersion;
use serde_json::json;

use super::*;
use crate::network::names_file::NamesFile;
use crate::private_file::{Contents, Loaded};

#[test]
fn each_state_of_a_machine_comes_from_what_is_known_of_it() {
    use MachineState::*;
    let relayed = member(1, MemberState::Verified, Link::Relayed);
    let failed = |member| MemberStatus { no_direct_link: true, ..member };
    for (member, said, state) in [
        (verified(1), Some(says("Anna")), Ready),
        (verified(1), Some(PeerStatus { waiting: 2, ..says("Anna") }), Ready),
        (verified(1), Some(PeerStatus { running: 1, ..says("Anna") }), Answering),
        (verified(1), Some(PeerStatus { models: vec![], ..says("Anna") }), NoModel),
        (
            verified(1),
            Some(PeerStatus { models: vec![], sharing: false, ..says("Anna") }),
            NotSharing,
        ),
        (verified(1), Some(PeerStatus { sharing: false, ..says("Anna") }), NotSharing),
        (verified(1), None, Connecting),
        (relayed.clone(), None, Connecting),
        (relayed.clone(), Some(says("Anna")), Connecting),
        (failed(relayed.clone()), Some(says("Anna")), NoDirectLink),
        (failed(lost(1)), None, NoDirectLink),
        (lost(1), None, Offline),
        // It is back, and has yet to prove itself again.
        (member(1, MemberState::Connecting, Link::Relayed), None, Connecting),
        (member(1, MemberState::Connecting, DIRECT), None, Connecting),
    ] {
        let a = network("A");
        let rig = rig_in(&[&a]);
        // Once a member, so that it is one that can be lost.
        rig.list(vec![listing(&a, &[verified(1)])]);
        rig.list(vec![listing(&a, std::slice::from_ref(&member))]);
        if let Some(said) = said.clone() {
            rig.hear(1, said);
        }
        let shown = rig.machine();
        assert_eq!(shown.state, state, "{member:?} {said:?}");
        let tells = [Ready, Answering, NoModel, NotSharing].contains(&state);
        let has_model = [Ready, Answering].contains(&state);
        let models: &[&str] = if has_model { &["nine"] } else { &[] };
        assert_eq!(shown.models, models, "{state:?}");
        assert_eq!(shown.tokens_per_sec, has_model.then_some(18.0), "{state:?}");
        let said = said.filter(|_| tells);
        let queue = said.map_or((0, 0), |said| (said.running, said.waiting));
        assert_eq!((shown.running, shown.waiting), queue, "{state:?}");
    }
}

#[test]
fn how_a_machine_is_connected_is_shown() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    let unmeasured = MemberStatus { rtt: None, ..member(1, MemberState::Verified, LAN) };
    for (member, link) in [
        (verified(1), LinkShown::Direct { lan: false, rtt_ms: Some(24) }),
        (member(1, MemberState::Verified, LAN), LinkShown::Direct { lan: true, rtt_ms: Some(24) }),
        (unmeasured, LinkShown::Direct { lan: true, rtt_ms: None }),
        (member(1, MemberState::Verified, Link::Relayed), LinkShown::Relayed),
        (lost(1), LinkShown::Nothing),
    ] {
        rig.list(vec![listing(&a, &[member])]);
        assert_eq!(rig.machine().link, link);
    }
}

#[test]
fn only_a_machine_that_has_proved_itself_has_a_row() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    let rejected = MemberState::Rejected(Rejection::WrongProof);
    let strangers = [
        member(1, MemberState::Connecting, DIRECT),
        member(2, MemberState::Unreachable, Link::None),
        member(3, rejected, DIRECT),
        // This machine is none of the others.
        MemberStatus { peer_id: me(), ..verified(4) },
    ];
    rig.list(vec![listing(&a, &strangers)]);
    rig.hear(1, says("Mallory"));
    assert_eq!(rig.shown(), []);
    assert_eq!(rig.members.get(), []);
}

#[test]
fn a_machine_that_is_lost_stays_and_one_that_left_does_not() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1), verified(2), verified(3)])]);
    for (number, name) in [(1, "Anna"), (2, "Bob"), (3, "Cleo")] {
        rig.hear(number, says(name));
    }
    assert_eq!(rig.names(), ["Anna", "Bob", "Cleo"]);
    // 1 is lost, 2 has left, 3 is thrown out.
    let rejected = MemberState::Rejected(Rejection::NotMember);
    rig.list(vec![listing(&a, &[lost(1), member(3, rejected, DIRECT)])]);
    assert_eq!(rig.shown(), [("Anna".into(), MachineState::Offline)]);
    assert_eq!(rig.machine().models, [""; 0]);
    // One that has left is a stranger until it proves itself again.
    rig.list(vec![listing(&a, &[lost(1), lost(2), lost(3)])]);
    assert_eq!(rig.names(), ["Anna"]);
    // What was said before it was lost says nothing about it now.
    rig.list(vec![listing(&a, &[verified(1)])]);
    assert_eq!(rig.shown(), [("Anna".into(), MachineState::Connecting)]);
}

/// Left out of the fast tests, for they take seconds each.
mod slow {
    use super::*;

    #[test]
    fn a_machine_that_says_nothing_more_is_not_responding() {
        let a = network("A");
        let rig = rig_in(&[&a]);
        rig.list(vec![listing(&a, &[verified(1)])]);
        rig.hear_old(1, says("Anna"), Duration::from_secs(40));
        assert_eq!(rig.machine().state, MachineState::Ready);
        // The end of the stream alone changes nothing: another is opened.
        (rig.peers)(PeerNews::Silent { peer: peer(1) });
        // Nothing more is sent to the core: the tick alone brings it.
        wait(&rig.h, "Not responding", |s| {
            s.network.machines[0].state == MachineState::NotResponding
        });
        let machine = rig.machine();
        assert_eq!((machine.name.as_str(), machine.models), ("Anna", vec![]));
        // A new direct connection is a new chance.
        rig.list(vec![listing(&a, &[member(1, MemberState::Verified, Link::Relayed)])]);
        rig.list(vec![listing(&a, &[verified(1)])]);
        assert_eq!(rig.machine().state, MachineState::Connecting);
        rig.hear(1, says("Anna"));
        assert_eq!(rig.machine().state, MachineState::Ready);
    }
}

#[test]
fn a_machine_in_two_networks_is_one() {
    let [a, b, c] = ["A", "B", "C"].map(network);
    let rig = rig_in(&[&a, &b, &c]);
    let both = |in_b: MemberStatus| {
        vec![listing(&c, &[]), listing(&b, &[in_b]), listing(&a, &[verified(1)])]
    };
    rig.list(both(verified(1)));
    rig.hear(1, says("Anna"));
    let machine = rig.machine();
    assert_eq!((machine.name.as_str(), machine.networks), ("Anna", vec![id(&a), id(&b)]));
    assert_eq!(rig.members.get().len(), 1);
    // It is thrown out of one, which says nothing about the other.
    rig.list(both(member(1, MemberState::Rejected(Rejection::NotMember), DIRECT)));
    let machine = rig.machine();
    assert_eq!((machine.state, machine.networks), (MachineState::Ready, vec![id(&a)]));
    rig.list(both(verified(1)));
    // This machine leaves the one where the other had proved itself again. What is left is known to
    // be over, so nobody is to ask it any more.
    rig.list(vec![listing(&a, &[lost(1)]), listing(&b, &[verified(1)]), listing(&c, &[])]);
    rig.hear(1, says("Anna"));
    assert_eq!(rig.machine().state, MachineState::Ready);
    rig.send(Command::LeaveNetwork { id: id(&b) });
    assert_eq!(rig.machine().state, MachineState::Offline);
    assert_eq!(rig.members.get(), []);
    rig.send(join("B", b.code.to_string()));
    rig.list(both(verified(1)));
    // This machine leaves one.
    rig.send(Command::LeaveNetwork { id: id(&a) });
    assert_eq!(rig.machine().networks, [id(&b)]);
    // What the node said before it knew is not believed.
    rig.list(both(verified(1)));
    assert_eq!(rig.machine().networks, [id(&b)]);
    rig.send(Command::LeaveNetwork { id: id(&b) });
    assert_eq!(rig.shown(), []);
    assert_eq!(rig.members.get(), []);
}

#[test]
fn names_that_others_chose_are_made_fit() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    assert_eq!(rig.names(), ["Unnamed"], "it has not said anything");
    let long = "é".repeat(80);
    for (said, shown) in [
        (" Anna\t", "Anna"),
        ("An\u{202E}na\nB", "An\u{FFFD}na\u{FFFD}B"),
        ("", "Unnamed"),
        (" \u{0}\u{202E} ", "Unnamed"),
        ("\u{200B}", "Unnamed"),
        (" \u{3164}\u{FEFF} \u{2060}\u{0}", "Unnamed"),
        // It holds the parts of some characters together.
        ("Zoé 👩\u{200D}💻", "Zoé 👩\u{200D}💻"),
        (&long, &long[..128]),
    ] {
        rig.hear(1, says(said));
        assert_eq!(rig.names(), [shown], "of {said:?}");
    }
    for (said, shown) in [
        (" Qwen 9B ", "Qwen 9B"),
        ("\u{200B}", "Unnamed"),
        ("Zoé 👩\u{200D}💻", "Zoé 👩\u{200D}💻"),
        // It is not cut as short: requests are matched on it.
        (&long, &long),
    ] {
        rig.hear(1, with_model(said));
        assert_eq!(rig.machine().models, [shown], "of {said:?}");
    }
}

/// The proxy offers no such model, so nobody can ask for it.
#[test]
fn a_model_whose_name_cannot_be_asked_for_is_left_out_by_itself() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    for said in ["Qwen \u{202E}9B", "\u{200E}nine", "nine\u{2028}", "ni\nne", " ", ""] {
        rig.hear(1, with_model(said));
        let machine = rig.machine();
        // It is a member as any other, with a name.
        assert_eq!(machine.name, "Anna");
        assert_eq!((machine.state, machine.models), (MachineState::NoModel, vec![]), "of {said:?}");
        rig.hear(1, with_models(&[said, "nine"]));
        let machine = rig.machine();
        assert_eq!(machine.models, ["nine"], "beside {said:?}");
        assert_eq!(machine.state, MachineState::Ready, "beside {said:?}");
    }
    rig.hear(1, says("Anna"));
    assert_eq!(rig.machine().state, MachineState::Ready);
}

/// Anna's machine, with a model of this name.
fn with_model(name: &str) -> PeerStatus {
    with_models(&[name])
}

fn with_models(names: &[&str]) -> PeerStatus {
    let models = names.iter().copied().map(model).collect();
    PeerStatus { models, ..says("Anna") }
}

#[test]
fn a_machine_is_shown_with_all_its_models_and_figures_for_all_of_them() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    let at = |name, running, waiting, tokens_per_sec| PeerModel {
        running,
        waiting,
        tokens_per_sec,
        ..model(name)
    };
    let models = vec![
        at("four", 1, 2, Some(10.0)),
        at("nine", 0, 1, Some(40.0)),
        // The same model again, as the endpoint compares names.
        at(" NINE", 0, 1, Some(1.0)),
        at("two", 1, 2, None),
    ];
    // Two engines, of which one has two models: added up, its requests would be there twice.
    let said = PeerStatus { models, running: 1, waiting: 3, ..says("Anna") };
    rig.hear(1, said);
    let machine = rig.machine();
    assert_eq!(machine.models, ["four", "nine", "two"]);
    assert_eq!((machine.running, machine.waiting), (1, 3));
    assert_eq!(machine.tokens_per_sec, Some(25.0));

    let models = ["four", "nine"].map(|name| at(name, 0, 0, Some(f32::MAX)));
    rig.hear(1, PeerStatus { models: models.into(), ..says("Anna") });
    assert_eq!(rig.machine().tokens_per_sec, Some(f32::MAX));
}

#[test]
fn names_that_could_be_mistaken_have_the_end_of_the_id_behind_them() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    let all: Vec<_> = (1..=6).map(verified).collect();
    rig.list(vec![listing(&a, &all)]);
    // This machine is called Tester.
    let named = [(1, "Anna"), (2, " ANNA"), (3, "yOU"), (4, "tester "), (5, "Eve"), (6, "Bob")];
    for (number, name) in named {
        rig.hear(number, says(name));
    }
    let expected = [
        format!("Anna{}", mark(1)),
        format!("ANNA{}", mark(2)),
        "Bob".into(),
        "Eve".into(),
        format!("tester{}", mark(4)),
        format!("yOU{}", mark(3)),
    ];
    let as_set = |names: &[String]| names.iter().cloned().collect::<HashSet<_>>();
    assert_eq!(as_set(&rig.names()), as_set(&expected));

    // One that takes over the look of another's mark gets one of its own.
    let copied = format!("Anna{}", mark(1));
    rig.hear(5, says(&copied));
    assert!(rig.names().contains(&format!("{copied}{}", mark(5))));
    // What nobody can see makes no other name, and no other mark.
    for name in ["You\u{200B}", "\u{3164}You", "Y\u{2060}ou", "Tes\u{AD}ter", "An\u{FEFF}na \u{FE0F}"] {
        rig.hear(5, says(name));
        let shown = format!("{}{}", name.trim(), mark(5));
        assert!(rig.names().contains(&shown), "{name:?}");
    }
    // Nor does it matter which blanks are around the dot, or whether there are any.
    let end = &mark(1)[4..];
    for name in [
        format!("Anna\u{A0}·\u{A0}{end}"),
        format!("{copied}\u{200D}"),
        format!("Anna\u{2800}·\u{2800}{end}"),
        format!("Anna\u{2002}·\u{2009}\u{200A}{end}"),
        format!("Anna\u{1CBB}·\u{1CBC}{end}"),
        format!("Anna · {}\u{200A}{}", &end[..2], &end[2..]),
        format!("Anna·{end}"),
    ] {
        rig.hear(5, says(&name));
        assert!(rig.names().contains(&format!("{name}{}", mark(5))), "{name:?}");
    }
    // Nor which dot it is, of those that look the same.
    let dots = "\u{387}\u{1427}\u{16EB}\u{2022}\u{2027}\u{2219}\u{22C5}\u{2E31}\u{2E33}\u{30FB}\
                \u{A78F}\u{FF65}\u{10101}";
    for dot in dots.chars() {
        let name = format!("Anna {dot} {end}");
        rig.hear(5, says(&name));
        assert!(rig.names().contains(&format!("{name}{}", mark(5))), "{name:?}");
    }
    // This machine's own name counts from the moment it is changed.
    rig.send(Command::SaveSettings(Settings { display_name: "BOB".into(), ..settings_in(&rig) }));
    assert!(rig.names().contains(&format!("Bob{}", mark(6))));
}

/// Activity has "This machine" for what was answered here, and a dash for nobody.
#[test]
fn a_name_that_says_who_answered_has_the_end_of_the_id_behind_it() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    let words = [
        "This machine",
        " tHIS MACHINE ",
        "This\u{A0}machine",
        "This\u{200B} machine\u{FEFF}",
        // Blanks that look like one, or like none.
        "This  machine",
        "This\u{200A} machine",
        "This\u{2800}machine",
        "This\u{1CBB}machine",
        "\u{1CBC}This machine",
        "Thismachine",
        "Y\u{200A}ou",
        "T\u{2009}ester", // this machine's own name
    ];
    // With what looks like a dash: hyphens, minuses, lines, and letters that are one stroke.
    let dashes = "-\u{2010}\u{2011}\u{2012}\u{2013}\u{2014}\u{2015}\u{2212}\u{FE58}\u{FE63}\u{FF0D}\
                  \u{2500}\u{23E4}\u{31D0}\u{2F00}\u{2505}\u{254C}\u{2574}\u{1806}\u{05BE}\u{1400}\
                  \u{2E40}\u{301C}\u{02D7}\u{207B}\u{1173}\u{FFDA}\u{30FC}\u{FF70}\u{3161}\u{3127}\
                  \u{4E00}\u{3192}\u{0640}\u{07FA}\u{2C9}\u{2CD}\u{2CBA}\u{2CBB}\u{A7F7}\u{12038}\
                  \u{1D360}\u{1D369}\u{1428}\u{10110}\u{11052}\u{11067}\u{1BC96}\u{0C7C}\
                  \u{1C7C}\u{A8FB}\u{2D67}\u{1BC03}\u{1D2E5}\u{1D372}";
    let signs = ["\u{2060}\u{2014}", "--", "\u{2013} \u{2013}", "...", "🙂"].map(String::from);
    let names = words.map(String::from).into_iter().chain(dashes.chars().map(String::from));
    for name in names.chain(signs) {
        rig.hear(1, says(&name));
        assert_eq!(rig.names(), [format!("{}{}", name.trim(), mark(1))], "of {name:?}");
    }
    for name in [
        "This machine 2",
        "Marc's old computer",
        "Anne-Lise",
        "李明",
        "一郎",
        "Zoé 2",
        "- 1 -",
    ] {
        rig.hear(1, says(name));
        assert_eq!(rig.names(), [name]);
    }
}

/// Where several machines are named, there is a comma between them.
#[test]
fn a_name_that_looks_like_two_has_the_end_of_the_id_behind_it() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    let commas = ",\u{201A}\u{60C}\u{3001}\u{FF0C}\u{FF64}\u{FE50}\u{FE51}\u{FE10}\u{FE11}\u{55D}\
                  \u{7F8}\u{1363}\u{1802}\u{1808}\u{A4FE}\u{A60D}\u{A6F5}\u{2E32}\u{2E34}\u{2E41}\
                  \u{2E49}\u{2E4C}\u{B8}";
    for comma in commas.chars() {
        for name in [format!("Anna{comma} Marc"), format!("Anna{comma}Marc"), format!("Anna{comma}")] {
            rig.hear(1, says(&name));
            assert_eq!(rig.names(), [format!("{name}{}", mark(1))]);
        }
    }
    for name in ["Anna; Marc", "Anna's PC", "Anna.Marc"] {
        rig.hear(1, says(name));
        assert_eq!(rig.names(), [name]);
    }
}

#[test]
fn names_that_differ_only_in_blanks_are_told_apart_by_the_id() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1), verified(2)])]);
    rig.hear(1, says("Anna Lee"));
    rig.hear(2, says("AnnaLee"));
    let names: HashSet<_> = rig.names().into_iter().collect();
    let expected = [format!("Anna Lee{}", mark(1)), format!("AnnaLee{}", mark(2))];
    assert_eq!(names, HashSet::from(expected));
    // The small form of a sigma depends on whether a letter follows it.
    let greek = ["ΑΣ\u{200A}Β", "ΑΣΒ"];
    rig.hear(1, says(greek[0]));
    rig.hear(2, says(greek[1]));
    let names: HashSet<_> = rig.names().into_iter().collect();
    let expected = [1, 2].map(|number| format!("{}{}", greek[number - 1], mark(number as u8)));
    assert_eq!(names, HashSet::from(expected));
}

#[test]
fn a_marked_name_stays_so_while_others_come_and_go() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1), verified(2)])]);
    rig.hear(1, says("Anna"));
    rig.hear(2, says("Bob"));
    assert_eq!(rig.names(), ["Anna", "Bob"]);
    rig.hear(2, says("Anna"));
    let marked = format!("Anna{}", mark(1));
    assert!(rig.names().contains(&marked));
    rig.list(vec![listing(&a, &[verified(1)])]);
    assert_eq!(rig.names(), [marked.as_str()]);
    assert_eq!(rig.machine().mark, Some(mark(1)));
    rig.hear(1, says("Anna"));
    assert_eq!(rig.names(), [marked.as_str()]);
    rig.hear(1, says("Annabel"));
    assert_eq!(rig.names(), ["Annabel"], "another name begins anew");
}

#[test]
fn rows_are_in_the_order_of_their_names() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    let all: Vec<_> = (1..=3).map(verified).collect();
    rig.list(vec![listing(&a, &all)]);
    for (number, name) in [(1, "marc"), (2, "Zoé"), (3, "Anna")] {
        rig.hear(number, says(name));
    }
    assert_eq!(rig.names(), ["Anna", "marc", "Zoé"]);
}

#[test]
fn when_the_node_ends_everybody_is_offline_and_stays() {
    let a = network("A");
    for end in [NodeNews::Failed(NodeProblem::Ended), NodeNews::Stopped] {
        let rig = rig_in(&[&a]);
        let relayed = member(2, MemberState::Verified, Link::Relayed);
        let failed = MemberStatus { no_direct_link: true, ..relayed };
        let listed = vec![listing(&a, &[verified(1), failed])];
        rig.list(listed.clone());
        rig.hear(1, says("Anna"));
        rig.hear(2, says("Bob"));
        assert_eq!(rig.view().machines.len(), 2);
        assert_eq!(rig.members.get().len(), 2);
        (rig.news)(end);
        // What was on its way when it ended comes too late.
        rig.list(listed.clone());
        rig.hear(1, says("Mallory"));
        let offline = |name: &str| (name.to_string(), MachineState::Offline);
        assert_eq!(rig.shown(), [offline("Anna"), offline("Bob")]);
        assert_eq!(rig.members.get(), []);

        // The next node knows nobody at first. That is no reason to forget them.
        rig.start();
        rig.hear(1, says("Mallory"));
        rig.list(vec![]);
        rig.list(vec![listing(&a, &[])]);
        rig.list(vec![listing(&a, &[member(1, MemberState::Connecting, Link::None)])]);
        assert_eq!(rig.shown(), [offline("Anna"), offline("Bob")]);
        // Bob is thrown out by the first thing that is said of them.
        let rejected = MemberState::Rejected(Rejection::NotMember);
        rig.list(vec![listing(&a, &[verified(1), member(2, rejected, DIRECT)])]);
        assert_eq!(rig.shown(), [("Anna".into(), MachineState::Connecting)]);
    }
}

#[test]
fn the_proxy_knows_exactly_the_verified_members() {
    let (a, b) = (network("A"), network("B"));
    let rig = rig_in(&[&a, &b]);
    let relayed = member(2, MemberState::Verified, Link::Relayed);
    rig.list(vec![
        listing(&a, &[verified(1), relayed, member(3, MemberState::Connecting, DIRECT), lost(4)]),
        listing(&b, &[verified(1), verified(5)]),
    ]);
    rig.view();
    let known = |number, direct| Member { peer: peer(number), direct, rtt: Some(RTT) };
    assert_eq!(rig.members.get(), [known(1, true), known(2, false), known(5, true)]);
}

#[test]
fn a_status_that_repeats_what_is_known_publishes_nothing() {
    let a = network("A");
    let mut rig = rig_in(&[&a]);
    let listed = status(Phase::Online, vec![listing(&a, &[verified(1)])]);
    rig.tell_status(listed.clone());
    rig.hear(1, says("Anna"));
    rig.view();
    while rig.updates.try_recv().is_ok() {}
    let before = rig.h.latest();
    for revision in 2..20 {
        let mut again = listed.clone();
        again.revision = revision;
        (again.node.bytes_in, again.node.connections) = (revision * 100, revision as usize);
        rig.tell_status(again);
        rig.hear(1, says("Anna"));
    }
    rig.view();
    let seen: Vec<_> = std::iter::from_fn(|| rig.updates.try_recv().ok()).collect();
    assert_eq!(seen.len(), 2, "more than the two that waiting itself makes");
    assert_eq!((&seen[1].network, &seen[1].activity), (&before.network, &before.activity));
}

const NAMES: &str = "friend-names.json";

fn names_in(networks: &[&Saved], entries: &[(u8, &str)]) -> serde_json::Value {
    let networks: Vec<String> = networks.iter().map(|network| id(network).to_string()).collect();
    let mut friends = serde_json::Map::new();
    for (number, name) in entries {
        let entry = json!({ "name": name, "networks": networks });
        friends.insert(peer(*number).to_base58(), entry);
    }
    json!({ "version": 1, "friends": friends })
}

fn names_with(network: &Saved, entries: &[(u8, &str)]) -> serde_json::Value {
    names_in(&[network], entries)
}

fn names_path(rig: &Rig) -> std::path::PathBuf {
    rig.temp.path().join(NAMES)
}

fn names_file(rig: &Rig) -> NamesFile {
    match NamesFile::load_from(&names_path(rig)) {
        Loaded::Read(file) => file,
        other => panic!("no names file: {other:?}"),
    }
}

fn rig_in_with_names(networks: &[&Saved], names: &serde_json::Value) -> Rig {
    let rig = rig(|deps, temp| {
        write(&deps.networks_path, networks);
        std::fs::write(temp.join(NAMES), names.to_string()).unwrap();
    });
    rig.start();
    rig
}

fn versioned(number: u8, version: OtherVersion) -> MemberStatus {
    MemberStatus {
        other_version: Some(version),
        ..member(number, MemberState::Connecting, DIRECT)
    }
}

#[test]
fn a_friend_of_another_version_is_named_from_an_earlier_run() {
    let (a, b) = (network("A"), network("B"));
    let names = names_with(&a, &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a, &b], &names);
    rig.list(vec![
        listing(&a, &[versioned(1, OtherVersion::Newer)]),
        listing(&b, &[]),
    ]);
    let machine = rig.machine();
    assert_eq!(machine.name, "Anna");
    assert_eq!(machine.mark, None);
    assert_eq!(machine.state, MachineState::NewerVersion);
    assert!(machine.models.is_empty(), "one of another version offers no models");
    assert!(rig.members.get().is_empty(), "one of another version is not asked");
}

#[test]
fn an_older_friend_is_older_version() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Older)])]);
    assert_eq!(rig.machine().state, MachineState::OlderVersion);
}

#[test]
fn a_friend_of_another_version_without_a_name_is_unnamed_and_marked() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
    let end = mark(1);
    let machine = rig.machine();
    assert_eq!(machine.name, format!("Unnamed{end}"));
    assert_eq!(machine.mark, Some(end));
    assert_eq!(machine.state, MachineState::NewerVersion);
}

#[test]
fn a_friend_merely_away_after_a_restart_is_not_listed() {
    let a = network("A");
    let names = names_with(&a, &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a], &names);
    let away = [lost(1), member(2, MemberState::Connecting, DIRECT)];
    rig.list(vec![listing(&a, &away)]);
    assert_eq!(rig.shown(), []);
    assert!(rig.members.get().is_empty());
    let saved = &names_file(&rig).friends[&peer(1)];
    assert_eq!(saved.name, "Anna");
    assert_eq!(saved.networks.iter().copied().collect::<Vec<_>>(), [id(&a)]);
}

#[test]
fn a_friend_of_another_version_gets_its_own_state_back_once_it_proves_itself() {
    let a = network("A");
    let names = names_with(&a, &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a], &names);
    rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
    assert_eq!(rig.machine().state, MachineState::NewerVersion);
    assert!(rig.members.get().is_empty());

    // It proves itself before it has introduced itself again: its version still comes first.
    let newer_verified = MemberStatus { other_version: Some(OtherVersion::Newer), ..verified(1) };
    rig.list(vec![listing(&a, &[newer_verified])]);
    let machine = rig.machine();
    assert_eq!(machine.name, "Anna");
    assert_eq!((machine.state, machine.models.len()), (MachineState::NewerVersion, 0));
    assert!(rig.members.get().is_empty());

    // Now it speaks the versions of this app again, and says what it is.
    rig.list(vec![listing(&a, &[verified(1)])]);
    assert_eq!(rig.machine().state, MachineState::Connecting);
    rig.hear(1, says("Anna"));
    assert_eq!(rig.machine().state, MachineState::Ready);
    assert_eq!(rig.members.get().len(), 1);
}

#[test]
fn leaving_the_network_empties_the_names_file() {
    let a = network("A");
    let names = names_with(&a, &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a], &names);
    rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
    rig.send(Command::LeaveNetwork { id: id(&a) });
    let _ = rig.view();
    assert!(names_file(&rig).friends.is_empty());
}

#[test]
fn a_broken_names_file_is_set_aside_without_a_notice() {
    let a = network("A");
    let rig = rig(|deps, temp| {
        write(&deps.networks_path, &[&a]);
        std::fs::write(temp.join(NAMES), "{ not json").unwrap();
    });
    rig.start();
    assert_eq!(rig.notices(), []);
    let set_aside = rig.temp.path().join("friend-names.json.bad");
    assert_eq!(std::fs::read_to_string(&set_aside).unwrap(), "{ not json");
    assert!(!names_path(&rig).exists());
    rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
    assert_eq!(rig.names(), [format!("Unnamed{}", mark(1))]);
}

#[test]
fn two_friends_of_one_name_are_both_marked_and_the_mark_stays() {
    let a = network("A");
    let names = names_with(&a, &[(1, "Anna"), (2, "Anna")]);
    let rig = rig_in_with_names(&[&a], &names);
    let both = [versioned(1, OtherVersion::Newer), versioned(2, OtherVersion::Newer)];
    rig.list(vec![listing(&a, &both)]);
    let shown: HashSet<_> = rig.names().into_iter().collect();
    let expected: HashSet<_> =
        [1, 2].into_iter().map(|number| format!("Anna{}", mark(number))).collect();
    assert_eq!(shown, expected);

    // One leaves. The other keeps its mark.
    rig.list(vec![listing(&a, &[versioned(2, OtherVersion::Newer)])]);
    let marked = format!("Anna{}", mark(2));
    assert_eq!(rig.shown(), [(marked.clone(), MachineState::NewerVersion)]);
    // It proves itself and says the very name that was shown. The mark stays.
    rig.list(vec![listing(&a, &[verified(2)])]);
    assert_eq!(rig.shown(), [(marked.clone(), MachineState::Connecting)]);
    rig.hear(2, says("Anna"));
    assert_eq!(rig.shown(), [(marked, MachineState::Ready)]);
}

#[test]
fn a_name_in_the_file_of_a_machine_not_shown_marks_nobody() {
    let a = network("A");
    let names = names_with(&a, &[(1, "Anna"), (2, "Anna")]);
    let rig = rig_in_with_names(&[&a], &names);
    rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
    assert_eq!(rig.shown(), [("Anna".into(), MachineState::NewerVersion)]);
}

#[test]
fn a_friend_of_another_version_is_gone_without_its_version_or_node() {
    let a = network("A");
    for end in [NodeNews::Stopped, NodeNews::Failed(NodeProblem::Ended)] {
        let rig = rig_in(&[&a]);
        rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
        assert_eq!(rig.shown().len(), 1);
        // It says nothing of its version now, and has not proved itself.
        rig.list(vec![listing(&a, &[member(1, MemberState::Connecting, DIRECT)])]);
        assert_eq!(rig.shown(), []);
        rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
        assert_eq!(rig.shown().len(), 1);
        // The node ends.
        (rig.news)(end);
        assert_eq!(rig.shown(), []);
    }
}

#[test]
fn a_friend_that_leaves_or_is_rejected_takes_the_row_and_the_name() {
    let a = network("A");
    for rejected in [false, true] {
        let names = names_with(&a, &[(1, "Anna")]);
        let rig = rig_in_with_names(&[&a], &names);
        rig.list(vec![listing(&a, &[versioned(1, OtherVersion::Newer)])]);
        assert_eq!(rig.shown().len(), 1);
        if rejected {
            let no = member(1, MemberState::Rejected(Rejection::NotMember), DIRECT);
            rig.list(vec![listing(&a, &[no])]);
        } else {
            rig.list(vec![listing(&a, &[])]);
        }
        assert_eq!(rig.shown(), []);
        assert!(!names_file(&rig).friends.contains_key(&peer(1)), "{rejected}");
    }
}

#[test]
fn a_friend_in_two_networks_keeps_the_other_and_after_a_restart() {
    let (a, b) = (network("A"), network("B"));
    let names = names_in(&[&a, &b], &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a, &b], &names);
    rig.list(vec![
        listing(&a, &[versioned(1, OtherVersion::Newer)]),
        listing(&b, &[versioned(1, OtherVersion::Newer)]),
    ]);
    // It is gone from one network only.
    rig.list(vec![
        listing(&a, &[]),
        listing(&b, &[versioned(1, OtherVersion::Newer)]),
    ]);
    let _ = rig.view();
    let file = names_file(&rig);
    assert_eq!(
        file.friends[&peer(1)].networks.iter().copied().collect::<Vec<_>>(),
        [id(&b)]
    );

    // After a restart it says its name in one network: both are kept.
    let names = names_in(&[&a, &b], &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a, &b], &names);
    rig.list(vec![listing(&a, &[verified(1)]), listing(&b, &[])]);
    rig.hear(1, says("Bea"));
    let _ = rig.view();
    let file = names_file(&rig);
    assert_eq!(file.friends[&peer(1)].name, "Bea");
    assert_eq!(
        file.friends[&peer(1)].networks,
        std::collections::BTreeSet::from([id(&a), id(&b)])
    );
}

#[test]
fn a_friend_that_says_nothing_keeps_its_entry_and_is_shown_unnamed() {
    let a = network("A");
    let names = names_with(&a, &[(1, "Anna")]);
    let rig = rig_in_with_names(&[&a], &names);
    rig.list(vec![listing(&a, &[verified(1)])]);
    rig.hear(1, says("Anna"));
    assert_eq!(rig.machine().name, "Anna");

    rig.hear(1, says(""));
    assert_eq!(rig.machine().name, "Unnamed");
    let file = names_file(&rig);
    assert_eq!(file.friends[&peer(1)].name, "Anna");

    rig.hear(1, says("Bea"));
    let _ = rig.view();
    assert_eq!(rig.machine().name, "Bea");
    assert_eq!(names_file(&rig).friends[&peer(1)].name, "Bea");
}

#[test]
fn names_that_change_every_second_are_written_once() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    rig.hear(1, says("Anna"));
    let _ = rig.view();
    assert_eq!(names_file(&rig).friends[&peer(1)].name, "Anna");
    for name in ["", "Bea", "", "Cleo", "", "Dan"] {
        rig.hear(1, says(name));
        let _ = rig.view();
        assert_eq!(
            names_file(&rig).friends[&peer(1)].name,
            "Anna",
            "a second write within a minute for {name:?}"
        );
    }
}

#[test]
fn a_copy_that_retries_after_another_changed_the_names_keeps_both() {
    let a = network("A");
    let rig = rig_in(&[&a]);
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    let theirs = names_with(&a, &[(2, "Theirs")]);
    std::fs::write(names_path(&rig), theirs.to_string()).unwrap();
    rig.send(Command::RetryNetwork);
    let _ = rig.view();
    assert_eq!(names_file(&rig).friends[&peer(2)].name, "Theirs", "not written before Started");

    rig.start();
    let (one, two) = (verified(1), versioned(2, OtherVersion::Newer));
    rig.list(vec![listing(&a, &[one, two])]);
    let view = rig.view();
    let shown = view.machines.iter().find(|machine| machine.peer == peer(2)).unwrap();
    assert_eq!(shown.name, "Theirs");
    assert_eq!(shown.state, MachineState::NewerVersion);

    rig.hear(1, says("Ours"));
    let _ = rig.view();
    let file = names_file(&rig);
    assert_eq!(file.friends[&peer(2)].name, "Theirs");
    assert_eq!(file.friends[&peer(1)].name, "Ours");
}

#[test]
fn nothing_is_written_before_started_or_while_in_use() {
    let (a, b) = (network("A"), network("B"));
    let names = names_in(&[&a, &b], &[(1, "Anna")]);
    let rig = rig(|deps, temp| {
        write(&deps.networks_path, &[&a]);
        std::fs::write(temp.join(NAMES), names.to_string()).unwrap();
    });
    let _ = rig.view();
    assert_eq!(names_file(&rig).friends[&peer(1)].networks.len(), 2, "before Started");
    (rig.news)(NodeNews::Failed(NodeProblem::InUse));
    let _ = rig.view();
    assert_eq!(names_file(&rig).friends[&peer(1)].networks.len(), 2, "while InUse");
    rig.start();
    let _ = rig.view();
    let file = names_file(&rig);
    assert_eq!(
        file.friends[&peer(1)].networks.iter().copied().collect::<Vec<_>>(),
        [id(&a)],
        "once Started, only the joined network is kept"
    );
}

#[test]
fn the_names_file_holds_no_code() {
    let a = network("A");
    let code = a.code.to_string();
    let rig = rig_in(&[&a]);
    rig.list(vec![listing(&a, &[verified(1)])]);
    rig.hear(1, says("Anna"));
    let _ = rig.view();
    let text = std::fs::read_to_string(names_path(&rig)).unwrap();
    assert!(text.contains("Anna"));
    assert!(!text.contains(&code), "the code is not in the file");
    assert!(!text.contains(&code.replace('-', "")), "the code is not in the file");
}
