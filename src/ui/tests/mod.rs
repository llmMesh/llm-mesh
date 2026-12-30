//! Drives the whole window on a stand-in for the core.

mod engines;
mod network;
mod update;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::{
    AppContext, Bounds, ClipboardItem, Entity, Hsla, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use gpui_component::{ActiveTheme, Root};

use super::app::{AppView, Page, bind_pages, newest, stop_core_on_quit};
use super::theme;
use crate::core::CoreHandle;
use crate::core::state::{
    Activity, AskedBy, Command, EndpointState, EngineEntry, EngineRunning, KnownRelease,
    ModelShown, Notice, PortProblem, RequestRow, RequestState, ServedBy, Settings,
    SettingsError, SettingsField, SettingsFolder, Snapshot, TimeOfDay, UpdateLine, UpdateView,
};
use crate::engines::EngineId;
use crate::ui::present;
use crate::update::Version;

/// A window on a stand-in for the core.
struct App {
    view: Entity<AppView>,
    /// Publishes a snapshot, as the core would.
    updates: UnboundedSender<Arc<Snapshot>>,
    commands: Receiver<Command>,
}

impl App {
    fn page(&self, cx: &mut VisualTestContext) -> Page {
        self.view.read_with(cx, |view, _| view.page)
    }

    /// The commands sent since the last call.
    fn sent(&self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }

    fn publish(&self, snapshot: Snapshot, cx: &mut VisualTestContext) {
        self.updates.unbounded_send(Arc::new(snapshot)).unwrap();
        cx.run_until_parked();
    }
}

/// The window as it opens on `snapshot`.
fn opened(snapshot: Snapshot, cx: &mut TestAppContext) -> (App, &mut VisualTestContext) {
    let (core, commands) = CoreHandle::recording(snapshot);
    let (updates, receiver) = unbounded();
    cx.update(theme::install);
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let app = cx.new(|cx| AppView::new(core, receiver, window, cx));
        bind_pages(&app, cx);
        stop_core_on_quit(&app, cx);
        view = Some(app.clone());
        Root::new(app, window, cx)
    });
    let view = view.expect("the window has been built");
    cx.simulate_accessibility_activation(); // so that `shows` can read the window's text
    cx.run_until_parked();
    (App { view, updates, commands }, cx)
}

/// The window, on the Network page, with the commands that this took already taken. During first
/// run there are no pages.
fn window(snapshot: Snapshot, cx: &mut TestAppContext) -> (App, &mut VisualTestContext) {
    let (app, cx) = opened(snapshot, cx);
    press("ctrl-1", cx);
    app.sent();
    (app, cx)
}

/// `window`, on the Activity page.
fn activity_page(snapshot: Snapshot, cx: &mut TestAppContext) -> (App, &mut VisualTestContext) {
    let (app, cx) = window(snapshot, cx);
    press("ctrl-3", cx);
    (app, cx)
}

/// `window`, on the Settings page.
fn settings_page(
    snapshot: Snapshot,
    cx: &mut TestAppContext,
) -> (App, &mut VisualTestContext) {
    let (app, cx) = window(snapshot, cx);
    press("ctrl-4", cx);
    (app, cx)
}

/// Replaces the text of the field with this id, leaving the focus in it.
fn fill(field: &'static str, text: &str, cx: &mut VisualTestContext) {
    click(field, cx);
    press("ctrl-a backspace", cx);
    cx.simulate_input(text);
}

/// What `Save` sends with the form as it is.
fn form(app: &App, cx: &mut VisualTestContext) -> Settings {
    app.sent();
    click("save", cx);
    match app.sent().as_slice() {
        [Command::SaveSettings(settings)] => settings.clone(),
        other => panic!("Save sent {other:?}"),
    }
}

/// Presses and releases each key; a focused control acts on the release.
fn press(keys: &'static str, cx: &mut VisualTestContext) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() });
    }
}

/// Clicks the middle of a button or a field with this id.
fn click(button: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(button).unwrap_or_else(|| panic!("no button {button}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
}

/// Presses and releases the mouse on a button as the `click_count`th click in a row.
fn nth_click(button: &'static str, click_count: usize, cx: &mut VisualTestContext) {
    let position = cx.debug_bounds(button).unwrap_or_else(|| panic!("no {button}")).center();
    let (modifiers, button) = (Modifiers::default(), MouseButton::Left);
    let first_mouse = false;
    cx.simulate_event(MouseDownEvent { position, modifiers, button, click_count, first_mouse });
    cx.simulate_event(MouseUpEvent { position, modifiers, button, click_count });
}

/// Whether something on screen that a screen reader would read out contains `text`.
fn shows(text: &str, cx: &mut VisualTestContext) -> bool {
    let tree = cx.update(|window, _| window.debug_a11y_tree_json());
    tree.expect("the window has been drawn").contains(text)
}

/// An engine that runs, and has the model with this name loaded.
fn loaded(model: &str) -> Vec<EngineEntry> {
    vec![EngineEntry {
        id: EngineId(1),
        name: "Ollama".into(),
        address: "127.0.0.1:4100".into(),
        running: EngineRunning::Running,
        models: vec![(model.into(), ModelShown::Loaded)],
    }]
}

fn with_an_engine() -> Snapshot {
    Snapshot { engines: loaded("a"), ..stopped() }
}

/// A name for `debug_bounds`, which takes only those that live as long as the program.
fn id(text: impl Into<String>) -> &'static str {
    String::leak(text.into())
}

fn bounds(id: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"))
}

/// What a screen reader reads out for the element with this id.
fn text_of(id: &'static str, cx: &mut VisualTestContext) -> String {
    let tree = cx.update(|window, _| window.debug_a11y_tree_json()).unwrap();
    let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
    let is_it = |node: &&serde_json::Value| node["element_id"] == format!("Name({id:?})");
    let node = tree["nodes"].as_object().unwrap().values().find(is_it);
    let node = node.unwrap_or_else(|| panic!("nothing is read out for {id}"));
    node["aria"]["label"].as_str().unwrap().into()
}

fn is_there(id: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(id).is_some()
}

/// Presses Tab this many times.
fn tab(times: usize, cx: &mut VisualTestContext) {
    for _ in 0..times {
        press("tab", cx);
    }
}

/// How wide `text` is in one line.
fn needed(text: &'static str, text_size: f32, cx: &mut VisualTestContext) -> Pixels {
    cx.update(|window, _| {
        let run = gpui::TextRun { len: text.len(), ..window.text_style().to_run(0) };
        window.text_system().shape_line(text.into(), px(text_size), &[run], None).width()
    })
}

/// Rests the pointer on what has this id for long enough to get its tooltip.
fn point_at(id: &'static str, cx: &mut VisualTestContext) {
    let position = bounds(id, cx).center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

/// What has the accent, each once: a box with round corners is painted in several parts.
fn accented(cx: &mut VisualTestContext) -> Vec<Bounds<Pixels>> {
    let accent = cx.update(|_, cx| cx.theme().primary);
    let mut boxes = filled(accent, cx);
    boxes.dedup();
    boxes
}

fn paste(text: &str, cx: &mut VisualTestContext) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    press("ctrl-v", cx);
}

/// The nodes that a screen reader has of the window, and which of them has the focus.
fn nodes(cx: &mut VisualTestContext) -> (serde_json::Value, Option<String>) {
    let tree = cx.update(|window, _| window.debug_a11y_tree_json()).unwrap();
    let mut tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
    let focus = tree["gpui_focus"].as_str().map(Into::into);
    (tree["nodes"].take(), focus)
}

/// The name of what has the focus.
fn focused(cx: &mut VisualTestContext) -> String {
    let (nodes, focus) = nodes(cx);
    let focus = focus.expect("nothing has the focus");
    nodes[focus]["aria"]["label"].as_str().unwrap_or_default().into()
}

/// What is in the field that has this name.
fn text_in(field: &str, cx: &mut VisualTestContext) -> String {
    let (nodes, _) = nodes(cx);
    let is_it = |node: &&serde_json::Value| {
        node["aria"]["label"] == field && node["aria"]["role"] == "TextInput"
    };
    let node = nodes.as_object().unwrap().values().find(is_it);
    let node = node.unwrap_or_else(|| panic!("no field {field}"));
    node["aria"]["value"].as_str().unwrap_or_default().into()
}

/// The navigation and the button that copies the endpoint's address. Without an engine that runs
/// there is a link more.
const STOPS_BEFORE_THE_PAGE: usize = 5;

fn port_in_use() -> Snapshot {
    Snapshot {
        endpoint: EndpointState::Unavailable { port: 4010, reason: PortProblem::InUse },
        ..Snapshot::for_tests()
    }
}

fn stopped() -> Snapshot {
    Snapshot::for_tests()
}

fn rejected(field: SettingsField, message: &str) -> Snapshot {
    let error = SettingsError { field, message: message.into() };
    Snapshot { settings_error: Some(error), ..stopped() }
}

/// `snapshot`, with an update that offers a newer version.
fn with_an_update(snapshot: Snapshot) -> Snapshot {
    let running = Version { major: 99, minor: 0, patch: 0 };
    let version = Version { major: 99, minor: 1, patch: 0 };
    Snapshot {
        update: Some(UpdateView {
            running,
            known: KnownRelease::Available(version),
            line: Some(UpdateLine::Found { version }),
            can_update: true,
            not_offered: None,
        }),
        ..snapshot
    }
}

fn first_run() -> Snapshot {
    Snapshot { first_run: true, ..stopped() }
}

fn with_settings_folder(path: &str, fallback: Option<&str>) -> Snapshot {
    Snapshot {
        settings_folder: SettingsFolder {
            path: PathBuf::from(path),
            fallback: fallback.map(str::to_owned),
        },
        ..stopped()
    }
}

fn completes_with(name: &str) -> Command {
    Command::CompleteFirstRun { display_name: name.into() }
}

/// The settings fields' ids, in order from the top.
const FIELDS: [(SettingsField, &str, &str); 2] = [
    (SettingsField::DisplayName, "display-name", "display-name-note"),
    (SettingsField::Port, "port", "port-note"),
];

#[test]
fn newest_skips_to_the_last_waiting_snapshot() {
    let snapshot = |port| {
        Arc::new(Snapshot {
            endpoint: EndpointState::Listening { port },
            ..Snapshot::for_tests()
        })
    };
    let (send, mut updates) = unbounded();
    assert_eq!(newest(snapshot(1), &mut updates), snapshot(1));
    send.unbounded_send(snapshot(2)).unwrap();
    send.unbounded_send(snapshot(3)).unwrap();
    assert_eq!(newest(snapshot(1), &mut updates), snapshot(3));
}

#[gpui::test]
fn the_app_quits_when_the_core_is_gone(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    assert_eq!(cx.windows().len(), 1);
    drop(app.updates);
    cx.run_until_parked();
    // gpui quits once its last window is closed; the test platform cannot show more.
    assert!(cx.windows().is_empty(), "the window stays although nothing updates it");
}

#[gpui::test]
fn quitting_shuts_the_core_down(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    assert_eq!(app.sent(), []);
    cx.cx.update(|cx| cx.shutdown());
    assert_eq!(app.sent(), [Command::Shutdown]);
}

#[gpui::test]
fn tab_reaches_each_page_and_the_copy_button(cx: &mut TestAppContext) {
    let (app, cx) = window(with_an_engine(), cx);
    for (keys, page) in [
        ("tab tab enter", Page::Engines),
        ("tab enter", Page::Activity),
        ("tab space", Page::Settings),
        ("shift-tab shift-tab shift-tab enter", Page::Network),
    ] {
        press(keys, cx);
        assert_eq!(app.page(cx), page, "{keys}");
    }
    press("tab tab tab tab enter", cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some("http://127.0.0.1:4010/v1")
    );
}

#[gpui::test]
fn ctrl_and_a_digit_switch_pages(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    for (keys, page) in [
        ("ctrl-2", Page::Engines),
        ("ctrl-3", Page::Activity),
        ("ctrl-4", Page::Settings),
        ("ctrl-1", Page::Network),
    ] {
        press(keys, cx);
        assert_eq!(app.page(cx), page, "{keys}");
    }
}

/// Leaves the focus in a settings field, goes to Engines by `leave`, and presses Tab.
fn tab_after_leaving_a_field(leave: impl FnOnce(&mut VisualTestContext), cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    click("display-name", cx);
    leave(cx);
    assert_eq!(app.page(cx), Page::Engines);
    press("tab enter", cx);
    assert_eq!(app.page(cx), Page::Network, "Tab did not reach the first stop");
}

#[gpui::test]
fn tab_works_after_a_click_leaves_a_settings_field(cx: &mut TestAppContext) {
    tab_after_leaving_a_field(|cx| click("nav-Engines", cx), cx);
}

#[gpui::test]
fn tab_works_after_a_shortcut_leaves_a_settings_field(cx: &mut TestAppContext) {
    tab_after_leaving_a_field(|cx| press("ctrl-2", cx), cx);
}

#[gpui::test]
fn a_sidebar_item_keeps_the_focus_when_it_changes_the_page(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    press("tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Engines);
    press("tab enter", cx);
    assert_eq!(app.page(cx), Page::Activity, "the focus left the item");
}

#[gpui::test]
fn a_taken_port_links_to_settings(cx: &mut TestAppContext) {
    let (app, cx) = window(port_in_use(), cx);
    press("tab tab tab tab tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Settings);
    assert!(cx.read_from_clipboard().is_none());
}

#[gpui::test]
fn the_endpoint_tile_links_to_settings_when_the_port_is_taken(cx: &mut TestAppContext) {
    let (app, cx) = window(port_in_use(), cx);
    click("endpoint-settings", cx);
    assert_eq!(app.page(cx), Page::Settings);
    press("ctrl-1 tab tab tab tab tab tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Settings);
}

/// Whether `inner` leaves `outer` nowhere. Unlike gpui's own check, they may share an edge.
fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.intersect(&outer) == inner
}

/// The boxes right of the sidebar that are filled with this colour. A rounded box is painted
/// in several pieces, each with the bounds of the whole.
fn filled(color: Hsla, cx: &mut VisualTestContext) -> Vec<Bounds<Pixels>> {
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let boxes = window.painted_quads().into_iter().filter_map(|quad| {
            let part = |length: gpui::ScaledPixels| px(length.as_f32() / scale);
            let bounds = Bounds {
                origin: gpui::point(part(quad.bounds.origin.x), part(quad.bounds.origin.y)),
                size: size(part(quad.bounds.size.width), part(quad.bounds.size.height)),
            };
            let shown = quad.background.as_solid() == Some(color)
                && bounds.left() >= px(theme::SIDEBAR_WIDTH);
            shown.then_some(bounds)
        });
        boxes.collect()
    })
}

fn with_notices(snapshot: Snapshot) -> Snapshot {
    let notices = vec![
        Notice::SettingsNotSaved { path: "D:/cfg/config.json".into() },
        Notice::SettingsSetAside { kept_as: "D:/cfg/config.json.bad".into() },
        Notice::EngineKeysNotSaved,
        Notice::EngineKeysSetAside { path: "D:/cfg/engine-keys.json.bad".into() },
    ];
    Snapshot { notices, ..snapshot }
}

const NOTICES: [&str; 4] = [
    "Settings could not be saved to D:/cfg/config.json.",
    "Your settings file could not be read and was kept as D:/cfg/config.json.bad.",
    "Your engine keys could not be saved.",
    "Your engine keys could not be read. The file was kept as D:/cfg/engine-keys.json.bad.",
];

#[gpui::test]
fn notices_show_above_every_page(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    assert!(cx.debug_bounds("notices").is_none());
    app.publish(with_notices(stopped()), cx);
    for (keys, below) in [
        ("ctrl-1", "tile-Engines running"),
        ("ctrl-2", "engines-empty"),
        ("ctrl-3", "tile-Queued"),
        ("ctrl-4", "display-name"),
    ] {
        press(keys, cx);
        for text in NOTICES {
            assert!(shows(text, cx), "{text} after {keys}");
        }
        let notices = cx.debug_bounds("notices").unwrap();
        assert!(notices.bottom() <= cx.debug_bounds(below).unwrap().top(), "after {keys}");
    }
    app.publish(stopped(), cx);
    assert!(cx.debug_bounds("notices").is_none());
}

#[gpui::test]
fn notices_show_under_the_first_run_card(cx: &mut TestAppContext) {
    let (_app, cx) = window(with_notices(first_run()), cx);
    for text in NOTICES {
        assert!(shows(text, cx), "{text}");
    }
    let card = cx.debug_bounds("first-run").unwrap();
    assert!(card.bottom() <= cx.debug_bounds("notices").unwrap().top());
}

/// A request for the model `Qwen` in this state, without figures.
fn request(id: u64, state: RequestState) -> RequestRow {
    RequestRow {
        id,
        at: TimeOfDay { hour: 9, minute: 41, second: 7 },
        model: Some("Qwen".into()),
        asked_by: AskedBy::You,
        served_by: Some(ServedBy::ThisMachine),
        also_sent_to: Vec::new(),
        state,
        tokens: None,
        tokens_exact: false,
        tokens_per_sec: None,
        duration: None,
    }
}

/// An app that has seen these requests, the newest first.
fn with_requests(recent: Vec<RequestRow>) -> Snapshot {
    Snapshot { activity: Activity { recent: recent.into(), ..Default::default() }, ..stopped() }
}

/// One request in each state, numbered from 0.
fn one_of_each() -> Vec<RequestRow> {
    let seconds = |s| Some(Duration::from_secs_f32(s));
    vec![
        request(0, RequestState::Queued),
        RequestRow { tokens: Some(37), ..request(1, RequestState::Generating) },
        RequestRow {
            tokens: Some(52),
            tokens_exact: true,
            tokens_per_sec: Some(4.5),
            duration: seconds(12.4),
            ..request(2, RequestState::Done)
        },
        RequestRow { duration: seconds(125.0), ..request(3, RequestState::Cancelled) },
        RequestRow {
            model: Some("gpt-4o".into()),
            served_by: None,
            duration: seconds(0.0),
            ..request(4, RequestState::Refused { status: 404 })
        },
        RequestRow { duration: seconds(2.0), ..request(5, RequestState::Failed { status: 502 }) },
        RequestRow {
            tokens: Some(9),
            tokens_per_sec: Some(4.4),
            duration: seconds(3.1),
            ..request(6, RequestState::CutOff)
        },
    ]
}

#[gpui::test]
fn activity_is_the_third_page_and_settings_the_fourth(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    let items = ["nav-Network", "nav-Engines", "nav-Activity", "nav-Settings"]
        .map(|item| cx.debug_bounds(item).unwrap_or_else(|| panic!("no {item}")));
    for pair in items.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "{pair:?}");
    }
    press("ctrl-3", cx);
    assert_eq!(app.page(cx), Page::Activity);
    press("ctrl-4", cx);
    assert_eq!(app.page(cx), Page::Settings);
    press("ctrl-1 tab tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Activity, "the third stop");
    press("tab enter", cx);
    assert_eq!(app.page(cx), Page::Settings, "the fourth stop");
}

#[gpui::test]
fn the_empty_activity_page_says_where_to_send_requests(cx: &mut TestAppContext) {
    let (app, cx) = activity_page(stopped(), cx);
    assert!(shows("Requests to your endpoint show up here.", cx));
    let message = cx.debug_bounds("activity-empty").unwrap();
    let address = cx.debug_bounds("activity-endpoint").expect("no address");
    assert!(inside(address, message), "{address:?} leaves {message:?}");
    assert_eq!(address.center().x, message.center().x);
    assert!(shows("127.0.0.1:4010/v1", cx));
    assert!(cx.debug_bounds("activity-settings").is_none());
    assert!(cx.debug_bounds("activity-table").is_none());

    app.publish(with_requests(one_of_each()), cx);
    assert!(!shows("Requests to your endpoint show up here.", cx));
    assert!(cx.debug_bounds("activity-table").is_some());
}

#[gpui::test]
fn an_unavailable_endpoint_is_said_on_the_empty_activity_page_with_a_link(
    cx: &mut TestAppContext,
) {
    let (app, cx) = activity_page(port_in_use(), cx);
    assert!(!shows("Requests to your endpoint show up here.", cx));
    let message = cx.debug_bounds("activity-empty").unwrap();
    let said = cx.debug_bounds("message-title").unwrap();
    assert!(inside(said, message), "{said:?} leaves {message:?}");
    assert!(shows("Port 4010 is in use", cx) && shows("Open settings", cx));
    assert!(cx.debug_bounds("activity-endpoint").is_none());
    click("activity-settings", cx);
    assert_eq!(app.page(cx), Page::Settings);
}

#[gpui::test]
fn rows_show_what_the_snapshot_holds(cx: &mut TestAppContext) {
    let snapshot = with_requests(one_of_each());
    let activity = Activity {
        in_flight: 1,
        queued: 7,
        average_tokens_per_sec: Some(6.2),
        ..snapshot.activity.clone()
    };
    let (_app, cx) = activity_page(Snapshot { activity, ..snapshot }, cx);
    for text in [
        // The tiles and the header.
        "In flight", "Queued", "Average speed", "\"1\"", "\"7\"", "6.2 tok/s", "Time", "Model",
        "Served by", "Duration", "Speed", "Result",
        // The rows.
        "09:41:07", "Qwen", "gpt-4o", "This machine", "—", "12.4 s", "2 min 05 s", "0.0 s",
        "\"4.5 tok/s", "~4.4 tok/s", "Generating · ~37 tokens", "Done · 52 tokens", "Cancelled",
        "Refused · 404", "Failed · 502", "Failed · cut off",
    ] {
        assert!(shows(text, cx), "{text}");
    }
    let rows = ["request-0", "request-1", "request-2", "request-3", "request-4", "request-5"]
        .map(|row| cx.debug_bounds(row).unwrap());
    for pair in rows.windows(2) {
        assert_eq!(pair[0].bottom(), pair[1].top(), "not in the snapshot's order");
        assert_eq!(pair[1].size.height, px(44.0));
    }
}

#[gpui::test]
fn a_generating_row_has_the_busy_dot(cx: &mut TestAppContext) {
    let (_app, cx) = activity_page(with_requests(one_of_each()), cx);
    let busy = cx.update(|_, cx| cx.theme().warning);
    let dots = filled(busy, cx);
    let row = cx.debug_bounds("request-1").unwrap();
    let result = cx.debug_bounds("result-1").unwrap();
    assert!(!dots.is_empty());
    for dot in dots {
        assert!(inside(dot, row), "{dot:?} is in another row than {row:?}");
        assert!(dot.right() < result.left(), "{dot:?} is not before {result:?}");
        let off = (dot.center().y - result.center().y).abs();
        assert!(off <= px(1.0), "{dot:?} is not level with {result:?}");
    }
}

#[gpui::test]
fn the_served_by_column_goes_in_a_narrow_window(cx: &mut TestAppContext) {
    let mut rows = one_of_each();
    rows[1].tokens = Some(1234);
    rows[1].model = Some("a-model-with-quite-a-long-name".into());
    let (_app, cx) = activity_page(with_requests(rows), cx);
    const COLUMNS: [[&str; 6]; 3] = [
        ["head-time", "head-model", "head-served-by", "head-duration", "head-speed", "head-result"],
        ["time-1", "model-1", "served-by-1", "duration-1", "speed-1", "result-1"],
        ["time-6", "model-6", "served-by-6", "duration-6", "speed-6", "result-6"],
    ];
    for (width, height, has_served_by) in [
        (theme::WINDOW_SIZE.0, theme::WINDOW_SIZE.1, true),
        (860.0, 640.0, true),
        (859.0, 640.0, false),
        (theme::WINDOW_MIN_SIZE.0, theme::WINDOW_MIN_SIZE.1, false),
    ] {
        cx.simulate_resize(size(px(width), px(height)));
        assert_eq!(shows("Served by", cx), has_served_by, "at {width}");
        let table = cx.debug_bounds("activity-table").unwrap();
        assert!(table.right() <= px(width - theme::CONTENT_PADDING), "{table:?} at {width}");
        for line in COLUMNS {
            assert_eq!(cx.debug_bounds(line[2]).is_some(), has_served_by, "{} at {width}", line[2]);
            let cells: Vec<_> = line.into_iter().filter_map(|id| cx.debug_bounds(id)).collect();
            for pair in cells.windows(2) {
                assert!(pair[0].right() < pair[1].left(), "{pair:?} in {line:?} at {width}");
            }
            assert!(cells.iter().all(|cell| cell.size.width > px(0.0)), "{cells:?} at {width}");
            for (id, cell) in line.into_iter().filter_map(|id| Some((id, cx.debug_bounds(id)?))) {
                // The longest result is wider in the tests' font than in a real one.
                assert!(id == "result-1" || inside(cell, table), "{id} {cell:?} at {width}");
            }
        }
        // Every column starts where its header does; the dot is before the words of one result.
        for column in 0..5 {
            let lefts = COLUMNS.map(|line| cx.debug_bounds(line[column]).map(|cell| cell.left()));
            assert_eq!(lefts, [lefts[0]; 3], "column {column} at {width}");
        }
        let [head, last] = ["head-result", "result-6"].map(|id| cx.debug_bounds(id).unwrap());
        assert_eq!(head.left(), last.left(), "at {width}");
    }
}

/// Where the app draws the window's frame, the shadow around it is a part of the window for gpui.
#[cfg(target_os = "linux")]
#[gpui::test]
fn the_shadow_of_the_window_is_no_room_for_a_column(cx: &mut TestAppContext) {
    let (_app, cx) = activity_page(with_requests(one_of_each()), cx);
    let handle = cx.update(|window, _| window.window_handle());
    let tiling = gpui::Tiling::default();
    cx.simulate_window_decorations_change(handle, gpui::Decorations::Client { tiling });
    let shadow = cx.update(|window, _| gpui_component::window_paddings(window));
    let shadow = shadow.left + shadow.right;
    assert!(shadow > px(0.0));
    let least = px(theme::SERVED_BY_MIN_WINDOW_WIDTH);
    for (width, has_served_by) in [(least, true), (least - px(1.0), false)] {
        cx.simulate_resize(size(width + shadow, px(640.0)));
        assert_eq!(shows("Served by", cx), has_served_by, "at {width:?}");
    }
}

#[gpui::test]
fn a_long_model_name_is_cut_and_has_its_tooltip(cx: &mut TestAppContext) {
    const NAME: &str = "a-model-with-a-long-name-a-model-with-a-long-name-a-model-with-a-long-name";
    const TOOLTIP: &str =
        "tooltip-a-model-with-a-long-name-a-model-with-a-long-name-a-model-with-a-long-name";
    let mut long = request(0, RequestState::Queued);
    long.model = Some(NAME.into());
    let rows = vec![long, request(1, RequestState::Queued)];
    let (_app, cx) = activity_page(with_requests(rows), cx);
    let [name, short, next] =
        ["model-0", "model-1", "served-by-0"].map(|id| cx.debug_bounds(id).unwrap());
    assert_eq!(name.size, short.size, "a long name takes more room than a short one");
    assert!(name.right() < next.left(), "{name:?} runs into {next:?}");
    assert!(cx.debug_bounds(TOOLTIP).is_none());
    cx.simulate_mouse_move(name.center(), None, Modifiers::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.debug_bounds(TOOLTIP).is_some(), "no tooltip with the whole name");
}

/// Left out of the fast tests, for they take seconds each.
mod slow {
    use super::*;

    #[gpui::test]
    fn two_hundred_rows_are_all_reachable_by_scrolling(cx: &mut TestAppContext) {
        let rows = (0..200).rev().map(|id| request(id, RequestState::Done)).collect();
        let (_app, cx) = activity_page(with_requests(rows), cx);
        let page = cx.debug_bounds("page").unwrap();
        let title = cx.debug_bounds("nav-Activity").unwrap();
        let top = cx.debug_bounds("tile-Queued").unwrap();
        assert!(inside(top, page), "the page does not open at its top");
        assert!(cx.debug_bounds("request-0").unwrap().top() > page.bottom());
        let mut seen = std::collections::BTreeSet::new();
        let ids: Vec<&'static str> =
            (0..200).map(|id| &*Box::leak(format!("request-{id}").into_boxed_str())).collect();
        for _ in 0..100 {
            for (id, selector) in ids.iter().enumerate() {
                if cx.debug_bounds(selector).is_some_and(|row| inside(row, page)) {
                    seen.insert(id);
                }
            }
            cx.simulate_event(ScrollEvent {
                position: page.center(),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-200.0))),
                ..Default::default()
            });
        }
        assert_eq!(seen.len(), 200, "rows never in view");
        assert!(inside(cx.debug_bounds("request-0").unwrap(), page), "the end is not the last row");
        assert_eq!(cx.debug_bounds("nav-Activity").unwrap(), title);
        press("ctrl-1 ctrl-3", cx);
        assert_eq!(cx.debug_bounds("tile-Queued").unwrap(), top, "it opens where it was left");
    }
}

#[gpui::test]
fn the_tiles_are_as_high_as_on_this_machine(cx: &mut TestAppContext) {
    let (_app, cx) = window(stopped(), cx);
    for (width, height) in [theme::WINDOW_SIZE, theme::WINDOW_MIN_SIZE] {
        cx.simulate_resize(size(px(width), px(height)));
        press("ctrl-1", cx);
        let machine = cx.debug_bounds("tile-Engines running").unwrap();
        press("ctrl-3", cx);
        let tiles = ["tile-In flight", "tile-Queued", "tile-Average speed"]
            .map(|tile| cx.debug_bounds(tile).unwrap_or_else(|| panic!("no {tile}")));
        assert_eq!(tiles[0].origin, machine.origin, "at {width}");
        for tile in tiles {
            assert_eq!(tile.size.height, machine.size.height, "at {width}");
            let difference = (tile.size.width - tiles[0].size.width).abs();
            assert!(difference <= px(1.0), "{tiles:?} at {width}"); // rounding
            assert_eq!(tile.top(), tiles[0].top(), "the tiles are not level at {width}");
        }
        assert!(tiles[2].right() <= px(width - theme::CONTENT_PADDING), "at {width}");
    }
}

#[gpui::test]
fn settings_shows_where_the_folder_is_and_opens_it(cx: &mut TestAppContext) {
    let path = "D:/llm-mesh/config";
    let (app, cx) = settings_page(with_settings_folder(path, None), cx);
    assert!(shows(path, cx));
    assert!(shows(present::SETTINGS_FOLDER_WARNING, cx));
    assert!(is_there("open-folder", cx));
    assert!(cx.debug_bounds("settings-folder-fallback").is_none());
    click("open-folder", cx);
    assert_eq!(cx.opened_path(), Some(PathBuf::from(path)));

    let reason = "Cannot use the settings folder D:/llm-mesh/config: it is not a folder.";
    let sentence = present::settings_fallback(reason);
    app.publish(with_settings_folder(path, Some(reason)), cx);
    assert!(shows(&sentence, cx));
    assert!(is_there("settings-folder-fallback", cx));
    app.publish(with_settings_folder(path, None), cx);
    assert!(!shows(&sentence, cx));
    assert!(!is_there("settings-folder-fallback", cx));
}

#[gpui::test]
fn a_double_click_on_open_folder_opens_nothing(cx: &mut TestAppContext) {
    let path = "D:/llm-mesh/config";
    let (_app, cx) = settings_page(with_settings_folder(path, None), cx);
    nth_click("open-folder", 2, cx);
    assert_eq!(cx.opened_path(), None);
    click("open-folder", cx);
    assert_eq!(cx.opened_path(), Some(PathBuf::from(path)));
}

#[gpui::test]
fn the_settings_folder_section_fits_the_narrowest_window(cx: &mut TestAppContext) {
    let path = "C:/Users/someone/apps/a very long folder name/another long folder name/llm-mesh/config";
    let reason = "Cannot use the settings folder beside the program: permission denied.";
    let (_app, cx) = settings_page(with_settings_folder(path, Some(reason)), cx);
    cx.simulate_resize(size(px(theme::WINDOW_MIN_SIZE.0), px(theme::WINDOW_MIN_SIZE.1)));
    for _ in 0..4 {
        scroll(-1000.0, cx);
    }
    let page = cx.debug_bounds("page").unwrap();
    let right = page.right() - px(theme::CONTENT_PADDING);
    for id in [
        "settings-folder-path",
        "settings-folder-warning",
        "settings-folder-fallback",
        "open-folder",
    ] {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        assert!(bounds.right() <= right, "{id}: {bounds:?} in {page:?}");
        assert!(inside(bounds, page), "{id}: {bounds:?} is outside {page:?}");
    }
    assert!(shows(path, cx));
    assert!(shows(&present::settings_fallback(reason), cx));
    assert!(
        cx.debug_bounds("settings-folder-path").unwrap().size.height
            > px(theme::STATUS_ROW_HEIGHT),
        "the long path did not wrap"
    );
}

#[gpui::test]
fn save_sends_what_the_fields_say(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("display-name", "Bea", cx);
    fill("port", "5000", cx);
    let expected = Settings { display_name: "Bea".into(), port: 5000, ..stopped().settings };
    assert_eq!(app.sent(), [], "typing alone must not send");
    click("save", cx);
    assert_eq!(app.sent(), [Command::SaveSettings(expected.clone())]);

    for (_, field, _) in FIELDS {
        click(field, cx);
        press("enter", cx);
        assert_eq!(app.sent(), [Command::SaveSettings(expected.clone())], "Enter in {field}");
    }
}

#[gpui::test]
fn a_port_that_is_no_number_is_sent_as_zero(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("port", "abc", cx);
    assert_eq!(form(&app, cx), Settings { port: 0, ..stopped().settings });
}

#[gpui::test]
fn tab_follows_the_form_from_top_to_bottom(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("display-name", "Bea", cx);
    press("tab ctrl-a", cx);
    cx.simulate_input("5000");
    assert_eq!(app.sent(), []);
    press("tab space tab enter", cx);
    let expected = Settings {
        display_name: "Bea".into(),
        port: 5000,
        port_mapping: false,
        ..stopped().settings
    };
    assert_eq!(app.sent(), [Command::SaveSettings(expected)]);
}

#[gpui::test]
fn the_router_switch_is_saved_with_the_form(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    for text in ["Ask the router to open a port", "reconnect"] {
        assert!(shows(text, cx), "{text}");
    }
    let order = ["port", "port-mapping", "port-mapping-hint", "save"];
    let bounds = order.map(|id| cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")));
    for pair in bounds.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "{pair:?}");
    }
    let before = stopped().settings;
    assert!(before.port_mapping);
    let after = Settings { port_mapping: false, ..before.clone() };
    assert_eq!(form(&app, cx), before, "it shows what is saved");
    click("port-mapping", cx);
    assert_eq!(app.sent(), [], "it waits for Save");
    // Other news leaves it, and so does a look at another page.
    app.publish(port_in_use(), cx);
    press("ctrl-1 ctrl-4", cx);
    assert_eq!(form(&app, cx), after);
    app.publish(Snapshot { settings: after.clone(), ..stopped() }, cx);
    assert_eq!(form(&app, cx), after);
    // Settled again, it follows what is saved.
    app.publish(Snapshot { settings: before.clone(), ..stopped() }, cx);
    assert_eq!(form(&app, cx), before);
}

#[gpui::test]
fn an_error_shows_right_under_its_own_field(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    for (ix, (field, id, note)) in FIELDS.into_iter().enumerate() {
        app.publish(rejected(field, "That will not do"), cx);
        assert!(shows("That will not do", cx), "{id}");
        for (_, _, other) in FIELDS {
            assert_eq!(cx.debug_bounds(other).is_some(), other == note, "{other} for {id}");
        }
        let input = cx.debug_bounds(id).unwrap();
        let note = cx.debug_bounds(note).unwrap();
        let next = FIELDS.get(ix + 1).map_or("save", |(_, next, _)| next);
        assert!(note.top() >= input.bottom(), "{id}");
        assert!(note.bottom() <= cx.debug_bounds(next).unwrap().top(), "{id}");
    }
    app.publish(stopped(), cx);
    assert!(!shows("That will not do", cx));
}

#[gpui::test]
fn only_editing_the_rejected_field_clears_its_error(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    for (rejected_field, own, _) in FIELDS {
        app.publish(rejected(rejected_field, "That will not do"), cx);
        for (field, id, _) in FIELDS {
            click(id, cx);
            press("left right", cx);
            assert_eq!(app.sent(), [], "looking at {id} with {own} rejected");
            cx.simulate_input("1");
            let expected = (field == rejected_field).then_some(Command::ClearSettingsError);
            assert_eq!(app.sent(), Vec::from_iter(expected), "typing in {id}");
        }
    }
    app.publish(stopped(), cx);
    click("port", cx);
    cx.simulate_input("1");
    assert_eq!(app.sent(), [], "without an error");
}

#[gpui::test]
fn only_new_settings_replace_what_is_being_typed(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("display-name", "Be", cx);
    app.publish(with_an_engine(), cx);
    app.publish(rejected(SettingsField::Port, "Not a port"), cx);
    cx.simulate_input("a"); // the focus and the caret are where they were
    assert_eq!(form(&app, cx).display_name, "Bea");

    let saved = Settings {
        display_name: "Cleo".into(),
        port: 5000,
        port_mapping: false,
        ..stopped().settings
    };
    app.publish(Snapshot { settings: saved.clone(), ..stopped() }, cx);
    assert_eq!(form(&app, cx), saved);
}

#[gpui::test]
fn text_typed_while_a_save_is_under_way_is_kept(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("display-name", " Bea ", cx);
    fill("port", "500", cx);
    let sent = form(&app, cx);
    click("port-mapping", cx);
    click("port", cx);
    press("end", cx);
    cx.simulate_input("1"); // a field of that save, changed again
    let saved = Settings { display_name: "Bea".into(), ..sent };
    app.publish(Snapshot { settings: saved.clone(), ..stopped() }, cx);
    let expected = Settings { port: 5001, port_mapping: false, ..saved.clone() };
    assert_eq!(form(&app, cx), expected);

    // Once that is saved too, the fields follow the saved settings again.
    app.publish(Snapshot { settings: expected, ..stopped() }, cx);
    app.publish(Snapshot { settings: saved.clone(), ..stopped() }, cx);
    assert_eq!(form(&app, cx), saved);
}

#[gpui::test]
fn the_caret_stays_in_a_field_that_was_saved_as_it_is(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("display-name", "Bea", cx);
    press("enter left", cx);
    let saved = Settings { display_name: "Bea".into(), ..stopped().settings };
    app.publish(Snapshot { settings: saved, ..stopped() }, cx);
    cx.simulate_input("x");
    assert_eq!(form(&app, cx).display_name, "Bexa");
}

#[gpui::test]
fn edits_survive_a_look_at_another_page(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    fill("display-name", "Bea", cx);
    press("ctrl-1 ctrl-4", cx);
    assert_eq!(form(&app, cx).display_name, "Bea");
}

/// Everything in the form, from the top.
const FORM: [&str; 5] =
    ["display-name", "port", "port-mapping", "port-mapping-hint", "save"];

/// Everything in the form, from the top, where updates are offered too.
const FORM_WITH_UPDATE: [&str; 10] = [
    "display-name", "port", "port-mapping", "port-mapping-hint",
    "look-for-updates", "look-for-updates-hint", "save", "update-known", "check-now",
    "settings-update",
];

#[gpui::test]
fn the_form_fits_the_window_as_it_opens(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    let (width, height) = theme::WINDOW_SIZE;
    cx.simulate_resize(size(px(width), px(height)));
    let rejected_port = rejected(SettingsField::Port, "Port 5000 is in use");
    app.publish(rejected_port.clone(), cx);
    for id in FORM {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        assert!(bounds.right() <= px(width - theme::CONTENT_PADDING), "{id}: {bounds:?}");
        assert!(bounds.bottom() <= px(height - theme::CONTENT_PADDING), "{id}: {bounds:?}");
    }
    app.publish(with_an_update(rejected_port), cx);
    for id in FORM_WITH_UPDATE {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        assert!(bounds.right() <= px(width - theme::CONTENT_PADDING), "{id}: {bounds:?}");
        assert!(bounds.bottom() <= px(height - theme::CONTENT_PADDING), "{id}: {bounds:?}");
    }
}

#[gpui::test]
fn nothing_of_the_form_is_cut_in_the_smallest_window(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    let (width, height) = theme::WINDOW_MIN_SIZE;
    cx.simulate_resize(size(px(width), px(height)));
    let rejected_port = rejected(SettingsField::Port, "Port 5000 is in use");
    app.publish(rejected_port.clone(), cx);
    let page = cx.debug_bounds("page").unwrap();
    let right = page.right() - px(theme::CONTENT_PADDING);
    let mut above = page.top();
    for id in FORM {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        assert!(bounds.right() <= right, "{id}: {bounds:?} in {page:?}");
        assert!(bounds.bottom() > above, "{id}: {bounds:?}");
        above = bounds.bottom();
    }
    let [text, switch] =
        ["port-mapping-label", "port-mapping"].map(|id| cx.debug_bounds(id).unwrap());
    assert!(text.right() < switch.left(), "{text:?} runs into {switch:?}");
    click("port", cx);
    press("tab tab", cx);
    app.sent();
    for id in ["port-mapping", "port-mapping-hint", "save"] {
        let bounds = cx.debug_bounds(id).unwrap();
        assert!(inside(bounds, page), "{id}: {bounds:?} in {page:?}");
    }
    press("enter", cx);
    assert_eq!(app.sent(), [Command::SaveSettings(stopped().settings)], "the focus is on Save");

    app.publish(with_an_update(rejected_port), cx);
    let mut above = page.top();
    for id in &FORM_WITH_UPDATE[..8] {
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        assert!(bounds.right() <= right, "{id}: {bounds:?} in {page:?}");
        assert!(bounds.bottom() > above, "{id}: {bounds:?}");
        above = bounds.bottom();
    }
    for id in ["check-now", "settings-update"] {
        let bounds = cx.debug_bounds(id).unwrap();
        assert!(bounds.right() <= right, "{id}: {bounds:?} in {page:?}");
        assert!(bounds.top() >= above, "{id}: {bounds:?} above {above:?}");
    }
    for (text, switch) in [
        ("port-mapping-label", "port-mapping"),
        ("look-for-updates-label", "look-for-updates"),
    ] {
        let [text, switch] = [text, switch].map(|id| cx.debug_bounds(id).unwrap());
        assert!(text.right() < switch.left(), "{text:?} runs into {switch:?}");
    }
    press("ctrl-1 ctrl-4", cx);
    click("port", cx);
    press("tab tab tab", cx);
    assert_eq!(focused(cx), "Save");
    for id in ["look-for-updates", "look-for-updates-hint", "save"] {
        let bounds = cx.debug_bounds(id).unwrap();
        assert!(inside(bounds, page), "{id}: {bounds:?} in {page:?}");
    }
    press("tab", cx);
    assert_eq!(focused(cx), "Check now");
    assert!(inside(cx.debug_bounds("check-now").unwrap(), page));
    press("tab", cx);
    assert_eq!(focused(cx), "Update");
    assert!(inside(cx.debug_bounds("settings-update").unwrap(), page));
}

/// `rejected`, as the `count`th since the launch.
fn rejected_for_the(count: u32, field: SettingsField) -> Snapshot {
    Snapshot { rejected_saves: count, ..rejected(field, "That will not do") }
}

fn stopped_after(rejected_saves: u32) -> Snapshot {
    Snapshot { rejected_saves, ..stopped() }
}

/// Makes the window so low that the form has to be scrolled. No user can, but on a small screen the
/// system can.
fn lower_than_the_form(cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(theme::WINDOW_MIN_SIZE.0), px(260.0)));
}

/// Turns the wheel over the page by this much, down if it is negative.
fn scroll(by: f32, cx: &mut VisualTestContext) {
    let position = cx.debug_bounds("page").unwrap().center();
    let delta = ScrollDelta::Pixels(point(px(0.0), px(by)));
    cx.simulate_event(ScrollEvent { position, delta, ..Default::default() });
}

/// Whether all of it is on the visible part of the page.
fn in_view(id: &'static str, cx: &mut VisualTestContext) -> bool {
    let page = cx.debug_bounds("page").unwrap();
    inside(cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")), page)
}

/// Scrolls to the end, then back up until *Save* is on the page: the settings folder section below
/// it is taller than a low window.
fn scroll_to_save(cx: &mut VisualTestContext) {
    scroll(-1000.0, cx);
    for _ in 0..200 {
        if in_view("save", cx) {
            return;
        }
        scroll(10.0, cx);
    }
    panic!("Save never came into view");
}

/// *Save* is at the end of the form, where the note under a field can be out of view.
#[gpui::test]
fn a_rejected_save_brings_its_field_into_view(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    lower_than_the_form(cx);
    let mut count = 0;
    for (field, id, note) in FIELDS {
        app.publish(stopped_after(count), cx);
        // By keyboard, past *Open folder*, so that *Save* has the focus.
        press("ctrl-1 ctrl-4 shift-tab shift-tab", cx);
        for time in ["first", "second"] {
            scroll_to_save(cx);
            assert!(in_view("save", cx) && !in_view(id, cx));
            app.sent();
            press("enter", cx);
            assert_eq!(app.sent().len(), 1, "Save has lost the focus for {id}");
            count += 1;
            app.publish(rejected_for_the(count, field), cx);
            assert!(in_view(id, cx) && in_view(note, cx), "{id}, the {time} time");
        }
        // From then on the user scrolls, whatever else happens.
        scroll_to_save(cx);
        let save = cx.debug_bounds("save").unwrap();
        let mut news = rejected_for_the(count, field);
        news.activity.queued = 1;
        app.publish(news, cx);
        assert_eq!(cx.debug_bounds("save").unwrap(), save, "the page moved again for {id}");
    }
}

#[gpui::test]
fn a_page_that_shows_the_rejected_field_does_not_move(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    lower_than_the_form(cx);
    scroll(-20.0, cx);
    let before = cx.debug_bounds("port").unwrap();
    app.publish(rejected_for_the(1, SettingsField::Port), cx);
    assert!(in_view("port-note", cx));
    assert_eq!(cx.debug_bounds("port").unwrap(), before);
}

/// The port of a save is tried first, which takes a moment.
#[gpui::test]
fn a_late_rejection_waits_until_the_settings_are_opened(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(stopped(), cx);
    cx.simulate_resize(size(px(theme::WINDOW_MIN_SIZE.0), px(200.0)));
    assert!(!in_view("port", cx), "it needs no scrolling");
    press("ctrl-3", cx);
    let tile = cx.debug_bounds("tile-Queued").unwrap();
    app.publish(rejected_for_the(1, SettingsField::Port), cx);
    assert_eq!(cx.debug_bounds("tile-Queued").unwrap(), tile, "another page moved");
    press("ctrl-4", cx);
    assert!(in_view("port", cx) && in_view("port-note", cx));

    // Not if there is nothing to be said any more.
    press("ctrl-3", cx);
    app.publish(rejected_for_the(2, SettingsField::Port), cx);
    app.publish(stopped_after(2), cx);
    press("ctrl-4", cx);
    assert!(in_view("display-name", cx), "the page does not open at its top");
}

#[gpui::test]
fn first_run_asks_for_a_name_before_anything_else(cx: &mut TestAppContext) {
    let (app, cx) = window(first_run(), cx);
    assert!(cx.debug_bounds("first-run").is_some());
    assert!(cx.debug_bounds("nav-Engines").is_none());
    press("ctrl-3", cx);
    assert_ne!(app.page(cx), Page::Activity);
    assert_eq!(app.sent(), []);

    click("continue", cx);
    assert_eq!(app.sent(), [completes_with("Ada")], "the name it was filled with");

    // The next thing that the app needs is an engine.
    app.publish(stopped(), cx);
    assert!(cx.debug_bounds("first-run").is_none());
    assert!(cx.debug_bounds("nav-Engines").is_some());
    assert_eq!(app.page(cx), Page::Engines);
    assert_eq!(app.sent(), [Command::ShowEngines(true)]);
    press("ctrl-1", cx);
    app.publish(with_an_engine(), cx);
    assert_eq!(app.page(cx), Page::Network, "it opens again");
}

#[gpui::test]
fn first_run_types_straight_into_the_name(cx: &mut TestAppContext) {
    let (app, cx) = window(first_run(), cx);
    press("ctrl-a", cx);
    cx.simulate_input("Bea");
    press("enter", cx);
    assert_eq!(app.sent(), [completes_with("Bea")]);
    press("tab enter", cx);
    assert_eq!(app.sent(), [completes_with("Bea")], "by Tab to Continue");
}

#[gpui::test]
fn first_run_refuses_a_blank_name(cx: &mut TestAppContext) {
    let (app, cx) = window(first_run(), cx);
    assert!(!shows("Enter a display name", cx));
    press("ctrl-a backspace", cx);
    click("continue", cx);
    assert!(shows("Enter a display name", cx));
    press("shift-tab", cx);
    cx.simulate_input("  ");
    press("enter", cx);
    assert!(shows("Enter a display name", cx));
    assert_eq!(app.sent(), []);

    fill("first-run-name", "Bea", cx);
    press("enter", cx);
    assert!(!shows("Enter a display name", cx));
    assert_eq!(app.sent(), [completes_with("Bea")]);
}
