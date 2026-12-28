//! What each page shows in the main area.

mod activity;
mod dialog;
pub mod engines;
pub mod first_run;
mod machine;
pub mod network;
pub mod settings;

use gpui::{AnyElement, Context, IntoElement, Window};
use gpui_component::IconName;

use super::app::{AppView, Page};
use super::widgets::page_title;

impl Page {
    /// Its name in the sidebar.
    pub fn title(self) -> &'static str {
        match self {
            Page::Network => "Network",
            Page::Engines => "Engines",
            Page::Activity => "Activity",
            Page::Settings => "Settings",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Page::Network => IconName::Network,
            Page::Engines => IconName::Cpu,
            Page::Activity => IconName::ChartPie,
            Page::Settings => IconName::Settings,
        }
    }
}

/// What the page's title row starts with.
pub fn title(view: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    match view.page {
        Page::Network => network::title(view, cx),
        page => page_title(page.title()).into_any_element(),
    }
}

/// The buttons on the right of the page's title row.
pub fn actions(view: &AppView, cx: &mut Context<AppView>) -> Option<AnyElement> {
    match view.page {
        Page::Network => network::actions(view, cx),
        Page::Engines => Some(engines::actions(view, cx)),
        Page::Activity | Page::Settings => None,
    }
}

pub fn content(view: &AppView, window: &Window, cx: &mut Context<AppView>) -> AnyElement {
    match view.page {
        Page::Network => network::content(view, window, cx),
        Page::Engines => engines::content(view, cx),
        Page::Activity => activity::content(view, window, cx),
        Page::Settings => settings::content(view, cx),
    }
}
