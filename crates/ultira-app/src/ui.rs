//! Ultira's building blocks: cards with big titled headers, status tiles, tinted chips,
//! uppercase text buttons and bottom tab bars.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::StatusCategory;

use crate::theme::{self, BAR, CARD, DIVIDER, ITEM, ITEM_HOVER, PRIMARY, TEXT, TEXT_FAINT, TEXT_MUTED, c, tint};

/// Plain-text tooltip on any interactive element.
pub trait TooltipText {
    fn tooltip_text(self, text: impl Into<SharedString>) -> Self;
}

impl TooltipText for Stateful<Div> {
    fn tooltip_text(self, text: impl Into<SharedString>) -> Self {
        let text: SharedString = text.into();
        self.tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx))
    }
}

/// Ultira spaced its issue keys and small labels (`D G C - 1 6`); GPUI has no letter-spacing,
/// so hair spaces stand in for it.
pub fn spaced(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 4);
    for (i, ch) in text.chars().enumerate() {
        if i > 0 {
            out.push('\u{200A}');
        }
        out.push(ch);
    }
    out
}

pub fn card() -> Div {
    v_flex().bg(c(CARD)).rounded(px(6.)).overflow_hidden().min_w_0().min_h_0()
}

/// Card header: coloured icon, large light title, optional actions on the right.
pub fn card_header(icon: IconName, title: impl Into<SharedString>, actions: impl IntoElement) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(52.))
        .px_4()
        .gap_3()
        .border_b_1()
        .border_color(c(DIVIDER))
        .child(Icon::new(icon).size(px(22.)).text_color(c(PRIMARY)))
        .child(div().flex_1().min_w_0().truncate().text_size(px(22.)).text_color(c(TEXT)).child(title.into()))
        .child(actions)
}

/// Small uppercase, spaced, coloured label button (`REFRESH LOCAL`, `OPEN ATTACHMENTS`).
pub fn text_button(id: impl Into<ElementId>, label: &str, hex: u32) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(28.))
        .px_2()
        .gap_1()
        .rounded(px(4.))
        .text_size(px(11.))
        .font_bold()
        .text_color(c(hex))
        .cursor_pointer()
        .hover(|el| el.bg(tint(hex, 0.12)))
        .child(spaced(&label.to_uppercase()))
}

/// A tab in a tab strip; the active one sits on a primary tint.
pub fn tab(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: Option<IconName>, active: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(34.))
        .px_3()
        .gap_2()
        .justify_center()
        .rounded(px(6.))
        .text_size(px(15.))
        .cursor_pointer()
        .text_color(if active { c(PRIMARY) } else { c(TEXT) })
        .when(active, |el| el.bg(tint(PRIMARY, 0.14)).font_semibold())
        .when(!active, |el| el.hover(|el| el.bg(c(ITEM_HOVER))))
        .when_some(icon, |el, icon| el.child(Icon::new(icon).small()))
        .child(label.into())
}

/// Bottom tab bar of a card, like Ultira's `Last Updated | Priority | Type | Project`.
pub fn bottom_bar() -> Div {
    h_flex().flex_shrink_0().h(px(46.)).px_1().gap_1().bg(c(BAR))
}

/// Tinted chip: coloured text on a translucent wash of the same colour.
pub fn chip(text: impl Into<SharedString>, hex: u32) -> Div {
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(tint(hex, 0.18))
        .text_color(c(hex))
        .text_size(px(12.))
        .font_bold()
        .child(text.into())
}

/// The square status avatar from Ultira's issue list: a status-coloured gradient fading to the
/// right with the status icon on top.
pub fn status_tile(category: StatusCategory, size: f32) -> Div {
    let hex = theme::status_hex(category);
    let icon = match category {
        StatusCategory::ToDo => IconName::Database,
        StatusCategory::InProgress => IconName::ChevronsRight,
        StatusCategory::Done => IconName::Check,
    };
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(6.))
        .bg(linear_gradient(90., linear_color_stop(tint(hex, 0.28), 0.), linear_color_stop(tint(hex, 0.04), 1.)))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px(size * 0.5)).text_color(c(hex)))
}

/// A row surface inside a card.
pub fn item(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex().id(id).flex_shrink_0().w_full().rounded(px(6.)).bg(c(ITEM)).hover(|el| el.bg(c(ITEM_HOVER)))
}

/// Muted small caption above a value (Ultira's `Description`, `Sidebar`).
pub fn caption(text: impl Into<SharedString>) -> Div {
    div().text_size(px(15.)).text_color(c(TEXT_MUTED)).child(text.into())
}

pub fn faint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(text.into())
}

/// Initials in a primary-tinted circle.
pub fn avatar(name: &str, size: f32) -> Div {
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(tint(PRIMARY, 0.22))
        .text_color(c(PRIMARY))
        .text_size(px(size * 0.4))
        .font_bold()
        .flex()
        .items_center()
        .justify_center()
        .child(initials)
}

/// Square icon button on a primary tint (Ultira's open-folder button).
pub fn icon_button(id: impl Into<ElementId>, icon: IconName, hex: u32) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(38.))
        .flex_shrink_0()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(hex))
        .hover(|el| el.bg(tint(hex, 0.16)))
        .child(Icon::new(icon).size(px(20.)))
}

/// Placeholder for an empty card body.
pub fn empty(text: impl Into<SharedString>) -> Div {
    v_flex()
        .flex_1()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .p_4()
        .text_size(px(15.))
        .text_color(c(TEXT_MUTED))
        .child(text.into())
}

pub fn surface_item() -> Div {
    div().rounded(px(6.)).bg(c(ITEM))
}

#[cfg(test)]
mod tests {
    #[test]
    fn spaced_inserts_hair_spaces() {
        assert_eq!(super::spaced("AB-1"), "A\u{200A}B\u{200A}-\u{200A}1");
    }
}
