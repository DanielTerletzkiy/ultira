//! Discord's 2025 dark look: near-black layers stacked rail → sidebar → content, blurple accent,
//! status colours borrowed from Discord's presence dots. Typeface: Source Sans 3 (bundled).

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use ultira_atlassian::StatusCategory;

/// Title bar and the server-style navigation rail.
pub const RAIL: u32 = 0x121214;
/// List sidebar and the right-hand details panel (Discord's channel list / member list).
pub const SIDEBAR: u32 = 0x18181b;
/// Main content (Discord's chat area).
pub const MAIN: u32 = 0x1e1e22;
/// Inputs, embeds and cards inside the content.
pub const SURFACE: u32 = 0x26262b;
pub const HOVER: u32 = 0x2b2b31;
pub const SELECTED: u32 = 0x34343b;
pub const BORDER: u32 = 0x2c2c32;
/// Discord's grey secondary button.
pub const BUTTON: u32 = 0x3f4047;

pub const TEXT: u32 = 0xf2f3f5;
pub const TEXT_MUTED: u32 = 0xb5bac1;
pub const TEXT_FAINT: u32 = 0x80848e;

pub const BLURPLE: u32 = 0x5865f2;
pub const BLURPLE_HOVER: u32 = 0x4752c4;
pub const GREEN: u32 = 0x23a55a;
pub const YELLOW: u32 = 0xf0b232;
pub const RED: u32 = 0xf23f43;
pub const LINK: u32 = 0x00a8fc;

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

pub fn tint(hex: u32, amount: f32) -> Hsla {
    c(hex).opacity(amount)
}

/// Ticket status as a presence colour: grey to do, yellow in progress, green done.
pub fn status_hex(category: StatusCategory) -> u32 {
    match category {
        StatusCategory::ToDo => TEXT_FAINT,
        StatusCategory::InProgress => YELLOW,
        StatusCategory::Done => GREEN,
    }
}

/// Loads the bundled font and maps the palette onto gpui-kit's theme (inputs, buttons, scrollbars).
pub fn apply(cx: &mut App) {
    let fonts = FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("could not load bundled fonts: {err:#}");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.radius = px(8.);
    theme.radius_lg = px(8.);
    theme.shadow = false;
    theme.font_size = px(15.);
    theme.font_family = FONT_FAMILY.into();

    let t = &mut theme.colors;
    t.background = c(MAIN);
    t.foreground = c(TEXT);
    t.border = c(BORDER);
    t.input = c(BORDER);
    t.ring = c(BLURPLE);
    t.caret = c(TEXT);
    t.selection = tint(BLURPLE, 0.35);
    t.primary = c(BLURPLE);
    t.primary_hover = c(BLURPLE_HOVER);
    t.primary_active = c(BLURPLE_HOVER);
    t.primary_foreground = c(0xffffff);
    t.secondary = c(BUTTON);
    t.secondary_hover = c(0x4e5058);
    t.secondary_active = c(0x5c5e66);
    t.secondary_foreground = c(TEXT);
    t.muted = c(SURFACE);
    t.muted_foreground = c(TEXT_MUTED);
    t.accent = c(HOVER);
    t.accent_foreground = c(TEXT);
    t.popover = c(SURFACE);
    t.popover_foreground = c(TEXT);
    t.list = c(SIDEBAR);
    t.list_hover = c(HOVER);
    t.list_active = c(SELECTED);
    t.list_active_border = c(BLURPLE);
    t.title_bar = c(RAIL);
    t.sidebar = c(SIDEBAR);
    t.sidebar_foreground = c(TEXT);
    t.sidebar_border = c(BORDER);
    t.link = c(LINK);
    t.link_hover = c(LINK);
    t.success = c(GREEN);
    t.warning = c(YELLOW);
    t.danger = c(RED);
    t.info = c(LINK);
    t.scrollbar = c(MAIN);
    t.scrollbar_thumb = c(0x3a3a41);
    t.scrollbar_thumb_hover = c(0x4a4a52);
    t.tab_bar = c(SIDEBAR);
    t.tab = c(SIDEBAR);
    t.tab_active = c(SELECTED);
    t.tab_foreground = c(TEXT_MUTED);
    t.tab_active_foreground = c(TEXT);
    // Discord buttons: solid blurple primary, grey secondary.
    t.button = c(BUTTON);
    t.button_hover = c(0x4e5058);
    t.button_active = c(0x5c5e66);
    t.button_foreground = c(TEXT);
    t.button_primary = c(BLURPLE);
    t.button_primary_hover = c(BLURPLE_HOVER);
    t.button_primary_active = c(BLURPLE_HOVER);
    t.button_primary_foreground = c(0xffffff);
    // Components read the resolved token copy of the palette, so resync it.
    theme.tokens = gpui_kit::component::theme::ThemeTokens::from(&theme.colors);
}
