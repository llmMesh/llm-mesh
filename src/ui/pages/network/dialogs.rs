//! What asks before something is done to the networks: Create, Join, Invite and Leave. There is one
//! dialog at a time, and nothing of it is kept once it is closed.

use gpui::{
    AnyElement, App, AppContext, ClickEvent, ClipboardItem, Context, Div, Entity, FocusHandle,
    IntoElement, ParentElement, Styled, Subscription, Window, div, px,
};
use gpui_component::{
    ActiveTheme, WindowExt,
    button::ButtonVariants,
    dialog::{Dialog, DialogId},
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use mesh_net::NetworkId;

use crate::core::state::{Command, Invitation, NetworkView};
use crate::network::invitation::{Hidden, network_id, split};
use crate::ui::pages::dialog::{self, Parts, buttons, form_error};
use crate::ui::app::AppView;
use crate::ui::present::network::{
    ITS_ADDRESS, Refusal, TO_COME_BACK, TO_REMOVE, WHO_CAN, invitation, invite_title, is_joined,
    leave_title, locked, missing_name, refusal,
};
use crate::ui::theme;
use crate::ui::widgets::{Field, button, cut, label, notify_copied, notify_locked};

/// Which dialog. Holds no invite code: that is in the snapshot, and only while the invitation is
/// open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkDialog {
    Create,
    Join,
    Invite(NetworkId),
    Leave(NetworkId),
}

/// The dialog that is on screen. Not `Debug`: a code may have been typed into it.
pub struct OpenDialog {
    pub asks: NetworkDialog,
    id: DialogId,
    /// Of Create and Join.
    form: Option<Form>,
    /// Leaving has been asked of the core. The dialog waits for the snapshot that shows it.
    is_leaving: bool,
    /// Of what is in the dialog as a whole, for when none of its buttons is to have the focus.
    focus: FocusHandle,
}

#[cfg(test)]
impl OpenDialog {
    pub fn fields(&self) -> Vec<gpui::WeakEntity<InputState>> {
        let form = self.form.iter();
        form.flat_map(|form| form.invitation.iter().chain([&form.name]))
            .map(Entity::downgrade)
            .collect()
    }
}

/// The focus of the buttons that open the dialogs. It goes back to them, also if they were clicked,
/// which by itself leaves the focus where it was.
pub struct Openers {
    create: FocusHandle,
    join: FocusHandle,
    invite: FocusHandle,
    /// Of the menu that has *Leave network*.
    pub menu: FocusHandle,
}

impl Openers {
    pub fn new(cx: &mut App) -> Self {
        let [create, join, invite, menu] = std::array::from_fn(|_| cx.focus_handle());
        Self { create, join, invite, menu }
    }

    pub fn of(&self, dialog: NetworkDialog) -> &FocusHandle {
        match dialog {
            NetworkDialog::Create => &self.create,
            NetworkDialog::Join => &self.join,
            NetworkDialog::Invite(_) => &self.invite,
            NetworkDialog::Leave(_) => &self.menu,
        }
    }
}

struct Form {
    /// Only Join has it.
    invitation: Option<Entity<InputState>>,
    name: Entity<InputState>,
    /// What the name was last filled with from an invitation.
    filled: String,
    /// Said here, without asking the core.
    missing_name: Option<&'static str>,
    progress: Progress,
    /// The core has been told to forget its last error, and the snapshot still has it.
    has_cleared: bool,
    _edits: Vec<Subscription>,
}

#[derive(PartialEq)]
enum Progress {
    Typing,
    /// To be sent once the snapshot is without the error of the time before, which could be taken
    /// for the answer to this one.
    Held,
    /// Until the snapshot has what was asked for, or the error of the core.
    Sent(Asked),
}

#[derive(PartialEq)]
enum Asked {
    /// A network beside these, chosen.
    Created { known: Vec<NetworkId> },
    /// This one, chosen. `None` if its code cannot be read, which the core will say.
    Joined(Option<NetworkId>),
}

impl Form {
    fn new(has_invitation: bool, window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let invitation = has_invitation.then(|| cx.new(|cx| InputState::new(window, cx)));
        let mut edits = vec![cx.subscribe_in(&name, window, |view, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                name_edited(view, cx);
            }
        })];
        edits.extend(invitation.as_ref().map(|invitation| {
            cx.subscribe_in(invitation, window, |view, _, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    invitation_edited(view, window, cx);
                }
            })
        }));
        Self {
            invitation,
            name,
            filled: String::new(),
            missing_name: None,
            progress: Progress::Typing,
            has_cleared: false,
            _edits: edits,
        }
    }

    /// What the core has against what was sent last.
    fn refusal(&self, network: &NetworkView) -> Refusal {
        match (&self.progress, &network.join_error) {
            (Progress::Sent(_), Some(error)) if !self.has_cleared => refusal(error),
            _ => Refusal::default(),
        }
    }

    /// Whether the snapshot shows what was asked for.
    fn is_done(&self, network: &NetworkView) -> bool {
        let Progress::Sent(asked) = &self.progress else { return false };
        match asked {
            Asked::Created { known } => {
                network.chosen.is_some_and(|id| !known.contains(&id) && is_joined(network, id))
            }
            Asked::Joined(id) => {
                let is_there = id.is_some_and(|id| {
                    is_joined(network, id) && network.chosen == Some(id)
                });
                is_there && network.join_error.is_none()
            }
        }
    }
}

/// Opens a dialog, unless one is open. The invitation opens once the core has it in the snapshot.
pub fn ask(
    view: &mut AppView,
    asks: NetworkDialog,
    window: &mut Window,
    cx: &mut Context<AppView>,
) {
    if view.has_dialog() {
        return;
    }
    view.openers.of(asks).clone().focus(window, cx);
    if let NetworkDialog::Invite(id) = asks {
        view.closed_invitation = None;
        view.send(Command::ShowInvitation { id });
    } else {
        open(view, asks, window, cx);
    }
}

fn open(
    view: &mut AppView,
    asks: NetworkDialog,
    window: &mut Window,
    cx: &mut Context<AppView>,
) {
    let form = match asks {
        NetworkDialog::Create => Some(Form::new(false, window, cx)),
        NetworkDialog::Join => Some(Form::new(true, window, cx)),
        NetworkDialog::Invite(_) | NetworkDialog::Leave(_) => None,
    };
    let first = form.as_ref().map(|form| form.invitation.as_ref().unwrap_or(&form.name).clone());
    let focus = cx.focus_handle();
    let app = cx.entity();
    let id = window.open_dialog(cx, move |dialog, _, cx| layer(dialog, &app, cx));
    // The library puts the focus on the first button if nothing in the dialog has it.
    if let Some(first) = first {
        first.update(cx, |input, cx| input.focus(window, cx));
    } else if let NetworkDialog::Invite(_) = asks {
        // It opens by itself after Create: an Enter that is held, or one too many, is not to copy
        // a code that nobody asked for.
        focus.focus(window, cx);
    }
    view.dialog = Some(OpenDialog { asks, id, form, is_leaving: false, focus });
}

/// Takes the dialog off the screen, with all that was typed into it.
fn remove(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    if let Some(dialog) = view.dialog.take() {
        window.close_dialog_by_id(dialog.id, cx);
        cx.notify();
    }
}

/// Closes the dialog without what it asked for. The core forgets with it what it holds for it: the
/// open invitation, or an error, also one that is still to come.
fn close(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let Some(dialog) = &view.dialog else { return };
    if let NetworkDialog::Invite(id) = dialog.asks {
        close_invitation(view, id);
    } else if let Some(form) = &dialog.form {
        let is_answered = view.snapshot.network.join_error.is_some();
        if (is_answered || form.progress != Progress::Typing) && !form.has_cleared {
            view.send(Command::ClearJoinError);
        }
    }
    remove(view, window, cx);
}

fn close_invitation(view: &mut AppView, id: NetworkId) {
    // The snapshots until the core has heard of it still have the invitation.
    view.closed_invitation = Some(id);
    view.send(Command::CloseInvitation);
}

/// Has the dialog follow what the core last published.
pub fn follow(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let snapshot = view.snapshot.clone();
    let network = &snapshot.network;
    let invited = invitation(network).map(|open| open.id);
    if invited.is_none() {
        view.closed_invitation = None;
    }
    if network.join_error.is_none()
        && let Some(form) = form_of(view)
    {
        form.has_cleared = false;
        if form.progress == Progress::Held {
            submit(view, window, cx);
        }
    }
    if let Some(dialog) = &view.dialog {
        let is_over = match dialog.asks {
            NetworkDialog::Create | NetworkDialog::Join => {
                dialog.form.as_ref().is_some_and(|form| form.is_done(network))
            }
            NetworkDialog::Invite(id) => invited != Some(id),
            NetworkDialog::Leave(id) => !is_joined(network, id),
        };
        let is_invitation = matches!(dialog.asks, NetworkDialog::Invite(_));
        if is_over {
            remove(view, window, cx);
        } else if let Some(reason) = locked(network).filter(|_| !is_invitation) {
            // The core would do nothing, and not say so.
            close(view, window, cx);
            notify_locked(reason, window, cx);
        }
    }
    let Some(id) = invited.filter(|id| view.closed_invitation != Some(*id)) else { return };
    if !view.has_dialog() {
        open(view, NetworkDialog::Invite(id), window, cx);
    } else if view.dialog.as_ref().is_none_or(|open| open.asks != NetworkDialog::Invite(id)) {
        // What is being done there goes first. An invitation is a click away.
        close_invitation(view, id);
    }
}

fn form_of(view: &mut AppView) -> Option<&mut Form> {
    view.dialog.as_mut()?.form.as_mut()
}

/// Sends what is in the fields, unless an answer is still to come.
fn submit(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let snapshot = view.snapshot.clone();
    let network = &snapshot.network;
    let Some(form) = form_of(view) else { return };
    let has_error = network.join_error.is_some();
    match form.progress {
        Progress::Sent(_) if !has_error || form.has_cleared => return,
        Progress::Held if has_error => return,
        _ => {}
    }
    let name = form.name.read(cx).value().to_string();
    let invitation = form.invitation.as_ref().map(|input| input.read(cx).value().to_string());
    if invitation.is_none() {
        form.missing_name = missing_name(&name);
        if form.missing_name.is_some() {
            form.progress = Progress::Typing;
            cx.notify();
            return;
        }
    }
    if has_error {
        form.progress = Progress::Held;
        clear_error(view);
        cx.notify();
        return;
    }
    let (asked, command) = match invitation {
        Some(text) => {
            let asked = Asked::Joined(network_id(&text));
            (asked, Command::JoinNetwork { name: Hidden::new(name), text: Hidden::new(text) })
        }
        None => {
            let known = network.networks.iter().map(|one| one.id).collect();
            (Asked::Created { known }, Command::CreateNetwork { name: Hidden::new(name) })
        }
    };
    form.progress = Progress::Sent(asked);
    // The core has nothing new to say if this machine is in the network and on its page.
    let is_done = form.is_done(network);
    view.send(command);
    if is_done {
        remove(view, window, cx);
    }
    cx.notify();
}

/// Has the core forget its error, once for each.
fn clear_error(view: &mut AppView) {
    let Some(form) = form_of(view) else { return };
    if !form.has_cleared {
        form.has_cleared = true;
        view.send(Command::ClearJoinError);
    }
}

/// What waits to be sent is the text of before the edit.
fn take_back(form: &mut Form) {
    if form.progress == Progress::Held {
        form.progress = Progress::Typing;
    }
}

/// An error is about the text that its field had before the edit.
fn name_edited(view: &mut AppView, cx: &mut Context<AppView>) {
    let snapshot = view.snapshot.clone();
    let Some(form) = form_of(view) else { return };
    form.missing_name = None;
    take_back(form);
    if form.refusal(&snapshot.network).name.is_some() {
        form.progress = Progress::Typing;
        clear_error(view);
    }
    cx.notify();
}

/// The name follows the invitation for as long as nobody has typed another one.
fn invitation_edited(view: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let snapshot = view.snapshot.clone();
    let Some(form) = form_of(view) else { return };
    let Some(invitation) = &form.invitation else { return };
    let text = invitation.read(cx).value();
    let its_name = split(&text).0.unwrap_or_default();
    let name = form.name.read(cx).value();
    let is_free = name.trim().is_empty() || name == form.filled.as_str();
    let fills = is_free && name != its_name.as_str();
    if fills {
        form.filled.clone_from(&its_name);
        form.name.update(cx, |input, cx| input.set_value(its_name, window, cx));
    }
    take_back(form);
    if form.refusal(&snapshot.network).invitation.is_some() {
        form.progress = Progress::Typing;
        clear_error(view);
    }
    if fills {
        name_edited(view, cx); // the field does not say so when it is filled
    }
    cx.notify();
}

/// The library's dialog with what is in ours. Runs each time the window is drawn.
fn layer(dialog: Dialog, app: &Entity<AppView>, cx: &mut App) -> Dialog {
    let (closed, confirmed) = (app.clone(), app.clone());
    let dialog = dialog::frame(
        dialog,
        move |window, cx| closed.update(cx, |view, cx| close(view, window, cx)),
        move |window, cx| confirmed.update(cx, |view, cx| submit(view, window, cx)),
        cx,
    );
    let parts = app.update(cx, |view, cx| {
        let open = view.dialog.as_ref()?;
        match open.asks {
            NetworkDialog::Create => Some(create(view, open.form.as_ref()?, cx)),
            NetworkDialog::Join => Some(join(view, open.form.as_ref()?, cx)),
            NetworkDialog::Invite(_) => Some(invite(invitation(&view.snapshot.network)?, cx)),
            NetworkDialog::Leave(id) => Some(leave(view, id, cx)),
        }
    });
    let Some(parts) = parts else { return dialog };
    let focus = app.read(cx).dialog.as_ref().map(|open| &open.focus);
    dialog::fill(dialog, parts, focus)
}

fn create(view: &AppView, form: &Form, cx: &mut Context<AppView>) -> Parts {
    let refusal = form.refusal(&view.snapshot.network);
    Parts {
        title: "Create a network".into(),
        content: v_flex()
            .gap(px(theme::SPACE_MD))
            .child(name_field(form, refusal.name, cx))
            .children(refusal.form.map(|error| form_error(error, cx))),
        buttons: form_buttons("confirm-create", "Create", cx),
    }
}

fn join(view: &AppView, form: &Form, cx: &mut Context<AppView>) -> Parts {
    let refusal = form.refusal(&view.snapshot.network);
    let invitation = form.invitation.as_ref().map(|input| {
        let field = Field {
            id: "invitation",
            label: "Invitation or code",
            note: refusal.invitation,
            hint: None,
            is_disabled: false,
        };
        field.render(input, cx)
    });
    Parts {
        title: "Join a network".into(),
        content: v_flex()
            .gap(px(theme::SPACE_MD))
            .children(invitation)
            .child(name_field(form, refusal.name, cx))
            .child(what_a_code_does(cx))
            .children(refusal.form.map(|error| form_error(error, cx))),
        buttons: form_buttons("confirm-join", "Join", cx),
    }
}

fn name_field(form: &Form, refused: Option<String>, cx: &App) -> Div {
    let field = Field {
        id: "network-name",
        label: "Name",
        note: form.missing_name.map(Into::into).or(refused),
        hint: None,
        is_disabled: false,
    };
    field.render(&form.name, cx)
}

fn form_buttons(
    id: &'static str,
    label: &'static str,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let confirm = button(id, label)
        .primary()
        .on_click(cx.listener(|view, _, window, cx| submit(view, window, cx)));
    buttons().child(cancel(cx)).child(confirm).into_any_element()
}

fn cancel(cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    closes("cancel-dialog", "Cancel", cx)
}

fn closes(
    id: &'static str,
    label: &'static str,
    cx: &mut Context<AppView>,
) -> impl IntoElement + use<> {
    button(id, label).on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
        close(view, window, cx);
    }))
}

/// Whoever sends a code and whoever uses one is told the same.
fn what_a_code_does(cx: &App) -> impl IntoElement + use<> {
    v_flex()
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().muted_foreground)
        .child(label("who-can", WHO_CAN))
        .child(label("to-remove", TO_REMOVE))
}

/// The part of the invitation that says where this machine is, in one line. There is room for it before
/// it is known, so that nothing moves while somebody reads or copies the rest.
fn where_it_is(open: &Invitation, cx: &App) -> impl IntoElement + use<> {
    let mono = cx.theme().mono_font_family.clone();
    let lines = v_flex()
        .text_size(px(theme::TEXT_SECONDARY))
        .text_color(cx.theme().muted_foreground);
    match &open.way {
        Some(way) => lines
            .child(cut("invite-way", way.reveal().to_string()).font_family(mono))
            .child(label("its-address", ITS_ADDRESS)),
        // No labels: those would be read out.
        None => lines
            .invisible()
            .child(div().truncate().font_family(mono).child("+"))
            .child(div().child(ITS_ADDRESS)),
    }
}

fn invite(open: &Invitation, cx: &mut Context<AppView>) -> Parts {
    let text = open.text.clone();
    let copy = button("copy-invitation", "Copy invitation")
        .primary()
        .flex_none()
        .on_click(move |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.reveal().into()));
            notify_copied(window, cx);
        });
    let code = label("invite-code", open.code.reveal().to_string())
        .font_family(cx.theme().mono_font_family.clone())
        .whitespace_nowrap();
    Parts {
        title: invite_title(&open.name),
        content: v_flex()
            .gap(px(theme::SPACE_MD))
            .child(h_flex().justify_between().gap(px(theme::SPACE_MD)).child(code).child(copy))
            .child(what_a_code_does(cx))
            .child(where_it_is(open, cx)),
        buttons: buttons().child(closes("close-invitation", "Close", cx)).into_any_element(),
    }
}

fn leave(view: &AppView, id: NetworkId, cx: &mut Context<AppView>) -> Parts {
    let confirm = button("confirm-leave", "Leave").danger().on_click(cx.listener(
        move |view, _, _, _| {
            let Some(open) = &mut view.dialog else { return };
            if !open.is_leaving {
                open.is_leaving = true;
                view.send(Command::LeaveNetwork { id });
            }
        },
    ));
    Parts {
        title: leave_title(&view.snapshot.network, id),
        content: v_flex().child(label("to-come-back", TO_COME_BACK)),
        // The first has the focus.
        buttons: buttons().child(cancel(cx)).child(confirm).into_any_element(),
    }
}
