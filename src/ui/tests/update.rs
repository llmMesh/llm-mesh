//! The update line and the update part of Settings.

use std::cell::Cell;
use std::rc::Rc;

use futures::channel::mpsc::unbounded;
use gpui::{VisualTestContext, px, size};

use super::*;
use crate::core::state::{KnownRelease, UpdateLine, UpdateView};
use crate::ui::present::update as present_update;
use crate::ui::present::update::LineButton;
use crate::update::{UpdateProblem, Version};

const RUNNING: Version = Version { major: 99, minor: 0, patch: 0 };

fn v(minor: u32) -> Version {
    Version { major: 99, minor, patch: 0 }
}

fn update_snapshot(
    known: KnownRelease,
    line: Option<UpdateLine>,
    can_update: bool,
) -> Snapshot {
    Snapshot {
        update: Some(UpdateView { running: RUNNING, known, line, can_update, not_offered: None }),
        ..stopped()
    }
}

fn with_line(line: UpdateLine) -> Snapshot {
    let known = match line {
        UpdateLine::Found { version }
        | UpdateLine::Downloading { version, .. }
        | UpdateLine::Waiting { version }
        | UpdateLine::Failed { version, .. }
        | UpdateLine::Updated { version } => KnownRelease::Available(version),
        UpdateLine::Restarting => KnownRelease::NotAsked,
    };
    update_snapshot(known, Some(line), true)
}

fn button_id(button: LineButton) -> &'static str {
    match button {
        LineButton::Update => "line-update",
        LineButton::WhatsNew(_) => "line-whats-new",
        LineButton::NotNow => "line-not-now",
        LineButton::Cancel => "line-cancel",
        LineButton::TryAgain => "line-try-again",
        LineButton::OpenPage => "line-open-page",
        LineButton::Dismiss => "line-dismiss",
    }
}

const ALL_BUTTONS: [&str; 7] = [
    "line-update",
    "line-whats-new",
    "line-not-now",
    "line-cancel",
    "line-try-again",
    "line-open-page",
    "line-dismiss",
];

fn every_line() -> Vec<UpdateLine> {
    let failed = |why| UpdateLine::Failed { version: v(1), why };
    vec![
        UpdateLine::Found { version: v(1) },
        UpdateLine::Downloading { version: v(1), percent: 42 },
        UpdateLine::Waiting { version: v(1) },
        UpdateLine::Restarting,
        failed(UpdateProblem::NoConnection),
        failed(UpdateProblem::BadDownload),
        failed(UpdateProblem::FolderNotWritable),
        failed(UpdateProblem::DiskFull),
        failed(UpdateProblem::SelfCheck),
        failed(UpdateProblem::OldInTheWay),
        failed(UpdateProblem::ReplaceRefused),
        failed(UpdateProblem::Busy),
        UpdateLine::Failed { version: v(1), why: UpdateProblem::DidNotStart { back_to: v(0) } },
        UpdateLine::Updated { version: v(1) },
    ]
}

fn shows_line(line: UpdateLine, cx: &mut VisualTestContext) {
    let words = present_update::line(&line);
    assert!(shows(&words.text, cx), "{line:?}");
    assert_eq!(text_of("update-line-text", cx), words.text, "{line:?}");
    for id in ALL_BUTTONS {
        let expected = words.buttons.iter().any(|button| button_id(*button) == id);
        assert_eq!(is_there(id, cx), expected, "{line:?} {id}");
    }
}

#[gpui::test]
fn each_line_shows_its_words_and_its_buttons(cx: &mut TestAppContext) {
    // Restarting is on the window as it opens, so that publishing it later, which closes the
    // window, is not needed here.
    let (app, cx) = window(with_line(UpdateLine::Restarting), cx);
    shows_line(UpdateLine::Restarting, cx);
    for line in every_line().into_iter().filter(|line| *line != UpdateLine::Restarting) {
        app.publish(with_line(line), cx);
        shows_line(line, cx);
    }
}

#[gpui::test]
fn each_line_button_sends_its_command_or_opens_its_page(cx: &mut TestAppContext) {
    let (app, cx) = window(with_line(UpdateLine::Found { version: v(1) }), cx);
    click("line-update", cx);
    assert_eq!(app.sent(), [Command::InstallUpdate]);
    click("line-not-now", cx);
    assert_eq!(app.sent(), [Command::DismissUpdate]);
    click("line-whats-new", cx);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://github.com/llmMesh/llm-mesh/releases/tag/v99.1.0")
    );

    app.publish(with_line(UpdateLine::Downloading { version: v(1), percent: 42 }), cx);
    click("line-cancel", cx);
    assert_eq!(app.sent(), [Command::CancelUpdate]);

    app.publish(with_line(UpdateLine::Waiting { version: v(1) }), cx);
    click("line-cancel", cx);
    assert_eq!(app.sent(), [Command::CancelUpdate]);

    app.publish(
        with_line(UpdateLine::Failed { version: v(1), why: UpdateProblem::NoConnection }),
        cx,
    );
    click("line-try-again", cx);
    assert_eq!(app.sent(), [Command::InstallUpdate]);
    click("line-dismiss", cx);
    assert_eq!(app.sent(), [Command::DismissUpdate]);

    app.publish(
        with_line(UpdateLine::Failed { version: v(1), why: UpdateProblem::SelfCheck }),
        cx,
    );
    click("line-open-page", cx);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://github.com/llmMesh/llm-mesh/releases/latest")
    );

    app.publish(with_line(UpdateLine::Updated { version: v(2) }), cx);
    click("line-whats-new", cx);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://github.com/llmMesh/llm-mesh/releases/tag/v99.2.0")
    );
    click("line-dismiss", cx);
    assert_eq!(app.sent(), [Command::DismissUpdate]);
}

#[gpui::test]
fn a_double_click_on_update_sends_one_command(cx: &mut TestAppContext) {
    let (app, cx) = window(with_line(UpdateLine::Found { version: v(1) }), cx);
    nth_click("line-update", 1, cx);
    assert_eq!(app.sent(), [Command::InstallUpdate]);
    app.publish(with_line(UpdateLine::Downloading { version: v(1), percent: 0 }), cx);
    nth_click("line-cancel", 2, cx);
    assert_eq!(app.sent(), [], "the second click reached Cancel after the line changed");

    nth_click("line-cancel", 1, cx);
    assert_eq!(app.sent(), [Command::CancelUpdate]);
    app.publish(with_line(UpdateLine::Found { version: v(1) }), cx);
    nth_click("line-not-now", 2, cx);
    assert_eq!(app.sent(), [], "the second click reached Not now after the line changed");
}

#[gpui::test]
fn settings_says_what_is_known_for_each_known_release(cx: &mut TestAppContext) {
    let cases = [
        (KnownRelease::NotAsked, "Version 99.0.0.", true, false),
        (KnownRelease::Asking, "Version 99.0.0. Looking for a new version…", false, false),
        (KnownRelease::UpToDate, "Version 99.0.0. Up to date.", true, false),
        (
            KnownRelease::Available(v(1)),
            "Version 99.0.0. Version 99.1.0 is available.",
            true,
            true,
        ),
        (KnownRelease::CouldNotAsk, "Version 99.0.0. GitHub couldn't be reached.", true, false),
    ];
    let (app, cx) = settings_page(update_snapshot(cases[0].0, None, false), cx);
    for (known, text, can_check, has_update) in cases {
        app.publish(update_snapshot(known, None, has_update), cx);
        assert_eq!(text_of("update-known", cx), text, "{known:?}");
        assert!(is_there("check-now", cx), "{known:?}");
        assert_eq!(is_there("settings-update", cx), has_update, "{known:?}");
        app.sent();
        click("check-now", cx);
        let sent = app.sent();
        if can_check {
            assert_eq!(sent, [Command::CheckForUpdate], "{known:?}");
        } else {
            assert_eq!(sent, [], "Check now is off while asking");
        }
    }
}

#[gpui::test]
fn settings_offers_update_exactly_when_the_view_allows_it(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(update_snapshot(KnownRelease::NotAsked, None, false), cx);
    for known in [
        KnownRelease::NotAsked,
        KnownRelease::Asking,
        KnownRelease::UpToDate,
        KnownRelease::Available(v(1)),
        KnownRelease::CouldNotAsk,
    ] {
        for can_update in [false, true] {
            app.publish(update_snapshot(known, None, can_update), cx);
            assert_eq!(
                is_there("settings-update", cx),
                can_update,
                "{known:?} with can_update={can_update}"
            );
        }
    }
}

#[gpui::test]
fn settings_buttons_act_at_once_and_leave_the_form_alone(cx: &mut TestAppContext) {
    let (app, cx) =
        settings_page(update_snapshot(KnownRelease::Available(v(1)), None, true), cx);
    fill("display-name", "Bea", cx);
    assert_eq!(app.sent(), []);
    click("check-now", cx);
    assert_eq!(app.sent(), [Command::CheckForUpdate]);
    click("settings-update", cx);
    assert_eq!(app.sent(), [Command::InstallUpdate]);
    let expected = Settings { display_name: "Bea".into(), ..stopped().settings };
    assert_eq!(form(&app, cx), expected);
}

#[gpui::test]
fn the_look_for_updates_switch_is_saved_with_the_rest(cx: &mut TestAppContext) {
    let (app, cx) = settings_page(with_an_update(stopped()), cx);
    for text in [
        "Look for new versions",
        "Asks GitHub once a day. GitHub sees your internet address.",
    ] {
        assert!(shows(text, cx), "{text}");
    }
    let order = ["port-mapping", "look-for-updates", "save", "update-known"];
    let bounds = order.map(|id| bounds(id, cx));
    for pair in bounds.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "{pair:?}");
    }
    let before = stopped().settings;
    assert!(before.look_for_updates);
    assert_eq!(form(&app, cx), before);
    click("look-for-updates", cx);
    assert_eq!(app.sent(), [], "the switch waits for Save");
    app.publish(
        with_an_update(rejected(SettingsField::Port, "Port 5000 is in use")),
        cx,
    );
    let after = Settings { look_for_updates: false, ..before };
    assert_eq!(form(&app, cx), after);
}

#[gpui::test]
fn nothing_of_the_update_is_shown_when_updates_are_not_offered(cx: &mut TestAppContext) {
    let mut snapshot = stopped();
    snapshot.settings.look_for_updates = false;
    let (app, cx) = settings_page(snapshot, cx);
    for look_for_updates in [false, true] {
        let mut snapshot = stopped();
        snapshot.settings.look_for_updates = look_for_updates;
        app.publish(snapshot, cx);
        for text in [
            "Look for new versions",
            "Asks GitHub once a day. GitHub sees your internet address.",
            "Version 99.0.0.",
        ] {
            assert!(!shows(text, cx), "{text}");
        }
        for id in ["update-line", "update-line-text", "look-for-updates", "update-known", "check-now"] {
            assert!(!is_there(id, cx), "{id}");
        }
        assert_eq!(form(&app, cx).look_for_updates, look_for_updates);
    }
}

#[gpui::test]
fn restarting_closes_the_window(cx: &mut TestAppContext) {
    for (with_dialog, first_run) in [(false, false), (true, false), (false, true)] {
        let mut snapshot = with_line(UpdateLine::Found { version: v(1) });
        snapshot.first_run = first_run;
        let (app, cx) = window(snapshot, cx);
        if with_dialog {
            click("create", cx);
            assert!(is_there("confirm-create", cx), "the dialog was not open");
        }
        assert_eq!(cx.windows().len(), 1);
        let restarting = Snapshot {
            first_run,
            ..with_line(UpdateLine::Restarting)
        };
        app.publish(restarting, cx);
        assert!(
            cx.windows().is_empty(),
            "with a dialog: {with_dialog}, first run: {first_run}"
        );
    }
}

#[gpui::test]
fn the_line_is_above_the_notices_on_every_page(cx: &mut TestAppContext) {
    let snapshot = Snapshot {
        notices: vec![Notice::EngineKeysNotSaved],
        ..with_line(UpdateLine::Found { version: v(1) })
    };
    let (_app, cx) = window(snapshot, cx);
    for keys in ["ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4"] {
        press(keys, cx);
        let line = bounds("update-line", cx);
        let notices = bounds("notices", cx);
        assert!(line.bottom() <= notices.top(), "{keys}");
    }
}

#[gpui::test]
fn no_line_during_first_run(cx: &mut TestAppContext) {
    let snapshot =
        Snapshot { first_run: true, ..with_line(UpdateLine::Found { version: v(1) }) };
    let (_app, cx) = window(snapshot, cx);
    assert!(!is_there("update-line", cx));
    assert!(!shows("Version 99.1.0 is available.", cx));
}

#[gpui::test]
fn every_update_button_can_be_reached_at_either_size(cx: &mut TestAppContext) {
    let lines = [
        UpdateLine::Found { version: v(1) },
        UpdateLine::Waiting { version: v(1) },
        UpdateLine::Failed { version: v(1), why: UpdateProblem::FolderNotWritable },
        UpdateLine::Failed { version: v(1), why: UpdateProblem::ReplaceRefused },
        UpdateLine::Failed { version: v(1), why: UpdateProblem::OldInTheWay },
        UpdateLine::Failed { version: v(1), why: UpdateProblem::DidNotStart { back_to: v(0) } },
        UpdateLine::Updated { version: v(1) },
    ];
    let (app, cx) = window(with_line(lines[0]), cx);
    for (width, height) in [theme::WINDOW_SIZE, theme::WINDOW_MIN_SIZE] {
        cx.simulate_resize(size(px(width), px(height)));
        for line in lines {
            app.publish(with_line(line), cx);
            let line_bounds = bounds("update-line", cx);
            assert!(line_bounds.right() <= px(width), "{line:?} at {width}");
            let text = bounds("update-line-text", cx);
            let mut previous: Option<Bounds<Pixels>> = None;
            for button in present_update::line(&line).buttons {
                let id = button_id(button);
                let button_bounds = bounds(id, cx);
                assert!(inside(button_bounds, line_bounds), "{id} {line:?} at {width}");
                assert!(
                    button_bounds.right() <= px(width - theme::CONTENT_PADDING),
                    "{id} {line:?} at {width}: {button_bounds:?}"
                );
                assert!(
                    button_bounds.bottom() <= px(height),
                    "{id} {line:?} at {width}: {button_bounds:?}"
                );
                let beside = button_bounds.left() >= text.right();
                let below = button_bounds.top() >= text.bottom();
                assert!(beside || below, "{id} runs into the text of {line:?} at {width}");
                if let Some(previous) = previous {
                    assert!(
                        previous.right() <= button_bounds.left()
                            || previous.bottom() <= button_bounds.top(),
                        "{id} runs into the button before it in {line:?} at {width}"
                    );
                }
                previous = Some(button_bounds);
            }
        }
    }
}

#[gpui::test]
fn started_is_said_once_when_the_window_opens_and_not_after_a_frame(cx: &mut TestAppContext) {
    let (core, _commands) = CoreHandle::recording(stopped());
    let (_updates, receiver) = unbounded();
    let said = Rc::new(Cell::new(0));
    let count = said.clone();
    cx.update(theme::install);
    cx.update(|cx| {
        crate::ui::open(
            cx,
            core,
            receiver,
            move || count.set(count.get() + 1),
            #[cfg(target_os = "linux")]
            None,
        );
    });
    cx.run_until_parked();
    let windows = cx.windows();
    assert_eq!(windows.len(), 1, "the window was not opened");
    assert_eq!(said.get(), 1, "the word was not said once the window was open");
    let mut visual = VisualTestContext::from_window(windows[0], &*cx);
    visual.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    assert_eq!(said.get(), 1, "the word was said again after another frame");
}
