//! This machine while it is in no network: what there is to ask, and where.

use gpui::{App, Context, IntoElement, ParentElement, Styled, prelude::FluentBuilder, px};
use gpui_component::{ActiveTheme, h_flex};

use crate::core::state::EndpointState;
use crate::ui::app::AppView;
use crate::ui::widgets::{settings_link, stat_tile, stat_value};
use crate::ui::{present, theme};

/// The stat tiles. They wrap in a narrow window.
pub fn tiles(view: &AppView, cx: &mut Context<AppView>) -> impl IntoElement + use<> {
    let snapshot = &view.snapshot;
    let count = |label, id, value, cx: &App| {
        stat_tile(label, None, stat_value(id, value), cx)
            .h(px(theme::TILE_HEIGHT))
            .flex_basis(px(theme::TILE_WIDTH_NARROW))
    };
    let running = present::engines::running(snapshot);
    let running = count("Engines running", "running-value", running, cx);
    let models = count("Models", "models-value", present::engines::models(snapshot), cx);

    let settings = match snapshot.endpoint {
        EndpointState::Unavailable { .. } => {
            Some(settings_link("endpoint-settings", "Open settings", cx))
        }
        EndpointState::Listening { .. } => None,
    };
    let endpoint = stat_value("endpoint-value", present::endpoint_text(&snapshot.endpoint))
        .when(settings.is_none(), |text| text.font_family(cx.theme().mono_font_family.clone()));
    let endpoint = stat_tile("Endpoint", settings, endpoint, cx)
        .h(px(theme::TILE_HEIGHT))
        .flex_basis(px(theme::TILE_WIDTH_WIDE));

    h_flex().flex_wrap().gap(px(theme::SPACE_MD)).child(running).child(models).child(endpoint)
}
