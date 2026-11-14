//! Building blocks for the dashboard look: bordered cards, stat cards, segmented controls,
//! tinted pills, letter tiles, nav items and buttons.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;

use crate::theme::{self, AMBER, BORDER, CARD, HOVER, SELECTED, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, WHITE, c, tint};
use crate::tooltip::{self, Tip};

/// Plain-text tooltip on any interactive element (see `tooltip`); `\n` breaks lines.
pub trait TooltipText {
    fn tooltip_text(self, text: impl Into<SharedString>) -> Self;
    /// The tooltip plus the element's shortcut, so keys are learned where the mouse already is.
    fn tooltip_key(self, text: impl Into<SharedString>, keys: &'static str) -> Self;
}

impl TooltipText for Stateful<Div> {
    fn tooltip_text(self, text: impl Into<SharedString>) -> Self {
        let tip = Tip::new(text);
        tooltip::attach(self, move || Some(tip.clone()))
    }

    fn tooltip_key(self, text: impl Into<SharedString>, keys: &'static str) -> Self {
        let tip = Tip::new(text).keys(keys);
        tooltip::attach(self, move || Some(tip.clone()))
    }
}

pub fn card() -> Div {
    v_flex().bg(c(CARD)).border_1().border_color(c(BORDER)).rounded(px(12.)).overflow_hidden().min_w_0()
}

/// Card title row: title, muted subtitle, then whatever the caller appends (actions).
pub fn card_header(title: impl Into<SharedString>, subtitle: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_shrink_0()
        .px_5()
        .pt_4()
        .pb_3()
        .gap_2()
        .child(div().text_size(px(16.)).font_semibold().child(title.into()))
        .child(truncated(subtitle).flex_1().text_size(px(14.)).text_color(c(TEXT_MUTED)))
}

/// One line that ends in "…" when it doesn't fit; only then does hovering show the whole text.
pub fn truncated(text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    truncated_line(text.clone(), StyledText::new(text))
}

/// Like [`truncated`], with the `code` ranges (see [`inline_code`]) shaded as code. Same font:
/// the "…" is placed by the line's own font, so another one would run past the edge.
pub fn truncated_code(text: impl Into<SharedString>, code: Vec<std::ops::Range<usize>>) -> Stateful<Div> {
    let text: SharedString = text.into();
    let shade = HighlightStyle { background_color: Some(tint(TEXT, 0.1)), ..Default::default() };
    let line = StyledText::new(text.clone()).with_highlights(code.into_iter().map(|range| (range, shade)));
    truncated_line(text, line)
}

/// Markdown's `inline code` in a line: the text without its backticks, and where the code is.
/// An unclosed backtick runs to the end: the line was cut short inside it.
pub fn inline_code(text: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let mut plain = String::with_capacity(text.len());
    let mut code = Vec::new();
    let mut open = None;
    for ch in text.chars() {
        if ch != '`' {
            plain.push(ch);
        } else if let Some(start) = open.take() {
            if plain.len() > start {
                code.push(start..plain.len());
            }
        } else {
            open = Some(plain.len());
        }
    }
    if let Some(start) = open.filter(|&start| plain.len() > start) {
        code.push(start..plain.len());
    }
    (plain, code)
}

fn truncated_line(text: SharedString, line: StyledText) -> Stateful<Div> {
    // What was laid out: the text cut short with "…", or all of it.
    let shown = line.layout().clone();
    let full = text.clone();
    tooltip::attach(div().id(ElementId::Name(text)).min_w_0().truncate().child(line), move || (shown.text() != *full).then(|| Tip::new(full.clone())))
}

/// Parts of one line (`height` high: the text's line height), `sep` between them, that show whole
/// or not at all: those that don't fit wrap onto a second line, which is cut off, so the line
/// never ends mid-word. The first ends in "…" when even it doesn't fit. Hovering shows them all,
/// only when some are cut.
pub fn whole_parts(id: impl Into<ElementId>, parts: Vec<String>, sep: &str, height: f32) -> Stateful<Div> {
    let full: SharedString = parts.join(sep).into();
    // Where each part was laid out: one below the first didn't fit on the line.
    let tops: std::rc::Rc<std::cell::RefCell<Vec<Option<Pixels>>>> = std::rc::Rc::new(std::cell::RefCell::new(vec![None; parts.len()]));
    let mut first = None;
    let children: Vec<Div> = parts
        .into_iter()
        .enumerate()
        .map(|(i, part)| {
            let at = tops.clone();
            let mark = canvas(move |bounds, _, _| at.borrow_mut()[i] = Some(bounds.origin.y), |_, _, _, _| {}).absolute().top_0().left_0().size_full();
            if i == 0 {
                let line = StyledText::new(part.clone());
                first = Some((line.layout().clone(), part));
                div().relative().min_w_0().flex_shrink(1.).truncate().child(line).child(mark)
            } else {
                div().relative().flex_shrink_0().child(format!("{sep}{part}")).child(mark)
            }
        })
        .collect();
    let el = h_flex().id(id).min_w_0().flex_wrap().h(px(height)).gap_y(px(height)).overflow_hidden().children(children);
    tooltip::attach(el, move || {
        let shortened = first.as_ref().is_some_and(|(shown, text)| shown.text() != *text);
        let tops = tops.borrow();
        let line = tops.first().copied().flatten();
        let wrapped = line.is_some_and(|line| tops.iter().flatten().any(|&top| top > line + px(1.)));
        (shortened || wrapped).then(|| Tip::new(full.clone()))
    })
}

/// KPI card: small icon + label, big number, caption underneath, optional trailing visual.
/// It never gets narrower than its label: a row of them should `flex_wrap`, so in a narrow window
/// (or at a high zoom) four become two rows of two.
pub fn stat_card(icon: IconName, label: &str, value: impl Into<SharedString>, caption: impl IntoElement) -> Div {
    card().flex_1().min_w(px(180.)).px_5().py_4().gap_2().child(
        h_flex()
            .gap_2()
            .text_size(px(14.))
            .text_color(c(TEXT_MUTED))
            .child(Icon::new(icon).small().flex_shrink_0())
            .child(div().min_w_0().truncate().child(label.to_string())),
    )
    .child(div().text_size(px(32.)).font_bold().child(value.into()))
    .child(caption)
}

/// Segmented control container.
pub fn segmented() -> Div {
    h_flex().flex_shrink_0().p(px(3.)).gap(px(2.)).rounded(px(8.)).bg(c(SURFACE)).border_1().border_color(c(BORDER))
}

pub fn segment(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .px_3()
        .rounded(px(6.))
        .flex()
        .items_center()
        .text_size(px(14.))
        .cursor_pointer()
        .text_color(if active { c(TEXT) } else { c(TEXT_MUTED) })
        .when(active, |el| el.bg(c(0x38383e)).font_medium())
        .when(!active, |el| el.hover(|el| el.text_color(c(TEXT))))
        .child(label.into())
}

/// Tinted pill (`Term sheet`, `Committed`).
pub fn pill(text: impl Into<SharedString>, hex: u32) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(22.))
        .px(px(8.))
        .gap_1()
        .rounded(px(6.))
        .bg(tint(hex, 0.14))
        .text_color(c(hex))
        .text_size(px(13.))
        .font_medium()
        .child(text.into())
}

/// Pill with a leading dot (`● Live`).
pub fn dot_pill(text: impl Into<SharedString>, hex: u32) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(22.))
        .px(px(8.))
        .gap(px(6.))
        .rounded(px(6.))
        .bg(tint(hex, 0.14))
        .text_color(c(hex))
        .text_size(px(13.))
        .font_medium()
        .child(dot(hex, 6.))
        .child(text.into())
}

pub fn dot(hex: u32, size: f32) -> Div {
    div().size(px(size)).flex_shrink_0().rounded_full().bg(c(hex))
}

/// Square letter tile (`H` for Halcyon Ventures).
pub fn letter_tile(text: &str, hex: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(8.))
        .bg(tint(hex, 0.12))
        .border_1()
        .border_color(tint(hex, 0.35))
        .text_color(c(hex))
        .text_size(px(size * 0.42))
        .font_semibold()
        .flex()
        .items_center()
        .justify_center()
        .child(text.to_string())
}

/// Icon in a tinted square tile.
pub fn icon_tile(icon: IconName, hex: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(size * 0.25))
        .bg(tint(hex, 0.12))
        .border_1()
        .border_color(tint(hex, 0.3))
        .text_color(c(hex))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px(size * 0.5)))
}

/// Picks a stable colour for a name (people, projects).
pub fn name_hex(name: &str) -> u32 {
    const COLORS: [u32; 6] = [theme::GREEN, theme::BLUE, theme::VIOLET, theme::AMBER, theme::RED, theme::CYAN];
    COLORS[name.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % COLORS.len()]
}

pub fn initials(name: &str) -> String {
    name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase()
}

/// Round avatar with initials on a solid colour.
pub fn avatar(name: &str, size: f32) -> Div {
    let hex = name_hex(name);
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(c(hex))
        .text_color(c(theme::on(hex)))
        .text_size(px((size * 0.38).max(9.)))
        .font_bold()
        .flex()
        .items_center()
        .justify_center()
        .child(initials(name))
}

/// The person's real avatar once downloaded (see `avatars`), initials until then.
pub fn avatar_img(name: &str, url: Option<&str>, size: f32) -> Div {
    match url.and_then(crate::avatars::path) {
        Some(path) => div().size(px(size)).flex_shrink_0().rounded_full().overflow_hidden().bg(c(SURFACE)).child(img(path).size_full().rounded_full()),
        None => avatar(name, size),
    }
}

/// Sidebar navigation item with an optional count on the right.
pub fn nav_item(id: impl Into<ElementId>, icon: IconName, label: impl Into<SharedString>, count: Option<usize>, active: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(36.))
        .px_3()
        .gap_3()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(15.))
        .text_color(if active { c(TEXT) } else { c(TEXT_MUTED) })
        .when(active, |el| el.bg(c(SELECTED)).font_medium())
        .when(!active, |el| el.hover(|el| el.bg(c(HOVER)).text_color(c(TEXT))))
        .child(Icon::new(icon).small())
        .child(div().flex_1().truncate().child(label.into()))
        .when_some(count.filter(|n| *n > 0), |el, n| el.child(div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(n.to_string())))
}

/// Small grey heading above a group (`Pinned`).
pub fn section_label(text: impl Into<SharedString>) -> Div {
    div().flex_shrink_0().px_3().pt_5().pb_2().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(text.into())
}

/// Outlined button (`Share data room`).
pub fn outline_button(id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(34.))
        .px_3()
        .gap_2()
        .rounded(px(8.))
        .border_1()
        .border_color(c(BORDER))
        .text_size(px(14.))
        .font_medium()
        .cursor_pointer()
        .hover(|el| el.bg(c(HOVER)))
        .when_some(icon, |el, icon| el.child(Icon::new(icon).small()))
        .child(label.into())
}

fn solid_button(id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>, bg: u32, fg: u32, hover: Hsla) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(34.))
        .px_4()
        .gap_2()
        .rounded(px(8.))
        .bg(c(bg))
        .text_color(c(fg))
        .text_size(px(14.))
        .font_semibold()
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .when_some(icon, |el, icon| el.child(Icon::new(icon).small()))
        .child(label.into())
}

/// White primary button (`Draft update`).
pub fn primary_button(id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>) -> Stateful<Div> {
    solid_button(id, icon, label, WHITE, 0x111113, c(0xe2e2e4))
}

/// Accent-filled button for the one action that matters on a screen.
pub fn accent_button(id: impl Into<ElementId>, icon: Option<IconName>, label: impl Into<SharedString>) -> Stateful<Div> {
    let accent = theme::accent();
    solid_button(id, icon, label, accent, theme::on_accent(), tint(accent, 0.85))
}

/// Square outlined icon button (the bell in the header).
pub fn icon_button(id: impl Into<ElementId>, icon: IconName) -> Stateful<Div> {
    icon_button_frame(id).child(Icon::new(icon).small())
}

/// The page's refresh button; it spins while the page's data is being fetched.
pub fn refresh_button(id: impl Into<ElementId>, busy: bool) -> Stateful<Div> {
    let icon = Icon::new(IconName::RefreshCw);
    let frame = icon_button_frame(id);
    if busy { frame.child(gpui_kit::component::spinner::Spinner::new().icon(icon).small()) } else { frame.child(icon.small()) }
}

fn icon_button_frame(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(34.))
        .flex_shrink_0()
        .rounded(px(8.))
        .border_1()
        .border_color(c(BORDER))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(TEXT_MUTED))
        .hover(|el| el.bg(c(HOVER)).text_color(c(TEXT)))
}

/// Borderless icon button for dense rows.
pub fn ghost_icon(id: impl Into<ElementId>, icon: IconName) -> Stateful<Div> {
    ghost_frame(id).hover(|el| el.bg(c(HOVER)).text_color(c(TEXT))).child(Icon::new(icon).small())
}

/// [`ghost_icon`] for an action that deletes something: red under the pointer.
pub fn danger_icon(id: impl Into<ElementId>, icon: IconName) -> Stateful<Div> {
    ghost_frame(id).hover(|el| el.bg(tint(theme::RED, 0.14)).text_color(c(theme::RED))).child(Icon::new(icon).small())
}

fn ghost_frame(id: impl Into<ElementId>) -> Stateful<Div> {
    div().id(id).size(px(30.)).flex_shrink_0().rounded(px(6.)).flex().items_center().justify_center().cursor_pointer().text_color(c(TEXT_MUTED))
}

/// A fixed place for one of a row's action buttons, empty when the row hasn't that action, so
/// each action sits in the same column on every row.
pub fn action_slot(button: Option<impl IntoElement>) -> Div {
    div().w(px(30.)).flex_shrink_0().children(button)
}

/// An accent check box, for a toggle row that handles the click itself.
pub fn checkbox(checked: bool) -> Div {
    div()
        .size(px(18.))
        .flex_shrink_0()
        .rounded(px(4.))
        .border_1()
        .border_color(c(theme::accent()))
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |el| el.bg(c(theme::accent())).child(Icon::new(IconName::Check).xsmall().text_color(c(theme::on_accent()))))
}

/// Segmented progress bar (`Round is live` card).
pub fn progress(done: usize, total: usize, hex: u32) -> Div {
    h_flex().gap(px(3.)).children((0..total).map(move |i| {
        div().flex_1().h(px(5.)).rounded_full().bg(if i < done { c(hex) } else { c(0x36363c) })
    }))
}

/// "1 ticket", "7 tickets" (nouns with a plain plural `s`).
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}

/// "just now", "12 s ago", "4 min ago", "2 h ago".
pub fn since(elapsed: std::time::Duration) -> String {
    match elapsed.as_secs() {
        0..5 => "just now".into(),
        s @ 5..60 => format!("{s} s ago"),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

/// "retrying at 14:32" for a background check at `at` ("retrying now" once that time came).
pub fn retry_note(at: std::time::Instant) -> String {
    let wait = at.checked_duration_since(std::time::Instant::now()).filter(|wait| wait.as_secs() > 0);
    // Checked: a hand-edited refresh interval can put the next check past the calendar's end.
    match wait.and_then(|wait| chrono::Local::now().checked_add_signed(chrono::TimeDelta::from_std(wait).ok()?)) {
        Some(when) => format!("retrying at {}", when.format("%H:%M")),
        None => "retrying now".into(),
    }
}

pub fn label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(14.)).font_medium().text_color(c(TEXT_MUTED)).child(text.into())
}

pub fn muted(text: impl Into<SharedString>) -> Div {
    div().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(text.into())
}

pub fn faint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(text.into())
}

pub fn kbd(text: &str) -> Div {
    div()
        .flex_shrink_0()
        .px(px(5.))
        .h(px(18.))
        .rounded(px(4.))
        .border_1()
        .border_color(c(BORDER))
        .text_size(px(11.))
        .text_color(c(TEXT_FAINT))
        .flex()
        .items_center()
        .child(text.to_string())
}

pub fn link(id: impl Into<ElementId>, text: impl Into<SharedString>, url: String) -> Stateful<Div> {
    div()
        .id(id)
        .text_size(px(14.))
        .text_color(c(theme::accent()))
        .cursor_pointer()
        .hover(|d| d.underline())
        .on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url))
        .child(text.into())
}

/// Centered placeholder inside a card or page.
pub fn empty(icon: IconName, title: impl Into<SharedString>, text: impl Into<SharedString>) -> Div {
    v_flex()
        .flex_1()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_8()
        .child(icon_tile(icon, TEXT_MUTED, 48.))
        .child(div().pt_2().text_size(px(16.)).font_semibold().child(title.into()))
        .child(div().text_size(px(14.)).text_color(c(TEXT_MUTED)).text_center().max_w(px(380.)).child(text.into()))
}

/// "No matches" for a list whose search left nothing; `clear` is its Clear search button.
pub fn no_matches(text: impl Into<SharedString>, clear: Stateful<Div>) -> Div {
    empty(IconName::Search, "No matches", text).child(clear.mt_2())
}

/// Table header cell / row helpers: fixed-width columns keep rows aligned.
pub fn th(text: &str) -> Div {
    div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(text.to_string())
}

pub fn table_row(id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .w_full()
        .min_h(px(56.))
        .px_5()
        .gap_4()
        .border_t_1()
        .border_color(c(theme::BORDER_SUBTLE))
        .cursor_pointer()
        .when(selected, selected_row)
        .hover(|el| el.bg(c(HOVER)))
}

/// The row the keys (j/k, Enter) act on: an accent bar on its left, never to be mistaken for
/// the one under the pointer.
pub fn selected_row<E: Styled>(el: E) -> E {
    el.bg(c(SELECTED)).shadow(vec![BoxShadow::new(px(3.), px(0.), c(theme::accent())).inset()])
}

/// Amber notice for providers that didn't answer, e.g. "Bitbucket Cloud: too many requests (429)…".
/// `carried`: the list below holds what those providers returned last time.
pub fn warning_banner(errors: &[String], carried: bool) -> Div {
    v_flex()
        .mx_5()
        .mb_3()
        .px_3()
        .py_2p5()
        .gap_1()
        .rounded(px(8.))
        .border_1()
        .border_color(tint(AMBER, 0.35))
        .bg(tint(AMBER, 0.10))
        .text_size(px(13.))
        .children(errors.iter().map(|e| {
            h_flex()
                .gap_2()
                .items_start()
                .text_color(c(AMBER))
                .child(Icon::new(IconName::TriangleAlert).small().mt(px(2.)))
                .child(div().flex_1().min_w_0().child(e.clone()))
        }))
        .child(div().pl(px(22.)).text_color(c(TEXT_MUTED)).child(match (carried, errors.len() > 1) {
            (true, false) => "Showing the last pull requests Ultira got from it; it tries again on the next refresh.",
            (true, true) => "Showing the last pull requests Ultira got from them; it tries again on the next refresh.",
            (false, false) => "Its pull requests are missing until it answers; Ultira tries again on the next refresh.",
            (false, true) => "Their pull requests are missing until they answer; Ultira tries again on the next refresh.",
        }))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{inline_code, retry_note, since};

    #[test]
    fn ages_read_naturally() {
        let ago = |secs| since(Duration::from_secs(secs));
        assert_eq!([ago(2), ago(12), ago(150), ago(7300)], ["just now", "12 s ago", "2 min ago", "2 h ago"]);
    }

    #[test]
    fn retry_times_never_panic() {
        assert_eq!(retry_note(Instant::now()), "retrying now");
        assert!(retry_note(Instant::now() + Duration::from_secs(600)).starts_with("retrying at "));
        // Past the calendar's end (a hand-edited interval): no time to name, but no panic either.
        assert_eq!(retry_note(Instant::now() + Duration::from_secs(1 << 50)), "retrying now");
    }

    #[test]
    fn backticks_mark_code_and_go() {
        let code = |text| {
            let (plain, code) = inline_code(text);
            (plain, code.into_iter().map(|range| (range.start, range.end)).collect::<Vec<_>>())
        };
        assert_eq!(code("Asks to run `go test ./...`"), ("Asks to run go test ./...".into(), vec![(12, 25)]));
        assert_eq!(code("`a` or `b`, not ``"), ("a or b, not ".into(), vec![(0, 1), (5, 6)]));
        assert_eq!(code("no code"), ("no code".into(), vec![]));
        // Cut short inside the code: the rest of the line is code.
        assert_eq!(code("filters on `nspowner = 'app…"), ("filters on nspowner = 'app…".into(), vec![(11, 29)]));
    }
}
