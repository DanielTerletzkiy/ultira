//! Ultira's look, taken from the original app (vuelize 0.1.55 dark theme + the Ultira screenshots):
//! Discord-like grey cards on a darker canvas, periwinkle primary, tinted (never solid) status chips.
//! Surfaces sit one step darker than the original screenshots, at the same relative contrast.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use ultira_atlassian::StatusCategory;

pub const PRIMARY: u32 = 0xa8b2ff;
pub const SECONDARY: u32 = 0x9ea7ad;
pub const SUCCESS: u32 = 0x74ec38;
pub const ERROR: u32 = 0xff6b6b;
pub const WARNING: u32 = 0xfca121;
pub const INFO: u32 = 0x2ea2e0;

/// Window canvas, the gaps between cards.
pub const CANVAS: u32 = 0x222328;
/// Title bar and bottom tab bars.
pub const BAR: u32 = 0x27282d;
/// Cards.
pub const CARD: u32 = 0x2f3136;
/// Rows and nested surfaces inside cards.
pub const ITEM: u32 = 0x36383e;
pub const ITEM_HOVER: u32 = 0x3e4047;
pub const DIVIDER: u32 = 0x41434a;
pub const TEXT: u32 = 0xd2d2d4;
pub const TEXT_MUTED: u32 = 0x9ea7ad;
pub const TEXT_FAINT: u32 = 0x7d8288;

/// Ultira's typeface (Source Sans Pro, now published as Source Sans 3), bundled with the app.
pub const FONT_FAMILY: &str = "Source Sans 3";

const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/SourceSans3-Light.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-Regular.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-It.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-Medium.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-Semibold.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-SemiboldIt.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-Bold.ttf"),
    include_bytes!("../assets/fonts/SourceSans3-BoldIt.ttf"),
];

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// A colour mixed into the card surface, like vuelize's `tint`.
pub fn tint(hex: u32, amount: f32) -> Hsla {
    c(hex).opacity(amount)
}

pub fn status_hex(category: StatusCategory) -> u32 {
    match category {
        StatusCategory::ToDo => ERROR,
        StatusCategory::InProgress => WARNING,
        StatusCategory::Done => SUCCESS,
    }
}

/// Applies the palette to gpui-kit's theme so inputs, buttons and scrollbars match.
pub fn apply(cx: &mut App) {
    let fonts = FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("could not load bundled fonts: {err:#}");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.radius = px(6.);
    theme.radius_lg = px(6.);
    theme.shadow = false;
    theme.font_size = px(15.);
    theme.font_family = FONT_FAMILY.into();

    let t = &mut theme.colors;
    t.background = c(CANVAS);
    t.foreground = c(TEXT);
    t.border = c(DIVIDER);
    t.input = c(DIVIDER);
    t.ring = c(PRIMARY);
    t.caret = c(PRIMARY);
    t.selection = tint(PRIMARY, 0.3);
    t.primary = c(PRIMARY);
    t.primary_hover = tint(PRIMARY, 0.85);
    t.primary_active = tint(PRIMARY, 0.7);
    t.primary_foreground = c(0x1e1f24);
    t.secondary = c(ITEM);
    t.secondary_hover = c(ITEM_HOVER);
    t.secondary_active = c(DIVIDER);
    t.secondary_foreground = c(TEXT);
    t.muted = c(ITEM);
    t.muted_foreground = c(TEXT_MUTED);
    t.accent = c(ITEM_HOVER);
    t.accent_foreground = c(TEXT);
    t.popover = c(CARD);
    t.popover_foreground = c(TEXT);
    t.list = c(CARD);
    t.list_hover = c(ITEM_HOVER);
    t.list_active = tint(PRIMARY, 0.14);
    t.list_active_border = c(PRIMARY);
    t.title_bar = c(BAR);
    t.sidebar = c(CARD);
    t.sidebar_foreground = c(TEXT);
    t.sidebar_border = c(DIVIDER);
    t.link = c(PRIMARY);
    t.link_hover = tint(PRIMARY, 0.85);
    t.success = c(SUCCESS);
    t.warning = c(WARNING);
    t.danger = c(ERROR);
    t.info = c(INFO);
    t.scrollbar = c(CARD);
    t.scrollbar_thumb = c(DIVIDER);
    t.scrollbar_thumb_hover = c(TEXT_FAINT);
    t.tab_bar = c(BAR);
    t.tab = c(BAR);
    t.tab_active = c(CARD);
    t.tab_foreground = c(TEXT_MUTED);
    t.tab_active_foreground = c(PRIMARY);
    // Ultira's buttons are coloured text on a tint, never solid fills.
    t.button = c(ITEM);
    t.button_hover = c(ITEM_HOVER);
    t.button_active = c(DIVIDER);
    t.button_foreground = c(TEXT);
    t.button_primary = tint(PRIMARY, 0.18);
    t.button_primary_hover = tint(PRIMARY, 0.26);
    t.button_primary_active = tint(PRIMARY, 0.34);
    t.button_primary_foreground = c(PRIMARY);
    // Components read the resolved token copy of the palette, so resync it.
    theme.tokens = gpui_kit::component::theme::ThemeTokens::from(&theme.colors);
}
