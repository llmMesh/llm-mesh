//! The dialogs that create, join, invite to and leave a network. A failure never prints a code.

#[cfg(windows)]
use gpui::PlatformInput;

use super::*;
use crate::core::state::Invitation;
use crate::network::invitation::Hidden;

/// The design's, of no network that there is.
const CODE: &str = "0400-20G3-0G2G-C1R8-1450-P30D-1R7M-WRRP";
const WHO_CAN: &str = "Anyone with this code can use the models of every machine in this network, \
                       and any machine that answers can read the question.";
const TO_REMOVE: &str = "To remove someone, create a new network.";
const ITS_ADDRESS: &str = "It also holds this computer's internet address, so that the first meeting is \
                           quicker. Send it only to people you trust.";

/// The network that `CODE` is of.
fn its_id() -> NetworkId {
    InviteCode::parse(CODE).unwrap().network_id()
}

/// `snapshot` with one network more, which is chosen.
fn with_network(mut snapshot: Snapshot, id: NetworkId, name: &str) -> Snapshot {
    snapshot.network.networks.push(NetworkName { id, name: name.into() });
    snapshot.network.chosen = Some(id);
    snapshot
}

/// In the network of `CODE` alone.
fn in_its_network(name: &str) -> Snapshot {
    let mut snapshot = friends(its_id(), loaded("a"), vec![]);
    snapshot.network.networks[0].name = name.into();
    snapshot
}

/// `snapshot` while the invitation to the network it shows is open, with `CODE` in it. Where this
/// machine is is not known.
pub(super) fn inviting(mut snapshot: Snapshot, name: &str) -> Snapshot {
    snapshot.network.invitation = Some(Invitation {
        id: snapshot.network.chosen.unwrap(),
        name: name.into(),
        text: Hidden::new(format!("{name}: {CODE}")),
        code: Hidden::new(CODE),
        way: None,
    });
    snapshot
}

/// The same once that is known.
pub(super) fn inviting_to(way: &str, snapshot: Snapshot, name: &str) -> Snapshot {
    let mut snapshot = inviting(snapshot, name);
    let invitation = snapshot.network.invitation.as_mut().unwrap();
    invitation.text = Hidden::new(format!("{name}: {CODE} {way}"));
    invitation.way = Some(Hidden::new(way));
    snapshot
}

/// Of as many characters as there can be, and all of the widest.
fn longest_way() -> String {
    format!("+{}", "W".repeat(306))
}

pub(super) fn refused(mut snapshot: Snapshot, error: JoinError) -> Snapshot {
    snapshot.network.join_error = Some(error);
    snapshot
}

fn in_use(snapshot: Snapshot) -> Snapshot {
    on_node(NodeState::Failed(NodeProblem::InUse), snapshot)
}

fn creates(name: &str) -> Command {
    Command::CreateNetwork { name: name.into() }
}

fn joins(name: &str, text: &str) -> Command {
    Command::JoinNetwork { name: name.into(), text: text.into() }
}

#[gpui::test]
fn a_network_needs_a_name(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    click("create", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create));
    assert!(shows("Create a network", cx));
    assert_eq!(focused(cx), "Name");
    for blank in ["", "  "] {
        cx.simulate_input(blank);
        press("enter", cx);
        assert_eq!(text_of("network-name-note", cx), "There is no name");
        let [field, note] = ["network-name", "network-name-note"].map(|id| bounds(id, cx));
        assert!(field.bottom() <= note.top(), "{note:?} is not under {field:?}");
    }
    assert_eq!(app.sent(), []);
    cx.simulate_input("F");
    assert!(!is_there("network-name-note", cx), "it stays while the name is typed");
    press("ctrl-a backspace", cx);
    click("confirm-create", cx);
    assert!(is_there("network-name-note", cx), "by the button");
    assert_eq!(app.sent(), []);
}

#[gpui::test]
fn a_created_network_goes_on_to_its_invitation(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    click("create", cx);
    cx.simulate_input("Friends");
    press("enter", cx);
    assert_eq!(app.sent(), [creates("Friends")]);
    // Until the core has answered, asking again asks for nothing more.
    press("enter", cx);
    click("confirm-create", cx);
    app.publish(with_an_engine(), cx);
    press("enter", cx);
    assert_eq!(app.sent(), []);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create), "it does not wait");

    app.publish(inviting(in_its_network("Friends"), "Friends"), cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Invite(its_id())));
    assert!(!is_there("network-name", cx) && is_there("invite-code", cx));
    assert_eq!(app.sent(), []);
    // One Enter too many copies no code that nobody asked for.
    press("enter", cx);
    assert!(cx.read_from_clipboard().is_none() && !is_there("notice-copied", cx));
}

/// The invitation opens by itself, but the network is there without it too.
#[gpui::test]
fn a_new_network_that_is_there_and_chosen_is_created(cx: &mut TestAppContext) {
    let before = in_its_network("Friends");
    let (app, cx) = window(before.clone(), cx);
    click("create", cx);
    cx.simulate_input("Work");
    press("enter", cx);
    assert_eq!(app.sent(), [creates("Work")]);
    let new = a_network();
    let mut not_chosen = with_network(before.clone(), new, "Work");
    not_chosen.network.chosen = Some(its_id());
    app.publish(not_chosen, cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create));
    app.publish(with_network(before, new, "Work"), cx);
    assert_eq!((dialog(&app, cx), app.sent()), (None, vec![]));
}

/// While the core has not yet forgotten its last error, what was asked for waits to be sent.
#[gpui::test]
fn an_edit_takes_back_what_is_not_sent_yet(cx: &mut TestAppContext) {
    let before = example();
    let (app, cx) = window(before.clone(), cx);
    let reason = JoinError::Name("The name is longer than 40 characters");
    click("create", cx);
    cx.simulate_input("Long");
    press("enter", cx);
    app.publish(refused(before.clone(), reason.clone()), cx);
    press("enter", cx);
    cx.simulate_input("er");
    app.sent();
    app.publish(before.clone(), cx);
    assert!(app.sent().is_empty(), "a text that is still being typed was sent");
    press("enter", cx);
    assert_eq!(app.sent(), [creates("Longer")]);
    press("escape", cx);
    app.publish(before.clone(), cx);

    click("join", cx);
    paste(&format!("Friends: {CODE}"), cx);
    press("enter", cx);
    app.publish(refused(before.clone(), reason), cx);
    press("enter end", cx);
    cx.simulate_input("x");
    app.sent();
    app.publish(before.clone(), cx);
    assert!(app.sent().is_empty(), "a text that is still being typed was sent");
}

/// Whoever presses the button of the dialog gets what Enter gives.
#[gpui::test]
fn the_buttons_do_what_enter_does(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    click("create", cx);
    cx.simulate_input("Work");
    click("confirm-create", cx);
    assert_eq!(app.sent(), [creates("Work")]);
    press("escape", cx);
    app.sent();
    click("join", cx);
    cx.simulate_input(CODE);
    click("confirm-join", cx);
    assert!(app.sent() == [joins("", CODE)]);
}

#[gpui::test]
fn what_the_core_has_against_a_new_network_is_said(cx: &mut TestAppContext) {
    let before = example();
    const REASON: &str = "The name is longer than 40 characters";
    let (app, cx) = window(before.clone(), cx);
    click("create", cx);
    cx.simulate_input("Long");
    press("enter", cx);
    app.sent();
    app.publish(refused(before.clone(), JoinError::Name(REASON)), cx);
    assert_eq!(text_of("network-name-note", cx), REASON);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create));

    cx.simulate_input("er");
    assert_eq!(app.sent(), [Command::ClearJoinError]);
    assert!(!is_there("network-name-note", cx), "before the core has heard of the edit");
    // What the core says to the next name must be told from what it said to this one.
    press("enter enter", cx);
    assert_eq!(app.sent(), []);
    app.publish(before.clone(), cx);
    assert_eq!(app.sent(), [creates("Longer")]);
    app.publish(refused(before.clone(), JoinError::Name(REASON)), cx);
    assert!(is_there("network-name-note", cx), "the same answer again");

    // Asked again as it is, it is asked anew.
    press("enter", cx);
    assert_eq!(app.sent(), [Command::ClearJoinError]);
    app.publish(before.clone(), cx);
    assert_eq!(app.sent(), [creates("Longer")]);
    app.publish(refused(before.clone(), JoinError::TooMany), cx);
    let error = "This machine is in 8 networks, the most it can be in. Leave one first.";
    assert_eq!(text_of("dialog-error", cx), error);
    assert!(!is_there("network-name-note", cx));
    let [name, error, button] =
        ["network-name", "dialog-error", "confirm-create"].map(|id| bounds(id, cx));
    assert!(name.bottom() <= error.top() && error.bottom() <= button.top());
}

/// Nothing of what was wrong, asked or typed is there when the dialog is opened again.
#[gpui::test]
fn a_dialog_starts_afresh_each_time(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    let close: [fn(&mut VisualTestContext); 3] = [
        |cx| press("escape", cx),
        |cx| click("cancel-dialog", cx),
        |cx| click("sharing", cx), // beside it
    ];
    for close in close {
        click("join", cx);
        paste(&format!("Friends: {CODE}"), cx);
        press("tab ctrl-a", cx);
        cx.simulate_input("Mine");
        close(cx);
        assert_eq!(dialog(&app, cx), None);
        assert_eq!(app.sent(), [], "nothing was asked for");
        assert!(!shows(CODE, cx) && !shows("0400", cx), "the code is still there");

        click("join", cx);
        assert!(text_in("Invitation or code", cx).is_empty());
        assert!(text_in("Name", cx).is_empty());
        cx.simulate_input("0400");
        press("enter", cx);
        app.sent();
        app.publish(refused(example(), JoinError::Code("No good".into())), cx);
        assert!(shows("No good", cx));
        close(cx);
        assert_eq!(app.sent(), [Command::ClearJoinError]);
        // The core has not heard of that yet.
        click("join", cx);
        assert!(!shows("No good", cx), "an error of the last time");
        app.publish(example(), cx);
        press("escape", cx);
        assert_eq!(app.sent(), []);
    }
}

/// A press beside a dialog closes it, and the second one of a double click is beside it.
#[gpui::test]
fn a_double_click_opens_a_dialog_and_leaves_it_open(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    for count in [1, 2] {
        nth_click("create", count, cx);
        assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create));
    }
    nth_click("create", 1, cx);
    assert_eq!(dialog(&app, cx), None);
}

/// Not only off the screen: a field also has what was in it before the last edits.
#[gpui::test]
fn what_was_typed_is_dropped_with_the_dialog(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    let close: [fn(&App, &mut VisualTestContext); 4] = [
        |_, cx| press("escape", cx),
        |_, cx| click("cancel-dialog", cx),
        |app, cx| {
            press("enter", cx);
            app.publish(with_network(example(), its_id(), "Friends"), cx);
        },
        |app, cx| {
            press("enter", cx);
            app.publish(in_use(example()), cx);
        },
    ];
    for (number, close) in close.into_iter().enumerate() {
        app.publish(example(), cx);
        click("join", cx);
        paste(CODE, cx);
        let fields = app.view.read_with(cx, |view, _| view.dialog.as_ref().unwrap().fields());
        assert!(fields.iter().all(|field| field.upgrade().is_some()));
        close(&app, cx);
        cx.run_until_parked();
        assert_eq!(dialog(&app, cx), None, "after {number}");
        let is_gone = fields.iter().all(|field| field.upgrade().is_none());
        assert!(is_gone, "a field is still there after {number}");
    }
}

#[gpui::test]
fn the_invitation_shows_the_code_and_who_can_use_it(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    assert!(!shows("0400", cx));
    click("invite", cx);
    assert_eq!(app.sent(), [Command::ShowInvitation { id: its_id() }]);
    assert_eq!(dialog(&app, cx), None, "the snapshot decides whether it is open");
    app.publish(inviting(in_its_network("Friends"), "Friends"), cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Invite(its_id())));
    assert_eq!(text_of("dialog-title", cx), "Invite to Friends");
    assert!(text_of("invite-code", cx) == CODE, "not the code in its groups");
    assert!(shows(WHO_CAN, cx) && shows(TO_REMOVE, cx));

    // Enter that is held, or pressed once too often, on what opened it does nothing here.
    assert_eq!(focused(cx), "Invite to Friends", "a button has the focus");
    press("enter space enter", cx);
    assert!(cx.read_from_clipboard().is_none() && !is_there("notice-copied", cx));
    assert_eq!((dialog(&app, cx), app.sent()), (Some(NetworkDialog::Invite(its_id())), vec![]));
    press("tab", cx);
    assert_eq!(focused(cx), "Copy invitation");
    press("enter", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(copied == Some(format!("Friends: {CODE}")), "another text was copied");
    assert!(is_there("notice-copied", cx));
    assert!(is_there("invite-code", cx), "copying closes it");
    assert_eq!(app.sent(), []);
}

/// Whoever is about to copy it, or reads it, must not have it move away.
#[gpui::test]
fn the_invitation_shows_where_this_machine_is_and_nothing_moves(cx: &mut TestAppContext) {
    let closed = in_its_network("Friends");
    let (app, cx) = window(closed.clone(), cx);
    app.publish(inviting(closed.clone(), "Friends"), cx);
    assert!(!shows(ITS_ADDRESS, cx), "it holds none yet");
    let ids = ["dialog-0", "dialog-title", "invite-code", "copy-invitation", "who-can"];
    let ids = ids.into_iter().chain(["close-invitation"]);
    let places = |cx: &mut _| ids.clone().map(|id| bounds(id, cx)).collect::<Vec<_>>();
    let before = places(cx);
    let copies = |cx: &mut VisualTestContext| {
        click("copy-invitation", cx);
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    let way = format!("+{WAY}");
    for way in [&way, &longest_way(), &way] {
        app.publish(inviting_to(way, closed.clone(), "Friends"), cx);
        assert_eq!(places(cx), before);
        assert!(text_of("invite-way", cx) == *way, "not the way");
        assert!(shows(ITS_ADDRESS, cx) && shows(WHO_CAN, cx) && shows(TO_REMOVE, cx));
        assert!(copies(cx) == Some(format!("Friends: {CODE} {way}")), "another text was copied");
    }
    app.publish(inviting(closed.clone(), "Friends"), cx);
    assert_eq!(places(cx), before);
    assert!(!shows(&WAY[..20], cx) && !shows(ITS_ADDRESS, cx));
    assert!(copies(cx) == Some(format!("Friends: {CODE}")), "another text was copied");
    app.publish(inviting_to(&way, closed, "Friends"), cx);
    press("escape", cx);
    assert!(!shows(&WAY[..20], cx), "the way is still there");
}

#[gpui::test]
fn closing_the_invitation_in_any_way_is_told_once(cx: &mut TestAppContext) {
    let closed = in_its_network("Friends");
    let open = inviting(closed.clone(), "Friends");
    let (app, cx) = window(closed.clone(), cx);
    let close: [fn(&mut VisualTestContext); 4] = [
        |cx| click("close-invitation", cx),
        |cx| press("escape", cx),
        |cx| click("sharing", cx), // beside it
        |cx| press("tab tab enter", cx),
    ];
    for close in close {
        click("invite", cx);
        app.publish(open.clone(), cx);
        app.sent();
        close(cx);
        assert_eq!(app.sent(), [Command::CloseInvitation]);
        assert_eq!(dialog(&app, cx), None);
        assert!(!shows("0400", cx), "the code is still there");
        // What the core said before it heard of that does not open it again.
        let mut late = open.clone();
        late.activity.in_flight = 1;
        app.publish(late, cx);
        assert_eq!(dialog(&app, cx), None, "it is open again");
        app.publish(closed.clone(), cx);
        assert_eq!(app.sent(), []);
        press("enter", cx);
        assert_eq!(app.sent(), [Command::ShowInvitation { id: its_id() }], "the focus is lost");
    }
}

#[gpui::test]
fn a_pasted_invitation_fills_the_name_until_one_is_typed(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    click("join", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join));
    assert_eq!(text_of("dialog-title", cx), "Join a network");
    assert!(shows(WHO_CAN, cx) && shows(TO_REMOVE, cx));
    assert_eq!(focused(cx), "Invitation or code");
    paste(&format!("Friends: {CODE}"), cx);
    assert_eq!(text_in("Name", cx), "Friends");
    // Another one brings its own name, and a bare code none.
    for (text, name) in [(format!("\"Work: Paris: {CODE}\"\n"), "Work: Paris"), (CODE.into(), "")] {
        press("ctrl-a", cx);
        paste(&text, cx);
        assert_eq!(text_in("Name", cx), name);
    }
    press("ctrl-a", cx);
    paste(&format!("Friends: {CODE}"), cx);
    press("tab", cx);
    assert_eq!(focused(cx), "Name");
    press("end", cx);
    cx.simulate_input(" of mine");
    press("shift-tab ctrl-a", cx);
    paste(&format!("Work: {CODE}"), cx);
    assert_eq!(text_in("Name", cx), "Friends of mine");
    press("tab ctrl-a backspace shift-tab ctrl-a", cx);
    paste(&format!("Work: {CODE}"), cx);
    assert_eq!(text_in("Name", cx), "Work", "it was emptied again");
    assert_eq!(app.sent(), []);
    press("enter", cx);
    assert!(app.sent() == [joins("Work", &format!("Work: {CODE}"))]);
    press("enter", cx);
    click("confirm-join", cx);
    assert_eq!(app.sent(), []);
}

#[gpui::test]
fn what_is_wrong_with_an_invitation_is_under_its_field(cx: &mut TestAppContext) {
    let (app, cx) = window(example(), cx);
    click("join", cx);
    cx.simulate_input("0400");
    press("enter", cx);
    app.sent();
    let code = JoinError::Code("The code is not complete: 4 of 32 characters".into());
    app.publish(refused(example(), code), cx);
    let [invitation, note, name] =
        ["invitation", "invitation-note", "network-name"].map(|id| bounds(id, cx));
    assert!(invitation.bottom() <= note.top() && note.bottom() <= name.top());
    assert_eq!(text_of("invitation-note", cx), "The code is not complete: 4 of 32 characters");
    assert!(!is_there("network-name-note", cx));
    // It is not about the name.
    press("tab", cx);
    cx.simulate_input("x");
    assert!(is_there("invitation-note", cx));
    assert_eq!(app.sent(), []);
    press("shift-tab end", cx);
    cx.simulate_input("-");
    assert!(!is_there("invitation-note", cx));
    assert_eq!(app.sent(), [Command::ClearJoinError]);
    app.publish(example(), cx);

    press("tab ctrl-a backspace shift-tab ctrl-a", cx);
    paste(CODE, cx);
    press("enter", cx);
    app.sent();
    app.publish(refused(example(), JoinError::Name("There is no name")), cx);
    let [name, note] = ["network-name", "network-name-note"].map(|id| bounds(id, cx));
    assert!(name.bottom() <= note.top());
    assert!(!is_there("invitation-note", cx));
    // A name that comes with the invitation is one too.
    press("ctrl-a", cx);
    paste(&format!("Friends: {CODE}"), cx);
    assert!(!is_there("network-name-note", cx));
    assert_eq!(app.sent(), [Command::ClearJoinError]);
}

#[gpui::test]
fn a_joined_network_closes_the_dialog(cx: &mut TestAppContext) {
    let before = example();
    let after = with_network(before.clone(), its_id(), "Friends");
    let (app, cx) = window(before.clone(), cx);
    click("join", cx);
    paste(&format!("Friends: {CODE}"), cx);
    press("enter", cx);
    let mut other = before.clone();
    other.activity.in_flight = 1;
    app.publish(other, cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join), "nobody has answered yet");
    // Another network that is chosen meanwhile is no answer.
    app.publish(with_network(before.clone(), a_network(), "Work"), cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join));
    app.publish(after.clone(), cx);
    assert_eq!(dialog(&app, cx), None);
    assert!(app.sent() == [joins("Friends", &format!("Friends: {CODE}"))]);
    press("enter", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join), "the focus is lost");

    // One that this machine is in: it is chosen, which the core does.
    let mut other_chosen = after.clone();
    other_chosen.network.chosen = Some(before.network.networks[0].id);
    app.publish(other_chosen, cx);
    paste(CODE, cx);
    press("enter", cx);
    assert!(app.sent() == [joins("", CODE)]);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join));
    app.publish(after, cx);
    assert_eq!(dialog(&app, cx), None);
    // If it is the one on the page, the core has nothing to say.
    click("join", cx);
    paste(CODE, cx);
    press("enter", cx);
    assert_eq!(dialog(&app, cx), None, "it waits for an answer that does not come");
}

#[gpui::test]
fn leaving_asks_first(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    let ask = |cx: &mut VisualTestContext| {
        click("network-menu", cx);
        click("leave-network", cx);
    };
    ask(cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Leave(its_id())));
    assert_eq!(text_of("dialog-title", cx), "Leave the network Friends?");
    assert!(shows("You need the code to come back.", cx));
    assert_eq!(focused(cx), "Cancel");
    resize(theme::WINDOW_MIN_SIZE.0, cx);
    assert_eq!(focused(cx), "Cancel", "in a window that was made smaller");
    let danger = cx.update(|_, cx| cx.theme().danger);
    let leave = bounds("confirm-leave", cx);
    assert!(filled(danger, cx).contains(&leave));
    press("enter", cx);
    assert_eq!((dialog(&app, cx), app.sent()), (None, vec![]), "Enter on Cancel cancels");
    // The focus is back on the menu.
    press("enter", cx);
    assert!(is_there("network-list", cx));
    press("tab enter", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Leave(its_id())));
    // Enter where no button has the focus leaves nothing.
    click("dialog-title", cx);
    press("enter", cx);
    assert_eq!(app.sent(), []);
    press("escape", cx);
    assert_eq!((dialog(&app, cx), app.sent()), (None, vec![]));
    ask(cx);
    press("tab enter", cx);
    assert_eq!(app.sent(), [Command::LeaveNetwork { id: its_id() }]);
    // Until the network is gone, leaving again asks for nothing more.
    press("enter", cx);
    click("confirm-leave", cx);
    let mut other = in_its_network("Friends");
    other.activity.in_flight = 1;
    app.publish(other, cx);
    press("enter", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Leave(its_id())), "it does not wait");
    assert_eq!(app.sent(), []);
    app.publish(stopped(), cx);
    assert_eq!((dialog(&app, cx), app.sent()), (None, vec![]));
    press("tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Engines, "the keyboard is dead");
}

/// The menu is locked then too, and so is the core: it would do nothing and not say so.
#[gpui::test]
fn a_dialog_closes_with_the_reason_when_another_copy_has_the_networks(cx: &mut TestAppContext) {
    let snapshot = in_its_network("Friends");
    let (app, cx) = window(snapshot.clone(), cx);
    let open: [fn(&mut VisualTestContext); 5] = [
        |cx| click("create", cx),
        |cx| click("join", cx),
        |cx| {
            click("network-menu", cx);
            click("leave-network", cx);
        },
        // Sent, and not answered.
        |cx| {
            click("create", cx);
            cx.simulate_input("Work");
            press("enter", cx);
        },
        |cx| {
            click("network-menu", cx);
            click("leave-network", cx);
            click("confirm-leave", cx);
        },
    ];
    for open in open {
        open(cx);
        assert!(dialog(&app, cx).is_some());
        assert!(!is_there("notice-locked", cx));
        app.publish(in_use(snapshot.clone()), cx);
        assert_eq!(dialog(&app, cx), None);
        assert!(is_there("notice-locked", cx), "it closes without a word");
        assert!(shows(IN_USE, cx));
        app.publish(snapshot.clone(), cx);
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
    }
    // The invitation can still be read.
    app.publish(inviting(snapshot.clone(), "Friends"), cx);
    app.publish(in_use(inviting(snapshot, "Friends")), cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Invite(its_id())));
}

#[gpui::test]
fn a_dialog_goes_with_its_network(cx: &mut TestAppContext) {
    let other = example();
    let both = with_network(other.clone(), its_id(), "Friends");
    let (app, cx) = window(both.clone(), cx);
    click("network-menu", cx);
    click("leave-network", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Leave(its_id())));
    app.publish(other.clone(), cx);
    assert_eq!(dialog(&app, cx), None);
    app.publish(inviting(both, "Friends"), cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Invite(its_id())));
    app.publish(other, cx);
    assert_eq!(dialog(&app, cx), None);
    assert_eq!(app.sent(), []);
    press("ctrl-2", cx);
    assert_eq!(app.page(cx), Page::Engines, "the keyboard is dead");
}

/// What is being typed is worth more than an invitation, which is a click away.
#[gpui::test]
fn there_is_one_dialog_at_a_time(cx: &mut TestAppContext) {
    let snapshot = in_its_network("Friends");
    let (app, cx) = window(snapshot.clone(), cx);
    click("invite", cx);
    click("join", cx);
    cx.simulate_input("0400");
    app.sent();
    app.publish(inviting(snapshot.clone(), "Friends"), cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Join));
    assert!(is_there("dialog-0", cx) && !is_there("dialog-1", cx));
    assert_eq!(app.sent(), [Command::CloseInvitation]);
    let mut late = inviting(snapshot.clone(), "Friends");
    late.activity.in_flight = 1;
    app.publish(late, cx);
    app.publish(snapshot, cx);
    assert_eq!(app.sent(), []);
    assert_eq!(text_in("Invitation or code", cx), "0400");
    press("escape", cx);
    assert_eq!(dialog(&app, cx), None);
}

/// Opens the four dialogs one after the other, each by its own button.
fn in_each_dialog(
    app: &App,
    cx: &mut VisualTestContext,
    mut check: impl FnMut(NetworkDialog, &mut VisualTestContext),
) {
    let snapshot = in_its_network("Friends");
    for kind in [
        NetworkDialog::Create,
        NetworkDialog::Join,
        NetworkDialog::Invite(its_id()),
        NetworkDialog::Leave(its_id()),
    ] {
        app.publish(snapshot.clone(), cx);
        match kind {
            NetworkDialog::Create => click("create", cx),
            NetworkDialog::Join => click("join", cx),
            NetworkDialog::Invite(_) => {
                click("invite", cx);
                app.publish(inviting(snapshot.clone(), "Friends"), cx);
            }
            NetworkDialog::Leave(_) => {
                click("network-menu", cx);
                click("leave-network", cx);
            }
        }
        assert_eq!(dialog(app, cx), Some(kind));
        app.sent();
        check(kind, cx);
        assert_eq!(dialog(app, cx), None, "{kind:?} is still open");
    }
}

#[gpui::test]
fn the_focus_stays_in_a_dialog_and_goes_back(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    in_each_dialog(&app, cx, |kind, cx| {
        let (stops, opener): (&[&str], _) = match kind {
            NetworkDialog::Create => (&["Name", "Cancel", "Create"], "Create"),
            NetworkDialog::Join => (&["Invitation or code", "Name", "Cancel", "Join"], "Join"),
            NetworkDialog::Invite(_) => (&["Copy invitation", "Close"], "Invite"),
            NetworkDialog::Leave(_) => (&["Cancel", "Leave"], "Network menu"),
        };
        if let NetworkDialog::Invite(_) = kind {
            assert_eq!(focused(cx), "Invite to Friends");
            press("tab", cx);
        }
        for stop in stops.iter().chain(stops) {
            assert_eq!(focused(cx), *stop, "in {kind:?}");
            press("tab", cx);
        }
        press("shift-tab", cx);
        assert_eq!(focused(cx), *stops.last().unwrap(), "backwards in {kind:?}");
        press("escape", cx);
        assert_eq!(focused(cx), opener, "after {kind:?}");
    });
}

#[gpui::test]
fn the_page_behind_a_dialog_takes_no_keys_and_no_clicks(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    in_each_dialog(&app, cx, |kind, cx| {
        press("ctrl-2 ctrl-3", cx);
        assert_eq!(app.page(cx), Page::Network, "{kind:?}");
        assert!(dialog(&app, cx).is_some());
        // The first click only closes it, wherever it is.
        click("nav-Engines", cx);
        assert_eq!(app.page(cx), Page::Network, "{kind:?}");
        let invites = matches!(kind, NetworkDialog::Invite(_));
        let expected = invites.then_some(Command::CloseInvitation);
        assert_eq!(app.sent(), Vec::from_iter(expected), "{kind:?}");
    });
    press("ctrl-2", cx);
    assert_eq!(app.page(cx), Page::Engines);
}

#[gpui::test]
fn every_dialog_fits_the_window(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    let longest = "W".repeat(40);
    for (width, height) in [theme::WINDOW_SIZE, theme::WINDOW_MIN_SIZE] {
        cx.simulate_resize(size(px(width), px(height)));
        in_each_dialog(&app, cx, |kind, cx| {
            let mut snapshot = in_its_network(&longest);
            if let NetworkDialog::Invite(_) = kind {
                snapshot = inviting_to(&longest_way(), snapshot, &longest);
            }
            app.publish(snapshot.clone(), cx);
            if let NetworkDialog::Join = kind {
                press("enter", cx);
                let words = "The code is of version 99, which this program does not know: a newer \
                             one may";
                app.publish(refused(snapshot, JoinError::Code(words.into())), cx);
                assert!(is_there("invitation-note", cx));
            }
            let ids: &[_] = match kind {
                NetworkDialog::Create => &["network-name", "cancel-dialog", "confirm-create"],
                NetworkDialog::Join => {
                    &["invitation", "network-name", "who-can", "cancel-dialog", "confirm-join"]
                }
                NetworkDialog::Invite(_) => {
                    &[
                        "invite-code",
                        "copy-invitation",
                        "who-can",
                        "invite-way",
                        "its-address",
                        "close-invitation",
                    ]
                }
                NetworkDialog::Leave(_) => &["cancel-dialog", "confirm-leave"],
            };
            let window = Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(height)));
            let surface = bounds("dialog-0", cx);
            assert!(inside(surface, window), "{kind:?} leaves the window at {width}");
            let mut above = bounds("dialog-title", cx);
            assert!(inside(above, surface), "{kind:?} at {width}");
            for id in ids {
                let part = bounds(id, cx);
                assert!(inside(part, surface), "{id} leaves {surface:?} at {width}: {part:?}");
                let is_beside = part.left() >= above.right();
                assert!(is_beside || part.top() >= above.bottom(), "{id} covers what is before it");
                above = part;
            }
            if let NetworkDialog::Invite(_) = kind {
                let [code, copy] = ["invite-code", "copy-invitation"].map(|id| bounds(id, cx));
                assert!(code.right() <= copy.left(), "the code runs into its button at {width}");
            }
            press("escape", cx);
            app.sent();
        });
    }
}

#[gpui::test]
fn only_the_invitation_draws_a_code(cx: &mut TestAppContext) {
    let snapshot = inviting_to(&format!("+{WAY}"), in_its_network("Friends"), "Friends");
    let (app, cx) = window(in_its_network("Friends"), cx);
    app.publish(snapshot, cx);
    let (nodes, _) = nodes(cx);
    let has_code = |node: &&serde_json::Value| node.to_string().contains("0400-20G3");
    assert_eq!(nodes.as_object().unwrap().values().filter(has_code).count(), 1);
    // The core has not heard yet that it is closed, so the code is still in the snapshot.
    press("escape", cx);
    assert!(!shows("0400", cx));
    for keys in ["ctrl-2", "ctrl-3", "ctrl-4", "ctrl-1"] {
        press(keys, cx);
        assert!(!shows("0400", cx), "after {keys}");
    }
    for button in ["create", "join"] {
        click(button, cx);
        assert!(!shows("0400", cx), "in {button}");
        press("escape", cx);
    }
}

/// The library's layer of a dialog lies over the whole window, the title bar with it.
/// On Windows a press there is the system's to answer, so it must get past the window.
#[cfg(windows)]
#[gpui::test]
fn the_buttons_of_the_window_work_under_a_dialog(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    let side = gpui_component::TITLE_BAR_HEIGHT;
    let [hovered, close_hovered] =
        cx.update(|_, cx| [cx.theme().secondary_hover, cx.theme().danger]);
    in_each_dialog(&app, cx, |kind, cx| {
        let before = focused(cx);
        let right = cx.update(|window, _| window.viewport_size().width);
        let title_bar = Bounds::new(point(px(0.0), px(0.0)), size(right, side));
        assert_eq!(bounds("title-bar-dim", cx), title_bar, "brighter than the rest");
        // Minimise, maximise and close, from the right, and the bar beside them.
        let buttons = [(3.0, Some(hovered)), (2.0, Some(hovered)), (1.0, Some(close_hovered))];
        for (nth, color) in buttons.into_iter().chain([(9.0, None)]) {
            let position = point(right - side * (nth - 0.5), side / 2.0);
            cx.simulate_mouse_move(position, None, Modifiers::default());
            if let Some(color) = color {
                let is_lit = filled(color, cx)
                    .iter()
                    .any(|part| part.contains(&position) && inside(*part, title_bar));
                assert!(is_lit, "button {nth} from the right is covered by {kind:?}");
            }
            for click_count in [1, 2] {
                let (modifiers, button) = (Modifiers::default(), MouseButton::Left);
                let first_mouse = false;
                let press =
                    MouseDownEvent { position, modifiers, button, click_count, first_mouse };
                let release = MouseUpEvent { position, modifiers, button, click_count };
                for event in [PlatformInput::MouseDown(press), PlatformInput::MouseUp(release)] {
                    let result = cx.update(|window, cx| window.dispatch_event(event, cx));
                    assert!(result.propagate, "click {click_count} at {nth} is kept by {kind:?}");
                }
                cx.run_until_parked();
                assert_eq!(dialog(&app, cx), Some(kind), "click {click_count} at {nth}");
            }
        }
        assert_eq!(focused(cx), before, "in {kind:?}");
        assert_eq!(app.sent(), []);
        press("escape", cx);
        app.sent();
        assert!(!is_there("title-bar-dim", cx));
    });
}

/// Where the system does not drag the window by itself, the title bar asks it to, which the window
/// of a test cannot do.
#[gpui::test]
#[should_panic(expected = "not implemented")]
fn the_window_can_be_dragged_under_a_dialog(cx: &mut TestAppContext) {
    let (app, cx) = window(in_its_network("Friends"), cx);
    click("create", cx);
    assert_eq!(dialog(&app, cx), Some(NetworkDialog::Create));
    let (at, modifiers) = (point(px(400.0), px(12.0)), Modifiers::default());
    cx.simulate_mouse_move(at, None, modifiers);
    cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(at + point(px(20.0), px(0.0)), MouseButton::Left, modifiers);
}
