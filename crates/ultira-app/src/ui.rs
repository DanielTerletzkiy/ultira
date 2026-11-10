//! Discord-style building blocks: rail icons, channel rows, headers, avatars with presence dots,
//! embeds, pills and form labels.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::theme::{BLURPLE, BORDER, GREEN, HOVER, MAIN, RED, SELECTED, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, YELLOW, c, tint};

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

/// A server icon in the left rail: round when idle, rounded square + white pill when active.
pub fn rail_item(id: impl Into<ElementId>, icon: IconName, active: bool, badge: Option<usize>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .relative()
        .w(px(72.))
        .h(px(56.))
        .justify_center()
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(if active { 8. } else { 24. }))
                .w(px(4.))
                .h(px(if active { 40. } else { 8. }))
                .rounded_r(px(4.))
                .bg(c(TEXT))
                .when(!active, |el| el.opacity(0.)),
        )
        .child(
            div()
                .size(px(48.))
                .rounded(px(if active { 16. } else { 24. }))
                .bg(if active { c(BLURPLE) } else { c(SURFACE) })
                .text_color(if active { c(0xffffff) } else { c(TEXT_MUTED) })
                .flex()
                .items_center()
                .justify_center()
                .hover(|el| el.rounded(px(16.)).bg(c(BLURPLE)).text_color(c(0xffffff)))
                .child(Icon::new(icon).size(px(22.))),
        )
        .when_some(badge.filter(|n| *n > 0), |el, n| {
            el.child(
                div()
                    .absolute()
                    .right(px(10.))
                    .bottom(px(4.))
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(5.))
                    .rounded_full()
                    .bg(c(RED))
                    .border_2()
                    .border_color(c(crate::theme::RAIL))
                    .text_size(px(11.))
                    .font_bold()
                    .text_color(c(0xffffff))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(n.to_string()),
            )
        })
}

/// 48px header bar at the top of the sidebar or the content area.
pub fn header() -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(48.))
        .px_4()
        .gap_3()
        .border_b_1()
        .border_color(c(BORDER))
}

/// Category label above a group of rows (`TEXT CHANNELS`).
pub fn category(label: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_shrink_0()
        .px_2()
        .pt_4()
        .pb_1()
        .gap_1()
        .text_size(px(12.))
        .font_bold()
        .text_color(c(TEXT_FAINT))
        .child(Icon::new(IconName::ChevronDown).xsmall())
        .child(label.into().to_uppercase())
}

/// A channel row in a sidebar.
pub fn channel(id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_shrink_0()
        .w_full()
        .min_h(px(34.))
        .px_2()
        .gap_2()
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(if active { c(TEXT) } else { c(TEXT_MUTED) })
        .when(active, |el| el.bg(c(SELECTED)))
        .when(!active, |el| el.hover(|el| el.bg(c(HOVER)).text_color(c(TEXT))))
}

/// Pill tab (`Local | Server`, `Ticket | Mine | Reviewing`).
pub fn pill_tab(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .h(px(26.))
        .px_3()
        .rounded_full()
        .flex()
        .items_center()
        .text_size(px(13.))
        .font_medium()
        .cursor_pointer()
        .text_color(if active { c(TEXT) } else { c(TEXT_MUTED) })
        .when(active, |el| el.bg(c(SELECTED)))
        .when(!active, |el| el.hover(|el| el.bg(c(HOVER)).text_color(c(TEXT))))
        .child(label.into())
}

/// Small tinted tag (Discord's role pills).
pub fn pill(text: impl Into<SharedString>, hex: u32) -> Div {
    h_flex()
        .flex_shrink_0()
        .h(px(20.))
        .px(px(8.))
        .gap_1()
        .rounded_full()
        .bg(tint(hex, 0.16))
        .text_color(c(hex))
        .text_size(px(12.))
        .font_semibold()
        .child(text.into())
}

pub fn dot(hex: u32, size: f32) -> Div {
    div().size(px(size)).flex_shrink_0().rounded_full().bg(c(hex))
}

/// Discord's default avatar colours, picked by name so a person keeps their colour.
fn avatar_hex(name: &str) -> u32 {
    const COLORS: [u32; 6] = [BLURPLE, 0x757e8a, GREEN, YELLOW, RED, 0xeb459e];
    COLORS[name.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % COLORS.len()]
}

/// Round avatar with initials.
pub fn avatar(name: &str, size: f32) -> Div {
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(c(avatar_hex(name)))
        .text_color(c(0xffffff))
        .text_size(px((size * 0.38).max(9.)))
        .font_bold()
        .flex()
        .items_center()
        .justify_center()
        .child(initials)
}

/// Avatar with a presence dot cut out of the background colour `bg`.
pub fn avatar_status(name: &str, size: f32, status_hex: u32, bg: u32) -> Div {
    let dot_size = (size * 0.38).max(10.);
    div().relative().flex_shrink_0().size(px(size)).child(avatar(name, size)).child(
        div()
            .absolute()
            .right(px(-2.))
            .bottom(px(-2.))
            .size(px(dot_size))
            .rounded_full()
            .bg(c(status_hex))
            .border_3()
            .border_color(c(bg)),
    )
}

/// A round icon tile (used where an avatar stands for a thing, e.g. a ticket type).
pub fn icon_avatar(icon: IconName, hex: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(tint(hex, 0.18))
        .text_color(c(hex))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px(size * 0.5)))
}

/// Icon avatar with a presence dot (ticket type + status in the ticket list).
pub fn avatar_status_icon(icon: IconName, hex: u32, status_hex: u32) -> Div {
    div().relative().flex_shrink_0().size(px(32.)).child(icon_avatar(icon, hex, 32.)).child(
        div()
            .absolute()
            .right(px(-2.))
            .bottom(px(-2.))
            .size(px(12.))
            .rounded_full()
            .bg(c(status_hex))
            .border_2()
            .border_color(c(crate::theme::SIDEBAR)),
    )
}

/// Square ghost icon button.
pub fn icon_button(id: impl Into<ElementId>, icon: IconName) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex_shrink_0()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_color(c(TEXT_MUTED))
        .hover(|el| el.bg(c(HOVER)).text_color(c(TEXT)))
        .child(Icon::new(icon).size(px(20.)))
}

/// Discord embed: dark card with a coloured left border.
pub fn embed(accent_hex: u32) -> Div {
    v_flex().p_3().gap_1().rounded(px(4.)).bg(c(SURFACE)).border_l_4().border_color(c(accent_hex))
}

/// Discord form label: small, bold, uppercase.
pub fn label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).font_bold().text_color(c(TEXT_MUTED)).child(text.into().to_uppercase())
}

pub fn muted(text: impl Into<SharedString>) -> Div {
    div().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(text.into())
}

pub fn faint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(text.into())
}

/// Clickable link text.
pub fn link(id: impl Into<ElementId>, text: impl Into<SharedString>, url: String) -> Stateful<Div> {
    div()
        .id(id)
        .text_size(px(14.))
        .text_color(c(crate::theme::LINK))
        .cursor_pointer()
        .hover(|d| d.underline())
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(text.into())
}

/// Centered placeholder.
pub fn empty(icon: IconName, title: impl Into<SharedString>, text: impl Into<SharedString>) -> Div {
    v_flex()
        .flex_1()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(
            div()
                .size(px(64.))
                .rounded_full()
                .bg(c(SURFACE))
                .text_color(c(TEXT_FAINT))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(28.))),
        )
        .child(div().text_size(px(17.)).font_semibold().child(title.into()))
        .child(div().text_size(px(14.)).text_color(c(TEXT_MUTED)).text_center().max_w(px(380.)).child(text.into()))
}

/// The scrolling content column of the main area.
pub fn main_column(id: impl Into<ElementId>) -> Stateful<Div> {
    v_flex().id(id).flex_1().min_h_0().overflow_y_scroll().bg(c(MAIN))
}
