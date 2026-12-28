//! The Paper theme: every colour, radius and font size the UI uses.

use std::rc::Rc;

use gpui::{Anchor, App, Hsla, px, rgb};
use gpui_component::{ActiveTheme, Theme, ThemeConfig, ThemeRegistry};

const PAPER: &str = include_str!("paper.json");
const PAPER_NAME: &str = "Paper";

/// Grey of the offline / stopped dot; the library's schema has no key for it.
const OFFLINE: u32 = 0xc3bfb5;

pub const SIDEBAR_WIDTH: f32 = 200.0;
pub const CONTENT_PADDING: f32 = 24.0;

pub const TEXT_BODY: f32 = 13.0;
pub const TEXT_SECONDARY: f32 = 12.0;
pub const TEXT_TITLE: f32 = 15.0;
pub const TEXT_STAT: f32 = 20.0;

/// Relative to the text size. Puts one line level with the icon of a notification.
pub const LINE_HEIGHT_TIGHT: f32 = 1.25;

pub const WINDOW_SIZE: (f32, f32) = (960.0, 640.0);
pub const WINDOW_MIN_SIZE: (f32, f32) = (760.0, 520.0);

pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;

/// Width of a card's hairline border.
pub const HAIRLINE: f32 = 1.0;
pub const CONTROL_HEIGHT: f32 = 28.0;
/// Of a text input, and of the buttons that belong to a form.
pub const FIELD_HEIGHT: f32 = 32.0;
pub const FORM_WIDTH: f32 = 480.0;
/// The card a new user sees first.
pub const FIRST_RUN_WIDTH: f32 = 360.0;
/// Of a dialog: room for an invite code with its button beside it.
pub const DIALOG_WIDTH: f32 = 480.0;
/// Where the title bar lies among what is drawn over the page: above a dialog and what opens in it,
/// which the library has from 1000 to 1999, and below the notifications and tooltips.
pub const TITLE_BAR_PRIORITY: usize = 2000;
pub const ROW_HEIGHT: f32 = 48.0;
/// Of a model under its engine.
pub const MODEL_ROW_HEIGHT: f32 = 28.0;
/// The columns of the engines: room for `Not running` and `1000 models`, and for `Remove`. The state
/// of a model has both, and so room for `Loaded · offered to networks`. Name and address share the
/// rest, by these widths.
pub const ENGINE_NAME_WIDTH: f32 = 130.0;
pub const ADDRESS_WIDTH: f32 = 142.0;
pub const ENGINE_STATE_WIDTH: f32 = 84.0;
pub const ENGINE_ACTION_WIDTH: f32 = 72.0;
/// Of the field for an engine's key.
pub const KEY_WIDTH: f32 = 260.0;
pub const TOOLTIP_MAX_WIDTH: f32 = 400.0;
/// Of a list that opens under a button.
pub const MENU_MIN_WIDTH: f32 = 180.0;
pub const MENU_MAX_WIDTH: f32 = 300.0;

/// Of the requests on the Activity page, and of the line that names their columns.
pub const TABLE_ROW_HEIGHT: f32 = 44.0;
pub const TABLE_HEADER_HEIGHT: f32 = 36.0;
/// The columns of those requests: room for `09:41:07`, `This machine`, `12 min 05 s` and
/// `~123.4 tok/s`.
pub const TIME_WIDTH: f32 = 56.0;
pub const SERVED_BY_WIDTH: f32 = 76.0;
pub const DURATION_WIDTH: f32 = 74.0;
pub const SPEED_WIDTH: f32 = 80.0;
/// These three have what the others leave, more or less than the first width of each and never
/// less than the second: model, who asked, with room for the widest end of an id, and the result,
/// which has room for `Generating · ~1234 tokens` with its dot.
pub const REQUEST_MODEL_WIDTH: (f32, f32) = (120.0, 56.0);
pub const FROM_WIDTH: (f32, f32) = (64.0, 54.0);
pub const RESULT_WIDTH: (f32, f32) = (164.0, 136.0);
/// In a narrower window there is no room for that, so the result is said in fewer words. Then there
/// is none for who served a request, and then for who asked.
pub const RESULT_MIN_WINDOW_WIDTH: f32 = 950.0;
pub const SERVED_BY_MIN_WINDOW_WIDTH: f32 = 860.0;
pub const FROM_MIN_WINDOW_WIDTH: f32 = 800.0;

/// The columns of the machines on the Network page: room for `Not responding`, `12` and
/// `118`, and `Direct · 124 ms`. Name and model share the rest, by these widths.
pub const MACHINE_NAME_WIDTH: f32 = 100.0;
pub const MACHINE_MODEL_WIDTH: f32 = 130.0;
pub const STATE_WIDTH: f32 = 104.0;
pub const QUEUE_WIDTH: f32 = 44.0;
pub const MACHINE_SPEED_WIDTH: f32 = 44.0;
pub const LINK_WIDTH: f32 = 104.0;
/// In a narrower window there is no room for the speed, and then for the queue.
pub const MACHINE_SPEED_MIN_WINDOW_WIDTH: f32 = 880.0;
pub const QUEUE_MIN_WINDOW_WIDTH: f32 = 820.0;

/// The narrowest a stat tile gets before the tiles wrap.
pub const TILE_WIDTH: f32 = 184.0;
/// For a count or a speed. Three of these fit side by side in the smallest window.
pub const TILE_WIDTH_NARROW: f32 = 160.0;
/// For a longer value: an address with a five-digit port.
pub const TILE_WIDTH_WIDE: f32 = 236.0;
pub const TILE_LABEL_HEIGHT: f32 = 24.0;
pub const TILE_VALUE_HEIGHT: f32 = 28.0;
pub const TILE_HEIGHT: f32 = 80.0;

pub const EMPTY_PADDING_Y: f32 = 48.0;
pub const EMPTY_TEXT_WIDTH: f32 = 400.0;

/// Height of the row that holds a page's title and actions.
pub const TITLE_ROW_HEIGHT: f32 = 56.0;
pub const NAV_ITEM_HEIGHT: f32 = 32.0;
pub const ICON: f32 = 16.0;
/// Of an icon in a button that does nothing now.
pub const DISABLED_OPACITY: f32 = 0.5;
/// Side of a square button that holds only an icon.
pub const ICON_BUTTON: f32 = 24.0;
pub const STATUS_ROW_HEIGHT: f32 = 20.0;
pub const STATUS_DOT: f32 = 8.0;
/// How thick the ring is that stands for what is not there.
pub const STATUS_RING: f32 = 1.5;

/// The app mark: a rounded square holding two layers.
pub const MARK: f32 = 20.0;
pub const MARK_RADIUS: f32 = 5.0;
pub const MARK_LAYER: (f32, f32) = (12.0, 3.0);
pub const MARK_LAYER_RADIUS: f32 = 1.5;
pub const MARK_LAYER_GAP: f32 = 2.0;

const NOTIFICATION_WIDTH: f32 = 200.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    Ok,
    Busy,
    Offline,
    Danger,
    /// What cannot be reached: an engine or another machine. Its dot is a ring.
    Away,
}

/// Initialises the widget library and makes Paper the active theme.
/// Call once at startup, before opening a window.
pub fn install(cx: &mut App) {
    gpui_component::init(cx);
    let paper = load_paper(ThemeRegistry::global_mut(cx));
    Theme::update(cx, |theme| {
        theme.apply_config(&paper);
        theme.notification.placement = Anchor::BottomRight; // clear of the page actions
        theme.notification.width = px(NOTIFICATION_WIDTH);
    });
}

/// The two layers of the app mark, upper one first. Drawn on the accent colour.
pub fn mark_layers(cx: &App) -> [Hsla; 2] {
    let on_accent = cx.theme().primary_foreground;
    [on_accent, on_accent.opacity(0.55)]
}

/// The fill of a text input: the white surface. The library has no key for it and would use
/// the page background. The border and the focus ring do come from paper.json.
pub fn input_fill(cx: &App) -> Hsla {
    cx.theme().group_box
}

/// The colour of a status dot. Always pair the dot with a word.
pub fn status_color(kind: StatusKind, cx: &App) -> Hsla {
    let theme = cx.theme();
    match kind {
        StatusKind::Ok => theme.success,
        StatusKind::Busy => theme.warning,
        StatusKind::Offline | StatusKind::Away => rgb(OFFLINE).into(),
        StatusKind::Danger => theme.danger,
    }
}

fn load_paper(registry: &mut ThemeRegistry) -> Rc<ThemeConfig> {
    registry
        .load_themes_from_str(PAPER)
        .expect("paper.json is embedded and must be a valid theme set");
    registry
        .themes()
        .get(PAPER_NAME)
        .cloned()
        .expect("paper.json must define the Paper theme")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn each_status_has_its_paper_colour(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            install(cx);
            for (kind, expected) in [
                (StatusKind::Ok, 0x2f9e63),
                (StatusKind::Busy, 0xc9801a),
                (StatusKind::Offline, 0xc3bfb5),
                (StatusKind::Danger, 0xc2412d),
                (StatusKind::Away, 0xc3bfb5),
            ] {
                assert_eq!(status_color(kind, cx), Hsla::from(rgb(expected)), "{kind:?}");
            }
        });
    }

    #[gpui::test]
    fn inputs_are_filled_with_the_surface(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            install(cx);
            assert_eq!(input_fill(cx), Hsla::from(rgb(0xffffff)));
        });
    }

    // The library ignores unknown keys and falls back on bad colours, so a typo in
    // paper.json only shows up by checking the theme it resolves to.
    #[test]
    fn paper_resolves_to_the_design_tokens() {
        let mut theme = Theme::default();
        theme.apply_config(&load_paper(&mut ThemeRegistry::default()));

        for (token, actual, expected) in [
            ("background", theme.background, 0xfbfaf7),
            ("sidebar", theme.sidebar, 0xf3f1ec),
            ("title bar", theme.title_bar, 0xf3f1ec),
            ("open menu's button", theme.secondary_active, 0xe9e6de),
            ("switch that is off", theme.switch, 0xd7d1c3),
            ("popover surface", theme.popover, 0xffffff),
            ("group box surface", theme.group_box, 0xffffff),
            ("list surface", theme.colors.list, 0xffffff),
            ("table surface", theme.table, 0xffffff),
            ("border", theme.border, 0xe4e1d9),
            ("input border", theme.input, 0xe4e1d9),
            ("selected nav item", theme.sidebar_accent, 0xe9e6de),
            ("list row hover", theme.list_hover, 0xe9e6de),
            ("button hover", theme.button_hover, 0xf3f1ec),
            ("table row hover", theme.table_hover, 0xe9e6de),
            ("foreground", theme.foreground, 0x1f1e1b),
            ("muted", theme.muted_foreground, 0x77736a),
            ("accent", theme.button_primary, 0x2b4fd6),
            ("focus ring", theme.ring, 0x2b4fd6),
            ("link", theme.link, 0x2b4fd6),
            ("on-accent", theme.button_primary_foreground, 0xffffff),
            ("ok", theme.success, 0x2f9e63),
            ("busy", theme.warning, 0xc9801a),
            ("danger", theme.danger, 0xc2412d),
            ("destructive button", theme.button_danger, 0xc2412d),
            ("on it", theme.button_danger_foreground, 0xffffff),
            ("destructive button hover", theme.button_danger_hover, 0xab3927),
            ("destructive button pressed", theme.button_danger_active, 0x963222),
        ] {
            assert_eq!(actual, Hsla::from(rgb(expected)), "{token}");
        }
        assert_eq!(theme.overlay, Hsla::from(gpui::rgba(0x1f1e1b33)), "behind a dialog");
        assert_eq!(theme.radius, px(8.0));
        assert_eq!(theme.radius_lg, px(12.0));
        assert_eq!(theme.window_radius, px(12.0));
        assert_eq!(theme.font_size, px(TEXT_BODY));
        assert!(!theme.shadow);
    }
}
