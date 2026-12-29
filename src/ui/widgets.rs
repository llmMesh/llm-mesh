//! Small pieces shared by the shell and the pages.

use gpui::{
    App, ClickEvent, Context, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, accesskit::Role, div,
    px,
    relative, text,
};
use gpui_component::{
    ActiveTheme, StyledExt, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputState},
    notification::{Notification, NotificationType},
    tooltip::Tooltip,
    v_flex, window_corner_radii, window_paddings,
};

use super::app::{AppView, Page};
use super::present::{self, Tone};
use super::theme::{self, StatusKind};
use crate::app_name;
use crate::core::state::{Command, Notice};

/// Rounds `surface`, which fills the window, like the window itself. Nothing else cuts
/// it off there. Only on Linux, where the app draws the frame, is the window round for gpui.
pub fn rounded_as_window<E: Styled>(surface: E, window: &Window, cx: &App) -> E {
    let corners = window_corner_radii(window, cx);
    surface
        .rounded_tl(corners.top_left)
        .rounded_tr(corners.top_right)
        .rounded_bl(corners.bottom_left)
        .rounded_br(corners.bottom_right)
}

/// How wide the window is without the shadow around it, which belongs to it where the app draws the
/// frame.
pub fn window_width(window: &Window) -> Pixels {
    let shadow = window_paddings(window);
    window.viewport_size().width - shadow.left - shadow.right
}

/// The app mark and name.
pub fn brand(cx: &App) -> Div {
    h_flex()
        .gap(px(theme::SPACE_SM))
        .child(app_mark(cx))
        .child(div().text_size(px(theme::TEXT_TITLE)).font_medium().child(app_name::DISPLAY))
}

/// Stacked strata on a rounded square.
fn app_mark(cx: &App) -> impl IntoElement + use<> {
    let (width, height) = theme::MARK_LAYER;
    v_flex()
        .flex_none()
        .size(px(theme::MARK))
        .items_center()
        .justify_center()
        .gap(px(theme::MARK_LAYER_GAP))
        .rounded(px(theme::MARK_RADIUS))
        .bg(cx.theme().primary)
        .children(theme::mark_layers(cx).map(|color| {
            div().w(px(width)).h(px(height)).rounded(px(theme::MARK_LAYER_RADIUS)).bg(color)
        }))
}

/// A button with a text label. Quiet; add `.primary()` for the accent style.
/// The id also names it in tests.
pub fn button(id: impl Into<SharedString>, label: &'static str) -> Button {
    let id = id.into();
    Button::new(id.clone())
        .debug_selector(|| id.to_string())
        .accessibility_label(label)
        .h(px(theme::CONTROL_HEIGHT))
        .px(px(theme::SPACE_MD))
        // As a child because the library's own label is smaller than 12 px.
        .child(div().text_size(px(theme::TEXT_SECONDARY)).child(label))
}

/// A labelled text input. `label` also names it to a screen reader, and `id` in tests.
pub struct Field {
    pub id: &'static str,
    pub label: &'static str,
    /// The line below the input: what is wrong with its text.
    pub note: Option<String>,
    /// Below that: what the field is for.
    pub hint: Option<&'static str>,
    /// Its text can be read and not changed.
    pub is_disabled: bool,
}

impl Field {
    pub fn render(self, state: &Entity<InputState>, cx: &App) -> Div {
        let Field { id, label: text, note, hint, is_disabled } = self;
        v_flex()
            .w_full()
            .gap(px(theme::SPACE_XS))
            .child(
                div()
                    .text_size(px(theme::TEXT_SECONDARY))
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            )
            .child(input(id, text, state, is_disabled, cx))
            .children(note.map(|note| field_note(id, note, cx)))
            .children(hint.map(|hint| field_hint(id, hint, cx)))
    }
}

/// The input itself, as wide as there is room.
pub fn input(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    state: &Entity<InputState>,
    is_disabled: bool,
    cx: &App,
) -> Div {
    let id = id.into();
    let input = Input::new(state)
        .aria_label(label)
        .disabled(is_disabled)
        .bg(theme::input_fill(cx))
        .py_0() // the height below centres the text
        .text_size(px(theme::TEXT_BODY));
    // Not `.h()`: the input's own method of that name is for several lines of text.
    let input = Styled::h(input, px(theme::FIELD_HEIGHT));
    div().debug_selector(|| id.to_string()).w_full().min_w_0().child(input)
}

/// What is wrong with the text of `field`.
pub fn field_note(
    field: impl std::fmt::Display,
    text: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    label(format!("{field}-note"), text)
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().danger)
}

/// What `field` is for, or what it does.
pub fn field_hint(field: &'static str, text: &'static str, cx: &App) -> Stateful<Div> {
    label(format!("{field}-hint"), text)
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().muted_foreground)
}

/// A problem whose fix is on the Settings page.
pub fn settings_link(
    id: &'static str,
    text: impl Into<SharedString>,
    cx: &mut Context<AppView>,
) -> Button {
    page_link(id, text, Page::Settings, cx)
}

/// Text that leads to a page.
pub fn page_link(
    id: &'static str,
    text: impl Into<SharedString>,
    page: Page,
    cx: &mut Context<AppView>,
) -> Button {
    link(id, text).on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
}

/// Text that does something when clicked. The id also names it in tests.
pub fn link(id: &'static str, text: impl Into<SharedString>) -> Button {
    let text = text.into();
    Button::new(id)
        .link()
        .debug_selector(|| id.into())
        .accessibility_label(text.clone())
        .child(div().text_size(px(theme::TEXT_SECONDARY)).child(text))
}

/// Makes a button send `command`. The second click of a double click sends nothing: the first
/// one may have put another button in this place, or be opening a window already.
pub fn sends(button: Button, command: Command, cx: &mut Context<AppView>) -> Button {
    button.on_click(cx.listener(move |view, click: &ClickEvent, _, _| {
        if click.click_count() < 2 {
            view.send(command.clone());
        }
    }))
}

/// The notices, one under the other; `None` when there are none. Their text wraps instead of
/// being cut, because it ends in the name of the file.
pub fn notices(notices: &[Notice], cx: &App) -> Option<Div> {
    if notices.is_empty() {
        return None;
    }
    let lines = notices.iter().enumerate().map(|(ix, notice)| {
        let text = present::notice(notice);
        h_flex()
            .items_start()
            .gap(px(theme::SPACE_SM))
            // As high as a line of the text, to be level with the first one.
            .child(h_flex().h(px(theme::STATUS_ROW_HEIGHT)).child(status_dot(StatusKind::Busy, cx)))
            .child(
                div()
                    .id(("notice", ix))
                    .role(Role::Label)
                    .aria_label(text.plain)
                    .flex_1()
                    .min_w_0()
                    .line_height(px(theme::STATUS_ROW_HEIGHT))
                    .text_size(px(theme::TEXT_SECONDARY))
                    .text_color(cx.theme().muted_foreground)
                    .child(text.shown),
            )
    });
    let list = v_flex().debug_selector(|| "notices".into()).gap(px(theme::SPACE_XS));
    Some(list.children(lines))
}

/// Always goes with a word. A ring for what is not there, filled for the rest.
pub fn status_dot(kind: StatusKind, cx: &App) -> Div {
    let color = theme::status_color(kind, cx);
    let dot = div().flex_none().size(px(theme::STATUS_DOT)).rounded_full();
    if kind == StatusKind::Away {
        dot.border(px(theme::STATUS_RING)).border_color(color)
    } else {
        dot.bg(color)
    }
}

/// Says for a moment that something was copied. A second time replaces the first.
pub fn notify_copied(window: &mut Window, cx: &mut App) {
    struct Copied;
    notify::<Copied>("notice-copied", NotificationType::Success, "Copied", window, cx);
}

/// Says for a moment why nothing can be done with the networks.
pub fn notify_locked(reason: &'static str, window: &mut Window, cx: &mut App) {
    struct Locked;
    notify::<Locked>("notice-locked", NotificationType::Warning, reason, window, cx);
}

/// There is one notification of each `Kind` at a time. The id names it in tests.
fn notify<Kind: 'static>(
    id: &'static str,
    look: NotificationType,
    text: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    let notification = Notification::new()
        .id::<Kind>()
        .with_type(look)
        // As content because the library's own message text is smaller than 12 px.
        .content(move |_, _, _| {
            div()
                .debug_selector(|| id.into())
                .text_size(px(theme::TEXT_BODY))
                .line_height(relative(theme::LINE_HEIGHT_TIGHT))
                .child(text)
                .into_any_element()
        });
    window.push_notification(notification, cx);
}

/// The colour of text of this tone.
pub fn tone_color(tone: Tone, cx: &App) -> Hsla {
    match tone {
        Tone::Normal | Tone::Busy => cx.theme().foreground,
        Tone::Muted => cx.theme().muted_foreground,
        Tone::Danger => cx.theme().danger,
    }
}

/// The title of a page.
pub fn page_title(text: &'static str) -> Div {
    div().text_size(px(theme::TEXT_TITLE)).font_medium().child(text!(text))
}

/// One line of text that ends in an ellipsis where it does not fit, with all of it in a
/// tooltip.
pub fn truncated(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    with_tooltip(cut(id, text.clone()), text)
}

/// The name of a machine in one line, `truncated` but for its end `mark`: without that another
/// machine has the same. `mark_id` names the mark in tests. The tooltip says `hint` under the name.
pub fn machine_name(
    id: impl Into<SharedString>,
    mark_id: String,
    name: &str,
    mark: Option<&str>,
    hint: Option<&str>,
) -> Stateful<Div> {
    let tooltip = hint.map_or_else(|| name.to_string(), |hint| format!("{name}\n{hint}"));
    let Some(mark) = mark else { return with_tooltip(cut(id, name.to_string()), tooltip) };
    let start = name.strip_suffix(mark).unwrap_or(name);
    with_tooltip(cut_before(id, mark_id, start, mark), tooltip)
}

/// `start` and `end` in one line, of which only `start` is cut. `end_id` names the end in tests.
pub fn cut_before(
    id: impl Into<SharedString>,
    end_id: String,
    start: &str,
    end: &str,
) -> Stateful<Div> {
    let id = id.into();
    h_flex()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .role(Role::Label)
        .aria_label(format!("{start}{end}"))
        .min_w_0()
        .child(div().min_w_0().truncate().child(start.to_string()))
        .child(
            div()
                .debug_selector(|| end_id)
                .flex_none()
                .whitespace_nowrap()
                .child(end.to_string()),
        )
}

/// `truncated`, where the tooltip says something else.
pub fn cut(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Stateful<Div> {
    label(id, text).min_w_0().truncate()
}

/// A cell of a table whose text always fits.
pub fn cell(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Stateful<Div> {
    label(id, text).whitespace_nowrap().text_size(px(theme::TEXT_SECONDARY))
}

/// Text that a screen reader reads out. The id also names it in tests.
pub fn label(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Stateful<Div> {
    let (id, text) = (id.into(), text.into());
    div()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .role(Role::Label)
        .aria_label(text.clone())
        .child(text)
}

/// Shows `text` while the pointer rests on `element`.
pub fn with_tooltip(element: Stateful<Div>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    element.tooltip(move |window, cx| {
        let text = text.clone();
        // An element because the library's own tooltip text is smaller than 12 px.
        Tooltip::element(move |_, _| {
            div()
                .debug_selector(|| format!("tooltip-{text}"))
                .max_w(px(theme::TOOLTIP_MAX_WIDTH))
                .text_size(px(theme::TEXT_SECONDARY))
                .child(text.clone())
        })
        .shadow_none()
        .build(window, cx)
    })
}

/// Names the panel under it. The id also names it in tests.
pub fn section_label(id: &'static str, label: &'static str, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .role(Role::Label)
        .aria_label(label)
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().muted_foreground)
        .child(label)
}

/// A number or a name in large type under its label. The caller sets the height, the same for
/// all tiles of a page.
pub fn stat_tile(
    label: &'static str,
    action: Option<Button>,
    value: impl IntoElement,
    cx: &App,
) -> Div {
    surface(cx)
        .debug_selector(|| format!("tile-{label}"))
        .v_flex()
        .flex_grow_1()
        .flex_basis(px(theme::TILE_WIDTH))
        .min_w_0()
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_MD))
        .child(
            h_flex()
                .h(px(theme::TILE_LABEL_HEIGHT))
                .justify_between()
                .text_size(px(theme::TEXT_SECONDARY))
                .text_color(cx.theme().muted_foreground)
                .child(text!(id = label, label))
                .children(action),
        )
        .child(value)
}

/// What a stat tile shows.
pub fn stat_value(id: &'static str, text: String) -> Stateful<Div> {
    truncated(id, text)
        .text_size(px(theme::TEXT_STAT))
        .line_height(px(theme::TILE_VALUE_HEIGHT))
        .font_medium()
}

/// A panel that says why there is nothing to list. The rest of the text goes under the title.
pub fn message(title: impl Into<SharedString>, cx: &App) -> Div {
    let title = div()
        .debug_selector(|| "message-title".into())
        .text_size(px(theme::TEXT_TITLE))
        .font_medium()
        .child(text!(title));
    surface(cx)
        .v_flex()
        .w_full()
        .items_center()
        .px(px(theme::CONTENT_PADDING))
        .py(px(theme::EMPTY_PADDING_Y))
        .gap(px(theme::SPACE_SM))
        .child(title)
}

/// A white panel with a hairline border, for tiles and lists.
pub fn surface(cx: &App) -> Div {
    div()
        .bg(cx.theme().group_box)
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_lg)
}
