//! A calm, dense product-dashboard look: neutral near-black layers, fine borders, tinted pills,
//! white primary buttons, and one user-chosen accent colour (lime by default).

use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use ultira_atlassian::StatusCategory;

/// Behind everything (window chrome, gaps).
pub const APP: u32 = 0x131315;
pub const SIDEBAR: u32 = 0x161618;
/// Page background behind the cards.
pub const MAIN: u32 = 0x1a1a1d;
pub const CARD: u32 = 0x212125;
/// Inputs, nested tiles and segmented controls inside cards.
pub const SURFACE: u32 = 0x29292e;
pub const HOVER: u32 = 0x27272c;
pub const SELECTED: u32 = 0x2c2c31;
pub const BORDER: u32 = 0x2c2c31;
pub const BORDER_SUBTLE: u32 = 0x252529;

pub const TEXT: u32 = 0xededf0;
pub const TEXT_MUTED: u32 = 0x9a9aa3;
pub const TEXT_FAINT: u32 = 0x6b6b74;
pub const WHITE: u32 = 0xf7f7f7;

pub const GREEN: u32 = 0x3fcf8e;
pub const BLUE: u32 = 0x5b9cff;
pub const VIOLET: u32 = 0x8b8cf6;
pub const AMBER: u32 = 0xf5b84a;
pub const RED: u32 = 0xf2555a;
pub const CYAN: u32 = 0x38bdf8;

/// Default accent: the lime from the reference design.
pub const DEFAULT_ACCENT: u32 = 0xdcfa00;

/// Accent presets offered in Settings → Appearance.
pub const ACCENTS: &[(&str, u32)] = &[
    ("Lime", DEFAULT_ACCENT),
    ("Mint", GREEN),
    ("Sky", BLUE),
    ("Violet", VIOLET),
    ("Amber", AMBER),
    ("Coral", 0xff7a59),
    ("Pink", 0xf472b6),
];

static ACCENT: AtomicU32 = AtomicU32::new(DEFAULT_ACCENT);

/// The current accent colour.
pub fn accent() -> u32 {
    ACCENT.load(Ordering::Relaxed)
}

/// Text colour that reads on top of the accent (black on light accents like lime).
pub fn on_accent() -> u32 {
    on(accent())
}

pub fn on(hex: u32) -> u32 {
    let (r, g, b) = ((hex >> 16) & 0xff, (hex >> 8) & 0xff, hex & 0xff);
    let luminance = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.;
    if luminance > 0.6 { 0x111113 } else { 0xffffff }
}

/// `#rrggbb` / `rrggbb` → colour.
pub fn parse_hex(text: &str) -> Option<u32> {
    let hex = text.trim().trim_start_matches('#');
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
}

pub fn hex_string(hex: u32) -> String {
    format!("#{hex:06x}")
}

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

/// Ticket status colour: grey to do, blue in progress, green done.
pub fn status_hex(category: StatusCategory) -> u32 {
    match category {
        StatusCategory::ToDo => TEXT_MUTED,
        StatusCategory::InProgress => BLUE,
        StatusCategory::Done => GREEN,
    }
}

/// Loads the bundled font once and applies the palette.
pub fn init(cx: &mut App, accent_hex: u32) {
    let fonts = FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("could not load bundled fonts: {err:#}");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    set_accent(cx, accent_hex);
}

/// Changes the accent and re-maps gpui-kit's theme (inputs, buttons, focus rings) onto it.
pub fn set_accent(cx: &mut App, accent_hex: u32) {
    ACCENT.store(accent_hex, Ordering::Relaxed);
    let theme = Theme::global_mut(cx);
    theme.radius = px(8.);
    theme.radius_lg = px(12.);
    theme.shadow = false;
    theme.font_size = px(15.);
    theme.font_family = FONT_FAMILY.into();

    let t = &mut theme.colors;
    t.background = c(MAIN);
    t.foreground = c(TEXT);
    t.border = c(BORDER);
    t.input = c(BORDER);
    t.ring = c(accent_hex);
    t.caret = c(accent_hex);
    t.selection = tint(accent_hex, 0.3);
    t.primary = c(WHITE);
    t.primary_hover = c(0xe2e2e4);
    t.primary_active = c(0xd0d0d3);
    t.primary_foreground = c(0x111113);
    t.secondary = c(SURFACE);
    t.secondary_hover = c(0x323238);
    t.secondary_active = c(0x3a3a40);
    t.secondary_foreground = c(TEXT);
    t.muted = c(SURFACE);
    t.muted_foreground = c(TEXT_MUTED);
    t.accent = c(HOVER);
    t.accent_foreground = c(TEXT);
    t.popover = c(CARD);
    t.popover_foreground = c(TEXT);
    t.list = c(CARD);
    t.list_hover = c(HOVER);
    t.list_active = c(SELECTED);
    t.list_active_border = c(accent_hex);
    t.title_bar = c(APP);
    t.sidebar = c(SIDEBAR);
    t.sidebar_foreground = c(TEXT);
    t.sidebar_border = c(BORDER);
    t.link = c(accent_hex);
    t.link_hover = c(accent_hex);
    t.success = c(GREEN);
    t.warning = c(AMBER);
    t.danger = c(RED);
    t.info = c(BLUE);
    t.scrollbar = c(MAIN);
    t.scrollbar_thumb = c(0x36363c);
    t.scrollbar_thumb_hover = c(0x45454c);
    t.tab_bar = c(SURFACE);
    t.tab = c(SURFACE);
    t.tab_active = c(CARD);
    t.tab_foreground = c(TEXT_MUTED);
    t.tab_active_foreground = c(TEXT);
    // White primary (like "Draft update"), quiet grey secondary.
    t.button = c(SURFACE);
    t.button_hover = c(0x323238);
    t.button_active = c(0x3a3a40);
    t.button_foreground = c(TEXT);
    t.button_primary = c(WHITE);
    t.button_primary_hover = c(0xe2e2e4);
    t.button_primary_active = c(0xd0d0d3);
    t.button_primary_foreground = c(0x111113);
    // Components read the resolved token copy of the palette, so resync it.
    theme.tokens = gpui_kit::component::theme::ThemeTokens::from(&theme.colors);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would pull in GPUI's own `test` macro and shadow `#[test]`.
    use super::{DEFAULT_ACCENT, hex_string, on, parse_hex};

    #[test]
    fn picks_readable_text_on_accent() {
        assert_eq!(on(DEFAULT_ACCENT), 0x111113);
        assert_eq!(on(0x5865f2), 0xffffff);
    }

    #[test]
    fn parses_hex() {
        assert_eq!(parse_hex("#DCFA00"), Some(0xdcfa00));
        assert_eq!(parse_hex("3fcf8e"), Some(0x3fcf8e));
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(hex_string(0xdcfa00), "#dcfa00");
    }
}
