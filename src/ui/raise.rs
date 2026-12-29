//! Raises this app's own window on Linux. gpui has no way to present a token from outside for a
//! window that is already open, so on Wayland this does it on gpui's own connection.

use std::cell::Cell;

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::backend::{Backend, ObjectId};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

/// Brings `window` to the front. `token` is the activation token the desktop gave the second copy.
/// Without one, or on X11, gpui activates the window; on Wayland gpui asks for a token of its own
/// and the desktop may only mark the window.
pub(super) fn raise(window: &Window, token: Option<&str>) {
    if token.and_then(|token| activate(window, token)).is_none() {
        window.activate_window();
    }
}

/// Gives gpui's Wayland connection `token` for this window's surface. `None` when this is not
/// Wayland or anything fails.
fn activate(window: &Window, token: &str) -> Option<()> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Wayland(raw) = handle.as_raw() else { return None };
    let wayland = wayland(window)?;
    // SAFETY: `raw` is gpui's wl_surface for the window this task belongs to. It is alive during
    // this update, and the id is used only here.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), raw.surface.as_ptr().cast()) };
    let id = id.ok()?;
    let surface = WlSurface::from_id(&wayland.connection, id).ok()?;
    wayland.activation.activate(token.to_owned(), &surface);
    wayland.connection.flush().ok()
}

/// Never made: the queue is never dispatched.
enum State {}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(State: ignore XdgActivationV1);

// Kept for the life of the thread and never dropped: dropping the backend touches gpui's
// `wl_display`, which gpui may close before this app's values are dropped.
thread_local! {
    static WAYLAND: Cell<Option<&'static Wayland>> = const { Cell::new(None) };
}

struct Wayland {
    connection: Connection,
    _globals: GlobalList,
    _queue: EventQueue<State>,
    activation: XdgActivationV1,
}

impl Wayland {
    fn new(window: &Window) -> Option<Self> {
        let display = HasDisplayHandle::display_handle(window).ok()?;
        let RawDisplayHandle::Wayland(raw) = display.as_raw() else { return None };
        // SAFETY: gpui owns this `wl_display` and keeps it alive while the window is. If a later
        // step fails, the backend is dropped now, with the window and display still there;
        // otherwise it is leaked, so it is never dropped later.
        let backend = unsafe { Backend::from_foreign_display(raw.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        // gpui's event loop drops its read guard on the Wayland socket before it runs a callback,
        // so this roundtrip cannot wait for itself. The two use separate queues of one connection.
        let (globals, queue) = registry_queue_init::<State>(&connection).ok()?;
        let activation = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ()).ok()?;
        Some(Self { connection, _globals: globals, _queue: queue, activation })
    }
}

fn wayland(window: &Window) -> Option<&'static Wayland> {
    if let Some(wayland) = WAYLAND.get() {
        return Some(wayland);
    }
    let wayland: &'static Wayland = Box::leak(Box::new(Wayland::new(window)?));
    WAYLAND.set(Some(wayland));
    Some(wayland)
}
