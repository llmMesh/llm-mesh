//! The Network page, on its own snapshots.

mod dialogs;
mod pages;

use mesh_net::{InviteCode, NetworkId, PeerId};

use super::*;
use crate::core::state::{
    JoinError, LinkShown, Machine, MachineName, MachineState, NetworkName, NetworkView, NodeProblem,
    NodeState,
};
use crate::network::invitation::tests::WAY;
use crate::ui::pages::network::dialogs::NetworkDialog;

const IN_USE: &str = "Another copy of this app is using your networks";

fn peer(number: u8) -> PeerId {
    PeerId::from_bytes(&[0, 2, 1, number]).unwrap()
}

/// The element of this column in the row of the machine `number`.
fn cell(column: &str, number: u8) -> &'static str {
    id(format!("{column}-{}", peer(number)))
}

fn a_network() -> NetworkId {
    InviteCode::generate().network_id()
}

fn machine(number: u8, name: &str, state: MachineState, network: NetworkId) -> Machine {
    Machine {
        peer: peer(number),
        name: name.into(),
        mark: None,
        networks: vec![network],
        state,
        models: vec![],
        running: 0,
        waiting: 0,
        tokens_per_sec: None,
        // Only one with a direct link can have said how it is.
        link: match state {
            MachineState::NoDirectLink | MachineState::Offline => LinkShown::Nothing,
            MachineState::Connecting => LinkShown::Relayed,
            _ => LinkShown::Direct { lan: true, rtt_ms: Some(3) },
        },
    }
}

/// The network `Friends`, with these machines in it.
fn friends(network: NetworkId, engines: Vec<EngineEntry>, machines: Vec<Machine>) -> Snapshot {
    let network = NetworkView {
        networks: vec![NetworkName { id: network, name: "Friends".into() }],
        chosen: Some(network),
        node: NodeState::Online,
        sharing: true,
        machines,
        ..Default::default()
    };
    Snapshot { network, engines, ..stopped() }
}

/// The network of the design's picture: Anna is 1, Léa 2 and Marc 3.
fn example() -> Snapshot {
    let network = a_network();
    let anna = Machine {
        models: vec!["Qwen 9B".into()],
        running: 1,
        waiting: 2,
        tokens_per_sec: Some(18.0),
        link: LinkShown::Direct { lan: false, rtt_ms: Some(24) },
        ..machine(1, "Anna", MachineState::Answering, network)
    };
    let lea = machine(2, "Léa", MachineState::NoDirectLink, network);
    let marc = Machine {
        link: LinkShown::Direct { lan: true, rtt_ms: Some(3) },
        ..machine(3, "Marc", MachineState::NoModel, network)
    };
    let engines = loaded("Qwen 2B");
    let activity = Activity { average_tokens_per_sec: Some(41.0), ..Default::default() };
    Snapshot { activity, ..friends(network, engines, vec![anna, lea, marc]) }
}

/// `Friends`, which is chosen, and `Work`, with the id of each.
fn two_networks() -> (Snapshot, NetworkId, NetworkId) {
    let mut snapshot = example();
    let (friends, work) = (snapshot.network.networks[0].id, a_network());
    snapshot.network.networks.push(NetworkName { id: work, name: "Work".into() });
    (snapshot, friends, work)
}

fn with_node(node: NodeState) -> Snapshot {
    on_node(node, example())
}

/// `snapshot` as the core has it once this is what the node says: without a node nobody is
/// connected, and without the internet only those on the local network are.
fn on_node(node: NodeState, mut snapshot: Snapshot) -> Snapshot {
    snapshot.network.node = node;
    for one in &mut snapshot.network.machines {
        let stays = match node {
            NodeState::NoInternet => matches!(one.link, LinkShown::Direct { lan: true, .. }),
            NodeState::Failed(_) => false,
            _ => true,
        };
        if !stays {
            let gone = machine(0, "", MachineState::Offline, one.networks[0]);
            let (peer, name, mark) = (one.peer, one.name.clone(), one.mark.clone());
            *one = Machine { peer, name, mark, ..gone };
        }
    }
    snapshot
}

fn dialog(app: &App, cx: &mut VisualTestContext) -> Option<NetworkDialog> {
    app.view.read_with(cx, |view, _| view.dialog.as_ref().map(|dialog| dialog.asks))
}

fn resize(width: f32, cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(width), px(theme::WINDOW_SIZE.1)));
}

/// Who comes from a version that brought its own engine sees at once what to do.
#[gpui::test]
fn it_opens_on_the_engines_if_there_is_neither_one_nor_a_network(cx: &mut TestAppContext) {
    let in_a_network = |engines| friends(a_network(), engines, vec![]);
    for (snapshot, page, sent) in [
        (stopped(), Page::Engines, vec![Command::ShowEngines(true)]),
        (with_an_engine(), Page::Network, vec![]),
        (in_a_network(vec![]), Page::Network, vec![]),
        (in_a_network(loaded("a")), Page::Network, vec![]),
    ] {
        let (app, cx) = opened(snapshot, cx);
        assert_eq!(app.page(cx), page);
        assert_eq!(app.sent(), sent);
        for later in [in_a_network(loaded("a")), stopped()] {
            app.publish(later, cx);
            assert_eq!(app.page(cx), page, "nobody is taken away from a page");
        }
    }
}

#[gpui::test]
fn alone_the_page_is_this_machine_and_a_card(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    assert_eq!(app.page(cx), Page::Network);
    for text in [
        "This machine",
        "Share models with friends",
        "Create a network and send its code, or join one.",
        "Create network",
        "Join network",
    ] {
        assert!(shows(text, cx), "{text}");
    }
    let tiles = ["tile-Engines running", "tile-Models", "tile-Endpoint"].map(|id| bounds(id, cx));
    let card = bounds("share-card", cx);
    assert!(tiles.iter().all(|tile| tile.bottom() < card.top()));
    let values = ["running-value", "models-value", "endpoint-value"].map(|id| text_of(id, cx));
    assert_eq!(values, ["0", "0", "127.0.0.1:4010/v1"]);
    assert!(!is_there("machines-table", cx));
    // The accent is on Create network and on nothing else.
    assert_eq!(accented(cx), [bounds("create", cx)]);

    app.publish(with_an_engine(), cx);
    let values = ["running-value", "models-value"].map(|id| text_of(id, cx));
    assert_eq!(values, ["1", "1"]);
    press("ctrl-3 ctrl-1", cx);
    assert!(is_there("share-card", cx));
}

#[gpui::test]
fn the_buttons_of_the_card_ask_for_their_dialogs(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    click("create", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create));
    press("escape", cx);
    click("join", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join));
    press("escape", cx);
    cx.update(|window, cx| window.blur(cx));
    tab(STOPS_BEFORE_THE_PAGE + 2, cx); // there is the link to Engines too
    press("enter", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create), "by keyboard");
    press("escape tab space", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join), "by keyboard");
    assert_eq!(app.sent(), []);
}

#[gpui::test]
fn a_network_is_drawn_with_its_tiles_and_rows(cx: &mut TestAppContext) {
    let (_app, cx) = window(example(), cx);
    for text in [
        "Friends", "Machines online", "Models served", "Requests now", "Answer for my networks",
        "Join", "Create", "Invite",
    ] {
        assert!(shows(&format!("\"{text}\""), cx), "{text}");
    }
    let tiles = ["online-value", "served-value", "requests-value"].map(|id| text_of(id, cx));
    assert_eq!(tiles, ["3", "2", "3"]);
    for (line, texts) in [
        ("you".into(), ["You", "Qwen 2B", "Ready", "0", "41", "—"]),
        (peer(1).to_string(), ["Anna", "Qwen 9B", "Answering", "2", "18", "Direct · 24 ms"]),
        (peer(2).to_string(), ["Léa", "—", "No direct link", "—", "—", "—"]),
        (peer(3).to_string(), ["Marc", "—", "No model", "—", "—", "Local · 3 ms"]),
    ] {
        let cells = COLUMNS.map(|column| text_of(id(format!("{column}-{line}")), cx));
        assert_eq!(cells, texts);
    }
    let heads = COLUMNS.map(|column| text_of(id(format!("head-{column}")), cx));
    assert_eq!(heads, ["Name", "Model", "State", "Queue", "Speed", "Link"]);
    let lines = [
        "tile-Machines online", "head-name", "name-you", "sharing", cell("name", 1),
        cell("name", 2), cell("name", 3),
    ]
    .map(|id| bounds(id, cx));
    for pair in lines.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "{pair:?}");
    }
    assert!(!is_there("share-card", cx));
    assert!(!is_there("tile-Models", cx));
    assert!(!is_there("network-hint", cx));
    assert!(!shows("This machine", cx));
}

#[gpui::test]
fn each_state_of_a_machine_is_a_word_beside_a_dot(cx: &mut TestAppContext) {
    use MachineState::*;
    let network = a_network();
    let (app, cx) = window(friends(network, vec![], vec![]), cx);
    let (ok, busy) = cx.update(|_, cx| (cx.theme().success, cx.theme().warning));
    let grey = cx.update(|_, cx| theme::status_color(theme::StatusKind::Offline, cx));
    for (state, word, fill) in [
        (Ready, "Ready", Some(ok)),
        (Answering, "Answering", Some(ok)),
        (NoModel, "No model", Some(grey)),
        (NotSharing, "Not sharing", Some(grey)),
        (Connecting, "Connecting", Some(busy)),
        (NoDirectLink, "No direct link", None),
        (NotResponding, "Not responding", None),
        (Offline, "Offline", None),
        (OlderVersion, "Older version", None),
        (NewerVersion, "Newer version", None),
    ] {
        let machines = vec![machine(1, "Anna", state, network)];
        // This machine's own word is another one.
        let own = if state == NoModel { loaded("a") } else { vec![] };
        app.publish(friends(network, own, machines), cx);
        assert!(shows(&format!("\"{word}\""), cx), "{word}");
        let row = bounds(cell("machine", 1), cx);
        for color in [ok, busy, grey] {
            let has_dot = filled(color, cx).into_iter().any(|dot| inside(dot, row));
            assert_eq!(has_dot, fill == Some(color), "{word}");
        }
    }
    point_at(cell("state", 1), cx);
    assert!(!is_there("tooltip-Your routers don't let these two machines connect.", cx));
    let machines = vec![machine(1, "Anna", NoDirectLink, network)];
    app.publish(friends(network, vec![], machines), cx);
    point_at("name-you", cx);
    point_at(cell("state", 1), cx);
    assert!(is_there("tooltip-Your routers don't let these two machines connect.", cx));
    for (state, id) in [
        (
            OlderVersion,
            "tooltip-This friend's app is too old to connect with yours. Ask them to update it.",
        ),
        (
            NewerVersion,
            "tooltip-This friend's app is too new to connect with yours. Update your app.",
        ),
    ] {
        let machines = vec![machine(1, "Anna", state, network)];
        app.publish(friends(network, vec![], machines), cx);
        point_at("name-you", cx);
        point_at(cell("state", 1), cx);
        assert!(is_there(id, cx), "{state:?}");
    }
}

#[gpui::test]
fn the_switch_says_whether_this_machine_answers(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    click("sharing", cx);
    assert_eq!(app.sent(), [Command::SetSharing(false)]);
    // Title, Join, Create and Invite come before it.
    tab(STOPS_BEFORE_THE_PAGE + 5, cx);
    press("space", cx);
    assert_eq!(app.sent(), [Command::SetSharing(false)], "by Space");
    press("enter", cx);
    assert_eq!(app.sent(), [Command::SetSharing(false)], "by Enter");

    let mut off = example();
    off.network.sharing = false;
    app.publish(off, cx);
    press("space", cx);
    assert_eq!(app.sent(), [Command::SetSharing(true)], "the focus left the switch");
}

#[gpui::test]
fn the_name_of_the_only_network_is_text(cx: &mut TestAppContext) {
    let snapshot = example();
    let network = snapshot.network.networks[0].id;
    let (app, cx) = window(snapshot, cx);
    click("network-title", cx);
    assert!(!is_there("network-list", cx), "the title opens something");
    let [title, menu] = ["network-title", "network-menu"].map(|id| bounds(id, cx));
    assert!(title.right() <= menu.left(), "{menu:?} is not beside {title:?}");

    click("network-menu", cx);
    assert!(is_there("network-list", cx));
    assert!(!is_there(id(format!("network-{network}")), cx), "there is nothing to choose");
    click("leave-network", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Leave(network)));
    assert!(!is_there("network-list", cx), "the menu stays open");
    assert_eq!(app.sent(), []);
}

#[gpui::test]
fn one_of_several_networks_is_chosen_by_click(cx: &mut TestAppContext) {
    let (snapshot, friends, work) = two_networks();
    let (app, cx) = window(snapshot, cx);
    click("network-title", cx);
    let entry = |network: NetworkId| id(format!("network-{network}"));
    let [first, second, leave] =
        [entry(friends), entry(work), "leave-network"].map(|id| bounds(id, cx));
    assert!(first.bottom() <= second.top() && second.bottom() <= leave.top());
    let [menu, list] = ["network-menu", "network-list"].map(|id| bounds(id, cx));
    assert_eq!(menu.left(), list.left(), "the list is not under its button");
    click(entry(work), cx);
    assert_eq!(app.sent(), [Command::ChooseNetwork { id: work }]);
    assert!(!is_there("network-list", cx), "the list stays open");

    // A click on the title closes the list again, and so does one beside it.
    click("network-title", cx);
    assert!(is_there("network-list", cx));
    click("network-title", cx);
    assert!(!is_there("network-list", cx));
    click("network-title", cx);
    click("name-you", cx);
    assert!(!is_there("network-list", cx));
    assert_eq!(app.sent(), []);
}

#[gpui::test]
fn one_of_several_networks_is_chosen_by_keyboard(cx: &mut TestAppContext) {
    let (snapshot, friends, work) = two_networks();
    let (app, cx) = window(snapshot, cx);
    tab(STOPS_BEFORE_THE_PAGE + 1, cx);
    press("enter", cx);
    assert!(is_there("network-list", cx));
    press("tab tab enter", cx);
    assert_eq!(app.sent(), [Command::ChooseNetwork { id: work }]);
    assert!(!is_there("network-list", cx), "the list stays open");

    // The focus is on the title again.
    press("space", cx);
    assert!(is_there("network-list", cx), "the focus left the title");
    press("tab space", cx);
    assert_eq!(app.sent(), [Command::ChooseNetwork { id: friends }]);
    press("enter tab tab escape", cx);
    assert!(!is_there("network-list", cx), "Escape leaves the list open");
    press("enter tab tab tab enter", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Leave(friends)));
    // Tab stays in the list for as long as it is open.
    press("escape enter tab tab tab tab enter", cx);
    assert_eq!(app.sent(), [Command::ChooseNetwork { id: friends }]);
}

#[gpui::test]
fn the_buttons_of_the_title_ask_for_their_dialogs(cx: &mut TestAppContext) {
    let snapshot = example();
    let network = snapshot.network.networks[0].id;
    let (app, cx) = window(snapshot, cx);
    // The invitation opens once the core has it: the button only asks for it.
    let asked_for = |app: &App, cx: &mut VisualTestContext| (dialog(app, cx), app.sent());
    for (stop, button, asked) in [
        (2, "join", (Some(NetworkDialog::Join), vec![])),
        (3, "create", (Some(NetworkDialog::Create), vec![])),
        (4, "invite", (None, vec![Command::ShowInvitation { id: network }])),
    ] {
        click(button, cx);
        assert_eq!(asked_for(&app, cx), asked);
        press("escape ctrl-3 ctrl-1", cx);
        cx.update(|window, cx| window.blur(cx));
        tab(STOPS_BEFORE_THE_PAGE + stop, cx);
        press("enter", cx);
        assert_eq!(asked_for(&app, cx), asked, "by keyboard");
        press("escape", cx);
        cx.update(|window, cx| window.blur(cx));
    }
    // The page goes on as before.
    click("sharing", cx);
    assert_eq!(app.sent(), [Command::SetSharing(false)]);
    press("ctrl-2", cx);
    assert_eq!(app.page(cx), Page::Engines);
}

#[gpui::test]
fn only_invite_has_the_accent(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    for snapshot in [example(), with_node(NodeState::Failed(NodeProblem::Start))] {
        app.publish(snapshot, cx);
        assert_eq!(accented(cx), [bounds("invite", cx)]);
    }
}

#[gpui::test]
fn networks_are_locked_while_another_copy_uses_them(cx: &mut TestAppContext) {
    let (mut snapshot, ..) = two_networks();
    snapshot = on_node(NodeState::Failed(NodeProblem::InUse), snapshot);
    let network = snapshot.network.networks[0].id;
    let (app, cx) = window(snapshot.clone(), cx);
    const TOOLTIP: &str = "tooltip-Another copy of this app is using your networks";
    for control in ["network-title", "join", "create"] {
        assert!(!is_there(TOOLTIP, cx), "before {control}");
        point_at(control, cx);
        assert!(is_there(TOOLTIP, cx), "no reason on {control}");
        click(control, cx);
        assert_eq!(dialog(&app, cx), None, "{control}");
        assert!(!is_there("network-list", cx), "{control}");
        point_at("name-you", cx);
    }
    // They are no stops: the first one after the sidebar is Invite, then the switch.
    cx.update(|window, cx| window.blur(cx));
    tab(STOPS_BEFORE_THE_PAGE + 1, cx);
    press("enter", cx);
    assert_eq!(app.sent(), [Command::ShowInvitation { id: network }]);
    press("tab space", cx);
    assert_eq!(app.sent(), [Command::SetSharing(false)]);

    // With one network it is the button beside the title.
    snapshot.network.networks.truncate(1);
    app.publish(snapshot, cx);
    click("network-menu", cx);
    assert!(!is_there("network-list", cx));

    for problem in [NodeProblem::Identity, NodeProblem::Start, NodeProblem::Ended] {
        app.publish(with_node(NodeState::Failed(problem)), cx);
        click("join", cx);
        assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join), "{problem:?}");
        press("escape", cx);
        click("network-menu", cx);
        assert!(is_there("network-list", cx), "{problem:?}");
        click("name-you", cx);
    }
}

/// The menu goes with what could be done in it.
#[gpui::test]
fn an_open_menu_closes_when_the_networks_are_locked(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    click("network-menu", cx);
    assert!(is_there("network-list", cx));
    app.publish(with_node(NodeState::Failed(NodeProblem::InUse)), cx);
    assert!(!is_there("network-list", cx));
    app.publish(example(), cx);
    assert!(!is_there("network-list", cx), "it opens again by itself");
    // The focus was in it. Tab starts at the first stop of the window again.
    press("tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Engines);
}

#[gpui::test]
fn what_is_wrong_with_the_network_is_under_the_table(cx: &mut TestAppContext) {
    let (app, cx) = window(with_node(NodeState::NoInternet), cx);
    assert!(shows("No internet connection", cx));
    assert!(!is_there("retry-network", cx));
    for (problem, text) in [
        (NodeProblem::InUse, IN_USE),
        (
            NodeProblem::Identity,
            "This machine's identity can't be used. Check identity.key in the settings folder.",
        ),
        (NodeProblem::Start, "The connection to your networks couldn't be started"),
        (NodeProblem::Ended, "The connection to your networks has ended"),
    ] {
        app.publish(with_node(NodeState::Failed(problem)), cx);
        assert!(shows(text, cx), "{text}");
        let [table, hint, retry] =
            ["machines-table", "network-hint", "retry-network"].map(|id| bounds(id, cx));
        assert!(table.bottom() <= hint.top() && hint.right() <= retry.left(), "{problem:?}");
        assert!(is_there(cell("name", 3), cx), "the machines are gone");
        click("retry-network", cx);
        assert_eq!(app.sent(), [Command::RetryNetwork], "{problem:?}");
    }
    press("shift-tab enter", cx); // the last stop of the window
    assert_eq!(app.sent(), [Command::RetryNetwork], "by keyboard");
}

#[gpui::test]
fn a_network_without_others_says_so_under_your_row(cx: &mut TestAppContext) {
    let mut snapshot = friends(a_network(), vec![], vec![]);
    let (app, cx) = window(snapshot.clone(), cx);
    assert!(shows("Nobody else is here yet. Send the code to a friend.", cx));
    assert!(bounds("name-you", cx).bottom() <= bounds("network-hint", cx).top());
    snapshot.network.node = NodeState::Looking;
    app.publish(snapshot, cx);
    assert!(shows("Looking for others. This can take up to a minute.", cx));
    app.publish(example(), cx);
    assert!(!is_there("network-hint", cx));
}

/// The switch is this row's, wherever the others are and however many.
#[gpui::test]
fn the_focus_and_the_tooltips_stay_with_their_row(cx: &mut TestAppContext) {
    const TOOLTIP: &str = "tooltip-Marc";
    let snapshot = example();
    let (app, cx) = window(snapshot.clone(), cx);
    tab(STOPS_BEFORE_THE_PAGE + 5, cx);
    let mut changed = snapshot.clone();
    changed.network.machines.remove(0);
    app.publish(changed, cx);
    press("space", cx);
    assert_eq!(app.sent(), [Command::SetSharing(false)], "the focus left the switch");

    app.publish(snapshot.clone(), cx);
    point_at(cell("name", 3), cx);
    assert!(is_there(TOOLTIP, cx));
    // Another speed is published every second, which must not take the tooltip away.
    let mut faster = snapshot;
    faster.network.machines[0].tokens_per_sec = Some(19.0);
    app.publish(faster, cx);
    assert!(is_there(TOOLTIP, cx), "the tooltip flickers");
}

const COLUMNS: [&str; 6] = ["name", "model", "state", "queue", "speed", "link"];

#[gpui::test]
fn queue_and_speed_give_way_in_a_narrow_window(cx: &mut TestAppContext) {
    let network = a_network();
    let many = Machine {
        models: vec!["Qwen2.5 Coder 7B".into()],
        waiting: 12,
        tokens_per_sec: Some(118.0),
        link: LinkShown::Direct { lan: false, rtt_ms: Some(24) },
        ..machine(1, "Anna's PC", MachineState::Answering, network)
    };
    let slow = Machine {
        models: vec!["Llama 3.1 8B".into()],
        ..machine(2, "Marc", MachineState::NotResponding, network)
    };
    let engines = loaded("Qwen2.5 3B");
    let (_app, cx) = window(friends(network, engines, vec![many, slow]), cx);
    for (width, has_queue, has_speed) in [
        (1600.0, true, true),
        (theme::WINDOW_SIZE.0, true, true),
        (theme::MACHINE_SPEED_MIN_WINDOW_WIDTH, true, true),
        (theme::MACHINE_SPEED_MIN_WINDOW_WIDTH - 1.0, true, false),
        (theme::QUEUE_MIN_WINDOW_WIDTH, true, false),
        (theme::QUEUE_MIN_WINDOW_WIDTH - 1.0, false, false),
        (theme::WINDOW_MIN_SIZE.0, false, false),
    ] {
        resize(width, cx);
        let table = bounds("machines-table", cx);
        assert!(table.right() <= px(width - theme::CONTENT_PADDING), "at {width}");
        let ids = [String::from("head"), "you".into(), peer(1).to_string(), peer(2).to_string()];
        let lines = ids.each_ref().map(|line| {
            COLUMNS.map(|column| {
                let of_head = format!("head-{column}");
                let name = if line == "head" { of_head } else { format!("{column}-{line}") };
                cx.debug_bounds(id(name))
            })
        });
        for line in lines {
            let has = [true, true, true, has_queue, has_speed, true];
            assert_eq!(line.map(|cell| cell.is_some()), has, "at {width}");
            let cells: Vec<_> = line.into_iter().flatten().collect();
            for pair in cells.windows(2) {
                assert!(pair[0].right() < pair[1].left(), "{pair:?} at {width}");
            }
            assert!(cells.last().unwrap().right() <= table.right() - px(theme::SPACE_LG));
        }
        // Every column starts where its header does; the names have the dot before them.
        for column in 1..COLUMNS.len() {
            let lefts = lines.map(|line| line[column].map(|cell| cell.left()));
            assert_eq!(lefts, [lefts[0]; 4], "column {column} at {width}");
        }
        for (cell, text, text_size) in [
            (lines[2][0], "Anna's PC", theme::TEXT_BODY),
            (lines[2][1], "Qwen2.5 Coder 7B", theme::TEXT_BODY),
            (lines[3][2], "Not responding", theme::TEXT_SECONDARY),
            (lines[2][5], "Direct · 24 ms", theme::TEXT_SECONDARY),
        ] {
            let needed = needed(text, text_size, cx);
            let cell = cell.unwrap().size.width;
            assert!(needed <= cell, "{text} needs {needed:?} of {cell:?} at {width}");
        }
    }
}

#[gpui::test]
fn a_long_name_is_cut_and_has_its_tooltip(cx: &mut TestAppContext) {
    let name = "W".repeat(64);
    let network = a_network();
    let wide = Machine {
        models: vec!["M".repeat(64)],
        ..machine(1, &name, MachineState::Ready, network)
    };
    let short = Machine {
        models: vec!["Qwen".into()],
        ..machine(2, "Marc", MachineState::Ready, network)
    };
    let mut snapshot = friends(network, loaded("a"), vec![wide, short]);
    snapshot.network.networks[0].name = "N".repeat(64);
    let (app, cx) = window(snapshot.clone(), cx);
    for width in [theme::WINDOW_SIZE.0, theme::WINDOW_MIN_SIZE.0] {
        resize(width, cx);
        for column in ["name", "model", "machine"] {
            let [wide, short] = [1, 2].map(|number| bounds(cell(column, number), cx));
            assert_eq!(wide.size.height, short.size.height, "{column} at {width}");
        }
        let [name, model, state] =
            ["name", "model", "state"].map(|column| bounds(cell(column, 1), cx));
        assert!(name.right() < model.left() && model.right() < state.left(), "at {width}");
    }
    // The title leaves the buttons whole, with one network and with two.
    let mut two = snapshot.clone();
    two.network.networks.push(NetworkName { id: a_network(), name: "Work".into() });
    for snapshot in [snapshot, two] {
        app.publish(snapshot, cx);
        let [title, menu, join, invite] =
            ["network-title", "network-menu", "join", "invite"].map(|id| bounds(id, cx));
        assert!(title.right() <= menu.right() && menu.right() < join.left(), "{title:?} {menu:?}");
        assert!(invite.right() <= px(theme::WINDOW_MIN_SIZE.0 - theme::CONTENT_PADDING));
    }
    for (cell, text) in [
        (cell("name", 1), name),
        // As much of a model's as others may put there.
        (cell("model", 1), format!("{}…", "M".repeat(60))),
        ("network-title", "N".repeat(64)),
    ] {
        let tooltip = id(format!("tooltip-{text}"));
        assert!(!is_there(tooltip, cx));
        point_at(cell, cx);
        assert!(is_there(tooltip, cx), "no tooltip with {text}");
    }
}

#[gpui::test]
fn how_many_more_models_there_are_is_never_cut(cx: &mut TestAppContext) {
    let network = a_network();
    let has = |number, models: &[&str]| Machine {
        models: models.iter().map(|model| model.to_string()).collect(),
        ..machine(number, "Anna", MachineState::Ready, network)
    };
    let long = "M".repeat(64);
    let machines = vec![has(1, &["a", "b", "c"]), has(2, &[&long, "z"]), has(3, &["a"])];
    let (_app, cx) = window(friends(network, loaded("a"), machines), cx);
    for width in [theme::WINDOW_SIZE.0, theme::WINDOW_MIN_SIZE.0] {
        resize(width, cx);
        for (number, more) in [(1, " +2"), (2, " +1")] {
            let [model, more_at, state] =
                ["model", "more", "state"].map(|column| bounds(cell(column, number), cx));
            assert!(inside(more_at, model), "{more_at:?} leaves {model:?} at {width}");
            assert!(model.right() < state.left(), "{model:?} runs into {state:?} at {width}");
            assert!(needed(more, theme::TEXT_BODY, cx) <= more_at.size.width, "at {width}");
        }
        assert!(!is_there(cell("more", 3), cx));
        let heights = [1, 2, 3].map(|number| bounds(cell("machine", number), cx).size.height);
        assert_eq!(heights, [heights[0]; 3]);
    }
    assert_eq!(text_of(cell("model", 1), cx), "a +2");
    point_at(cell("model", 1), cx);
    assert!(is_there("tooltip-a\nb\nc", cx));
}

/// What the pictures show, by name. All machines and models in them are invented.
pub(super) fn picture(name: &str) -> Snapshot {
    match name {
        "alone" => Snapshot { engines: loaded("Qwen 2B"), ..stopped() },
        "joined" => busy(),
        "two-networks" | "two-networks-in-use" => {
            let mut snapshot = busy();
            let work = NetworkName { id: a_network(), name: "Work".into() };
            snapshot.network.networks.push(work);
            match name {
                "two-networks" => snapshot,
                _ => on_node(NodeState::Failed(NodeProblem::InUse), snapshot),
            }
        }
        "no-internet" => on_node(NodeState::NoInternet, busy()),
        "node-failed" => on_node(NodeState::Failed(NodeProblem::InUse), busy()),
        "inviting" => dialogs::inviting(busy(), "Friends"),
        "inviting-with-way" => dialogs::inviting_to(&format!("+{WAY}"), busy(), "Friends"),
        "bad-code" => {
            let reason = "The code is not complete: 9 of 32 characters".into();
            dialogs::refused(busy(), JoinError::Code(reason))
        }
        "bad-name" => dialogs::refused(busy(), JoinError::Name("There is no name")),
        "too-many" => dialogs::refused(busy(), JoinError::TooMany),
        "pages" => pages::busy(),
        "identity" => on_node(NodeState::Failed(NodeProblem::Identity), busy()),
        "same-names" => same_names(a_network()),
        "nobody" => friends(a_network(), vec![], vec![]),
        "all-states" => {
            use MachineState::*;
            let network = a_network();
            let all = [
                ("Anna", Ready), ("Bea", Answering), ("Chloé", NotSharing), ("Dora", Connecting),
                ("Emil", NoDirectLink), ("Finn", NotResponding), ("Gus", Offline),
                ("The machine whose owner gave it a very, very long name", NoModel),
            ];
            let long = "Some-Very-Long-Model-Name-35B-Instruct-Q4_K_M";
            let machines = (1..).zip(all).map(|(number, (name, state))| Machine {
                models: match state {
                    Ready => vec![long.into()],
                    Answering => vec![long.into(), "Qwen 2B".into(), "Qwen 9B".into()],
                    _ => vec![],
                },
                ..machine(number, name, state, network)
            });
            friends(network, vec![], machines.collect())
        }
        other => engines::picture(other),
    }
}

/// The design's picture with a machine more.
fn busy() -> Snapshot {
    let mut snapshot = example();
    let network = snapshot.network.networks[0].id;
    let paul = Machine {
        models: vec!["Mistral 7B".into()],
        tokens_per_sec: Some(6.4),
        link: LinkShown::Direct { lan: false, rtt_ms: Some(118) },
        ..machine(4, "Paul", MachineState::Ready, network)
    };
    let zoe = machine(5, "Zoé", MachineState::Connecting, network);
    snapshot.network.machines.extend([paul, zoe]);
    snapshot
}

/// Two machines of one name, and two of another that is too long for its column.
fn same_names(network: NetworkId) -> Snapshot {
    let named = |number, name: &str, end: &str| {
        let mark = format!(" · {end}");
        let one = machine(number, &format!("{name}{mark}"), MachineState::Ready, network);
        Machine { mark: Some(mark), models: vec!["Qwen 9B".into()], ..one }
    };
    let long = "The machine under the desk in the room at the back";
    let machines = vec![
        named(1, "Anna's PC", "Kx3f"),
        named(2, "Anna's PC", "p7Qd"),
        named(3, long, "9aZr"),
        named(4, long, "WmWM"),
    ];
    friends(network, loaded("a"), machines)
}

#[gpui::test]
fn what_tells_two_machines_of_one_name_apart_is_never_cut(cx: &mut TestAppContext) {
    let (_app, cx) = window(same_names(a_network()), cx);
    for width in [theme::WINDOW_SIZE.0, theme::WINDOW_MIN_SIZE.0] {
        resize(width, cx);
        for (number, mark) in [(1, " · Kx3f"), (2, " · p7Qd"), (3, " · 9aZr"), (4, " · WmWM")] {
            let [name, mark_at, model] =
                ["name", "mark", "model"].map(|column| bounds(cell(column, number), cx));
            assert!(inside(mark_at, name), "{mark_at:?} leaves {name:?} at {width}");
            assert!(name.right() < model.left(), "{name:?} runs into {model:?} at {width}");
            assert!(needed(mark, theme::TEXT_BODY, cx) <= mark_at.size.width, "at {width}");
        }
    }
    let whole = "tooltip-The machine under the desk in the room at the back · 9aZr";
    point_at(cell("name", 3), cx);
    assert!(is_there(whole, cx));
    assert!(text_of(cell("name", 3), cx).ends_with(" · 9aZr"));
}

/// The way out is at its end.
#[gpui::test]
fn a_long_hint_is_wrapped_and_not_cut(cx: &mut TestAppContext) {
    let (app, cx) = window(with_node(NodeState::Failed(NodeProblem::Ended)), cx);
    resize(theme::WINDOW_MIN_SIZE.0, cx);
    let one_line = bounds("network-hint", cx).size.height;
    app.publish(with_node(NodeState::Failed(NodeProblem::Identity)), cx);
    let [hint, retry] = ["network-hint", "retry-network"].map(|id| bounds(id, cx));
    assert!(hint.size.height >= one_line * 2.0, "{hint:?}");
    assert!(hint.right() <= retry.left(), "{hint:?} runs into {retry:?}");
}

#[gpui::test]
fn the_button_of_an_open_menu_has_a_fill_of_paper(cx: &mut TestAppContext) {
    let (_app, cx) = window(two_networks().0, cx);
    let selected = cx.update(|_, cx| cx.theme().sidebar_accent);
    let button = bounds("network-menu", cx);
    assert!(!filled(selected, cx).contains(&button));
    click("network-menu", cx);
    assert!(filled(selected, cx).contains(&button));
}

/// Shows the page in a real window, for pictures of it. The window does not take the focus.
/// `PICTURE` names what it shows, `PICTURE_SECONDS` for how long, and `PICTURE_KEYS` the keys
/// that this window is to behave as if they had been pressed. Among those, `text:a_b` types `a b`,
/// and `then:` with the name of another picture has the core publish that one. `PICTURE_FRAMES` is
/// how many frames are timed after that: what the processor does for each, without the graphics
/// card.
#[test]
#[ignore = "opens a window on the screen"]
fn a_real_window_for_pictures() {
    let name = std::env::var("PICTURE").expect("PICTURE names what to show");
    let seconds = std::env::var("PICTURE_SECONDS").expect("PICTURE_SECONDS says for how long");
    let seconds = Duration::from_secs(seconds.parse().expect("a number of seconds"));
    let keys = id(std::env::var("PICTURE_KEYS").unwrap_or_default());
    let (core, _commands) = CoreHandle::recording(picture(&name));
    let (updates, receiver) = unbounded();
    gpui_platform::application().with_assets(gpui_kit_assets::Assets).run(move |cx| {
        theme::install(cx);
        let (width, height) = theme::WINDOW_SIZE;
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            focus: false,
            ..gpui_component::TitleBar::window_options()
        };
        let window = cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| AppView::new(core, receiver, window, cx));
            bind_pages(&view, cx);
            cx.new(|cx| Root::new(view, window, cx))
        });
        cx.spawn(async move |cx| {
            let window: gpui::AnyWindowHandle = window.await.expect("a window").into();
            let press = |key: &'static str| Keystroke::parse(key).expect("a key");
            for step in keys.split_whitespace() {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                if let Some(next) = step.strip_prefix("then:") {
                    updates.unbounded_send(Arc::new(picture(next))).unwrap();
                    continue;
                }
                let pressed: Vec<_> = match step.strip_prefix("text:") {
                    Some(text) => {
                        let typed = |c: char| Keystroke {
                            key_char: Some(if c == '_' { ' ' } else { c }.into()),
                            ..press("a")
                        };
                        text.chars().map(typed).collect()
                    }
                    None => vec![press(step)],
                };
                for key in pressed {
                    let released = KeyUpEvent { keystroke: key.clone() };
                    let both = window.update(cx, |_, window, cx| {
                        window.dispatch_keystroke(key, cx);
                        window.dispatch_event(gpui::PlatformInput::KeyUp(released), cx);
                    });
                    both.unwrap();
                }
            }
            if let Ok(frames) = std::env::var("PICTURE_FRAMES") {
                let mut times: Vec<_> = (0..frames.parse().expect("a number of frames"))
                    .map(|_| {
                        let frame = window.update(cx, |_, window, cx| {
                            window.refresh();
                            let begun = std::time::Instant::now();
                            window.draw(cx).clear(cx);
                            begun.elapsed()
                        });
                        frame.unwrap()
                    })
                    .collect();
                times.sort();
                let (middle, longest) = (times[times.len() / 2], times[times.len() - 1]);
                println!("{name}: {middle:.1?} a frame, {longest:.1?} at most");
            }
            cx.background_executor().timer(seconds).await;
            drop(updates); // kept until here, because without it the view quits
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
