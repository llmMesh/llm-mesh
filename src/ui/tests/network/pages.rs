//! What the page Activity shows of the networks.

use super::*;

fn with_model(number: u8, name: &str, model: &str, id: NetworkId) -> Machine {
    Machine { models: vec![model.into()], ..machine(number, name, MachineState::Ready, id) }
}

/// One request for each of those that can ask, and of those that can serve it.
fn mixed_requests() -> Vec<RequestRow> {
    let anna = || Some(ServedBy::Machine("Anna".into()));
    vec![
        RequestRow { served_by: anna(), ..request(0, RequestState::Waiting) },
        RequestRow { served_by: anna(), tokens: Some(120), ..request(1, RequestState::Done) },
        RequestRow {
            asked_by: AskedBy::Machine("Marc's old computer in the attic".into()),
            ..request(2, RequestState::Generating)
        },
        RequestRow { served_by: None, ..request(3, RequestState::Refused { status: 404 }) },
        RequestRow {
            served_by: Some(ServedBy::Machine("Marc's old computer in the attic".into())),
            ..request(4, RequestState::Failed { status: 502 })
        },
    ]
}

#[gpui::test]
fn activity_says_who_asked_and_who_answered(cx: &mut TestAppContext) {
    let (_app, cx) = activity_page(with_requests(mixed_requests()), cx);
    let long = "Marc's old computer in the attic";
    for (request, from, served_by) in [
        (0, "You", "Anna"),
        (1, "You", "Anna"),
        (2, long, "This machine"),
        (3, "You", "—"),
        (4, "You", long),
    ] {
        assert_eq!(text_of(id(format!("from-{request}")), cx), from);
        assert_eq!(text_of(id(format!("served-by-{request}")), cx), served_by);
    }
    assert_eq!(text_of("head-from", cx), "From");
    assert_eq!(text_of("result-0", cx), "Waiting");
    // Names of others are cut to the column, with all of them in the tooltip.
    for (cell, next, short) in
        [("from-2", "served-by-2", "from-0"), ("served-by-4", "duration-4", "served-by-0")]
    {
        let [cut, next, short] = [cell, next, short].map(|id| bounds(id, cx));
        assert_eq!(cut.size, short.size, "a long name takes more room than a short one");
        assert!(cut.right() < next.left(), "{cut:?} runs into {next:?}");
        point_at(cell, cx);
        assert!(is_there(id(format!("tooltip-{long}")), cx), "of {cell}");
        point_at("head-time", cx);
    }
}

#[gpui::test]
fn activity_says_who_else_got_a_request(cx: &mut TestAppContext) {
    let long = "Marc's old computer in the attic";
    let marked = MachineName { name: format!("{long} · 9aZr"), mark: Some(" · 9aZr".into()) };
    let sent = |id, served_by, also_sent_to| RequestRow {
        served_by,
        also_sent_to,
        ..request(id, RequestState::Done)
    };
    let requests = vec![
        sent(0, Some(ServedBy::Machine(long.into())), vec!["Anna".into()]),
        sent(1, Some(ServedBy::Machine(marked)), vec!["Anna".into(), "Léa".into()]),
        sent(2, None, vec!["Anna".into(), "Léa".into()]),
        sent(3, None, vec![]),
        sent(4, Some(ServedBy::Machine(long.into())), vec![]),
    ];
    let (_app, cx) = activity_page(with_requests(requests), cx);
    let mut heights = Vec::new();
    for (cell, tooltip) in [
        ("served-by-4", long.to_string()),
        ("served-by-0", format!("{long}\nAlso sent to Anna")),
        ("served-by-1", format!("{long} · 9aZr\nAlso sent to Anna, Léa")),
        ("served-by-2", "Sent to Anna, Léa".to_string()),
    ] {
        point_at(cell, cx);
        heights.push(bounds(id(format!("tooltip-{tooltip}")), cx).size.height);
        point_at("head-time", cx);
    }
    // The sentence has a line of its own.
    assert_eq!(heights, [heights[0], heights[0] * 2.0, heights[0] * 2.0, heights[0]]);
    assert_eq!(text_of("served-by-2", cx), "—");
    point_at("served-by-3", cx);
    assert!(!is_there("tooltip-—", cx), "a dash has nothing to add");
}

#[gpui::test]
fn what_tells_two_machines_apart_is_never_cut_in_activity(cx: &mut TestAppContext) {
    let named = |end: &str| MachineName {
        name: format!("Marc's old computer in the attic · {end}"),
        mark: Some(format!(" · {end}")),
    };
    let requests = vec![
        RequestRow {
            asked_by: AskedBy::Machine(named("WmWM")),
            ..request(0, RequestState::Generating)
        },
        RequestRow {
            served_by: Some(ServedBy::Machine(named("9aZr"))),
            ..request(1, RequestState::Done)
        },
    ];
    let (_app, cx) = activity_page(with_requests(requests), cx);
    for (width, has_served_by) in [(1200.0, true), (960.0, true), (860.0, true), (800.0, false)] {
        resize(width, cx);
        let mut cells = vec![("from-0", "from-mark-0", " · WmWM")];
        cells.extend(has_served_by.then_some(("served-by-1", "served-by-mark-1", " · 9aZr")));
        for (cell, mark, text) in cells {
            let [cell, mark] = [cell, mark].map(|id| bounds(id, cx));
            assert!(inside(mark, cell), "{mark:?} leaves {cell:?} at {width}");
            assert!(needed(text, theme::TEXT_SECONDARY, cx) <= mark.size.width, "at {width}");
        }
    }
    assert!(text_of("from-0", cx).ends_with("attic · WmWM"));
    point_at("from-0", cx);
    assert!(is_there("tooltip-Marc's old computer in the attic · WmWM", cx));
}

#[gpui::test]
fn served_by_goes_first_and_then_from(cx: &mut TestAppContext) {
    let (_app, cx) = activity_page(with_requests(mixed_requests()), cx);
    for (width, has_from, has_served_by) in [
        (960.0, true, true),
        (860.0, true, true),
        (859.0, true, false),
        (800.0, true, false),
        (799.0, false, false),
        (760.0, false, false),
    ] {
        resize(width, cx);
        for (columns, is_shown) in [
            (["head-from", "from-2"], has_from),
            (["head-served-by", "served-by-2"], has_served_by),
        ] {
            for column in columns {
                assert_eq!(is_there(column, cx), is_shown, "{column} at {width}");
            }
        }
        let columns =
            ["time", "model", "from", "served-by", "duration", "speed", "result"].map(|column| {
                let row = |number| id(format!("{column}-{number}"));
                [id(format!("head-{column}")), row(0), row(2), row(4)]
                    .map(|cell| cx.debug_bounds(cell))
            });
        let table = bounds("activity-table", cx);
        let shown: Vec<_> = columns.iter().filter(|column| column[0].is_some()).collect();
        for pair in shown.windows(2) {
            for (left, right) in pair[0].iter().zip(pair[1]) {
                assert!(left.unwrap().right() < right.unwrap().left(), "{pair:?} at {width}");
            }
        }
        // Each column starts where its header does. The dot of row 2 is before its result.
        for column in &shown[..shown.len() - 1] {
            assert!(column.iter().all(|cell| cell.unwrap().left() == column[0].unwrap().left()));
            assert!(column[0].unwrap().size.width >= px(48.0), "{column:?} at {width}");
        }
        for cell in shown.iter().flat_map(|column| column.iter().flatten()) {
            assert!(inside(*cell, table), "{cell:?} leaves the table at {width}");
        }
    }
}

/// How far a request has come is seen without a pointer, however narrow the window is.
#[gpui::test]
fn the_tokens_of_a_running_request_are_never_cut(cx: &mut TestAppContext) {
    let mut requests = mixed_requests();
    requests[2].tokens = Some(1234);
    let (_app, cx) = activity_page(with_requests(requests), cx);
    let all = "Generating · ~1234 tokens";
    for width in [1200.0, 960.0, 950.0, 949.0, 860.0, 859.0, 800.0, 799.0, 760.0] {
        resize(width, cx);
        // By a picture, in the app's font: that of the tests is wider.
        let is_wide = width >= 950.0;
        let (shown, needed) =
            if is_wide { (all, px(141.0)) } else { ("Generating · ~1234", px(102.0)) };
        assert_eq!(text_of("result-2", cx), shown, "at {width}");
        assert_eq!(text_of("result-1", cx), "Done · ~120 tokens", "at {width}");
        let room = bounds("result-2", cx).size.width;
        assert!(needed <= room, "{needed:?} in {room:?} at {width}");
        point_at("result-2", cx);
        assert!(is_there(id(format!("tooltip-{all}")), cx), "at {width}");
        point_at("head-time", cx);
    }
}

/// Something of everything on every page, for pictures.
pub(super) fn busy() -> Snapshot {
    let mut snapshot = super::busy();
    let id = snapshot.network.networks[0].id;
    let machines = &mut snapshot.network.machines;
    machines.push(with_model(6, "The computer in the attic", "Mistral 7B", id));
    machines.push(with_model(7, "Kim", "Some-Very-Long-Model-Name-35B-Instruct-Q4_K_M", id));
    let done = |id, tokens, speed, seconds| RequestRow {
        tokens: Some(tokens),
        tokens_exact: true,
        tokens_per_sec: Some(speed),
        duration: Some(Duration::from_secs_f32(seconds)),
        ..request(id, RequestState::Done)
    };
    let mut recent = mixed_requests();
    recent[0].model = Some("Qwen 9B".into());
    recent[2].tokens = Some(1234);
    recent[4].duration = Some(Duration::from_secs(725));
    recent.push(done(5, 512, 41.3, 12.4));
    recent.push(RequestRow {
        model: Some("Some-Very-Long-Model-Name-35B-Instruct-Q4_K_M".into()),
        served_by: Some(ServedBy::Machine("Kim".into())),
        ..done(6, 2048, 123.4, 125.0)
    });
    recent.push(RequestRow { asked_by: AskedBy::Machine("Anna".into()), ..done(7, 88, 40.2, 2.2) });
    snapshot.activity.recent = recent.into();
    snapshot.activity.in_flight = 2;
    snapshot
}
