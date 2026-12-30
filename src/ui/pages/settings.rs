//! "Settings": the form for the saved settings.

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, InteractiveElement,
    IntoElement, ParentElement, StatefulInteractiveElement, Styled, Subscription, Window,
    accesskit::Role, div, px, relative,
};
use gpui_component::{
    ActiveTheme, Disableable,
    button::ButtonVariants,
    h_flex,
    input::{InputEvent, InputState},
    switch::Switch,
    v_flex,
};

use crate::core::state::{Command, Settings, SettingsField, Snapshot};
use crate::ui::app::AppView;
use crate::ui::present::{self, SettingsText};
use crate::ui::shell::bring_into_view;
use crate::ui::theme;
use crate::ui::widgets::{Field, button, field_hint, label, section_label, sends};

/// The text being edited. Lives as long as the window, so edits survive a page switch.
pub struct SettingsForm {
    name: Entity<InputState>,
    port: Entity<InputState>,
    port_mapping: bool,
    look_for_updates: bool,
    /// The saved settings as last seen.
    saved: Settings,
    /// What each field was last filled with, or said when it was last sent.
    settled: SettingsText,
    /// As last seen.
    rejected_saves: u32,
    /// The field that the last save was rejected for, until it was brought into view.
    to_reveal: Option<SettingsField>,
    _events: [Subscription; 2],
}

impl SettingsForm {
    pub fn new(snapshot: &Snapshot, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let [name, port] = std::array::from_fn(|_| cx.new(|cx| InputState::new(window, cx)));
        let fields = [(&name, SettingsField::DisplayName), (&port, SettingsField::Port)];
        let events = fields.map(|(input, field)| {
            cx.subscribe_in(input, window, move |view, _, event, _, cx| match event {
                InputEvent::PressEnter { .. } => save(view, cx),
                InputEvent::Change => edited(view, field),
                InputEvent::Focus | InputEvent::Blur => {}
            })
        });
        let saved = snapshot.settings.clone();
        let settled = SettingsText::default(); // the fields are still empty
        let SettingsText { port_mapping, look_for_updates, .. } = settled;
        let mut form = Self {
            name,
            port,
            port_mapping,
            look_for_updates,
            saved,
            settled,
            rejected_saves: snapshot.rejected_saves,
            to_reveal: None,
            _events: events,
        };
        form.fill(window, cx);
        form
    }

    /// Follows the core. The fields change only when the saved settings did.
    pub fn update(&mut self, snapshot: &Snapshot, window: &mut Window, cx: &mut App) {
        let rejected = snapshot.settings_error.as_ref().map(|error| error.field);
        if rejected.is_none() || snapshot.rejected_saves != self.rejected_saves {
            self.to_reveal = rejected;
        }
        self.rejected_saves = snapshot.rejected_saves;
        if self.saved != snapshot.settings {
            self.saved = snapshot.settings.clone();
            self.fill(window, cx);
        }
    }

    /// Shows the saved settings, except in a field that was edited since it was filled or
    /// sent: what is typed before the core has answered is kept.
    fn fill(&mut self, window: &mut Window, cx: &mut App) {
        let SettingsText { name, port, port_mapping, look_for_updates } =
            SettingsText::of(&self.saved);
        let settled = &mut self.settled;
        for (shown, settled, saved) in [
            (&mut self.port_mapping, &mut settled.port_mapping, port_mapping),
            (&mut self.look_for_updates, &mut settled.look_for_updates, look_for_updates),
        ] {
            if *shown == *settled {
                (*shown, *settled) = (saved, saved);
            }
        }
        for (input, settled, text) in
            [(&self.name, &mut settled.name, name), (&self.port, &mut settled.port, port)]
        {
            let shown = input.read(cx).value();
            if shown != settled.as_str() {
                continue;
            }
            if shown != text.as_str() {
                // Only then, because it moves the caret.
                input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
            }
            *settled = text;
        }
    }

    fn text(&self, cx: &App) -> SettingsText {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        SettingsText {
            name: text(&self.name),
            port: text(&self.port),
            port_mapping: self.port_mapping,
            look_for_updates: self.look_for_updates,
        }
    }
}

/// The core answers with a snapshot only if something changed, so nothing waits for one.
fn save(view: &mut AppView, cx: &App) {
    let text = view.settings_form.text(cx);
    view.send(Command::SaveSettings(text.to_settings()));
    view.settings_form.settled = text;
}

/// An error is about the text the field had before the edit.
fn edited(view: &AppView, field: SettingsField) {
    if view.snapshot.settings_error.as_ref().is_some_and(|error| error.field == field) {
        view.send(Command::ClearSettingsError);
    }
}

pub fn content(view: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    let form = &view.settings_form;
    let known = view.snapshot.update.map(|update| present::update::settings(&update));
    let fields = [
        (SettingsField::DisplayName, &form.name, "display-name", "Display name"),
        (SettingsField::Port, &form.port, "port", "Endpoint port"),
    ]
    .map(|(which, input, id, label)| {
        let note = present::field_note(&view.snapshot, which);
        let row = Field { id, label, note, hint: None, is_disabled: false }.render(input, cx);
        if form.to_reveal == Some(which) { reveal(row, cx) } else { row }
    });
    v_flex()
        .w_full()
        .max_w(px(theme::FORM_WIDTH))
        .gap(px(theme::SPACE_MD)) // so that all of it fits the window as it opens
        .children(fields)
        .child(
            SwitchField {
                id: "port-mapping",
                label: "Ask the router to open a port",
                hint: present::PORT_MAPPING_HINT,
                of: |form| &mut form.port_mapping,
            }
            .render(form.port_mapping, cx),
        )
        .children(view.snapshot.update.is_some().then(|| {
            SwitchField {
                id: "look-for-updates",
                label: "Look for new versions",
                hint: present::update::LOOK_FOR_UPDATES_HINT,
                of: |form| &mut form.look_for_updates,
            }
            .render(form.look_for_updates, cx)
        }))
        .child(
            h_flex().child(
                button("save", "Save")
                    .primary()
                    .h(px(theme::FIELD_HEIGHT))
                    .on_click(cx.listener(|view, _, _, cx| save(view, cx))),
            ),
        )
        .children(known.map(|known| settings_update(&known, cx)))
        .child(settings_folder(view, cx))
        .into_any_element()
}

/// Below the rest: where the settings are kept, and how to open the folder.
fn settings_folder(view: &AppView, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let folder = &view.snapshot.settings_folder;
    let path = present::PathText::new("", &folder.path, "");
    let text_style = |element: gpui::Stateful<Div>, cx: &Context<AppView>| {
        element
            .w_full()
            .min_w_0()
            .text_size(px(theme::TEXT_SECONDARY))
            .line_height(relative(1.35))
            .text_color(cx.theme().muted_foreground)
    };
    v_flex()
        .debug_selector(|| "settings-folder".into())
        .w_full()
        .min_w_0()
        .gap(px(theme::SPACE_XS))
        .child(section_label("settings-folder-title", "Settings folder", cx))
        .child(
            div()
                .id("settings-folder-path")
                .debug_selector(|| "settings-folder-path".into())
                .role(Role::Label)
                .aria_label(path.plain)
                .w_full()
                .min_w_0()
                .text_size(px(theme::TEXT_SECONDARY))
                .line_height(relative(1.35))
                .child(path.shown),
        )
        .child(
            text_style(label("settings-folder-warning", present::SETTINGS_FOLDER_WARNING), cx)
                .text_color(cx.theme().warning),
        )
        .children(folder.fallback.as_ref().map(|reason| {
            text_style(
                label("settings-folder-fallback", present::settings_fallback(reason)),
                cx,
            )
        }))
        .child(
            h_flex().child(
                button("open-folder", "Open folder").on_click(cx.listener(
                    |view, click: &ClickEvent, _, cx| {
                        if click.click_count() < 2 {
                            cx.open_with_system(&view.snapshot.settings_folder.path);
                        }
                    },
                )),
            ),
        )
}

/// Below *Save*: what is known of a newer version, and what can be done about it.
fn settings_update(
    known: &present::update::SettingsUpdate,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    v_flex()
        .gap(px(theme::SPACE_SM))
        .child(
            label("update-known", known.text.clone())
                .text_size(px(theme::TEXT_SECONDARY))
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            h_flex()
                .gap(px(theme::SPACE_SM))
                .child(sends(
                    button("check-now", "Check now").disabled(!known.can_check),
                    Command::CheckForUpdate,
                    cx,
                ))
                .children(known.can_update.then(|| {
                    sends(button("settings-update", "Update"), Command::InstallUpdate, cx)
                })),
        )
}

/// Brings `row` into view, once: where it is, with the note in it, is known only when it is laid
/// out.
fn reveal(row: Div, cx: &Context<AppView>) -> Div {
    let view = cx.entity();
    row.on_children_prepainted(move |parts, window, cx| {
        let Some(row) = parts.into_iter().reduce(|row, part| row.union(&part)) else { return };
        let view = view.clone();
        // After this frame, which is drawn as the page was.
        window.defer(cx, move |_, cx| {
            view.update(cx, |view, cx| {
                if view.settings_form.to_reveal.take().is_some() {
                    bring_into_view(&view.scroll, row);
                    cx.notify();
                }
            });
        });
    })
}

/// A setting that is on or off, with a text that says more about it.
struct SwitchField {
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    /// Where the form has it.
    of: fn(&mut SettingsForm) -> &mut bool,
}

impl SwitchField {
    /// A change does nothing before it is saved with the rest.
    fn render(self, is_on: bool, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
        let Self { id, label: text, hint, of } = self;
        let switch = Switch::new(id)
            .checked(is_on)
            .accessibility_label(text)
            // The accent is for the page's one main button.
            .color(cx.theme().foreground)
            .on_change(cx.listener(move |view, on: &bool, _, cx| {
                *of(&mut view.settings_form) = *on;
                cx.notify();
            }));
        let line = h_flex()
            .justify_between()
            .child(
                div()
                    .debug_selector(|| format!("{id}-label"))
                    .text_size(px(theme::TEXT_SECONDARY))
                    .child(text),
            )
            .child(div().flex_none().debug_selector(|| id.into()).child(switch));
        v_flex().w_full().gap(px(theme::SPACE_XS)).child(line).child(field_hint(id, hint, cx))
    }
}
