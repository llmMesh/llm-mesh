//! "Network": the machines of the network that is chosen, or this machine alone.

pub mod dialogs;

use gpui::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    StyleRefinement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    ActiveTheme, Disableable, FocusTrapElement, Icon, IconName, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    popover::{Popover, PopoverState},
    switch::Switch,
    v_flex,
};

use self::dialogs::NetworkDialog;
use super::machine;
use crate::core::state::Command;
use crate::ui::app::AppView;
use crate::ui::present::{
    self,
    network::{Choice, Hint, Joined, NetworkPage, Row, Tile, page},
};
use crate::ui::theme;
use crate::ui::widgets::{
    button, cut, cut_before, label, machine_name, page_title, section_label, sends, stat_tile,
    stat_value, status_dot, surface, tone_color, truncated, window_width, with_tooltip,
};

/// The name of the network, with the menu of what can be done with it and its like.
pub fn title(view: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    let NetworkPage::Joined(network) = page(&view.snapshot) else {
        return page_title("This machine").into_any_element();
    };
    let has_choice = network.networks.len() > 1;
    let name = if has_choice && network.locked.is_some() {
        cut("network-title", network.title.clone()) // in a button whose tooltip says why
    } else {
        truncated("network-title", network.title.clone())
    };
    // Its own colour, to be read as well where the button around it is disabled.
    let name = name
        .text_size(px(theme::TEXT_TITLE))
        .font_medium()
        .text_color(cx.theme().foreground);
    let trigger = Button::new("network-menu")
        .ghost()
        .debug_selector(|| "network-menu".into())
        .track_focus(&view.openers.menu)
        .rounded(cx.theme().radius);
    let opens = |icon| {
        let icon = menu_icon(icon, cx);
        if network.locked.is_some() { icon.opacity(theme::DISABLED_OPACITY) } else { icon }
    };
    if has_choice {
        let trigger = trigger
            .accessibility_label(network.title.clone())
            .h(px(theme::CONTROL_HEIGHT))
            .px(px(theme::SPACE_SM))
            .min_w_0()
            .flex_shrink(1.0)
            .child(
                h_flex()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .child(name)
                    .child(opens(IconName::ChevronDown)),
            );
        // Its text starts where the title of every other page does.
        return h_flex()
            .min_w_0()
            .ml(px(-theme::SPACE_SM))
            .child(menu(trigger, &network, view, cx))
            .into_any_element();
    }
    let trigger = trigger
        .accessibility_label("Network menu")
        .size(px(theme::ICON_BUTTON))
        .p_0() // the default side padding would clip the icon
        .child(opens(IconName::Ellipsis));
    h_flex()
        .min_w_0()
        .gap(px(theme::SPACE_XS))
        .child(name)
        .child(menu(trigger, &network, view, cx))
        .into_any_element()
}

fn menu_icon(name: IconName, cx: &App) -> Icon {
    Icon::new(name).flex_none().size(px(theme::ICON)).text_color(cx.theme().muted_foreground)
}

/// `trigger`, which opens the menu under it. Not the library's own menu, which always has a
/// shadow and in which Space does nothing.
fn menu(
    trigger: Button,
    network: &Joined,
    view: &AppView,
    cx: &mut Context<AppView>,
) -> AnyElement {
    if network.locked.is_some() {
        return lockable(trigger, network.locked);
    }
    let id = network.id;
    let choices = if network.networks.len() > 1 { network.networks.clone() } else { vec![] };
    let app = cx.entity();
    let focus = view.network_menu.clone();
    Popover::new("network-popover")
        .appearance(false) // the list is a surface like the others
        .track_focus(&focus)
        .trigger_style(StyleRefinement::default().flex().min_w_0())
        .trigger(trigger)
        .content(move |_, _, cx| {
            let entries: Vec<_> = choices
                .iter()
                .map(|choice| {
                    let command = Command::ChooseNetwork { id: choice.id };
                    choice_entry(choice, cx).on_click(chosen(&app, cx, move |view, _, _| {
                        view.send(command.clone());
                    }))
                })
                .collect();
            let leave = entry("leave-network", "Leave network").on_click(chosen(
                &app,
                cx,
                move |view, window, cx| view.ask(NetworkDialog::Leave(id), window, cx),
            ));
            let line = div()
                .h(px(theme::HAIRLINE))
                .my(px(theme::SPACE_XS))
                .bg(cx.theme().border);
            surface(cx)
                .debug_selector(|| "network-list".into())
                .v_flex()
                .min_w(px(theme::MENU_MIN_WIDTH))
                .max_w(px(theme::MENU_MAX_WIDTH))
                .p(px(theme::SPACE_XS))
                .rounded(cx.theme().radius)
                .when(!entries.is_empty(), |list| list.children(entries).child(line))
                .child(leave)
                .focus_trap("network-list", &focus)
        })
        .into_any_element()
}

/// Closes the menu, then does what was chosen in it.
fn chosen(
    app: &gpui::Entity<AppView>,
    cx: &mut Context<PopoverState>,
    act: impl Fn(&mut AppView, &mut Window, &mut Context<AppView>) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let (app, menu) = (app.clone(), cx.entity());
    move |_, window, cx| {
        menu.update(cx, |menu, cx| menu.dismiss(window, cx));
        app.update(cx, |view, cx| {
            act(view, window, cx);
            cx.notify();
        });
    }
}

fn entry(id: impl Into<gpui::SharedString>, text: impl Into<gpui::SharedString>) -> Button {
    let (id, text) = (id.into(), text.into());
    Button::new(id.clone())
        .ghost()
        .debug_selector(|| id.to_string())
        .accessibility_label(text.clone())
        .h(px(theme::NAV_ITEM_HEIGHT))
        .px(px(theme::SPACE_SM))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::TEXT_BODY))
                .child(text),
        )
}

fn choice_entry(choice: &Choice, cx: &App) -> Button {
    entry(format!("network-{}", choice.id), choice.name.clone())
        .toggled(choice.is_chosen)
        // Every name leaves the room of the mark, so that they are cut in the same place.
        .child(
            div()
                .flex_none()
                .size(px(theme::ICON))
                .when(choice.is_chosen, |room| room.child(menu_icon(IconName::Check, cx))),
        )
}

/// `button`, or while the networks are locked the same one disabled, with the reason as tooltip.
fn lockable(button: Button, locked: Option<&'static str>) -> AnyElement {
    let Some(reason) = locked else { return button.into_any_element() };
    // Around it, because the button's own tooltip has text smaller than 12 px.
    let around = div().id("locked").flex().min_w_0();
    with_tooltip(around, reason).child(button.disabled(true)).into_any_element()
}

/// The buttons in the title row.
pub fn actions(view: &AppView, cx: &mut Context<AppView>) -> Option<AnyElement> {
    let NetworkPage::Joined(network) = page(&view.snapshot) else { return None };
    let join = asks(button("join", "Join"), NetworkDialog::Join, view, cx);
    let create = asks(button("create", "Create"), NetworkDialog::Create, view, cx);
    let invite = button("invite", "Invite").primary();
    let actions = h_flex()
        .gap(px(theme::SPACE_SM))
        .child(div().id("join-place").child(lockable(join, network.locked)))
        .child(div().id("create-place").child(lockable(create, network.locked)))
        .child(asks(invite, NetworkDialog::Invite(network.id), view, cx));
    Some(actions.into_any_element())
}

fn asks(
    button: Button,
    dialog: NetworkDialog,
    view: &AppView,
    cx: &mut Context<AppView>,
) -> Button {
    button.track_focus(view.openers.of(dialog)).on_click(
        cx.listener(move |view, _, window, cx| view.ask(dialog, window, cx)),
    )
}

pub fn content(view: &AppView, window: &Window, cx: &mut Context<AppView>) -> AnyElement {
    let content = v_flex().w_full().gap(px(theme::SPACE_MD));
    match page(&view.snapshot) {
        NetworkPage::Alone => {
            content.child(machine::tiles(view, cx)).child(share_card(view, cx))
        }
        NetworkPage::Joined(network) => content
            .child(tiles(network.tiles, cx))
            .child(table(&network.rows, network.sharing, window, cx))
            .children(network.hint.map(|hint| hint_line(hint, cx))),
    }
    .into_any_element()
}

fn share_card(view: &AppView, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let create = button("create", "Create network").primary();
    surface(cx)
        .debug_selector(|| "share-card".into())
        .v_flex()
        .p(px(theme::SPACE_LG))
        .gap(px(theme::SPACE_XS))
        .child(div().font_medium().child(gpui::text!("Share models with friends")))
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(gpui::text!("Create a network and send its code, or join one.")),
        )
        .child(
            h_flex()
                .mt(px(theme::SPACE_SM))
                .gap(px(theme::SPACE_SM))
                .child(asks(create, NetworkDialog::Create, view, cx))
                .child(asks(button("join", "Join network"), NetworkDialog::Join, view, cx)),
        )
}

fn tiles(tiles: [Tile; 3], cx: &App) -> impl IntoElement + use<> {
    let ids = ["online-value", "served-value", "requests-value"];
    let tiles = ids.into_iter().zip(tiles).map(|(id, tile)| {
        stat_tile(tile.label, None, stat_value(id, tile.value), cx)
            .h(px(theme::TILE_HEIGHT))
            .flex_basis(px(theme::TILE_WIDTH_NARROW))
    });
    h_flex().flex_wrap().gap(px(theme::SPACE_MD)).children(tiles)
}

/// Which columns there is room for beside those that are always there.
#[derive(Clone, Copy)]
struct Room {
    queue: bool,
    speed: bool,
}

/// This machine's row with what belongs to it, then those of the others.
fn table(
    rows: &[Row],
    sharing: bool,
    window: &Window,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    let width = window_width(window);
    let room = Room {
        queue: width >= px(theme::QUEUE_MIN_WINDOW_WIDTH),
        speed: width >= px(theme::MACHINE_SPEED_MIN_WINDOW_WIDTH),
    };
    let header = Cells {
        name: section_label("head-name", "Name", cx),
        model: section_label("head-model", "Model", cx),
        state: section_label("head-state", "State", cx),
        queue: section_label("head-queue", "Queue", cx),
        speed: section_label("head-speed", "Speed", cx),
        link: section_label("head-link", "Link", cx),
        dot: None,
    };
    let mut rows = rows.iter().map(|shown| {
        row(shown, room, cx).border_t_1().border_color(cx.theme().border)
    });
    let yours = rows.next();
    let others: Vec<_> = rows.collect();
    surface(cx)
        .debug_selector(|| "machines-table".into())
        .v_flex()
        .w_full()
        .child(header.in_line(room).h(px(theme::TABLE_HEADER_HEIGHT)))
        .children(yours)
        .child(sharing_line(sharing, cx))
        .children(others)
}

fn row(shown: &Row, room: Room, cx: &App) -> Stateful<Div> {
    let id = &shown.id;
    let muted = cx.theme().muted_foreground;
    let state = cell("state", shown, &shown.state).text_color(tone_color(shown.state_tone, cx));
    let cells = Cells {
        name: name(shown),
        model: models(shown, cx),
        state: match shown.state_tooltip {
            Some(why) => with_tooltip(state, why),
            None => state,
        },
        queue: figure("queue", shown, &shown.queue, cx),
        speed: figure("speed", shown, &shown.speed, cx),
        link: cell("link", shown, &shown.link).text_color(muted),
        dot: Some(status_dot(shown.dot, cx)),
    };
    // Known by the machine, so that a tooltip stays with it when the rows change places.
    cells
        .in_line(room)
        .id(format!("machine-{id}"))
        .debug_selector(|| format!("machine-{id}"))
        .h(px(theme::TABLE_ROW_HEIGHT))
}

fn name(shown: &Row) -> Stateful<Div> {
    let id = &shown.id;
    let mark = shown.mark.as_deref();
    machine_name(format!("name-{id}"), format!("mark-{id}"), &shown.name, mark, None).font_medium()
}

/// The first model and how many more there are, which is never cut.
fn models(shown: &Row, cx: &App) -> Stateful<Div> {
    let Some(all) = &shown.model_tooltip else {
        return cell("model", shown, &shown.model).text_color(cx.theme().muted_foreground);
    };
    let id = format!("model-{}", shown.id);
    let first = match &shown.more {
        Some(more) => {
            cut_before(id, format!("more-{}", shown.id), &shown.model, &format!(" {more}"))
        }
        None => cut(id, shown.model.clone()),
    };
    with_tooltip(first, all.clone())
}

/// A number, in digits of one width. A dash is the same as in the other columns.
fn figure(column: &'static str, row: &Row, text: &str, cx: &App) -> Stateful<Div> {
    let cell = cell(column, row, text).text_color(cx.theme().muted_foreground);
    if text == present::DASH {
        cell
    } else {
        cell.font_family(cx.theme().mono_font_family.clone())
    }
}

fn cell(column: &'static str, row: &Row, text: &str) -> Stateful<Div> {
    crate::ui::widgets::cell(format!("{column}-{}", row.id), text.to_string())
}

/// One line of the table, cell by cell.
struct Cells {
    name: Stateful<Div>,
    model: Stateful<Div>,
    state: Stateful<Div>,
    queue: Stateful<Div>,
    speed: Stateful<Div>,
    link: Stateful<Div>,
    /// Before the name.
    dot: Option<Div>,
}

impl Cells {
    /// Places the cells. The header and the rows both go through here, so that they line up.
    /// Name and model have what the others leave.
    fn in_line(self, room: Room) -> Div {
        let fixed = |cell: Stateful<Div>, width| cell.flex_none().w(px(width));
        let shared = |cell: Div, width| {
            cell.flex_basis(px(width)).flex_grow(width).flex_shrink(1.0).min_w_0()
        };
        let name = h_flex().gap(px(theme::SPACE_SM)).children(self.dot).child(self.name);
        h_flex()
            .flex_none()
            .px(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_MD))
            .child(shared(name, theme::MACHINE_NAME_WIDTH))
            .child(shared(div().child(self.model), theme::MACHINE_MODEL_WIDTH))
            .child(fixed(self.state, theme::STATE_WIDTH))
            .children(room.queue.then(|| fixed(self.queue, theme::QUEUE_WIDTH)))
            .children(room.speed.then(|| fixed(self.speed, theme::MACHINE_SPEED_WIDTH)))
            .child(fixed(self.link, theme::LINK_WIDTH))
    }
}

fn sharing_line(sharing: bool, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    const LABEL: &str = "Answer for my networks";
    let switch = Switch::new("sharing")
        .checked(sharing)
        .accessibility_label(LABEL)
        // The accent is for the page's one main button.
        .color(cx.theme().foreground)
        .on_change(cx.listener(|view, on: &bool, _, _| view.send(Command::SetSharing(*on))));
    // It belongs to this machine's row, so it is level with the name there.
    h_flex()
        .pl(px(theme::SPACE_LG + theme::STATUS_DOT + theme::SPACE_SM))
        .pr(px(theme::SPACE_LG))
        .pb(px(theme::SPACE_MD))
        .justify_between()
        .child(div().text_size(px(theme::TEXT_SECONDARY)).child(LABEL))
        .child(div().flex_none().debug_selector(|| "sharing".into()).child(switch))
}

/// What is going on with the network, under its table.
fn hint_line(hint: Hint, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    h_flex()
        .min_h(px(theme::CONTROL_HEIGHT))
        .px(px(theme::SPACE_LG + theme::HAIRLINE)) // level with the text of the table
        .gap(px(theme::SPACE_SM))
        .children(hint.dot.map(|kind| status_dot(kind, cx)))
        // It wraps, because what to do about it is at its end.
        .child(
            label("network-hint", hint.text)
                .flex_1()
                .min_w_0()
                .text_color(tone_color(hint.tone, cx)),
        )
        .when(hint.can_retry, |line| {
            line.child(sends(button("retry-network", "Retry"), Command::RetryNetwork, cx))
        })
}
