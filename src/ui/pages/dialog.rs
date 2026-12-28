//! What the dialogs of all pages have in common: how they look, and what is around what they ask.

use gpui::{
    AnyElement, App, Div, FocusHandle, InteractiveElement, IntoElement, MouseDownEvent,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    accesskit::Role, canvas, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, StyledExt, TITLE_BAR_HEIGHT,
    dialog::{Dialog, DialogEntrance},
    h_flex, v_flex, window_paddings,
};

use crate::ui::theme;
use crate::ui::widgets::{label, truncated};

/// What is in a dialog, from the top.
pub struct Parts {
    pub title: String,
    pub content: Div,
    pub buttons: AnyElement,
}

/// The library's dialog as ours look. `close` is called for Escape and a click beside it, and
/// `submit` for Enter; they close it, so the library must not.
pub fn frame(
    dialog: Dialog,
    close: impl Fn(&mut Window, &mut App) + 'static,
    submit: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Dialog {
    dialog
        .w(px(theme::DIALOG_WIDTH))
        .entrance(DialogEntrance::None)
        .close_button(false)
        .shadow_none()
        .bg(cx.theme().group_box)
        .on_cancel(move |_, window, cx| {
            close(window, cx);
            false
        })
        .on_ok(move |_, window, cx| {
            submit(window, cx);
            false
        })
}

/// `focus` is of what is in the dialog as a whole.
pub fn fill(dialog: Dialog, parts: Parts, focus: Option<&FocusHandle>) -> Dialog {
    let Parts { title, content, buttons } = parts;
    let title = SharedString::from(title);
    let content = v_flex()
        .id("dialog-content")
        .role(Role::Group)
        .aria_label(title.clone())
        .when_some(focus, |content, focus| content.track_focus(focus))
        .w_full()
        .gap(px(theme::SPACE_MD))
        .child(second_click_guard())
        // Not the library's title, which is larger and bolder than the page's.
        .child(
            h_flex().child(
                truncated("dialog-title", title).text_size(px(theme::TEXT_TITLE)).font_medium(),
            ),
        )
        .child(content);
    dialog.child(content).footer(buttons)
}

/// Keeps the second press of a double click on what opened the dialog from closing it: by then the
/// dialog is there, and the press is beside it.
fn second_click_guard() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |around, _, window, _| {
            window.on_mouse_event(move |press: &MouseDownEvent, phase, window, cx| {
                // The window's own buttons are there. A frame that the app draws is around them.
                let title_bar_end = window_paddings(window).top + TITLE_BAR_HEIGHT;
                let is_beside =
                    !around.contains(&press.position) && press.position.y >= title_bar_end;
                if phase.capture() && press.click_count > 1 && is_beside {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// The row for the buttons.
pub fn buttons() -> Div {
    h_flex().justify_end().gap(px(theme::SPACE_SM))
}

/// What is wrong with neither of the fields.
pub fn form_error(text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    label("dialog-error", text)
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().danger)
}
