//! The frame around every page: title bar, sidebar with navigation and status, title row.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, Div, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, ScrollHandle, Size, StatefulInteractiveElement, Styled, Window,
    accesskit::Role, deferred, div, px,
};
use gpui_component::{
    ActiveTheme, Icon, IconName, InteractiveElementExt, Selectable, TitleBar,
    button::{Button, ButtonVariants},
    h_flex,
    scroll::{Scrollbar, ScrollbarAxis, ScrollbarHandle},
    v_flex, window_corner_radii,
};

use super::app::{AppView, Page};
use super::widgets::{
    brand, notices, notify_copied, page_link, rounded_as_window, settings_link, status_dot,
};
use super::{pages, present, theme, update};

pub fn render(
    view: &AppView,
    window: &Window,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    rounded_as_window(v_flex(), window, cx)
        .size_full()
        .bg(cx.theme().background)
        .text_size(px(theme::TEXT_BODY))
        // The library's default title bar background is a gradient; Paper uses none.
        // The hairline under it belongs to the main area, so that bar and sidebar read as one.
        .child(title_bar(view, window, cx))
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .child(sidebar(view, window, cx))
                .child(main_area(view, window, cx)),
        )
}

/// Lies above the layer of a dialog, which would take the clicks on the window's own buttons. It is
/// dimmed like the rest nevertheless; what dims it takes no clicks.
fn title_bar(view: &AppView, window: &Window, cx: &App) -> impl IntoElement + use<> {
    let bar = TitleBar::new().bg(cx.theme().title_bar).border_b_0();
    let dim = view.has_dialog().then(|| {
        let corners = window_corner_radii(window, cx);
        div()
            .absolute()
            .inset_0()
            .rounded_tl(corners.top_left)
            .rounded_tr(corners.top_right)
            .bg(cx.theme().overlay)
            .debug_selector(|| "title-bar-dim".into())
    });
    deferred(div().flex_none().relative().occlude().child(bar).children(dim))
        .with_priority(theme::TITLE_BAR_PRIORITY)
}

fn sidebar(
    view: &AppView,
    window: &Window,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    v_flex()
        .flex_none()
        .w(px(theme::SIDEBAR_WIDTH))
        .justify_between()
        .pt_px() // the height of the hairline above the main area, to keep the rows level
        .rounded_bl(window_corner_radii(window, cx).bottom_left)
        .bg(cx.theme().sidebar)
        .border_r_1()
        .border_color(cx.theme().sidebar_border)
        .child(
            v_flex()
                .px(px(theme::SPACE_SM))
                .child(brand_row(cx))
                .child(navigation(view.page, cx)),
        )
        .child(footer(view, cx))
}

fn brand_row(cx: &Context<AppView>) -> impl IntoElement + use<> {
    brand(cx).h(px(theme::TITLE_ROW_HEIGHT)).px(px(theme::SPACE_SM))
}

fn navigation(current: Page, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    v_flex()
        .id("navigation")
        .role(Role::TabList)
        .gap(px(theme::SPACE_XS))
        .children(Page::ALL.map(|page| nav_item(page, page == current, cx)))
}

fn nav_item(page: Page, selected: bool, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let icon_color = if selected { theme.foreground } else { theme.muted_foreground };
    let item = Button::new(page.title())
        .ghost()
        .role(Role::Tab)
        .accessibility_label(page.title())
        .debug_selector(|| format!("nav-{}", page.title()))
        .aria_selected(selected)
        .selected(selected)
        .h(px(theme::NAV_ITEM_HEIGHT))
        .px(px(theme::SPACE_SM));
    // Set only on the selected item: the button applies it in every state, hover included.
    let item = if selected { item.bg(theme.sidebar_accent) } else { item };
    item.child(
        h_flex()
            .w_full()
            .gap(px(theme::SPACE_SM))
            .text_size(px(theme::TEXT_BODY))
            .text_color(theme.sidebar_foreground)
            .child(Icon::new(page.icon()).size(px(theme::ICON)).text_color(icon_color))
            .child(page.title()),
    )
    .on_click(cx.listener(move |view, _, _, cx| view.show(page, cx)))
}

/// Whether there is an engine, and the endpoint below that.
fn footer(view: &AppView, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let status = present::engines::status(&view.snapshot);
    let word = if status.has_engine {
        status.word.into_any_element()
    } else {
        page_link("no-engine", status.word, Page::Engines, cx).into_any_element()
    };
    v_flex()
        .px(px(theme::SPACE_LG)) // in line with the navigation icons
        .py(px(theme::SPACE_MD))
        .gap(px(theme::SPACE_XS))
        .border_t_1()
        .border_color(cx.theme().sidebar_border)
        .text_size(px(theme::TEXT_SECONDARY))
        .child(
            h_flex()
                .h(px(theme::STATUS_ROW_HEIGHT))
                .gap(px(theme::SPACE_SM))
                .child(status_dot(status.dot, cx))
                .child(word),
        )
        .child(endpoint(view, cx))
}

/// The address with a copy button, or what is wrong with the port, as a link to Settings.
fn endpoint(view: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    let text = present::endpoint_text(&view.snapshot.endpoint);
    let row = h_flex().h(px(theme::ICON_BUTTON)).justify_between();
    let Some(url) = present::endpoint_url(&view.snapshot.endpoint) else {
        return row.child(settings_link("port-in-use", text, cx)).into_any_element();
    };
    row.child(
        div()
            .font_family(cx.theme().mono_font_family.clone())
            .text_color(cx.theme().muted_foreground)
            .child(text),
    )
    .child(
        Button::new("copy-endpoint")
            .ghost()
            .size(px(theme::ICON_BUTTON))
            .p_0() // the default side padding would clip the icon
            .accessibility_label("Copy endpoint address")
            .child(
                Icon::new(IconName::Copy)
                    .size(px(theme::ICON))
                    .text_color(cx.theme().muted_foreground),
            )
            .on_click(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                notify_copied(window, cx);
            }),
    )
    .into_any_element()
}

/// The page's title row, which stays put, above its scrolling content.
fn main_area(
    view: &AppView,
    window: &Window,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    v_flex()
        .flex_1()
        .min_w_0()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .flex_none()
                .h(px(theme::TITLE_ROW_HEIGHT))
                .px(px(theme::CONTENT_PADDING))
                .gap(px(theme::SPACE_LG))
                // A long title gives way to the buttons.
                .child(h_flex().flex_1().min_w_0().child(pages::title(view, cx)))
                .children(
                    pages::actions(view, cx).map(|actions| div().flex_none().child(actions)),
                ),
        )
        .children(update::line(view, cx).map(|line| {
            line.flex_none().px(px(theme::CONTENT_PADDING)).pb(px(theme::SPACE_MD))
        }))
        .children(notices(&view.snapshot.notices, cx).map(|notices| {
            notices.flex_none().px(px(theme::CONTENT_PADDING)).pb(px(theme::SPACE_MD))
        }))
        .child(
            scroll_area(
                &view.scroll,
                div()
                    .flex_none()
                    .px(px(theme::CONTENT_PADDING))
                    .pb(px(theme::CONTENT_PADDING))
                    .child(pages::content(view, window, cx)),
            ),
        )
}

/// Takes the height that is left, scrolls `content` in it and follows the keyboard focus.
/// Not the library's `overflow_y_scrollbar`, because that brings a focused control only just
/// into view and so cuts off its focus ring, which is outside the control.
fn scroll_area(handle: &ScrollHandle, content: Div) -> impl IntoElement + use<> {
    let area = div().flex_1().min_h_0().relative().debug_selector(|| "page".into());
    Scrollbar::bind_scroll_parent(area, Rc::new(WithRoom(handle.clone())), ScrollbarAxis::Vertical)
        .child(
            div()
                .id("page")
                .size_full()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .lock_scroll_axis()
                .track_scroll(handle)
                .child(content),
        )
        .child(div().absolute().inset_0().child(Scrollbar::vertical(handle)))
}

/// Scrolls so far that `part`, which was measured as it is now, is in view. Does not move if it is.
pub fn bring_into_view(handle: &ScrollHandle, part: Bounds<Pixels>) {
    let page = handle.bounds();
    let mut to = handle.offset();
    if part.top() < page.top() {
        to.y += page.top() - part.top();
    } else if part.bottom() > page.bottom() {
        to.y -= part.bottom() - page.bottom();
    } else {
        return;
    }
    WithRoom(handle.clone()).set_offset(to);
}

/// Used only to bring something into view: scrolls further than it is told to, by the padding of a
/// page.
struct WithRoom(ScrollHandle);

impl ScrollbarHandle for WithRoom {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.viewport_bounds()
    }

    fn content_size(&self) -> Size<Pixels> {
        self.0.content_size()
    }

    fn offset(&self) -> Point<Pixels> {
        self.0.offset()
    }

    /// Offsets go from 0 at the top down to minus the length that is hidden.
    fn set_offset(&self, mut to: Point<Pixels>) {
        let room = px(theme::CONTENT_PADDING);
        to.y += if to.y < self.0.offset().y { -room } else { room };
        to.y = to.y.clamp(-self.0.max_offset().y, px(0.0));
        self.0.set_offset(to);
    }
}
