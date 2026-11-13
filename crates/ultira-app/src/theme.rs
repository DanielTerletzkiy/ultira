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
/// Secondary text: 6.5:1 or more on every surface.
pub const TEXT_MUTED: u32 = 0xb0b0b8;
/// Tertiary text (meta lines, captions, hints): still about 4.5:1 (WCAG AA) on the cards and the
/// page, so it stays readable, while clearly quieter than `TEXT_MUTED`.
pub const TEXT_FAINT: u32 = 0x8e8e97;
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

/// UI zoom in percent (Settings → Appearance, ⌘+ / ⌘- / ⌘0), like an IDE's zoom.
pub const DEFAULT_ZOOM: u32 = 100;
pub const MIN_ZOOM: u32 = 80;
pub const MAX_ZOOM: u32 = 200;
pub const ZOOM_STEP: u32 = 10;

static ZOOM: AtomicU32 = AtomicU32::new(DEFAULT_ZOOM);

/// The current zoom in percent.
pub fn zoom_percent() -> u32 {
    ZOOM.load(Ordering::Relaxed)
}

/// A zoom in percent, kept within 80…200 % and on a 10 % step.
pub fn clamp_zoom(percent: u32) -> u32 {
    let stepped = (percent + ZOOM_STEP / 2) / ZOOM_STEP * ZOOM_STEP;
    stepped.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// The window's width in real pixels, kept by `note_window`.
static WINDOW_WIDTH: AtomicU32 = AtomicU32::new(1280);

/// Notes the window's width (on opening and on every resize).
pub fn note_window(window: &Window) {
    WINDOW_WIDTH.store(f32::from(window.viewport_size().width).round() as u32, Ordering::Relaxed);
}

/// The window's width as the layout sees it: at 150 % zoom a 1280 px window lays out like an
/// 853 px one.
pub fn layout_width() -> f32 {
    WINDOW_WIDTH.load(Ordering::Relaxed) as f32 * 100. / zoom_percent() as f32
}

/// The page's width beside the rail and the sidebar, as the layout sees it.
pub fn page_width() -> f32 {
    let sidebar = 256. * zoom_percent().min(SIDEBAR_ZOOM) as f32 / zoom_percent() as f32;
    layout_width() - 72. - sidebar
}

/// Too narrow for the full layout (a high zoom or a small window): tables leave out columns
/// that only add detail, agent rows their stats.
pub fn narrow() -> bool {
    page_width() < 680.
}

/// Narrower still (about 200 % in the default window): rows also leave out their decoration.
pub fn cramped() -> bool {
    page_width() < 520.
}

/// The sidebar grows with the zoom up to this, then stays, so at 160 – 200 % the page keeps the
/// room (the sidebar's rows truncate rather than the page's content).
const SIDEBAR_ZOOM: u32 = 150;

/// The sidebar's width in real pixels.
pub fn sidebar_width() -> Pixels {
    gpui_kit::px(256. * (zoom_percent().min(SIDEBAR_ZOOM) as f32 / 100.))
}

/// Above `SIDEBAR_ZOOM` the sidebar has less room than its contents want: it leaves out what is
/// also elsewhere (the shortcuts button: `?`).
pub fn sidebar_tight() -> bool {
    zoom_percent() > SIDEBAR_ZOOM
}

/// Pixels at the current zoom. The app's modules import this in place of GPUI's `px`, so every
/// fixed size (text, rows, icons, padding, radii) grows with the zoom; the rem-based helpers
/// (`px_5`, `h_8`, gpui-kit's components) follow the theme's font size, which zooms the same.
/// Sizes that must stay real pixels (the window, the sandbox driver) use `gpui_kit::px`.
pub fn px(pixels: f32) -> Pixels {
    gpui_kit::px(pixels * zoom_percent() as f32 / 100.)
}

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
pub fn init(cx: &mut App, accent_hex: u32, zoom: u32) {
    let fonts = FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("could not load bundled fonts: {err:#}");
    }
    Theme::change(ThemeMode::Dark, None, cx);
    ZOOM.store(clamp_zoom(zoom), Ordering::Relaxed);
    set_accent(cx, accent_hex);
}

/// Changes the zoom (clamped) and re-lays out every window; returns the zoom applied.
pub fn set_zoom(cx: &mut App, percent: u32) -> u32 {
    let percent = clamp_zoom(percent);
    ZOOM.store(percent, Ordering::Relaxed);
    set_accent(cx, accent());
    percent
}

/// Changes the accent and re-maps gpui-kit's theme (inputs, buttons, focus rings) onto it, at the
/// current zoom: the font size is also the window's rem, so gpui-kit's components scale with it.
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
    use super::{DEFAULT_ACCENT, clamp_zoom, hex_string, on, parse_hex};

    #[test]
    fn zoom_stays_in_range_on_steps() {
        assert_eq!(clamp_zoom(100), 100);
        assert_eq!(clamp_zoom(114), 110);
        assert_eq!(clamp_zoom(115), 120);
        assert_eq!(clamp_zoom(0), 80);
        assert_eq!(clamp_zoom(500), 200);
    }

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
