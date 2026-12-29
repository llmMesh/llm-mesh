//! "Activity": what the endpoint is doing, and the requests it was last sent.

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    Styled, Window, div, px, text,
};
use gpui_component::{ActiveTheme, StyledExt, h_flex, v_flex};

use crate::core::state::{EndpointState, MachineName, RequestRow};
use crate::ui::app::AppView;
use crate::ui::present::{self, Tone};
use crate::ui::theme::{self, StatusKind};
use crate::ui::widgets::{
    self, cut, machine_name, message, section_label, settings_link, stat_tile, stat_value,
    status_dot, surface, tone_color, truncated, window_width, with_tooltip,
};

pub fn content(view: &AppView, window: &Window, cx: &mut Context<AppView>) -> AnyElement {
    let requests = &view.snapshot.activity.recent;
    let below = if requests.is_empty() {
        empty(view, cx).into_any_element()
    } else {
        let width = window_width(window);
        let room = Room {
            from: width >= px(theme::FROM_MIN_WINDOW_WIDTH),
            served_by: width >= px(theme::SERVED_BY_MIN_WINDOW_WIDTH),
            whole_result: width >= px(theme::RESULT_MIN_WINDOW_WIDTH),
        };
        table(requests, room, cx).into_any_element()
    };
    v_flex()
        .w_full()
        .gap(px(theme::SPACE_MD))
        .child(tiles(view, cx))
        .child(below)
        .into_any_element()
}

fn tiles(view: &AppView, cx: &App) -> impl IntoElement + use<> {
    let shown = present::activity_tiles(&view.snapshot.activity);
    let tile = |label, id, value| {
        stat_tile(label, None, stat_value(id, value), cx)
            .h(px(theme::TILE_HEIGHT))
            .flex_basis(px(theme::TILE_WIDTH_NARROW))
    };
    h_flex()
        .flex_wrap()
        .gap(px(theme::SPACE_MD))
        .child(tile("In flight", "in-flight-value", shown.in_flight))
        .child(tile("Queued", "queued-value", shown.queued))
        .child(tile("Average speed", "average-value", shown.average))
}

/// Says where to send requests or, if they cannot arrive, why.
fn empty(view: &AppView, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let endpoint = &view.snapshot.endpoint;
    let text = present::endpoint_text(endpoint);
    let message = match endpoint {
        EndpointState::Listening { .. } => message(present::ACTIVITY_EMPTY, cx).child(
            div()
                .debug_selector(|| "activity-endpoint".into())
                .font_family(cx.theme().mono_font_family.clone())
                .child(text!(text)),
        ),
        EndpointState::Unavailable { .. } => {
            message(text, cx).child(settings_link("activity-settings", "Open settings", cx))
        }
    };
    message.debug_selector(|| "activity-empty".into())
}

/// What there is room for: columns beside those that are always there, and the longest result.
#[derive(Clone, Copy)]
struct Room {
    from: bool,
    served_by: bool,
    whole_result: bool,
}

/// The requests, of which there is at least one.
fn table(requests: &[RequestRow], room: Room, cx: &App) -> impl IntoElement + use<> {
    let header = Cells {
        time: section_label("head-time", "Time", cx),
        model: section_label("head-model", "Model", cx),
        from: section_label("head-from", "From", cx),
        served_by: section_label("head-served-by", "Served by", cx),
        duration: section_label("head-duration", "Duration", cx),
        speed: section_label("head-speed", "Speed", cx),
        result: section_label("head-result", "Result", cx),
        dot: None,
    };
    surface(cx)
        .debug_selector(|| "activity-table".into())
        .v_flex()
        .w_full()
        .child(header.in_line(room).h(px(theme::TABLE_HEADER_HEIGHT)))
        .children(requests.iter().map(|request| row(request, room, cx)))
}

fn row(request: &RequestRow, room: Room, cx: &App) -> Div {
    let id = request.id;
    let shown = present::request_cells(request);
    let muted = cx.theme().muted_foreground;
    let result = if room.whole_result { shown.result.clone() } else { shown.result_short };
    let cells = Cells {
        time: figure("time", id, shown.time, cx),
        model: if shown.model == present::DASH {
            cell("model", id, shown.model).text_color(muted)
        } else {
            truncated(format!("model-{id}"), shown.model)
        },
        from: who("from", id, shown.from, None, cx),
        served_by: who("served-by", id, shown.served_by, shown.served_by_hint, cx),
        duration: figure("duration", id, shown.duration, cx),
        speed: figure("speed", id, shown.speed, cx),
        result: with_tooltip(cut(format!("result-{id}"), result), shown.result)
            .text_size(px(theme::TEXT_SECONDARY))
            .text_color(tone_color(shown.tone, cx)),
        dot: (shown.tone == Tone::Busy).then(|| status_dot(StatusKind::Busy, cx)),
    };
    cells
        .in_line(room)
        .debug_selector(|| format!("request-{id}"))
        .h(px(theme::TABLE_ROW_HEIGHT))
        .border_t_1()
        .border_color(cx.theme().border)
}

/// A machine. Others have named themselves, at any length. `hint` goes in the tooltip.
fn who(
    column: &'static str,
    request: u64,
    who: MachineName,
    hint: Option<String>,
    cx: &App,
) -> Stateful<Div> {
    let MachineName { name, mark } = who;
    let cell = if name == present::DASH {
        let dash = cell(column, request, name);
        match hint {
            Some(hint) => with_tooltip(dash, hint),
            None => dash,
        }
    } else {
        let (id, mark_id) = (format!("{column}-{request}"), format!("{column}-mark-{request}"));
        machine_name(id, mark_id, &name, mark.as_deref(), hint.as_deref())
            .text_size(px(theme::TEXT_SECONDARY))
    };
    cell.text_color(cx.theme().muted_foreground)
}

/// A time or a number, in digits of one width. A dash is the same as in the other columns.
fn figure(column: &'static str, request: u64, text: String, cx: &App) -> Stateful<Div> {
    let is_dash = text == present::DASH;
    let cell = cell(column, request, text).text_color(cx.theme().muted_foreground);
    if is_dash { cell } else { cell.font_family(cx.theme().mono_font_family.clone()) }
}

fn cell(column: &'static str, request: u64, text: String) -> Stateful<Div> {
    widgets::cell(format!("{column}-{request}"), text)
}

/// One line of the table, cell by cell.
struct Cells {
    time: Stateful<Div>,
    model: Stateful<Div>,
    from: Stateful<Div>,
    served_by: Stateful<Div>,
    duration: Stateful<Div>,
    speed: Stateful<Div>,
    result: Stateful<Div>,
    /// Before the result.
    dot: Option<Div>,
}

impl Cells {
    /// Places the cells. The header and the rows both go through here, so that they line up.
    /// No text changes the width of a column. Where there is too little room the model gives way
    /// most, and the result least.
    fn in_line(self, room: Room) -> Div {
        let fixed = |cell: Stateful<Div>, width| cell.flex_none().w(px(width));
        let result = h_flex().gap(px(theme::SPACE_SM)).children(self.dot).child(self.result);
        h_flex()
            .flex_none()
            .px(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_SM))
            .child(fixed(self.time, theme::TIME_WIDTH))
            .child(flexible(self.model, theme::REQUEST_MODEL_WIDTH).flex_shrink(1.0))
            .children(room.from.then(|| flexible(self.from, theme::FROM_WIDTH).flex_shrink(1.0)))
            .children(room.served_by.then(|| fixed(self.served_by, theme::SERVED_BY_WIDTH)))
            .child(fixed(self.duration, theme::DURATION_WIDTH))
            .child(fixed(self.speed, theme::SPEED_WIDTH))
            .child(flexible(result, theme::RESULT_WIDTH).flex_shrink(0.25))
    }
}

fn flexible<E: Styled>(cell: E, (basis, least): (f32, f32)) -> E {
    cell.flex_basis(px(basis)).flex_grow(1.0).min_w(px(least))
}
