//! The dialog that adds an engine by its address. Nothing of it is kept once it is closed.

use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription,
    Window, px,
};
use gpui_component::{
    ActiveTheme, WindowExt,
    button::ButtonVariants,
    dialog::{Dialog, DialogId},
    input::{InputEvent, InputState},
    v_flex,
};

use crate::core::state::Command;
use crate::engines::EngineId;
use crate::network::invitation::Hidden;
use crate::ui::app::AppView;
use crate::ui::pages::dialog::{self, Parts, buttons, form_error};
use crate::ui::present::engines::{
    ADDRESS_EXAMPLE, KEY_HINT, Refusal, UNENCRYPTED, refusal,
};
use crate::ui::theme;
use crate::ui::widgets::{Field, button, label};

/// The dialog while it is on screen. Not `Debug`: a key may have been typed into it.
pub struct AddDialog {
    id: DialogId,
    address: Entity<InputState>,
    key: Entity<InputState>,
    /// The engines that were in the list when the fields were last sent. `None` if they were not.
    sent: Option<Vec<EngineId>>,
    /// What was wrong with what was sent has been edited since.
    is_edited: bool,
    _edits: [Subscription; 2],
}

/// What an error can be about.
#[derive(Clone, Copy)]
enum Part {
    Address,
    Key,
}

pub fn open(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    if view.has_dialog() {
        return;
    }
    super::forget_error(view);
    view.engines.opener.clone().focus(window, cx); // where the focus goes back to
    let address = cx.new(|cx| InputState::new(window, cx).placeholder(ADDRESS_EXAMPLE));
    let key = cx.new(|cx| InputState::new(window, cx).masked(true));
    let edits = [(&address, Part::Address), (&key, Part::Key)].map(|(input, part)| {
        cx.subscribe(input, move |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                edited(view, part);
                cx.notify();
            }
        })
    });
    let app = cx.entity();
    let id = window.open_dialog(cx, move |dialog, _, cx| layer(dialog, &app, cx));
    address.update(cx, |input, cx| input.focus(window, cx));
    let dialog = AddDialog { id, address, key, sent: None, is_edited: false, _edits: edits };
    view.engines.adding = Some(dialog);
}

/// Takes the dialog off the screen, with all that was typed into it.
fn remove(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    if let Some(dialog) = view.engines.adding.take() {
        window.close_dialog_by_id(dialog.id, cx);
        cx.notify();
    }
}

/// The user takes back what was typed: nothing of it is used after this.
fn close(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    if view.engines.adding.is_some() {
        view.send(Command::CancelAddingEngine);
        remove(view, window, cx);
    }
}

/// Closes the dialog once the engine is in the list.
pub fn follow(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let sent = view.engines.adding.as_ref().and_then(|dialog| dialog.sent.as_ref());
    if sent.is_some_and(|known| view.snapshot.engines.iter().any(|one| !known.contains(&one.id))) {
        remove(view, window, cx);
    }
}

/// Sends what is in the fields, unless an answer is still to come.
fn submit(view: &mut AppView, cx: &mut Context<AppView>) {
    let is_checking = is_checking(view);
    let snapshot = view.snapshot.clone();
    let Some(dialog) = &mut view.engines.adding else { return };
    let is_answered = dialog.is_edited || snapshot.engine_error.is_some();
    if is_checking || dialog.sent.is_some() && !is_answered {
        return;
    }
    dialog.is_edited = false;
    dialog.sent = Some(snapshot.engines.iter().map(|engine| engine.id).collect());
    let [address, key] =
        [&dialog.address, &dialog.key].map(|input| Hidden::new(input.read(cx).value()));
    view.send(Command::AddEngine { address, key });
    cx.notify();
}

/// The core looks up what this dialog has sent. It can still be busy with that of one before.
fn is_checking(view: &AppView) -> bool {
    let is_sent = view.engines.adding.as_ref().is_some_and(|dialog| dialog.sent.is_some());
    is_sent && view.snapshot.adding_engine
}

/// What the core has against what was sent last.
fn refused(view: &AppView) -> Refusal {
    let is_of_this = |dialog: &AddDialog| dialog.sent.is_some() && !dialog.is_edited;
    let is_sent = view.engines.adding.as_ref().is_some_and(is_of_this);
    let error = view.snapshot.engine_error.filter(|_| is_sent);
    error.map(refusal).unwrap_or_default()
}

/// An error is about the text that its field had before the edit.
fn edited(view: &mut AppView, part: Part) {
    let Refusal { address, key, form } = refused(view);
    let error = match part {
        Part::Address => address,
        Part::Key => key,
    };
    if error.or(form).is_some()
        && let Some(dialog) = &mut view.engines.adding
    {
        dialog.is_edited = true;
        view.send(Command::ClearEngineError);
    }
}

/// The library's dialog with what is in ours. Runs each time the window is drawn.
fn layer(dialog: Dialog, app: &Entity<AppView>, cx: &mut App) -> Dialog {
    let (closed, confirmed) = (app.clone(), app.clone());
    let dialog = dialog::frame(
        dialog,
        move |window, cx| closed.update(cx, |view, cx| close(view, window, cx)),
        move |_, cx| confirmed.update(cx, submit),
        cx,
    );
    match app.update(cx, parts) {
        Some(parts) => dialog::fill(dialog, parts, None),
        None => dialog,
    }
}

fn parts(view: &mut AppView, cx: &mut Context<AppView>) -> Option<Parts> {
    let open = view.engines.adding.as_ref()?;
    let refusal = refused(view);
    let is_checking = is_checking(view);
    let address = Field {
        id: "engine-address",
        label: "Address",
        note: refusal.address.map(Into::into),
        hint: None,
        is_disabled: is_checking,
    };
    let key = Field {
        id: "engine-key",
        label: "Key",
        note: refusal.key.map(Into::into),
        hint: Some(KEY_HINT),
        is_disabled: is_checking,
    };
    let unencrypted = label("unencrypted", UNENCRYPTED)
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().muted_foreground);
    Some(Parts {
        title: "Add an engine".into(),
        content: v_flex()
            .gap(px(theme::SPACE_MD))
            .child(address.render(&open.address, cx))
            .child(key.render(&open.key, cx))
            .child(unencrypted)
            .children(refusal.form.map(|error| form_error(error, cx))),
        buttons: form_buttons(is_checking, cx),
    })
}

fn form_buttons(is_checking: bool, cx: &mut Context<AppView>) -> AnyElement {
    let cancel = button("cancel-dialog", "Cancel")
        .on_click(cx.listener(|view, _, window, cx| close(view, window, cx)));
    // Without a click it still keeps the focus, if that is on it.
    let confirm = button("confirm-add", if is_checking { "Checking…" } else { "Add" })
        .primary()
        .loading(is_checking)
        .on_click(cx.listener(|view, _, _, cx| submit(view, cx)));
    buttons().child(cancel).child(confirm).into_any_element()
}
