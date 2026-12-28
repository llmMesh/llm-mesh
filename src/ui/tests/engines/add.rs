//! The dialog that adds an engine by its address.

use super::*;

const NOT_AN_ADDRESS: &str = "That isn't an address";
const NOT_A_KEY: &str = "That can't be a key";
const TOO_MANY: &str = "You can use up to 16 engines";

const CANCELLED: Command = Command::CancelAddingEngine;

fn adds(address: &str, key: &str) -> Command {
    Command::AddEngine { address: address.into(), key: key.into() }
}

fn checking() -> Snapshot {
    Snapshot { adding_engine: true, ..example() }
}

/// `example` with one engine more.
fn with_another() -> Snapshot {
    let mut snapshot = example();
    snapshot.engines.push(engine(4, "Ollama", &[]));
    snapshot
}

/// `engines_page` with the dialog open.
fn adding(snapshot: Snapshot, cx: &mut TestAppContext) -> (App, &mut VisualTestContext) {
    let (app, cx) = engines_page(snapshot, cx);
    click("add-engine", cx);
    assert!(is_adding(&app, cx));
    (app, cx)
}

#[gpui::test]
fn the_dialog_asks_for_an_address_and_a_key(cx: &mut TestAppContext) {
    let (_app, cx) = adding(example(), cx);
    assert_eq!(text_of("dialog-title", cx), "Add an engine");
    assert!(shows("localhost:8080", cx), "there is no example");
    assert_eq!(text_of("engine-key-hint", cx), "Only if the engine asks for one");
    let said = "What goes to another computer of your home network goes there unencrypted.";
    assert_eq!(text_of("unencrypted", cx), said);
    for stop in ["Address", "Key", "Cancel", "Add", "Address"] {
        assert_eq!(focused(cx), stop);
        press("tab", cx);
    }
    press("escape", cx);
    assert_eq!(focused(cx), "Add by address", "the focus does not go back");
}

#[gpui::test]
fn enter_adds_and_the_engine_closes_the_dialog(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    cx.simulate_input("nas:8080");
    press("enter", cx);
    assert!(app.sent() == [adds("nas:8080", "")]);
    // Until the core has answered, asking again asks for nothing more.
    press("enter", cx);
    click("confirm-add", cx);
    app.publish(checking(), cx);
    assert!(shows("\"Checking…\"", cx) && !shows("\"Add\"", cx));
    press("enter", cx);
    click("confirm-add", cx);
    assert_eq!(app.sent(), []);
    assert!(is_adding(&app, cx));
    app.publish(with_another(), cx);
    assert!(!is_adding(&app, cx));
    assert_eq!(app.sent(), []);
    press("enter", cx);
    assert!(is_adding(&app, cx), "the focus is lost");
    // One that comes by itself is no answer.
    app.publish(example(), cx);
    app.publish(with_another(), cx);
    assert!(is_adding(&app, cx));
}

/// The user takes it back, with its key: what was typed must not be used after that.
#[gpui::test]
fn each_way_to_close_the_dialog_cancels_what_is_being_checked(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    type Close = fn(&mut VisualTestContext);
    let ways: [(&str, Close); 3] = [
        ("Cancel", |cx| click("cancel-dialog", cx)),
        ("Escape", |cx| press("escape", cx)),
        ("a click beside it", |cx| click("nav-Activity", cx)),
    ];
    for (way, close) in ways {
        click("add-engine", cx);
        cx.simulate_input("nas:8080");
        press("tab", cx);
        cx.simulate_input(KEY);
        press("enter", cx);
        app.publish(checking(), cx);
        app.sent();
        close(cx);
        assert_eq!((is_adding(&app, cx), app.sent()), (false, vec![CANCELLED]), "{way}");
        // Opened again before the core has heard of it, it is a new one.
        click("add-engine", cx);
        assert!(!shows("\"Checking…\"", cx), "{way}");
        cx.simulate_input("nas:1");
        press("enter", cx);
        assert!(app.sent() == [adds("nas:1", "")], "{way}");
        press("escape", cx);
        app.publish(example(), cx);
        app.sent();
    }
}

#[gpui::test]
fn what_is_being_checked_cannot_be_edited(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    cx.simulate_input("nas:8080");
    press("enter", cx);
    app.sent();
    app.publish(checking(), cx);
    for field in ["engine-address", "engine-key"] {
        click(field, cx);
        cx.simulate_input("x");
    }
    assert_eq!(text_in("Address", cx), "nas:8080");
    press("escape", cx);
    assert!(!is_adding(&app, cx), "the keys go nowhere");

    click("add-engine", cx);
    cx.simulate_input("nas:8080");
    press("enter", cx);
    app.publish(checking(), cx);
    app.sent();
    app.publish(refused(example(), EngineError::NotAtHome), cx);
    assert_eq!(focused(cx), "Address", "the focus is lost");
    press("enter", cx);
    assert!(app.sent() == [adds("nas:8080", "")]);
    cx.simulate_input("1");
    app.publish(example(), cx);
    press("enter", cx);
    assert!(app.sent() == [Command::ClearEngineError, adds("nas:80801", "")]);
}

#[gpui::test]
fn the_key_goes_with_the_address_and_is_never_shown(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    cx.simulate_input("localhost:8080");
    press("tab", cx);
    cx.simulate_input(KEY);
    assert!(!key_leaks(cx));
    click("confirm-add", cx);
    assert!(app.sent() == [adds("localhost:8080", KEY)]);
    assert!(!shows(KEY, cx));
    app.publish(with_another(), cx);
    click("add-engine", cx);
    press("enter", cx);
    assert!(app.sent() == [adds("", "")], "it is still there");
}

#[gpui::test]
fn each_refusal_is_said_at_its_field(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    press("enter", cx);
    assert!(app.sent() == [adds("", "")]);
    for (error, said) in [
        (EngineError::NotAnAddress, NOT_AN_ADDRESS),
        (EngineError::NotAtHome, "Only engines on this computer or your home network"),
        (EngineError::OwnAddress, "That is this app's own address"),
        (EngineError::AlreadyUsed, "This engine is already in the list"),
    ] {
        app.publish(refused(example(), error), cx);
        assert_eq!(text_of("engine-address-note", cx), said);
        let [field, note, next] =
            ["engine-address", "engine-address-note", "engine-key"].map(|id| bounds(id, cx));
        assert!(field.bottom() <= note.top() && note.bottom() <= next.top(), "{said}");
        assert!(!is_there("engine-key-note", cx) && !is_there("dialog-error", cx));
    }
    app.publish(refused(example(), EngineError::NotAKey), cx);
    assert_eq!(text_of("engine-key-note", cx), NOT_A_KEY);
    assert!(bounds("engine-key", cx).bottom() <= bounds("engine-key-note", cx).top());
    assert!(!is_there("engine-address-note", cx) && !is_there("dialog-error", cx));
    app.publish(refused(example(), EngineError::TooMany), cx);
    assert_eq!(text_of("dialog-error", cx), TOO_MANY);
    assert!(!is_there("engine-address-note", cx) && !is_there("engine-key-note", cx));
}

#[gpui::test]
fn typing_clears_the_error_of_its_field(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    // The field to type in after the address, whether that clears it, and the error.
    for (keys, clears, error, said) in [
        ("left", true, EngineError::NotAnAddress, NOT_AN_ADDRESS),
        ("tab", false, EngineError::NotAnAddress, NOT_AN_ADDRESS),
        ("left", false, EngineError::NotAKey, NOT_A_KEY),
        ("tab", true, EngineError::NotAKey, NOT_A_KEY),
        ("left", true, EngineError::TooMany, TOO_MANY),
        ("tab", true, EngineError::TooMany, TOO_MANY),
    ] {
        click("engine-address", cx);
        press("enter", cx);
        app.sent();
        app.publish(refused(example(), error), cx);
        press(keys, cx);
        assert_eq!(app.sent(), [], "looking is not typing");
        cx.simulate_input("x");
        let expected = clears.then_some(Command::ClearEngineError);
        assert_eq!(app.sent(), Vec::from_iter(expected), "{keys} and {said}");
        assert_eq!(shows(said, cx), !clears, "{keys} and {said}");
        app.publish(example(), cx);
    }
}

/// The core has nothing new to say then, and so publishes nothing.
#[gpui::test]
fn the_same_refusal_twice_is_said_twice(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    press("enter", cx);
    app.publish(refused(example(), EngineError::NotAnAddress), cx);
    app.sent();
    press("enter", cx);
    assert!(app.sent() == [adds("", "")]);
    assert!(is_there("engine-address-note", cx));
    cx.simulate_input("?");
    assert!(!is_there("engine-address-note", cx));
    press("enter", cx);
    assert!(app.sent() == [Command::ClearEngineError, adds("?", "")]);
    assert!(is_there("engine-address-note", cx));
}

#[gpui::test]
fn a_closed_dialog_forgets_what_was_wrong(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    press("escape", cx);
    assert_eq!((is_adding(&app, cx), app.sent()), (false, vec![CANCELLED]));
    for close in ["cancel-dialog", "nav-Activity"] {
        click("add-engine", cx);
        press("enter", cx);
        app.sent();
        app.publish(refused(example(), EngineError::NotAnAddress), cx);
        click(close, cx); // beside the dialog, the first click only closes it
        assert_eq!((is_adding(&app, cx), app.page(cx)), (false, Page::Engines));
        assert_eq!(app.sent(), [CANCELLED], "by {close}");
        // Before the core has heard of it, nothing old is said.
        click("add-engine", cx);
        assert!(!shows(NOT_AN_ADDRESS, cx));
        press("escape", cx);
        app.publish(example(), cx);
    }
}

/// What is wrong with an engine on the page is not about the dialog.
#[gpui::test]
fn an_error_of_the_page_does_not_go_into_the_dialog(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    click("use-127.0.0.1:4201", cx);
    app.publish(refused(example(), EngineError::TooMany), cx);
    assert!(is_there("found-note", cx));
    app.sent();
    click("add-engine", cx);
    assert_eq!(app.sent(), [Command::ClearEngineError]);
    assert!(!shows(TOO_MANY, cx));
}

#[gpui::test]
fn the_page_behind_the_dialog_takes_no_keys_and_no_clicks(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    assert!(is_there("title-bar-dim", cx));
    press("ctrl-1 ctrl-3", cx);
    assert_eq!(app.page(cx), Page::Engines);
    click("remove-1", cx);
    assert_eq!((is_adding(&app, cx), app.sent()), (false, vec![CANCELLED]));
    assert!(!is_there("title-bar-dim", cx));
}

/// The second press of a double click is beside the dialog that the first one opened.
#[gpui::test]
fn a_double_click_leaves_the_dialog_open(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    let button = bounds("add-engine", cx).center();
    nth_click("add-engine", 1, cx);
    let (modifiers, first_mouse) = (Modifiers::default(), false);
    let press = MouseDownEvent {
        position: button,
        modifiers,
        button: MouseButton::Left,
        click_count: 2,
        first_mouse,
    };
    cx.simulate_event(press);
    assert!(is_adding(&app, cx));
}

#[gpui::test]
fn the_dialog_fits_the_window(cx: &mut TestAppContext) {
    let (app, cx) = adding(example(), cx);
    press("enter", cx);
    for error in [EngineError::NotAnAddress, EngineError::NotAtHome, EngineError::TooMany] {
        app.publish(refused(example(), error), cx);
        for (width, height) in SIZES {
            cx.simulate_resize(size(px(width), px(height)));
            let window = Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(height)));
            let surface = bounds("dialog-0", cx);
            assert!(inside(surface, window), "{surface:?} at {width}");
            let parts =
                ["dialog-title", "engine-address", "engine-key", "unencrypted", "confirm-add"]
                    .map(|id| bounds(id, cx));
            for pair in parts.windows(2) {
                assert!(pair[0].bottom() <= pair[1].top(), "{pair:?} at {width}");
            }
            assert!(parts.iter().all(|part| inside(*part, surface)), "at {width}");
        }
    }
}
