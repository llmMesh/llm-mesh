//! What a new user sees instead of the shell: one card that asks for a display name.

use gpui::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Styled, Subscription, Window, px,
};
use gpui_component::{
    ActiveTheme, StyledExt, TitleBar,
    button::ButtonVariants,
    input::{InputEvent, InputState},
    v_flex,
};

use crate::core::state::{Command, Notice};
use crate::ui::app::AppView;
use crate::ui::present;
use crate::ui::theme;
use crate::ui::widgets::{self, Field, brand, button, surface};

/// The card's state. Exists only during first run.
pub struct FirstRun {
    name: Entity<InputState>,
    /// Why the last Continue was refused.
    problem: Option<&'static str>,
    _enter: Subscription,
}

impl FirstRun {
    pub fn new(display_name: &str, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let name = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(display_name.to_string(), window, cx);
            input.focus(window, cx);
            input
        });
        let enter = cx.subscribe_in(&name, window, |view, _, event, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                finish(view, cx);
            }
        });
        Self { name, problem: None, _enter: enter }
    }
}

/// Sends the name, or says that there is none.
fn finish(view: &mut AppView, cx: &mut Context<AppView>) {
    let Some(card) = &mut view.first_run else { return };
    let text = card.name.read(cx).value();
    let name = present::first_run_name(&text);
    card.problem = name.err();
    if let Ok(name) = name {
        view.send(Command::CompleteFirstRun { display_name: name.into() });
    }
    cx.notify();
}

pub fn render(
    card: &FirstRun,
    notices: &[Notice],
    window: &Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let notices = widgets::notices(notices, cx).map(|list| list.w(px(theme::FIRST_RUN_WIDTH)));
    widgets::rounded_as_window(v_flex(), window, cx)
        .size_full()
        .bg(cx.theme().background)
        .text_size(px(theme::TEXT_BODY))
        // Here the background is the window's one surface, so the bar matches it.
        .child(TitleBar::new().bg(cx.theme().background).border_b_0())
        .child(
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(theme::SPACE_LG))
                .child(form(card, cx))
                .children(notices),
        )
        .into_any_element()
}

fn form(card: &FirstRun, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let name = Field {
        id: "first-run-name",
        label: "Display name",
        note: card.problem.map(Into::into),
        hint: None,
        is_disabled: false,
    };
    surface(cx)
        .debug_selector(|| "first-run".into())
        .v_flex()
        .w(px(theme::FIRST_RUN_WIDTH))
        .p(px(theme::CONTENT_PADDING))
        .gap(px(theme::SPACE_LG))
        .child(brand(cx))
        .child(name.render(&card.name, cx as &App))
        .child(
            button("continue", "Continue")
                .primary()
                .w_full()
                .h(px(theme::FIELD_HEIGHT))
                .on_click(cx.listener(|view, _, _, cx| finish(view, cx))),
        )
}
