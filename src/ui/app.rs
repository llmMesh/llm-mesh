//! The app's one view: what it knows, and how it follows the core.

use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{
    Action, App, AppContext, Bounds, Context, Entity, FocusHandle, IntoElement, KeyBinding,
    Render, ScrollHandle, Subscription, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
};
use gpui_component::{Root, TitleBar};
use mesh_net::NetworkId;

use super::pages::engines::{self, EnginesState};
use super::pages::first_run::{self, FirstRun};
use super::pages::network::dialogs::{self, NetworkDialog, OpenDialog, Openers};
use super::pages::settings::SettingsForm;
use super::{present, shell, theme};
use crate::app_name;
use crate::core::CoreHandle;
use crate::core::state::{Command, Snapshot, UpdateLine};
#[cfg(target_os = "linux")]
use crate::instance::Request;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Network,
    Engines,
    Activity,
    Settings,
}

impl Page {
    /// Every page, in sidebar and shortcut order.
    pub const ALL: [Page; 4] = [Page::Network, Page::Engines, Page::Activity, Page::Settings];
}

/// Switches to a page. Bound to Ctrl+1, Ctrl+2 and so on.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = llm_mesh, no_json)]
struct ShowPage(Page);

pub struct AppView {
    pub(super) snapshot: Arc<Snapshot>,
    pub(super) page: Page,
    /// How far the page is scrolled.
    pub(super) scroll: ScrollHandle,
    pub(super) settings_form: SettingsForm,
    /// Shown in place of the shell while there is one.
    pub(super) first_run: Option<FirstRun>,
    pub(super) engines: EnginesState,
    /// Over the page while there is one.
    pub(super) dialog: Option<OpenDialog>,
    /// The buttons that open them.
    pub(super) openers: Openers,
    /// The network whose invitation was closed here, until the core has closed it too.
    pub(super) closed_invitation: Option<NetworkId>,
    /// Of the menu beside the network's name, while it is open.
    pub(super) network_menu: FocusHandle,
    /// Nothing of the window can be seen, because it is minimised.
    is_hidden: bool,
    /// `None` once the app is quitting.
    core: Option<CoreHandle>,
    _window: [Subscription; 2],
}

impl AppView {
    pub(super) fn new(
        core: CoreHandle,
        mut updates: UnboundedReceiver<Arc<Snapshot>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn_in(window, async move |this, cx| {
            while let Some(snapshot) = updates.next().await {
                let snapshot = newest(snapshot, &mut updates);
                let shown = this.update_in(cx, |view, window, cx| {
                    view.follow(snapshot, window, cx);
                });
                if shown.is_err() {
                    return; // the window is gone
                }
            }
            // The core has ended. Unless the app is quitting, its thread died, and the window
            // would show its last state forever.
            let _ = this.update_in(cx, |view, window, _| {
                if view.core.is_some() {
                    eprintln!("ui: the app core has stopped, quitting");
                    window.remove_window(); // gpui quits when its last window closes
                }
            });
        })
        .detach();
        let snapshot = core.latest();
        let settings_form = SettingsForm::new(&snapshot, window, cx);
        let first_run = snapshot
            .first_run
            .then(|| FirstRun::new(&snapshot.settings.display_name, window, cx));
        // A field keeps the focus when its page is no longer shown. The library moves the focus
        // with Tab only from a control on screen, or from nothing.
        let focus_lost = cx.on_focus_lost(window, |_, window, cx| window.blur(cx));
        let visibility = cx.observe_window_visibility(window, |view, visibility, _, cx| {
            view.is_hidden = !visibility.is_visible();
            view.tell_what_is_shown(cx);
        });
        let engines = EnginesState::new(&snapshot, window, cx);
        let mut view = Self {
            page: present::first_page(&snapshot),
            snapshot,
            scroll: ScrollHandle::new(),
            settings_form,
            first_run,
            engines,
            dialog: None,
            openers: Openers::new(cx),
            closed_invitation: None,
            network_menu: cx.focus_handle(),
            is_hidden: !window.is_visible(),
            core: Some(core),
            _window: [focus_lost, visibility],
        };
        view.tell_what_is_shown(cx);
        view
    }

    /// Takes in what the core last published.
    fn follow(&mut self, snapshot: Arc<Snapshot>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_form.update(&snapshot, window, cx);
        self.engines.update(&snapshot, window, cx);
        let is_first_run = snapshot.first_run;
        let restarting =
            snapshot.update.and_then(|update| update.line) == Some(UpdateLine::Restarting);
        self.snapshot = snapshot;
        if restarting {
            // The program has been replaced; closing the window lets the core end and the new
            // program take over.
            window.remove_window();
            return;
        }
        if !is_first_run && self.first_run.take().is_some() {
            self.show(Page::Engines, cx); // without an engine the app is of no use
        }
        engines::add::follow(self, window, cx);
        dialogs::follow(self, window, cx);
        cx.notify();
    }

    /// Whether something is asked over the page. There is one dialog at a time.
    pub(super) fn has_dialog(&self) -> bool {
        self.dialog.is_some() || self.engines.adding.is_some()
    }

    /// Has the core look for engines while the page with them can be seen.
    fn tell_what_is_shown(&mut self, cx: &mut Context<Self>) {
        let is_shown = self.page == Page::Engines && self.first_run.is_none() && !self.is_hidden;
        engines::set_shown(self, is_shown, cx);
    }

    pub(super) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.first_run.is_some() || self.has_dialog() {
            return; // there are no pages yet, or the one there waits for the dialog
        }
        if page != self.page {
            self.scroll = ScrollHandle::new(); // every page opens at its top
        }
        self.page = page;
        self.tell_what_is_shown(cx);
        cx.notify();
    }

    /// Has `dialog` ask for the rest.
    pub(super) fn ask(
        &mut self,
        dialog: NetworkDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        dialogs::ask(self, dialog, window, cx);
        cx.notify();
    }

    pub(super) fn send(&self, command: Command) {
        if let Some(core) = &self.core {
            core.send(command);
        }
    }

    /// Stops the core and waits for it.
    fn stop_core(&mut self) {
        if let Some(core) = self.core.take() {
            core.shutdown();
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.first_run {
            Some(card) => first_run::render(card, &self.snapshot.notices, window, cx),
            None => shell::render(self, window, cx).into_any_element(),
        }
    }
}

/// The last snapshot already waiting in `updates`, or `first` if none is.
pub(super) fn newest(
    first: Arc<Snapshot>,
    updates: &mut UnboundedReceiver<Arc<Snapshot>>,
) -> Arc<Snapshot> {
    let mut newest = first;
    while let Ok(snapshot) = updates.try_recv() {
        newest = snapshot;
    }
    newest
}

/// Opens the app's window on `core`. Call once, after `theme::install`. `started` is called once
/// the window is open and has been drawn once; never if it could not be opened.
pub fn open(
    cx: &mut App,
    core: CoreHandle,
    updates: UnboundedReceiver<Arc<Snapshot>>,
    started: impl FnOnce() + 'static,
    #[cfg(target_os = "linux")]
    requests: Option<UnboundedReceiver<Request>>,
) {
    let (width, height) = theme::WINDOW_SIZE;
    let (min_width, min_height) = theme::WINDOW_MIN_SIZE;
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(min_width), px(min_height))),
            // Only Linux uses it: to tell whose window it is, and so which icon it has.
            app_id: Some(app_name::DIR_UNIX.into()),
            // Only Linux uses it: a desktop that draws title bars itself would put one above ours.
            window_decorations: Some(WindowDecorations::Client),
            titlebar: Some(TitlebarOptions {
                // On Windows a second start finds the window by exactly this title
                // (`src/instance.rs`).
                title: Some(app_name::DISPLAY.into()),
                ..TitleBar::title_bar_options()
            }),
            ..TitleBar::window_options()
        },
        |window, cx| {
            #[cfg(target_os = "linux")]
            take_requests(requests, window, cx);
            let view = cx.new(|cx| AppView::new(core, updates, window, cx));
            bind_pages(&view, cx);
            stop_core_on_quit(&view, cx);
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    cx.spawn(async move |cx| match window.await {
        Ok(_) => started(),
        Err(e) => {
            eprintln!("ui: cannot open the window: {e:#}");
            #[cfg(target_os = "linux")]
            super::no_window::show();
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
    cx.activate(true);
}

/// gpui quits by itself when the last window closes. By the time this hook runs that window
/// is hidden, so waiting for the core here never shows a frozen one. The wait is outside
/// the returned future because gpui gives those only 200 ms.
pub(super) fn stop_core_on_quit(view: &Entity<AppView>, cx: &mut App) {
    let view = view.clone();
    cx.on_app_quit(move |cx| {
        view.update(cx, |view, _| view.stop_core());
        async {}
    })
    .detach();
}

/// Brings the window to the front for each request from a second copy, and answers it.
#[cfg(target_os = "linux")]
fn take_requests(
    requests: Option<UnboundedReceiver<Request>>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(mut requests) = requests else { return };
    window
        .spawn(cx, async move |cx| {
            while let Some(request) = requests.next().await {
                let shown = cx.update(|window, _| {
                    super::raise::raise(window, request.token());
                });
                if shown.is_err() {
                    return; // the window is gone, so the request stays unanswered
                }
                request.answer();
            }
        })
        .detach();
}

/// Ctrl+1, Ctrl+2 and so on switch pages, wherever the focus is.
pub(super) fn bind_pages(view: &Entity<AppView>, cx: &mut App) {
    let view = view.clone();
    cx.on_action(move |ShowPage(page): &ShowPage, cx| {
        view.update(cx, |view, cx| view.show(*page, cx));
    });
    let bindings: Vec<KeyBinding> = Page::ALL
        .into_iter()
        .enumerate()
        .map(|(ix, page)| {
            // Key equivalents: on layouts such as AZERTY the digit row types digits only with
            // Shift, and a plain "ctrl-1" binding would never match.
            let keys = format!("ctrl-{}", ix + 1);
            KeyBinding::load(&keys, Box::new(ShowPage(page)), None, true, None, cx)
                .expect("ctrl and a digit is a valid shortcut")
        })
        .collect();
    cx.bind_keys(bindings);
}
