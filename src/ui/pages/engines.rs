//! "Engines": those that the user uses, with their models, and those that were found.

pub mod add;

use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, AvailableSpace, Bounds, ClickEvent, Context, Div, Entity,
    FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Pixels, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, point,
    prelude::FluentBuilder, px, size,
};
use gpui_component::{
    ActiveTheme, Disableable, StyledExt,
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};

use self::add::AddDialog;
use crate::core::state::{Command, EngineEntry, EngineRunning, Snapshot};
use crate::engines::EngineId;
use crate::network::invitation::Hidden;
use crate::ui::app::AppView;
use crate::ui::present::engines::{
    Engine, Found, KEY_REFUSED, LOOKING, Model, NONE_FOUND, Refusal, WHAT_NETWORKS_CAN, page,
    refusal,
};
use crate::ui::theme;
use crate::ui::widgets::{
    button, cell, field_note, input, label, section_label, status_dot, surface, tone_color,
    truncated, with_tooltip,
};

/// The search for engines takes as long as the slowest place that is asked.
const FOUND_WITHIN: Duration = Duration::from_secs(3);

/// What the page has beside the snapshot. Not `Debug`: a key may have been typed into it.
pub struct EnginesState {
    /// Over the page while there is one.
    pub adding: Option<AddDialog>,
    /// Of the button that opens it.
    opener: FocusHandle,
    /// For each engine that asks for one, or has while it is in the list.
    keys: HashMap<EngineId, KeyField>,
    /// What an error of the core is about, if it is about something on the page.
    asked: Option<Asked>,
    /// Whether the core was told that the page is on the screen.
    is_shown: bool,
    /// The first search may still find something.
    is_looking: bool,
}

struct KeyField {
    input: Entity<InputState>,
    /// How many keys its engine had refused when this was last typed into. Only of one after that
    /// it is said that it was not accepted.
    known_refusals: u32,
    _events: Subscription,
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    Use,
    Key(EngineId),
}

impl EnginesState {
    pub fn new(snapshot: &Snapshot, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let mut state = Self {
            adding: None,
            opener: cx.focus_handle(),
            keys: HashMap::new(),
            asked: None,
            is_shown: false,
            is_looking: true,
        };
        state.update(snapshot, window, cx);
        state
    }

    /// Has a field for each engine that asks for a key. What is typed into it stays while the
    /// engine is in the list, also if it is away for a moment.
    pub fn update(
        &mut self,
        snapshot: &Snapshot,
        window: &mut Window,
        cx: &mut Context<AppView>,
    ) {
        let engines = &snapshot.engines;
        let needs_key =
            |id: EngineId| engines.iter().any(|one| one.id == id && refused(one).is_some());
        for (id, field) in &self.keys {
            if !needs_key(*id) && field.input.focus_handle(cx).is_focused(window) {
                self.opener.focus(window, cx); // the field goes
            }
        }
        self.keys.retain(|id, _| engines.iter().any(|engine| engine.id == *id));
        for engine in engines.iter().filter(|engine| refused(engine).is_some()) {
            let new = || KeyField::new(engine.id, 0, window, cx);
            self.keys.entry(engine.id).or_insert_with(new);
        }
    }
}

/// How many keys an engine has refused, if it needs one.
fn refused(engine: &EngineEntry) -> Option<u32> {
    match engine.running {
        EngineRunning::NeedsKey { refused_keys } => Some(refused_keys),
        EngineRunning::Running | EngineRunning::NotRunning => None,
    }
}

impl KeyField {
    fn new(
        engine: EngineId,
        known_refusals: u32,
        window: &mut Window,
        cx: &mut Context<AppView>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let events = cx.subscribe_in(&input, window, move |view, _, event, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => save_key(view, engine, window, cx),
                InputEvent::Change => {
                    // What is wrong is about the text of before the edit.
                    if error_of(view, Asked::Key(engine)).is_some() {
                        forget_error(view);
                    }
                    let known_refusals = refusals_by(view, engine);
                    if let Some(field) = view.engines.keys.get_mut(&engine) {
                        field.known_refusals = known_refusals;
                    }
                    cx.notify();
                }
                InputEvent::Focus | InputEvent::Blur => {}
            }
        });
        Self { input, known_refusals, _events: events }
    }
}

fn refusals_by(view: &AppView, id: EngineId) -> u32 {
    let engine = view.snapshot.engines.iter().find(|engine| engine.id == id);
    engine.and_then(refused).unwrap_or_default()
}

/// Tells the core when the page comes on the screen and when it goes.
pub fn set_shown(view: &mut AppView, is_shown: bool, cx: &mut Context<AppView>) {
    if view.engines.is_shown == is_shown {
        return;
    }
    view.engines.is_shown = is_shown;
    view.send(Command::ShowEngines(is_shown));
    if !is_shown {
        forget_error(view);
    } else if view.engines.is_looking {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(FOUND_WITHIN).await;
            // Fails only if the window has closed meanwhile.
            let _ = view.update(cx, |view, cx| {
                view.engines.is_looking = false;
                cx.notify();
            });
        })
        .detach();
    }
}

fn error_of(view: &AppView, asked: Asked) -> Option<Refusal> {
    view.snapshot.engine_error.filter(|_| view.engines.asked == Some(asked)).map(refusal)
}

/// Has the core forget what is wrong with what was asked on the page.
fn forget_error(view: &mut AppView) {
    if view.engines.asked.take().is_some() && view.snapshot.engine_error.is_some() {
        view.send(Command::ClearEngineError);
    }
}

fn save_key(view: &mut AppView, id: EngineId, window: &mut Window, cx: &mut Context<AppView>) {
    let Some(field) = view.engines.keys.get(&id) else { return };
    let key = field.input.read(cx).value();
    if key.trim().is_empty() {
        return; // the engine wants one
    }
    view.engines.asked = Some(Asked::Key(id));
    view.send(Command::SetEngineKey { id, key: Hidden::new(key) });
    // Another field, because one that is emptied can bring the key back by *Undo*.
    let field = KeyField::new(id, refusals_by(view, id), window, cx);
    field.input.update(cx, |input, cx| input.focus(window, cx));
    view.engines.keys.insert(id, field);
    cx.notify();
}

pub fn actions(view: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    button("add-engine", "Add by address")
        .track_focus(&view.engines.opener)
        .on_click(cx.listener(|view, _, window, cx| {
            add::open(view, window, cx);
            cx.notify();
        }))
        .into_any_element()
}

pub fn content(view: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    let shown = page(&view.snapshot);
    let content = v_flex().w_full().gap(px(theme::SPACE_MD));
    if shown.engines.is_empty() && shown.found.is_empty() {
        let text = if view.engines.is_looking { LOOKING } else { NONE_FOUND };
        return content.child(empty(text, cx)).into_any_element();
    }
    content
        .when(!shown.engines.is_empty(), |content| {
            content.child(used(&shown.engines, view, cx)).child(
                label("what-networks-can", WHAT_NETWORKS_CAN)
                    .px(px(theme::SPACE_LG + theme::HAIRLINE)) // level with the text above
                    .text_size(px(theme::TEXT_SECONDARY))
                    .text_color(cx.theme().muted_foreground),
            )
        })
        .when(!shown.found.is_empty(), |content| content.child(found(&shown.found, view, cx)))
        .into_any_element()
}

fn empty(text: &'static str, cx: &App) -> impl IntoElement + use<> {
    surface(cx)
        .v_flex()
        .w_full()
        .items_center()
        .px(px(theme::CONTENT_PADDING))
        .py(px(theme::EMPTY_PADDING_Y))
        .child(
            label("engines-empty", text)
                .max_w(px(theme::EMPTY_TEXT_WIDTH))
                .text_center()
                .text_color(cx.theme().muted_foreground),
        )
}

fn used(engines: &[Engine], view: &AppView, cx: &mut Context<AppView>) -> Div {
    let entries: Vec<_> = engines
        .iter()
        .enumerate()
        .map(|(place, engine)| {
            entry(engine, view, cx).when(place > 0, |entry| {
                entry.border_t_1().border_color(cx.theme().border)
            })
        })
        .collect();
    surface(cx).debug_selector(|| "engines".into()).v_flex().w_full().children(entries)
}

/// An engine with what belongs to it.
fn entry(engine: &Engine, view: &AppView, cx: &mut Context<AppView>) -> Div {
    let id = engine.id.0;
    let remove = button(format!("remove-{id}"), "Remove")
        .accessibility_label(engine.remove.clone());
    let remove = goes(remove, None, Command::RemoveEngine { id: engine.id }, cx);
    let head = Line {
        dot: Some(status_dot(engine.dot, cx)),
        name: truncated(format!("name-{id}"), engine.name.clone()),
        address: truncated(format!("address-{id}"), engine.address.clone()),
        state: cell(format!("state-{id}"), engine.state)
            .text_color(tone_color(engine.state_tone, cx)),
        action: remove,
    };
    let head = head.render(cx);
    let key = view.engines.keys.get(&engine.id).filter(|_| engine.needs_key.is_some());
    let key = key.map(|field| key_line(engine, field, view, cx));
    let models = (!engine.models.is_empty()).then(|| models(id, engine.models.clone()));
    let nothing = engine.without_models.map(|text| {
        under_name().h(px(theme::MODEL_ROW_HEIGHT)).child(
            cell(format!("no-model-{id}"), text).text_color(cx.theme().muted_foreground),
        )
    });
    let has_models = !engine.models.is_empty() || nothing.is_some();
    v_flex()
        .debug_selector(|| format!("engine-{id}"))
        .w_full()
        .child(head)
        .children(key)
        .children(models)
        .children(nothing)
        .when(has_models, |entry| entry.pb(px(theme::SPACE_SM)))
}

/// A line that belongs to an engine, level with its name.
fn under_name() -> Div {
    h_flex()
        .flex_none()
        .pl(px(theme::SPACE_LG + theme::STATUS_DOT + theme::SPACE_SM))
        .pr(px(theme::SPACE_LG))
        .gap(px(theme::SPACE_MD))
}

/// Makes only the lines that are on the screen: an engine can have a thousand models, and this runs
/// for every frame. The library's lists leave lines out only of what they scroll themselves, and
/// here the page scrolls.
fn models(engine: u32, models: Vec<Model>) -> impl IntoElement {
    let line_height = px(theme::MODEL_ROW_HEIGHT);
    let height = line_height * models.len() as f32;
    let place = move |all: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
        let seen = window.content_mask().bounds;
        // Before the first line there is none: below 0 this gives 0.
        let first = ((seen.top() - all.top()) / line_height).floor() as usize;
        let end = ((seen.bottom() - all.top()) / line_height).ceil() as usize;
        let space = size(all.size.width, line_height).map(AvailableSpace::Definite);
        let lines = models.iter().enumerate().take(end).skip(first).map(|(ix, one)| {
            let line = model(format!("model-{engine}-{ix}"), one, cx).w_full();
            let mut line = line.into_any_element();
            let origin = all.origin + point(px(0.0), line_height * ix as f32);
            line.prepaint_as_root(origin, space, window, cx);
            line
        });
        lines.collect::<Vec<_>>()
    };
    let paint = |_, lines: Vec<AnyElement>, window: &mut Window, cx: &mut App| {
        for mut line in lines {
            line.paint(window, cx);
        }
    };
    canvas(place, paint).flex_none().w_full().h(height)
}

fn model(id: String, model: &Model, cx: &App) -> Div {
    let state = cell(format!("{id}-state"), model.state)
        .flex_none()
        .w(px(theme::ENGINE_STATE_WIDTH + theme::SPACE_MD + theme::ENGINE_ACTION_WIDTH))
        .text_color(tone_color(model.state_tone, cx));
    let state = match model.state_tooltip {
        Some(why) => with_tooltip(state.aria_description(why), why),
        None => state,
    };
    under_name()
        .h(px(theme::MODEL_ROW_HEIGHT))
        .child(truncated(id, model.name.clone()).flex_1())
        .child(state)
}

/// Where the key goes that the engine asks for.
fn key_line(
    engine: &Engine,
    field: &KeyField,
    view: &AppView,
    cx: &mut Context<AppView>,
) -> Div {
    let id = engine.id;
    let is_blank = field.input.read(cx).value().trim().is_empty();
    let save = button(format!("save-key-{}", id.0), "Save")
        .accessibility_label(engine.save_key.clone())
        .h(px(theme::FIELD_HEIGHT))
        .disabled(is_blank)
        .on_click(cx.listener(move |view, _, window, cx| save_key(view, id, window, cx)));
    let name = format!("key-{}", id.0);
    let line = h_flex()
        .gap(px(theme::SPACE_SM))
        .child(
            div()
                .flex_none()
                .text_size(px(theme::TEXT_SECONDARY))
                .text_color(cx.theme().muted_foreground)
                .child("Key"),
        )
        .child(
            input(name.clone(), engine.key.clone(), &field.input, false, cx)
                .max_w(px(theme::KEY_WIDTH)),
        )
        .child(save);
    let error = error_of(view, Asked::Key(id)).and_then(|refusal| refusal.key);
    let is_refused = engine.needs_key.is_some_and(|refused| refused > field.known_refusals);
    let error = error.or_else(|| is_refused.then(|| KEY_REFUSED.into()));
    let error = error.map(|error| field_note(name, error, cx));
    under_name().pb(px(theme::SPACE_MD)).child(
        v_flex().w_full().gap(px(theme::SPACE_XS)).child(line).children(error),
    )
}

/// Those that can be used, under their heading.
fn found(engines: &[Found], view: &AppView, cx: &mut Context<AppView>) -> Div {
    let muted = cx.theme().muted_foreground;
    let lines: Vec<_> = engines
        .iter()
        .enumerate()
        .map(|(place, engine)| {
            let at = &engine.address;
            let line = Line {
                dot: None,
                name: truncated(format!("found-{at}"), engine.name.clone()),
                address: truncated(format!("found-address-{at}"), at.clone()),
                state: cell(format!("found-models-{at}"), engine.models.clone()).text_color(muted),
                action: use_button(engine, cx),
            };
            line.render(cx).when(place > 0, |line| {
                line.border_t_1().border_color(cx.theme().border)
            })
        })
        .collect();
    let error = error_of(view, Asked::Use).and_then(|refusal| refusal.address.or(refusal.form));
    let error = error.map(|error| field_note("found", error, cx));
    v_flex()
        .w_full()
        .pt(px(theme::SPACE_SM))
        .gap(px(theme::SPACE_SM))
        .child(section_label("found-heading", "Found on this computer", cx))
        .child(surface(cx).debug_selector(|| "found".into()).v_flex().w_full().children(lines))
        .children(error)
}

fn use_button(engine: &Found, cx: &mut Context<AppView>) -> Button {
    let address = engine.address.clone();
    let button =
        button(format!("use-{address}"), "Use").accessibility_label(engine.use_it.clone());
    goes(button, Some(Asked::Use), Command::UseEngine { address }, cx)
}

/// Makes the button of a line send `command`, after which the line goes: so the focus goes on to
/// what is always there. The second click of a double click does nothing: by then another engine
/// can be in its place.
fn goes(
    button: Button,
    asked: Option<Asked>,
    command: Command,
    cx: &mut Context<AppView>,
) -> Button {
    button.on_click(cx.listener(move |view, click: &ClickEvent, window, cx| {
        if click.click_count() < 2 {
            view.engines.asked = asked.or(view.engines.asked);
            view.send(command.clone());
            view.engines.opener.focus(window, cx);
        }
    }))
}

/// The first line of an engine, cell by cell.
struct Line {
    /// Before the name.
    dot: Option<Div>,
    name: Stateful<Div>,
    address: Stateful<Div>,
    state: Stateful<Div>,
    action: Button,
}

impl Line {
    /// Places the cells. Engines in use and those that were found both go through here, so that
    /// they line up. Name and address have what the others leave.
    fn render(self, cx: &App) -> Div {
        let shared = |cell: Div, width| {
            cell.flex_basis(px(width)).flex_grow(width).flex_shrink(1.0).min_w_0()
        };
        let name = h_flex()
            .gap(px(theme::SPACE_SM))
            .children(self.dot)
            .child(self.name.font_medium());
        let address = self
            .address
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(theme::TEXT_SECONDARY))
            .text_color(cx.theme().muted_foreground);
        h_flex()
            .flex_none()
            .h(px(theme::ROW_HEIGHT))
            .px(px(theme::SPACE_LG))
            .gap(px(theme::SPACE_MD))
            .child(shared(name, theme::ENGINE_NAME_WIDTH))
            .child(shared(div().child(address), theme::ADDRESS_WIDTH))
            .child(self.state.flex_none().w(px(theme::ENGINE_STATE_WIDTH)))
            .child(self.action.flex_none().w(px(theme::ENGINE_ACTION_WIDTH)))
    }
}
