//! The line above the pages that says what the app knows of a new version.

use gpui::{
    ClickEvent, Context, Div, InteractiveElement, ParentElement, Stateful, Styled, px,
};
use gpui_component::{ActiveTheme, button::Button, h_flex};

use super::app::AppView;
use super::present::update::{self as text, LineButton, LineText};
use super::theme;
use super::widgets::{button, label, sends};
use crate::core::state::Command;

/// The line above the notices, or `None` while there is nothing to say about an update.
pub fn line(view: &AppView, cx: &mut Context<AppView>) -> Option<Stateful<Div>> {
    let line = view.snapshot.update?.line?;
    let LineText { text, buttons } = text::line(&line);
    let text = label("update-line-text", text)
        .flex_basis(px(theme::EMPTY_TEXT_WIDTH))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_w_0()
        .line_height(px(theme::STATUS_ROW_HEIGHT))
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().muted_foreground);
    let buttons = h_flex()
        .flex_none()
        .flex_wrap()
        .gap(px(theme::SPACE_SM))
        .children(buttons.into_iter().map(|which| line_button(which, cx)));
    Some(
        h_flex()
            .id("update-line")
            .debug_selector(|| "update-line".into())
            .flex_wrap()
            .items_start()
            .gap(px(theme::SPACE_MD))
            .child(text)
            .child(buttons),
    )
}

fn line_button(which: LineButton, cx: &mut Context<AppView>) -> Button {
    let (id, text) = match which {
        LineButton::Update => ("line-update", "Update"),
        LineButton::WhatsNew(_) => ("line-whats-new", "What's new"),
        LineButton::NotNow => ("line-not-now", "Not now"),
        LineButton::Cancel => ("line-cancel", "Cancel"),
        LineButton::TryAgain => ("line-try-again", "Try again"),
        LineButton::OpenPage => ("line-open-page", "Open download page"),
        LineButton::Dismiss => ("line-dismiss", "Dismiss"),
    };
    let button = button(id, text);
    match which {
        LineButton::Update | LineButton::TryAgain => sends(button, Command::InstallUpdate, cx),
        LineButton::NotNow | LineButton::Dismiss => sends(button, Command::DismissUpdate, cx),
        LineButton::Cancel => sends(button, Command::CancelUpdate, cx),
        LineButton::WhatsNew(version) => opens(button, text::whats_new_url(version), cx),
        LineButton::OpenPage => opens(button, text::DOWNLOAD_PAGE.to_string(), cx),
    }
}

/// Makes `button` open `url`. The second click of a double click does nothing.
fn opens(button: Button, url: String, cx: &mut Context<AppView>) -> Button {
    button.on_click(cx.listener(move |_, click: &ClickEvent, _, cx| {
        if click.click_count() < 2 {
            cx.open_url(&url);
        }
    }))
}
