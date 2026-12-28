//! The Engines page, on its own snapshots.

mod add;

use gpui::WindowVisibility;

use super::*;
use crate::core::state::{EngineError, FoundEngine, NodeProblem, NodeState};

const NONE_FOUND: &str = "No engine found. Start Ollama, LM Studio, llama.cpp or another server \
                          on this computer, or add its address.";
const WHAT_NETWORKS_CAN: &str =
    "Your networks can use the models that are loaded. They never change what is loaded.";
const ONLY_FOR_YOU: &str = "This engine does not say which models are loaded, so they are not \
                            offered to your networks.";
const NEEDS_KEY: EngineRunning = EngineRunning::NeedsKey { refused_keys: 0 };
const SIZES: [(f32, f32); 2] = [theme::WINDOW_SIZE, theme::WINDOW_MIN_SIZE];

fn engine(number: u32, name: &str, models: &[(&str, ModelShown)]) -> EngineEntry {
    EngineEntry {
        id: EngineId(number),
        name: name.into(),
        address: format!("127.0.0.1:{}", 4100 + number),
        running: EngineRunning::Running,
        models: models.iter().map(|(name, shown)| (name.to_string(), *shown)).collect(),
    }
}

fn silent(number: u32, name: &str, running: EngineRunning) -> EngineEntry {
    EngineEntry { running, ..engine(number, name, &[]) }
}

fn using(engines: Vec<EngineEntry>) -> Snapshot {
    Snapshot { engines, ..stopped() }
}

fn found(name: &str, address: &str, models: usize) -> FoundEngine {
    FoundEngine { name: name.into(), address: address.into(), models }
}

/// Three engines in use, one of them with models, and two that were found.
fn example() -> Snapshot {
    let models = [
        ("qwen3:8b", ModelShown::Loaded),
        ("gemma3:4b", ModelShown::NotLoaded),
        ("mistral-7b", ModelShown::OnlyForYou),
        ("nomic-embed-text", ModelShown::Embeddings),
    ];
    let engines = vec![
        engine(1, "Ollama", &models),
        silent(2, "llama.cpp", EngineRunning::NotRunning),
        silent(3, "vLLM", NEEDS_KEY),
    ];
    let found = vec![
        found("LM Studio", "127.0.0.1:4201", 3),
        found("KoboldCpp", "127.0.0.1:4202", 1),
    ];
    Snapshot { found, ..using(engines) }
}

/// `window`, on the Engines page, with the command that opening it sent already taken.
fn engines_page(snapshot: Snapshot, cx: &mut TestAppContext) -> (App, &mut VisualTestContext) {
    let (app, cx) = window(snapshot, cx);
    press("ctrl-2", cx);
    app.sent();
    (app, cx)
}

fn refused(snapshot: Snapshot, error: EngineError) -> Snapshot {
    Snapshot { engine_error: Some(error), ..snapshot }
}

fn is_adding(app: &App, cx: &mut VisualTestContext) -> bool {
    app.view.read_with(cx, |view, _| view.engines.adding.is_some())
}

#[gpui::test]
fn the_engines_are_listed_with_their_models_above_those_found(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(example(), cx);
    for (engine, name, address, state) in [
        (1, "Ollama", "127.0.0.1:4101", "Running"),
        (2, "llama.cpp", "127.0.0.1:4102", "Not running"),
        (3, "vLLM", "127.0.0.1:4103", "Needs a key"),
    ] {
        let cells = ["name", "address", "state"];
        let cells = cells.map(|cell| text_of(id(format!("{cell}-{engine}")), cx));
        assert_eq!(cells, [name, address, state]);
    }
    for (place, name, state) in [
        (0, "qwen3:8b", "Loaded"),
        (1, "gemma3:4b", "Not loaded"),
        (2, "mistral-7b", "Only for you"),
        (3, "nomic-embed-text", "Embeddings"),
    ] {
        assert_eq!(text_of(id(format!("model-1-{place}")), cx), name);
        assert_eq!(text_of(id(format!("model-1-{place}-state")), cx), state);
    }
    assert_eq!(text_of("what-networks-can", cx), WHAT_NETWORKS_CAN);
    assert_eq!(text_of("found-heading", cx), "Found on this computer");
    assert_eq!(text_of("found-127.0.0.1:4201", cx), "LM Studio");
    assert_eq!(text_of("found-models-127.0.0.1:4201", cx), "3 models");
    assert_eq!(text_of("found-models-127.0.0.1:4202", cx), "1 model");
    let lines = [
        "add-engine", "name-1", "model-1-0", "model-1-1", "model-1-2", "model-1-3", "name-2",
        "name-3", "key-3", "what-networks-can", "found-heading", "found-127.0.0.1:4201",
        "found-127.0.0.1:4202",
    ]
    .map(|id| bounds(id, cx));
    for pair in lines.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "{pair:?}");
    }
    assert!(!is_there("engines-empty", cx));
}

#[gpui::test]
fn each_state_of_an_engine_is_a_word_beside_a_dot(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(example(), cx);
    let (ok, busy) = cx.update(|_, cx| (cx.theme().success, cx.theme().warning));
    for (engine, fill) in [("engine-1", Some(ok)), ("engine-2", None), ("engine-3", Some(busy))] {
        let entry = bounds(engine, cx);
        for color in [ok, busy] {
            let has_dot = filled(color, cx).into_iter().any(|dot| inside(dot, entry));
            assert_eq!(has_dot, fill == Some(color), "{engine}");
        }
    }
}

#[gpui::test]
fn only_what_there_is_is_shown(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(Snapshot { engines: vec![], ..example() }, cx);
    assert!(is_there("found", cx));
    assert!(!is_there("engines", cx) && !is_there("what-networks-can", cx));
    app.publish(Snapshot { found: vec![], ..example() }, cx);
    assert!(is_there("engines", cx) && is_there("what-networks-can", cx));
    assert!(!is_there("found", cx) && !is_there("found-heading", cx));
    app.publish(using(vec![engine(1, "Ollama", &[])]), cx);
    assert_eq!(text_of("no-model-1", cx), "No model");
}

#[gpui::test]
fn an_empty_page_looks_for_three_seconds_before_it_says_so(cx: &mut TestAppContext) {
    let (app, cx) = window(with_an_engine(), cx);
    app.publish(stopped(), cx);
    // Time on another page does not count: nobody has looked there.
    cx.executor().advance_clock(Duration::from_secs(10));
    press("ctrl-2", cx);
    assert_eq!(text_of("engines-empty", cx), "Looking…");
    cx.executor().advance_clock(Duration::from_millis(2900));
    cx.run_until_parked();
    assert_eq!(text_of("engines-empty", cx), "Looking…");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(text_of("engines-empty", cx), NONE_FOUND);
    // It is known by now.
    press("ctrl-1 ctrl-2", cx);
    assert_eq!(text_of("engines-empty", cx), NONE_FOUND);
    for (width, height) in SIZES {
        cx.simulate_resize(size(px(width), px(height)));
        assert!(bounds("engines-empty", cx).right() <= px(width - 2.0 * theme::CONTENT_PADDING));
    }
    app.publish(Snapshot { engines: vec![], ..example() }, cx);
    assert!(is_there("found", cx) && !is_there("engines-empty", cx));
}

#[gpui::test]
fn what_is_found_at_once_is_shown_at_once(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(stopped(), cx);
    assert_eq!(text_of("engines-empty", cx), "Looking…");
    app.publish(Snapshot { engines: vec![], ..example() }, cx);
    assert!(is_there("found", cx) && !is_there("engines-empty", cx));
}

#[gpui::test]
fn the_core_is_told_while_the_page_can_be_seen(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    assert_eq!(app.sent(), []);
    press("ctrl-2", cx);
    assert_eq!(app.sent(), [Command::ShowEngines(true)]);
    press("ctrl-2", cx);
    assert_eq!(app.sent(), [], "it is shown already");
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    cx.run_until_parked();
    assert_eq!(app.sent(), [Command::ShowEngines(false)], "the window is minimised");
    cx.simulate_visibility_change(WindowVisibility::Visible);
    cx.run_until_parked();
    assert_eq!(app.sent(), [Command::ShowEngines(true)]);
    press("ctrl-3", cx);
    assert_eq!(app.sent(), [Command::ShowEngines(false)]);
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    cx.simulate_visibility_change(WindowVisibility::Visible);
    cx.run_until_parked();
    assert_eq!(app.sent(), [], "another page is shown");
}

#[gpui::test]
fn use_and_remove_send_the_engine_of_their_line(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    let uses = |address: &str| Command::UseEngine { address: address.into() };
    click("use-127.0.0.1:4202", cx);
    assert_eq!(app.sent(), [uses("127.0.0.1:4202")]);
    click("remove-2", cx);
    assert_eq!(app.sent(), [Command::RemoveEngine { id: EngineId(2) }]);
    // By the second click of a double click another engine can be there.
    for (button, command) in [
        ("use-127.0.0.1:4201", uses("127.0.0.1:4201")),
        ("remove-1", Command::RemoveEngine { id: EngineId(1) }),
    ] {
        nth_click(button, 1, cx);
        nth_click(button, 2, cx);
        assert_eq!(app.sent(), [command], "{button}");
    }
}

#[gpui::test]
fn why_an_engine_cannot_be_used_is_under_those_found(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    click("use-127.0.0.1:4201", cx);
    app.sent();
    app.publish(refused(example(), EngineError::TooMany), cx);
    assert_eq!(text_of("found-note", cx), "You can use up to 16 engines");
    assert!(bounds("found", cx).bottom() <= bounds("found-note", cx).top());
    // It is gone when the page is.
    press("ctrl-1", cx);
    assert_eq!(app.sent(), [Command::ShowEngines(false), Command::ClearEngineError]);
    press("ctrl-2", cx);
    assert!(!is_there("found-note", cx));
}

#[gpui::test]
fn tab_goes_through_the_page_and_each_stop_has_a_name(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    tab(STOPS_BEFORE_THE_PAGE, cx);
    for name in [
        "Add by address",
        "Remove Ollama at 127.0.0.1:4101",
        "Remove llama.cpp at 127.0.0.1:4102",
        "Remove vLLM at 127.0.0.1:4103",
        "Key for vLLM at 127.0.0.1:4103", // *Save* is no stop before there is a key
        "Use LM Studio at 127.0.0.1:4201",
        "Use KoboldCpp at 127.0.0.1:4202",
    ] {
        press("tab", cx);
        assert_eq!(focused(cx), name);
        let ring = cx.update(|_, cx| cx.theme().ring);
        assert!(has_ring(ring, cx), "{name} has no focus ring");
    }
    press("enter", cx);
    assert_eq!(app.sent(), [Command::UseEngine { address: "127.0.0.1:4202".into() }]);
    press("tab tab tab space", cx);
    assert_eq!(app.sent(), [Command::RemoveEngine { id: EngineId(3) }], "by Space");
}

/// Whether something on the page has a border of this colour.
fn has_ring(color: Hsla, cx: &mut VisualTestContext) -> bool {
    let quads = cx.update(|window, _| window.painted_quads());
    quads.iter().any(|quad| {
        quad.border_widths.left.as_f32() > 0.0 && Hsla { a: 1.0, ..quad.border_color } == color
    })
}

#[gpui::test]
fn a_loaded_model_is_offered_by_a_machine_that_answers(cx: &mut TestAppContext) {
    let mut s = example();
    let network = mesh_net::InviteCode::generate().network_id();
    let name = crate::core::state::NetworkName { id: network, name: "Friends".into() };
    s.network.networks = vec![name];
    s.network.chosen = Some(network);
    s.network.node = NodeState::Online;
    let (app, cx) = engines_page(s.clone(), cx);
    let offered = "Loaded · offered to networks";
    assert_eq!(text_of("model-1-0-state", cx), offered);
    for (width, height) in SIZES {
        cx.simulate_resize(size(px(width), px(height)));
        // By a picture, in the app's font: that of the tests is wider.
        assert!(bounds("model-1-0-state", cx).size.width >= px(165.0), "at {width}");
    }
    let mut failed = s.clone();
    failed.network.node = NodeState::Failed(NodeProblem::InUse);
    app.publish(failed, cx);
    assert_eq!(text_of("model-1-0-state", cx), "Loaded", "nobody can ask this machine");
    s.network.sharing = false;
    app.publish(s, cx);
    assert_eq!(text_of("model-1-0-state", cx), "Loaded");
}

#[gpui::test]
fn why_a_model_is_only_for_you_is_in_its_tooltip(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(example(), cx);
    for (state, why) in [
        ("model-1-2-state", ONLY_FOR_YOU),
        ("model-1-3-state", "Embedding models are not offered to your networks."),
    ] {
        let tooltip = id(format!("tooltip-{why}"));
        assert!(!is_there(tooltip, cx));
        assert!(shows(why, cx), "a screen reader does not say why");
        point_at(state, cx);
        assert!(is_there(tooltip, cx), "{state}");
        point_at("engine-2", cx);
    }
}

#[gpui::test]
fn long_names_are_cut_and_have_their_tooltip(cx: &mut TestAppContext) {
    let long = "M".repeat(255);
    let host = format!("{}.local:4100", "h".repeat(63));
    let wide = engine(1, &long, &[(&long, ModelShown::Loaded), ("short", ModelShown::Loaded)]);
    let wide = EngineEntry { address: host.clone(), ..wide };
    let engines = vec![wide, engine(2, "Ollama", &[])];
    let found = vec![found(&long, "192.168.178.120:41234", 1000), found("a", "127.0.0.1:4202", 1)];
    let (_app, cx) = engines_page(Snapshot { found, ..using(engines) }, cx);
    for (width, height) in SIZES {
        cx.simulate_resize(size(px(width), px(height)));
        for [long, short] in [
            ["name-1", "name-2"],
            ["address-1", "address-2"],
            ["model-1-0", "model-1-1"],
            ["found-192.168.178.120:41234", "found-127.0.0.1:4202"],
        ] {
            let [long, short] = [long, short].map(|id| bounds(id, cx));
            assert_eq!(long.size.height, short.size.height, "{long:?} at {width}");
        }
        for (cells, panel) in [
            (vec!["name-1", "address-1", "state-1", "remove-1"], "engines"),
            (vec!["name-2", "address-2", "state-2", "remove-2"], "engines"),
            (vec!["model-1-0", "model-1-0-state"], "engines"),
            (
                vec![
                    "found-192.168.178.120:41234",
                    "found-address-192.168.178.120:41234",
                    "found-models-192.168.178.120:41234",
                    "use-192.168.178.120:41234",
                ],
                "found",
            ),
        ] {
            let panel = bounds(panel, cx);
            let cells: Vec<_> = cells.into_iter().map(|cell| bounds(cell, cx)).collect();
            for pair in cells.windows(2) {
                assert!(pair[0].right() < pair[1].left(), "{pair:?} at {width}");
            }
            assert!(cells.last().unwrap().right() <= panel.right() - px(theme::SPACE_LG));
        }
        // The columns of both panels line up.
        for column in [
            ["address-1", "address-2", "found-address-127.0.0.1:4202"],
            ["state-1", "model-1-0-state", "found-models-127.0.0.1:4202"],
            ["remove-1", "remove-2", "use-127.0.0.1:4202"],
        ] {
            let lefts = column.map(|id| bounds(id, cx).left());
            assert_eq!(lefts, [lefts[0]; 3], "{column:?} at {width}");
        }
    }
    for (cell, text) in [("model-1-0", &long), ("name-1", &long), ("address-1", &host)] {
        let tooltip = id(format!("tooltip-{text}"));
        point_at(cell, cx);
        let window = Bounds::new(point(px(0.0), px(0.0)), cx.update(|w, _| w.viewport_size()));
        assert!(inside(bounds(tooltip, cx), window), "the tooltip of {cell} leaves the window");
        point_at("what-networks-can", cx);
    }
}

/// So many engines, each with so many models.
fn with_models(engines: u32, models: usize) -> Snapshot {
    let names: Vec<_> = (0..models).map(|number| format!("model-with-number-{number}")).collect();
    let models: Vec<_> = names.iter().map(|name| (&name[..], ModelShown::NotLoaded)).collect();
    using((1..=engines).map(|number| engine(number, "Ollama", &models)).collect())
}

/// Forty models, and an engine after them.
fn many_models() -> Snapshot {
    let mut snapshot = with_models(1, 40);
    snapshot.engines.push(engine(2, "llama.cpp", &[]));
    snapshot
}

#[gpui::test]
fn forty_models_are_all_reached_by_scrolling(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(many_models(), cx);
    for (width, height) in SIZES {
        cx.simulate_resize(size(px(width), px(height)));
        press("ctrl-1 ctrl-2", cx); // back at its top
        let title_row = bounds("add-engine", cx);
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..60 {
            seen.extend((0..40).filter(|n| {
                let model = id(format!("model-1-{n}"));
                is_there(model, cx) && in_view(model, cx)
            }));
            scroll(-40.0, cx);
        }
        assert_eq!(seen.len(), 40, "only {seen:?} at {width}");
        assert!(in_view("what-networks-can", cx), "at {width}");
        assert_eq!(bounds("add-engine", cx), title_row, "the title row scrolls away");
    }
}

/// An engine can have a thousand, which would take longer to draw than a frame may.
#[gpui::test]
fn only_the_models_on_the_screen_are_drawn(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(with_models(2, 1000), cx);
    let (width, height) = theme::WINDOW_SIZE;
    cx.simulate_resize(size(px(width), px(height)));
    let drawn = |cx: &mut VisualTestContext| -> Vec<usize> {
        let all = (0..2000).map(|n| (n, format!("model-{}-{}", n / 1000 + 1, n % 1000)));
        all.filter(|(_, name)| is_there(id(name.clone()), cx)).map(|(n, _)| n).collect()
    };
    let at_top = drawn(cx);
    assert_eq!(at_top[0], 0);
    assert!((15..25).contains(&at_top.len()), "{} of them", at_top.len());
    // Both ends of the lists are on the screen.
    scroll(-(1000.0 * theme::MODEL_ROW_HEIGHT - 200.0), cx);
    let between = drawn(cx);
    assert!(between.contains(&999) && between.contains(&1000));
    assert!(between.len() < 25 && between.windows(2).all(|two| two[0] + 1 == two[1]));
    let [last, next] = ["model-1-999", "name-2"].map(|id| bounds(id, cx));
    assert!(last.bottom() <= next.top());
    scroll(-100_000.0, cx);
    assert_eq!(drawn(cx).last(), Some(&1999));
    assert_eq!(text_of("model-2-999", cx), "model-with-number-999");
}

/// The focus ring is outside the button, so a button level with an edge would lose it.
#[gpui::test]
fn tab_scrolls_to_an_engine_below_the_window_and_leaves_room(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(many_models(), cx);
    let (width, height) = theme::WINDOW_MIN_SIZE;
    cx.simulate_resize(size(px(width), px(height)));
    let room = px((theme::ROW_HEIGHT - theme::CONTROL_HEIGHT) / 2.0); // the rest of its line
    let first = bounds("remove-1", cx);
    assert!(!in_view("remove-2", cx));
    press("shift-tab", cx); // the last stop of the window
    assert_eq!(focused(cx), "Remove llama.cpp at 127.0.0.1:4102");
    press("shift-tab", cx);
    for (keys, button) in [("tab", "remove-2"), ("shift-tab", "remove-1")] {
        press(keys, cx);
        let (button, page) = (bounds(button, cx), bounds("page", cx));
        assert!(button.top() - room >= page.top(), "{button:?} in {page:?}");
        assert!(button.bottom() + room <= page.bottom(), "{button:?} in {page:?}");
    }
    press("tab ctrl-4", cx);
    assert!(in_view("display-name", cx));
    press("ctrl-2", cx);
    assert_eq!(bounds("remove-1", cx), first, "the page does not open at its top");
}

#[gpui::test]
fn the_page_has_no_accent_button(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    assert_eq!(accented(cx), []);
    app.publish(stopped(), cx);
    assert_eq!(accented(cx), []);
}

#[gpui::test]
fn the_footer_leads_to_the_page_while_no_engine_runs(cx: &mut TestAppContext) {
    let (app, cx) = window(stopped(), cx);
    assert!(shows("\"No engine\"", cx));
    click("no-engine", cx);
    assert_eq!(app.page(cx), Page::Engines);
    press("ctrl-1 tab tab tab tab tab enter", cx);
    assert_eq!(app.page(cx), Page::Engines, "by keyboard");
    app.publish(using(vec![silent(1, "Ollama", EngineRunning::NotRunning)]), cx);
    assert!(is_there("no-engine", cx));
    app.publish(with_an_engine(), cx);
    assert!(!is_there("no-engine", cx));
    assert!(!shows("\"No engine\"", cx));
}

const KEY: &str = "sk-not-a-real-one";
const KEY_FIELD: &str = "Key for vLLM at 127.0.0.1:4103";

fn sends_key(key: &str) -> Command {
    Command::SetEngineKey { id: EngineId(3), key: key.into() }
}

/// Whether the key can be read anywhere: on the screen, by a screen reader or by copying it.
fn key_leaks(cx: &mut VisualTestContext) -> bool {
    press("ctrl-a ctrl-c end", cx);
    shows(KEY, cx) || cx.read_from_clipboard().is_some()
}

#[gpui::test]
fn a_key_is_sent_and_is_gone(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    assert!(!is_there("key-1", cx) && !is_there("key-2", cx));
    click("save-key-3", cx);
    click("key-3", cx);
    press("enter", cx);
    cx.simulate_input("  ");
    press("enter", cx);
    click("save-key-3", cx);
    assert_eq!(app.sent(), [], "without a key");

    for is_by_enter in [true, false] {
        click("key-3", cx);
        press("ctrl-a backspace", cx);
        cx.simulate_input(KEY);
        assert!(!key_leaks(cx));
        // Other news leaves what is typed.
        let mut other = example();
        other.activity.in_flight = 1;
        app.publish(other, cx);
        app.publish(example(), cx);
        if is_by_enter { press("enter", cx) } else { click("save-key-3", cx) }
        assert!(app.sent() == [sends_key(KEY)]);
        assert_eq!(focused(cx), KEY_FIELD);
        press("enter ctrl-z enter", cx);
        assert_eq!(app.sent(), [], "the key is still there, or comes back");
    }
    app.publish(using(vec![engine(3, "vLLM", &[])]), cx);
    assert!(!is_there("key-3", cx));
}

#[gpui::test]
fn what_cannot_be_a_key_is_said_at_its_field(cx: &mut TestAppContext) {
    let wrong = "That can't be a key";
    let (app, cx) = engines_page(example(), cx);
    click("key-3", cx);
    cx.simulate_input("a\u{e9}");
    press("enter", cx);
    app.sent();
    app.publish(refused(example(), EngineError::NotAKey), cx);
    assert_eq!(text_of("key-3-note", cx), wrong);
    let [field, note, entry] = ["key-3", "key-3-note", "engine-3"].map(|id| bounds(id, cx));
    assert!(field.bottom() <= note.top() && inside(note, entry));
    // The same once more: the core has nothing new to say.
    cx.simulate_input("b");
    assert_eq!(app.sent(), [Command::ClearEngineError]);
    press("enter", cx);
    assert!(app.sent() == [sends_key("b")]);
    assert_eq!(text_of("key-3-note", cx), wrong);
    app.publish(example(), cx);
    assert!(!is_there("key-3-note", cx));
}

#[gpui::test]
fn the_field_for_a_key_fits_beside_its_button(cx: &mut TestAppContext) {
    let (_app, cx) = engines_page(example(), cx);
    for (width, height) in SIZES {
        cx.simulate_resize(size(px(width), px(height)));
        let [name, field, save, entry] =
            ["name-3", "key-3", "save-key-3", "engine-3"].map(|id| bounds(id, cx));
        assert!(name.bottom() <= field.top() && field.right() < save.left(), "at {width}");
        assert!(inside(field, entry) && inside(save, entry), "at {width}");
        assert_eq!(field.size.width, px(theme::KEY_WIDTH), "at {width}");
    }
}

/// `example` with an engine 3 that has refused so many keys.
fn refusing(refused_keys: u32) -> Snapshot {
    let mut snapshot = example();
    snapshot.engines[2].running = EngineRunning::NeedsKey { refused_keys };
    snapshot
}

#[gpui::test]
fn a_key_that_was_not_accepted_is_said_until_another_is_typed(cx: &mut TestAppContext) {
    let said = "That key was not accepted";
    let (app, cx) = engines_page(example(), cx);
    assert!(!is_there("key-3-note", cx));
    app.publish(refusing(1), cx);
    assert_eq!(text_of("key-3-note", cx), said);
    let [field, note, entry] = ["key-3", "key-3-note", "engine-3"].map(|id| bounds(id, cx));
    assert!(field.bottom() <= note.top() && inside(note, entry));
    click("key-3", cx);
    assert!(is_there("key-3-note", cx), "looking is not typing");
    cx.simulate_input("b");
    assert!(!is_there("key-3-note", cx));
    app.publish(refusing(1), cx);
    press("enter", cx);
    assert!(app.sent() == [sends_key("b")]);
    assert!(!is_there("key-3-note", cx), "nobody has answered yet");
    // What was published in between may never have been drawn.
    app.publish(refusing(2), cx);
    assert_eq!(text_of("key-3-note", cx), said);
    assert_eq!(focused(cx), KEY_FIELD);
    // One that cannot be a key is not said beside it.
    cx.simulate_input("a b");
    press("enter", cx);
    app.publish(refused(refusing(2), EngineError::NotAKey), cx);
    assert_eq!(text_of("key-3-note", cx), "That can't be a key");
}

#[gpui::test]
fn a_half_typed_key_stays_while_its_engine_is_in_the_list(cx: &mut TestAppContext) {
    let (app, cx) = engines_page(example(), cx);
    for running in [EngineRunning::NotRunning, EngineRunning::Running] {
        click("key-3", cx);
        cx.simulate_input("half");
        let mut gone = example();
        gone.engines[2].running = running;
        app.publish(gone, cx);
        assert!(!is_there("key-3", cx));
        app.publish(example(), cx);
        click("key-3", cx);
        press("end", cx);
        cx.simulate_input("-whole");
        press("enter", cx);
        assert!(app.sent() == [sends_key("half-whole")], "{running:?}");
    }
    cx.simulate_input("half");
    let mut without = example();
    without.engines.remove(2);
    app.publish(without, cx);
    app.publish(example(), cx);
    click("key-3", cx);
    press("enter", cx);
    assert_eq!(app.sent(), [], "another engine has the key of the one before");
}

#[gpui::test]
fn the_focus_goes_to_the_title_row_when_its_place_goes(cx: &mut TestAppContext) {
    let start = "Add by address";
    let (app, cx) = engines_page(example(), cx);
    press("tab", cx);
    for button in ["Use LM Studio at 127.0.0.1:4201", "Remove Ollama at 127.0.0.1:4101"] {
        while focused(cx) != button {
            press("tab", cx);
        }
        press("enter", cx);
        assert_eq!(focused(cx), start, "after {button}");
        assert_eq!(app.sent().len(), 1);
    }
    let ring = cx.update(|_, cx| cx.theme().ring);
    assert!(has_ring(ring, cx));

    click("key-3", cx);
    cx.simulate_input(KEY);
    press("enter", cx);
    assert_eq!(focused(cx), KEY_FIELD, "it may be refused");
    let accepted = using(vec![engine(3, "vLLM", &[])]);
    app.publish(accepted.clone(), cx);
    assert_eq!(focused(cx), start);
    // The focus stays where the user has put it.
    app.publish(example(), cx);
    click("key-3", cx);
    press("shift-tab", cx);
    app.publish(accepted, cx);
    assert_eq!(focused(cx), "Remove vLLM at 127.0.0.1:4103");
}

/// What the pictures of this page show, by name.
pub(super) fn picture(name: &str) -> Snapshot {
    let long = "Some-Very-Long-Model-Name-With-All-That-Can-Be-Said-Of-It-35B-Instruct-Q4_K_M";
    match name {
        "engines-none" => stopped(),
        "engines" | "engines-offered" => {
            let mut snapshot = example();
            snapshot.engines[0].models.push((long.into(), ModelShown::Loaded));
            if name == "engines-offered" {
                snapshot.network = super::network::picture("joined").network;
            }
            snapshot
        }
        // What the app itself can write into the columns at their widest.
        "engines-widest" => {
            let mut widest = silent(1, "Engine on port 65535", EngineRunning::NotRunning);
            widest.address = "192.168.100.100:65535".into();
            let found = vec![found("LM Studio", "127.0.0.1:4201", 1000)];
            Snapshot { found, ..using(vec![widest]) }
        }
        "engines-found" => Snapshot { engines: vec![], ..example() },
        "engines-many" => many_models(),
        "engines-1000-models" => with_models(1, 1000),
        "engines-16-of-100-models" => with_models(16, 100),
        "engines-checking" => Snapshot { adding_engine: true, ..example() },
        "engines-bad-address" => refused(example(), EngineError::NotAnAddress),
        "engines-bad-key" => refused(example(), EngineError::NotAKey),
        "engines-too-many" => refused(example(), EngineError::TooMany),
        "engines-key-refused" => refusing(1),
        "engines-first-run" => first_run(),
        "engines-notices" => with_notices(example()),
        other => panic!("no picture {other}"),
    }
}
